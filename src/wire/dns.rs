//! Resolve only registered Wire names locally. Forward other DNS to Docker.
use std::{
    collections::BTreeMap,
    net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4},
    sync::Arc,
    time::Duration,
};

use super::access::Access;
use anyhow::{Context as _, Result, ensure};
use simple_dns::{
    CLASS, OPCODE, Packet, PacketFlag, QCLASS, QTYPE, RCODE, ResourceRecord, SimpleDnsError, TYPE,
    header_buffer,
    rdata::{OPT, RData},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream, UdpSocket},
    sync::RwLock,
    task::JoinSet,
    time::{sleep, timeout},
};

const DOCKER: SocketAddr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::new(127, 0, 0, 11), 53));
const MAX_QUERY: usize = 4096;
const IN_FLIGHT: usize = 128;
const UPSTREAM_TIMEOUT: Duration = Duration::from_secs(2);
const CLIENT_TIMEOUT: Duration = Duration::from_secs(5);

type Records = Arc<RwLock<BTreeMap<String, (Ipv4Addr, String)>>>;

#[derive(Clone)]
struct Resolver {
    records: Records,
    access: Access,
    upstream: SocketAddr,
}

#[derive(Clone, Copy)]
enum Protocol {
    Udp,
    Tcp,
}

pub(super) async fn start(
    ip: Ipv4Addr,
    records: Records,
    access: Access,
    workers: &mut JoinSet<()>,
) -> Result<()> {
    ensure!(
        !ip.is_unspecified() && !ip.is_broadcast() && !ip.is_multicast() && ip != DOCKER.ip(),
        "Wire DNS requires a dedicated listener address"
    );
    let udp = UdpSocket::bind((ip, 53)).await?;
    let tcp = TcpListener::bind((ip, 53)).await?;
    let resolver = Resolver {
        records,
        access,
        upstream: DOCKER,
    };
    workers.spawn(resolver.clone().udp(udp));
    workers.spawn(resolver.tcp(tcp));
    Ok(())
}

impl Resolver {
    async fn udp(self, socket: UdpSocket) {
        // The extra byte distinguishes an oversized datagram from a complete query.
        let mut buf = [0; MAX_QUERY + 1];
        let mut requests = JoinSet::<(SocketAddr, Result<Vec<u8>>)>::new();
        loop {
            tokio::select! {
                done = requests.join_next(), if !requests.is_empty() => {
                    if let Some(Ok((peer, Ok(reply)))) = done {
                        let _ = socket.send_to(&reply, peer).await;
                    }
                }
                packet = socket.recv_from(&mut buf), if requests.len() < IN_FLIGHT => {
                    match packet {
                        Ok((len, peer)) if (12..=MAX_QUERY).contains(&len) => {
                            let query = buf[..len].to_vec();
                            let resolver = self.clone();
                            requests.spawn(async move {
                                (peer, resolver.answer(&query, Protocol::Udp, peer.ip()).await)
                            });
                        }
                        Ok(_) => (),
                        Err(e) => {
                            eprintln!("Wire DNS receive: {e}");
                            sleep(Duration::from_millis(250)).await;
                        }
                    }
                }
            }
        }
    }

    async fn tcp(self, listener: TcpListener) {
        let mut clients = JoinSet::new();
        loop {
            tokio::select! {
                _ = clients.join_next(), if !clients.is_empty() => (),
                accepted = listener.accept(), if clients.len() < IN_FLIGHT => {
                    match accepted {
                        Ok((stream, peer)) => {
                            clients.spawn(self.clone().client(stream, peer.ip()));
                        }
                        Err(e) => {
                            eprintln!("Wire DNS accept: {e}");
                            sleep(Duration::from_millis(250)).await;
                        }
                    }
                }
            }
        }
    }

    async fn client(self, mut stream: TcpStream, source: IpAddr) -> Result<()> {
        stream.set_nodelay(true)?;
        loop {
            let query = timeout(CLIENT_TIMEOUT, read_frame(&mut stream, MAX_QUERY)).await??;
            let reply = self.answer(&query, Protocol::Tcp, source).await?;
            timeout(CLIENT_TIMEOUT, write_frame(&mut stream, &reply)).await??;
        }
    }

    async fn lookup(&self, name: &str, source: IpAddr) -> Option<Ipv4Addr> {
        // Don't hold up directory publication while a new client is identified.
        let (ip, scope) = self.records.read().await.get(name).cloned()?;
        if scope.is_empty() {
            return matches!(name, "switchboard.wire" | "dns.wire").then_some(ip);
        }
        self.access.allows(source, &scope).await.then_some(ip)
    }

    async fn answer(&self, bytes: &[u8], protocol: Protocol, source: IpAddr) -> Result<Vec<u8>> {
        // Only a standard question and an optional EDNS record belong here.
        ensure!(
            header_buffer::opcode(bytes)? == OPCODE::StandardQuery
                && !header_buffer::has_flags(bytes, PacketFlag::RESPONSE)?
                && !header_buffer::has_flags(bytes, PacketFlag::TRUNCATION)?
                && header_buffer::answers(bytes)? == 0
                && header_buffer::name_servers(bytes)? == 0
                && header_buffer::additional_records(bytes)? <= 1,
            "expected a DNS query"
        );
        let mut scratch = Vec::new();
        let query = parse(bytes, &mut scratch)?;
        ensure!(query.additional_records.is_empty(), "unexpected DNS record");
        let question = &query.questions[0];
        let wire = question
            .qname
            .get_labels()
            .last()
            .is_some_and(|label| label.as_ref().eq_ignore_ascii_case(b"wire"));

        let mut reply = Packet::new_reply(query.id());
        reply.set_flags(PacketFlag::RECURSION_AVAILABLE);
        if query.has_flags(PacketFlag::RECURSION_DESIRED) {
            reply.set_flags(PacketFlag::RECURSION_DESIRED);
        }
        if query.opt().is_some() {
            *reply.opt_mut() = Some(OPT {
                udp_packet_size: MAX_QUERY as u16,
                version: 0,
                opt_codes: Vec::new(),
            });
        }
        if wire {
            reply.set_flags(PacketFlag::AUTHORITATIVE_ANSWER);
            let mut name = question.qname.to_string();
            name.make_ascii_lowercase();
            match self.lookup(&name, source).await {
                Some(ip)
                    if question.qclass == QCLASS::CLASS(CLASS::IN)
                        && matches!(question.qtype, QTYPE::TYPE(TYPE::A) | QTYPE::ANY) =>
                {
                    reply.answers.push(ResourceRecord::new(
                        question.qname.clone(),
                        CLASS::IN,
                        0,
                        RData::A(ip.into()),
                    ));
                }
                Some(_) => (),
                None => *reply.rcode_mut() = RCODE::NameError,
            }
        } else {
            let forward = self.forward(bytes, &query, protocol);
            match timeout(UPSTREAM_TIMEOUT, forward).await {
                Ok(Ok(Some(bytes))) => return Ok(bytes),
                Ok(Ok(None)) => reply.set_flags(PacketFlag::TRUNCATION),
                _ => *reply.rcode_mut() = RCODE::ServerFailure,
            }
        }
        reply.questions = query.questions;
        Ok(reply.build_bytes_vec_compressed()?)
    }

    // Preserve the transport: a client retrying a truncated datagram over TCP
    // must get the full TCP answer, not another UDP response from Docker.
    async fn forward(
        &self,
        bytes: &[u8],
        query: &Packet<'_>,
        protocol: Protocol,
    ) -> Result<Option<Vec<u8>>> {
        let response = match protocol {
            Protocol::Udp => {
                let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await?;
                socket.connect(self.upstream).await?;
                socket.send(bytes).await?;
                let limit = query.opt().map_or(512, |opt| {
                    usize::from(opt.udp_packet_size).clamp(512, MAX_QUERY)
                });
                let mut buf = vec![0; limit + 1];
                let len = socket.recv(&mut buf).await?;
                if len > limit {
                    return Ok(None);
                }
                buf.truncate(len);
                buf
            }
            Protocol::Tcp => {
                let mut stream = TcpStream::connect(self.upstream).await?;
                write_frame(&mut stream, bytes).await?;
                read_frame(&mut stream, u16::MAX.into()).await?
            }
        };
        let mut scratch = Vec::new();
        let reply = parse(&response, &mut scratch)?;
        let sent = &query.questions[0];
        let got = &reply.questions[0];
        ensure!(
            reply.has_flags(PacketFlag::RESPONSE)
                && reply.id() == query.id()
                && reply.opcode() == query.opcode()
                && got.qname.as_bytes().eq(sent.qname.as_bytes())
                && got.qtype == sent.qtype
                && got.qclass == sent.qclass
                && got.unicast_response == sent.unicast_response,
            "unexpected Docker DNS response"
        );
        ensure!(
            matches!(protocol, Protocol::Udp) || !reply.has_flags(PacketFlag::TRUNCATION),
            "truncated Docker DNS response over TCP"
        );
        Ok(Some(response))
    }
}

fn parse<'a>(bytes: &'a [u8], scratch: &'a mut Vec<u8>) -> Result<Packet<'a>> {
    ensure!(
        header_buffer::questions(bytes)? == 1,
        "expected one question"
    );
    match Packet::parse(bytes) {
        // simple-dns can serialize TYPE::Unknown but rejects it as a QTYPE.
        // Decode the other fields with a known type, preserving the actual
        // type in both the echoed question and the untouched forwarded bytes.
        Err(SimpleDnsError::InvalidQType(code)) => {
            let mut pos = 12;
            loop {
                let len = usize::from(*bytes.get(pos).context("missing DNS label")?);
                pos += 1;
                if len == 0 {
                    break;
                }
                ensure!(len <= 63, "invalid DNS label");
                pos += len;
            }
            scratch.extend_from_slice(bytes);
            scratch
                .get_mut(pos..pos + 2)
                .context("missing DNS type")?
                .copy_from_slice(&u16::from(TYPE::TXT).to_be_bytes());
            let mut packet = Packet::parse(scratch)?;
            packet.questions[0].qtype = TYPE::Unknown(code).into();
            Ok(packet)
        }
        other => Ok(other?),
    }
}

async fn read_frame(stream: &mut TcpStream, max: usize) -> Result<Vec<u8>> {
    let len = usize::from(stream.read_u16().await?);
    ensure!((12..=max).contains(&len), "invalid DNS frame length");
    let mut frame = vec![0; len];
    stream.read_exact(&mut frame).await?;
    Ok(frame)
}

async fn write_frame(stream: &mut TcpStream, bytes: &[u8]) -> Result<()> {
    stream.write_u16(bytes.len().try_into()?).await?;
    stream.write_all(bytes).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use simple_dns::{Name, Question};

    const LOCAL: (Ipv4Addr, u16) = (Ipv4Addr::LOCALHOST, 0);
    const SOURCE: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

    fn query(name: &str, ty: QTYPE) -> Result<Vec<u8>> {
        let mut packet = Packet::new_query(0x1234);
        packet.set_flags(PacketFlag::RECURSION_DESIRED);
        packet
            .questions
            .push(Question::new(Name::new(name)?, ty, CLASS::IN.into(), false));
        Ok(packet.build_bytes_vec()?)
    }

    async fn datagram(socket: &UdpSocket, query: &[u8]) -> Result<Vec<u8>> {
        socket.send(query).await?;
        let mut buf = vec![0; MAX_QUERY];
        let len = timeout(UPSTREAM_TIMEOUT, socket.recv(&mut buf)).await??;
        buf.truncate(len);
        Ok(buf)
    }

    #[tokio::test]
    async fn live_records_over_udp_and_persistent_tcp() -> Result<()> {
        let first = Ipv4Addr::new(10, 1, 0, 3);
        let second = Ipv4Addr::new(10, 1, 0, 4);
        let source = Ipv4Addr::new(127, 0, 0, 2);
        let access = Access::default();
        access.set_source(source, "worker").await;
        access
            .set_members([("worker".into(), vec!["data".into()])].into())
            .await;
        let records = [
            ("cache.data.wire".into(), (first, "data".into())),
            ("cache.wire".into(), (second, "default".into())),
        ];
        let resolver = Resolver {
            records: Arc::new(RwLock::new(records.into())),
            access,
            upstream: DOCKER,
        };
        let udp = UdpSocket::bind(LOCAL).await?;
        let tcp = TcpListener::bind(LOCAL).await?;
        let caller = UdpSocket::bind((source, 0)).await?;
        caller.connect(udp.local_addr()?).await?;
        let addr = tcp.local_addr()?;
        let mut workers = JoinSet::new();
        workers.spawn(resolver.clone().udp(udp));
        workers.spawn(resolver.clone().tcp(tcp));

        let a = query("Cache.Data.WIRE.", TYPE::A.into())?;
        caller.send(&a[..a.len() - 1]).await?;
        let bytes = datagram(&caller, &a).await?;
        let reply = Packet::parse(&bytes)?;
        assert_eq!(reply.id(), 0x1234);
        assert!(reply.has_flags(
            PacketFlag::RESPONSE | PacketFlag::AUTHORITATIVE_ANSWER | PacketFlag::RECURSION_DESIRED
        ));
        assert_eq!(reply.questions[0].qname.to_string(), "Cache.Data.WIRE");
        assert_eq!(reply.answers[0].rdata, RData::A(first.into()));

        let bytes = datagram(&caller, &query("cache.wire", TYPE::A.into())?).await?;
        assert_eq!(Packet::parse(&bytes)?.rcode(), RCODE::NameError);
        let unknown = UdpSocket::bind(LOCAL).await?;
        unknown.connect(caller.peer_addr()?).await?;
        let bytes = datagram(&unknown, &a).await?;
        assert_eq!(Packet::parse(&bytes)?.rcode(), RCODE::NameError);

        let mut bad = TcpStream::connect(addr).await?;
        bad.write_u16(u16::MAX).await?;
        let socket = tokio::net::TcpSocket::new_v4()?;
        socket.bind((source, 0).into())?;
        let mut client = socket.connect(addr).await?;
        let aaaa = query("cache.data.wire", TYPE::AAAA.into())?;
        write_frame(&mut client, &aaaa).await?;
        let bytes = timeout(UPSTREAM_TIMEOUT, read_frame(&mut client, MAX_QUERY)).await??;
        let reply = Packet::parse(&bytes)?;
        assert_eq!(reply.rcode(), RCODE::NoError);
        assert!(reply.answers.is_empty());
        assert!(reply.has_flags(PacketFlag::AUTHORITATIVE_ANSWER));

        resolver
            .records
            .write()
            .await
            .insert("cache.data.wire".into(), (second, "data".into()));
        write_frame(&mut client, &query("cache.data.wire", QTYPE::ANY)?).await?;
        let bytes = timeout(UPSTREAM_TIMEOUT, read_frame(&mut client, MAX_QUERY)).await??;
        let reply = Packet::parse(&bytes)?;
        assert_eq!(reply.questions[0].qtype, QTYPE::ANY);
        assert_eq!(reply.answers[0].rdata, RData::A(second.into()));

        resolver.access.set_members(BTreeMap::new()).await;
        write_frame(&mut client, &a).await?;
        let bytes = timeout(UPSTREAM_TIMEOUT, read_frame(&mut client, MAX_QUERY)).await??;
        let reply = Packet::parse(&bytes)?;
        assert_eq!(reply.rcode(), RCODE::NameError);
        assert!(reply.answers.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn wire_misses_stay_local_and_other_names_reach_docker() -> Result<()> {
        let upstream = UdpSocket::bind(LOCAL).await?;
        let records = [
            ("dns.wire".into(), (Ipv4Addr::LOCALHOST, String::new())),
            (
                "switchboard.wire".into(),
                (Ipv4Addr::LOCALHOST, String::new()),
            ),
            (
                "cache.edge.data.wire".into(),
                (Ipv4Addr::LOCALHOST, "data".into()),
            ),
        ];
        let resolver = Resolver {
            records: Arc::new(RwLock::new(records.into())),
            access: Access::default(),
            upstream: upstream.local_addr()?,
        };
        for name in ["Missing.DATA.wIRe.", "cache.edge.data.wire"] {
            let miss = query(name, TYPE::AAAA.into())?;
            let bytes = resolver.answer(&miss, Protocol::Udp, SOURCE).await?;
            let reply = Packet::parse(&bytes)?;
            assert_eq!(reply.rcode(), RCODE::NameError);
            assert!(reply.has_flags(PacketFlag::AUTHORITATIVE_ANSWER));
            assert!(reply.answers.is_empty());
        }
        for name in ["dns.wire", "switchboard.wire"] {
            let public = query(name, TYPE::A.into())?;
            let bytes = resolver.answer(&public, Protocol::Udp, SOURCE).await?;
            let reply = Packet::parse(&bytes)?;
            assert_eq!(reply.answers[0].rdata, RData::A(Ipv4Addr::LOCALHOST.into()));
        }
        let unsupported = query("DNS.WIRE.", TYPE::Unknown(65400).into())?;
        let bytes = resolver.answer(&unsupported, Protocol::Udp, SOURCE).await?;
        assert_eq!(&bytes[12..], &unsupported[12..]);
        assert_eq!(header_buffer::rcode(&bytes)?, RCODE::NoError);
        assert_eq!(header_buffer::answers(&bytes)?, 0);

        let external = query("CACHE.", TYPE::A.into())?;
        let docker = async {
            let mut buf = [0; MAX_QUERY];
            let (n, peer) = upstream.recv_from(&mut buf).await?;
            // No earlier Wire query may have reached this socket.
            assert_eq!(&buf[..n], &external);
            let mut reply = Packet::parse(&external)?.into_reply();
            reply.set_flags(PacketFlag::TRUNCATION);
            upstream.send_to(&reply.build_bytes_vec()?, peer).await?;
            Ok::<_, anyhow::Error>(())
        };
        let (bytes, ()) = timeout(CLIENT_TIMEOUT, async {
            tokio::try_join!(resolver.answer(&external, Protocol::Udp, SOURCE), docker)
        })
        .await??;
        assert!(Packet::parse(&bytes)?.has_flags(PacketFlag::TRUNCATION));
        Ok(())
    }

    #[tokio::test]
    async fn tcp_forwards_full_frames_and_rejects_unrelated_replies() -> Result<()> {
        let upstream = TcpListener::bind(LOCAL).await?;
        let resolver = Resolver {
            records: Default::default(),
            access: Access::default(),
            upstream: upstream.local_addr()?,
        };
        let request = query("example.org", TYPE::A.into())?;
        let mut packet = Packet::parse(&request)?.into_reply();
        for i in 0..200 {
            packet.answers.push(ResourceRecord::new(
                Name::new("example.org")?,
                CLASS::IN,
                60,
                RData::A(Ipv4Addr::new(192, 0, 2, i).into()),
            ));
        }
        let full = packet.build_bytes_vec()?;
        let mut wrong_id = Packet::parse(&request)?.into_reply();
        wrong_id.set_id(0x4321);
        let wrong_id = wrong_id.build_bytes_vec()?;
        let unrelated = query("other.org", TYPE::A.into())?;
        let unrelated = Packet::parse(&unrelated)?.into_reply().build_bytes_vec()?;
        let docker = async {
            for response in [&full, &unrelated, &wrong_id] {
                let (mut stream, _) = upstream.accept().await?;
                assert_eq!(read_frame(&mut stream, MAX_QUERY).await?, request);
                write_frame(&mut stream, response).await?;
            }
            Ok::<_, anyhow::Error>(())
        };
        let client = async {
            let bytes = resolver.answer(&request, Protocol::Tcp, SOURCE).await?;
            assert_eq!(bytes, full);
            for _ in 0..2 {
                let bytes = resolver.answer(&request, Protocol::Tcp, SOURCE).await?;
                let reply = Packet::parse(&bytes)?;
                assert_eq!(reply.rcode(), RCODE::ServerFailure);
                assert_eq!(reply.id(), 0x1234);
                assert_eq!(&bytes[12..], &request[12..]);
            }
            Ok::<_, anyhow::Error>(())
        };
        timeout(CLIENT_TIMEOUT, async { tokio::try_join!(docker, client) }).await??;
        Ok(())
    }
}
