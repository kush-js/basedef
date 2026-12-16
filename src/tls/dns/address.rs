//! Public DNS origins are independent of the Host's control-plane address.

use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    time::Duration,
};

use anyhow::{Context as _, Result, ensure};
use serde::{Deserialize, Serialize};

const BIND4: IpAddr = IpAddr::V4(Ipv4Addr::UNSPECIFIED);
const BIND6: IpAddr = IpAddr::V6(Ipv6Addr::UNSPECIFIED);

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "lowercase", try_from = "String")]
pub(crate) enum PublicIp {
    Auto4,
    Auto6,
    #[serde(untagged)]
    Literal(IpAddr),
}

impl TryFrom<String> for PublicIp {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        match value.as_str() {
            "auto4" => Ok(Self::Auto4),
            "auto6" => Ok(Self::Auto6),
            _ => value
                .parse()
                .map(Self::Literal)
                .map_err(|_| "public_ips entries must be auto4, auto6 or a public IP address"),
        }
    }
}

// Exclude special-purpose assignments even when reachable (e.g. protocol anycast).
fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            !ip.is_private()
                && !ip.is_loopback()
                && !ip.is_link_local()
                && !ip.is_documentation()
                && !matches!(
                    ip.octets(),
                    [0 | 224..=255, ..] // this network, multicast, reserved and broadcast
                        | [100, 64..=127, ..] // shared address space, including Tailscale
                        | [192, 0, 0, _]
                        | [192, 31, 196, _]
                        | [192, 52, 193, _]
                        | [192, 88, 99, _]
                        | [192, 175, 48, _]
                        | [198, 18 | 19, ..] // benchmarking
                )
        }
        // Only RIR allocations in IANA's IPv6 Global Unicast Address Space registry.
        // The rest of 2000::/3 is reserved or special-use (including 2001::/23).
        // https://www.iana.org/assignments/ipv6-unicast-address-assignments
        IpAddr::V6(ip) => match ip.segments() {
            [0x2001, 0xdb8, ..] | [0x2620, 0x4f, 0x8000, ..] => false, // documentation, AS112
            [
                0x2001,
                0x0200..=0x0fff | 0x1200..=0x4dff | 0x5000..=0x5fff | 0x8000..=0xbfff,
                ..,
            ]
            | [0x2003, 0..=0x3fff, ..]
            | [0x2610 | 0x2620, 0..=0x01ff, ..]
            | [0x2400..=0x241f | 0x2600..=0x260f | 0x2630..=0x263f, ..]
            | [0x2800..=0x280f | 0x2a00..=0x2a1f | 0x2c00..=0x2c0f, ..] => true,
            _ => false,
        },
    }
}

pub(crate) fn validate(ips: Option<&[PublicIp]>) -> Result<()> {
    let Some(ips) = ips else { return Ok(()) };
    ensure!(!ips.is_empty(), "public_ips cannot be empty");
    let (mut v4, mut v6) = (false, false);
    for entry in ips {
        let seen = match entry {
            PublicIp::Auto4 | PublicIp::Literal(IpAddr::V4(_)) => &mut v4,
            PublicIp::Auto6 | PublicIp::Literal(IpAddr::V6(_)) => &mut v6,
        };
        ensure!(!*seen, "public_ips accepts at most one entry per IP family");
        *seen = true;
        if let PublicIp::Literal(ip) = entry {
            ensure!(public(*ip), "public_ips requires a public unicast address");
        }
    }
    Ok(())
}

pub(crate) async fn resolve(ips: Option<&[PublicIp]>) -> Result<Vec<IpAddr>> {
    validate(ips)?;
    let ips = ips.unwrap_or(&[PublicIp::Auto4]);
    let mut addresses = Vec::with_capacity(ips.len());
    for entry in ips {
        addresses.push(match entry {
            PublicIp::Literal(ip) => *ip,
            PublicIp::Auto4 => discover(BIND4)
                .await
                .context("Cloudflare IPv4 discovery (auto4)")?,
            PublicIp::Auto6 => discover(BIND6)
                .await
                .context("Cloudflare IPv6 discovery (auto6)")?,
        });
    }
    Ok(addresses)
}

async fn discover(bind: IpAddr) -> Result<IpAddr> {
    let response = reqwest::Client::builder()
        .https_only(true)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .local_address(bind)
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(5))
        .build()?
        .get("https://www.cloudflare.com/cdn-cgi/trace")
        .send()
        .await
        .map_err(reqwest::Error::without_url)?;
    ensure!(
        response.status() == reqwest::StatusCode::OK,
        "Cloudflare trace returned HTTP {}",
        response.status()
    );
    let body = crate::secrets::body(response, 4096).await?;
    trace_ip(&body, bind)
}

fn trace_ip(body: &[u8], bind: IpAddr) -> Result<IpAddr> {
    let text = std::str::from_utf8(body).context("invalid Cloudflare trace encoding")?;
    let mut fields = text.lines().filter_map(|line| line.strip_prefix("ip="));
    let value = fields.next().context("missing Cloudflare trace IP")?;
    ensure!(fields.next().is_none(), "ambiguous Cloudflare trace IP");
    let ip: IpAddr = value.parse().context("invalid Cloudflare trace IP")?;
    ensure!(
        ip.is_ipv4() == bind.is_ipv4(),
        "Cloudflare trace returned the wrong IP family"
    );
    ensure!(public(ip), "Cloudflare trace returned a non-public IP");
    Ok(ip)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_one_source_per_family() -> Result<()> {
        for input in [
            "[auto4, auto6]",
            "[auto6, 1.1.1.1]",
            "[2606:4700::1111, auto4]",
        ] {
            let ips: Vec<PublicIp> = serde_yaml_ng::from_str(input)?;
            validate(Some(&ips))?;
            assert_eq!(
                serde_json::to_value(&ips)?,
                serde_yaml_ng::from_str::<serde_json::Value>(input)?
            );
        }
        for input in [
            "[]",
            "[auto4, auto4]",
            "[auto4, 1.1.1.1]",
            "[2606:4700::1111, auto6]",
            "[1.1.1.1, 8.8.8.8]",
            "[auto6, auto4, auto6]",
        ] {
            let ips: Vec<PublicIp> = serde_yaml_ng::from_str(input)?;
            assert!(validate(Some(&ips)).is_err(), "{input}");
        }
        for input in [
            "auto",
            "AUTO4",
            "edge.example.org",
            "https://1.1.1.1",
            "1.1.1.1:80",
            "{auto6: null}",
        ] {
            assert!(
                serde_yaml_ng::from_str::<PublicIp>(input).is_err(),
                "{input}"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn literals_resolve_only_the_configured_families_in_order() -> Result<()> {
        let ips: Vec<PublicIp> = serde_yaml_ng::from_str("[2001:4860:4860::8888, 1.1.1.1]")?;
        let v6: IpAddr = "2001:4860:4860::8888".parse()?;
        let v4: IpAddr = "1.1.1.1".parse()?;
        assert_eq!(resolve(Some(&ips)).await?, [v6, v4]);
        assert_eq!(resolve(Some(&ips[1..])).await?, [v4]);
        assert_eq!(resolve(Some(&ips[..1])).await?, [v6]);
        Ok(())
    }

    #[test]
    fn excludes_special_addresses_from_literals_and_discovery() -> Result<()> {
        for value in [
            "0.0.0.1",
            "10.1.2.3",
            "100.64.0.1",
            "100.127.255.254",
            "127.0.0.1",
            "169.254.169.254",
            "172.31.1.2",
            "192.0.0.1",
            "192.0.2.1",
            "192.88.99.2",
            "192.168.0.1",
            "198.18.0.1",
            "198.19.1.2",
            "198.51.100.1",
            "203.0.113.1",
            "224.0.0.1",
            "240.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "::ffff:1.1.1.1",
            "64:ff9b::101:101",
            "100::1",
            "2001:2::1",
            "2001:db8::1",
            "2002::1",
            "3ffe::1",
            "3fff:fff::1",
            "4000::1",
            "fd7a:115c:a1e0::1",
            "fe80::1",
            "ff02::1",
        ] {
            let ip: IpAddr = value.parse()?;
            assert!(validate(Some(&[PublicIp::Literal(ip)])).is_err(), "{value}");
            let bind = if ip.is_ipv4() { BIND4 } else { BIND6 };
            assert!(
                trace_ip(format!("ip={value}").as_bytes(), bind).is_err(),
                "{value}"
            );
        }
        Ok(())
    }

    #[test]
    fn trace_requires_one_exact_ip_field_of_the_bound_family() -> Result<()> {
        assert_eq!(
            trace_ip(b"fl=123\r\nip=1.1.1.1\r\ncolo=LHR\r\n", BIND4)?,
            "1.1.1.1".parse::<IpAddr>()?
        );
        assert_eq!(
            trace_ip(b"ip=2a01:4f8::1", BIND6)?,
            "2a01:4f8::1".parse::<IpAddr>()?
        );
        for body in [
            "uag=ip=1.1.1.1\n",
            "ip=",
            "ip=not-an-address",
            "ip=1.1.1.1:80",
            "ip=1.1.1.1\nip=8.8.8.8",
            "ip=1.1.1.1\nip=1.1.1.1",
            "ip=2606:4700::1111",
        ] {
            assert!(trace_ip(body.as_bytes(), BIND4).is_err(), "{body}");
        }
        assert!(trace_ip(b"ip=1.1.1.1", BIND6).is_err());
        assert!(trace_ip(b"ip=1.1.1.1\n\xff", BIND4).is_err());
        Ok(())
    }
}
