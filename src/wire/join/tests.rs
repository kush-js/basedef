use super::*;

#[test]
fn delegated_key_is_bound_to_purpose_base_wire_gateway_and_tls_identity() -> Result<()> {
    let controller = SecretKey::generate();
    let gateway = SecretKey::generate().public();
    let first = Credential::sign(&controller, "prod", "team", gateway)?;
    let second = Credential::sign(&controller, "prod", "team", gateway)?;
    let mut profile: Credential = serde_json::from_slice(&serde_json::to_vec(&first)?)?;
    profile.validate("prod", "team")?;
    assert!(profile.validate("other", "team").is_err());
    assert!(profile.validate("prod", "default").is_err());
    let cert = &mut profile.delegation;
    assert!(cert.verify("prod", gateway, second.key.public()).is_err());
    assert!(
        cert.verify("prod", second.key.public(), first.key.public())
            .is_err()
    );
    cert.base = "other".into();
    assert!(cert.verify("other", gateway, first.key.public()).is_err());
    cert.base = "prod".into();
    cert.wire = "default".into();
    assert!(cert.verify("prod", gateway, first.key.public()).is_err());
    cert.wire = "team".into();
    cert.signature = controller.sign(&serde_json::to_vec(&(
        b"basedef/deploy/v1".as_slice(),
        cert.issuer,
        "prod",
        "team",
        gateway,
        first.key.public(),
    ))?);
    assert!(profile.validate("prod", "team").is_err());
    Ok(())
}

#[cfg(target_os = "linux")]
mod loopback {
    use std::{net::Ipv4Addr, sync::Arc};

    use iroh::{
        address_lookup::memory::MemoryLookup,
        endpoint::{NetReportConfig, presets},
    };
    use serde_json::json;
    use tokio::{net::TcpListener, task::JoinHandle};

    use super::*;
    use crate::{
        Context, agent,
        manifest::Manifest,
        wire::{Bridge, sidecars::Topology, wire_key},
    };

    struct Host {
        ctx: Context,
        replica: TcpListener,
        _root: tempfile::TempDir,
    }

    impl Host {
        async fn new(base: &str, name: &str, subnet: u8, service: &str) -> Result<Self> {
            let root = tempfile::tempdir()?;
            let mut ctx = agent::test_context(root.path())?;
            ctx.base = base.into();
            ctx.host = name.into();
            ctx.wire = Bridge::new(name, Ipv4Addr::new(127, 42, subnet, 2));
            let replica = TcpListener::bind("127.0.0.1:0").await?;
            ctx.live
                .write()
                .await
                .insert(service.into(), vec![replica.local_addr()?.to_string()]);
            Ok(Self {
                ctx,
                replica,
                _root: root,
            })
        }

        fn id(&self) -> Result<EndpointId> {
            Ok(wire_key(&self.ctx)?.public())
        }

        async fn start(&self, m: &Manifest, lookup: &MemoryLookup) -> Result<()> {
            self.ctx
                .switchboard
                .lock()
                .await
                .apply_loopback(&self.ctx, m, Ipv4Addr::LOCALHOST, lookup)
                .await
        }
    }

    async fn endpoint(key: &SecretKey, lookup: &MemoryLookup) -> Result<Endpoint> {
        Ok(Endpoint::builder(presets::Minimal)
            .secret_key(key.clone())
            .portmapper_config(PortmapperConfig::Disabled)
            .net_report_config(NetReportConfig::minimal())
            .clear_ip_transports()
            .bind_addr("127.0.0.1:0")?
            .address_lookup(lookup.clone())
            .bind()
            .await?)
    }

    async fn join(credential: &Credential, lookup: &MemoryLookup) -> Result<Arc<Session>> {
        let client = endpoint(&credential.key, lookup).await?;
        Ok(Arc::new(credential.join(client, None).await?))
    }

    async fn open(
        session: &Arc<Session>,
        route: Route,
    ) -> Result<(TcpStream, JoinHandle<Result<()>>)> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let caller = TcpStream::connect(listener.local_addr()?).await?;
        let (stream, _) = listener.accept().await?;
        let session = session.clone();
        let task = tokio::spawn(async move { session.forward(&route, stream).await });
        Ok((caller, task))
    }

    async fn exchange(session: &Arc<Session>, route: Route, host: &Host) -> Result<()> {
        let (mut caller, task) = open(session, route).await?;
        let mut backend = host.replica.accept().await?.0;
        backend.write_all(b"220 ready\r\n").await?;
        let mut greeting = [0; 11];
        caller.read_exact(&mut greeting).await?;
        assert_eq!(&greeting, b"220 ready\r\n");
        caller.write_all(b"QUIT\r\n").await?;
        caller.shutdown().await?;
        let mut request = Vec::new();
        backend.read_to_end(&mut request).await?;
        assert_eq!(request, b"QUIT\r\n");
        backend.write_all(b"221 bye\r\n").await?;
        backend.shutdown().await?;
        let mut reply = Vec::new();
        caller.read_to_end(&mut reply).await?;
        assert_eq!(reply, b"221 bye\r\n");
        task.await??;
        Ok(())
    }

    #[tokio::test]
    async fn registry_limits_dials_and_reuses_nearest_exact_and_imported_routes() -> Result<()> {
        timeout(Duration::from_secs(8), async {
            let mut api = Host::new("prod", "api", 1, "storage").await?;
            let db = Host::new("prod", "db", 2, "storage").await?;
            let inference = Host::new("other", "inference", 3, "model").await?;
            let gateway = api.id()?;
            let port = api.replica.local_addr()?.port();
            let route = |name: &str| Route { name: name.into(), port };
            let admin = SecretKey::generate();
            let developer = SecretKey::generate();
            let reader = SecretKey::generate();
            api.ctx.policy = control::admin_policy(&admin.public().to_string());
            api.ctx.policy.controllers.extend([
                control::Grant {
                    id: developer.public().to_string(),
                    scopes: vec!["wire".into()],
                    wire: Some("team".into()),
                    service: Some("storage".into()),
                    expires: None,
                },
                control::Grant {
                    id: reader.public().to_string(),
                    scopes: vec!["read".into(), "exec".into(), "deploy".into()],
                    wire: None,
                    service: None,
                    expires: None,
                },
            ]);
            api.ctx.policy.validate()?;
            // The imported alias deliberately matches the *local* accessory
            // key. A service grant must not match imports by name.
            let mut m: Manifest = serde_json::from_value(json!({
                "base":"prod", "hosts":{"api":{},"db":{}},
                "wire":{"peers":{"api":gateway.to_string(),"db":db.id()?.to_string()}},
                "wires":{"team":{"peers":{"inference":{
                    "base":"other", "key":inference.id()?.to_string(), "imports":{"storage":port}
                }}}},
                "services":{"api":{"hosts":["api"],"artifact":"api","callsign":"web","port":port,"wires":["team"]}},
                "accessories":{"storage":{"hosts":["api","db"],"artifact":"db","callsign":"cache","port":port,"wires":["default","team"]}}
            }))?;
            let other: Manifest = serde_json::from_value(json!({
                "base":"other", "hosts":{"inference":{}},
                "wires":{"team":{"peers":{"api":{
                    "base":"prod", "key":gateway.to_string(), "exports":["storage"]
                }}}},
                "services":{"model":{"hosts":["inference"],"artifact":"model","callsign":"storage","port":port,"wires":["team"]}}
            }))?;
            m.validate()?;
            other.validate()?;
            let lookup = MemoryLookup::new();
            api.start(&m, &lookup).await?;
            db.start(&m, &lookup).await?;
            inference.start(&other, &lookup).await?;
            let scoped = Credential::sign(&developer, "prod", "team", gateway)?;
            for denied in [
                Credential::sign(&reader, "prod", "team", gateway)?,
                Credential::sign(&developer, "prod", "default", gateway)?,
                Credential::sign(&admin, "other", "team", gateway)?,
            ] {
                assert!(join(&denied, &lookup).await.is_err());
            }
            let impostor = endpoint(&SecretKey::generate(), &lookup).await?;
            assert!(scoped.join(impostor, None).await.is_err());
            let session = join(&scoped, &lookup).await?;
            assert_eq!(session.routes, [
                route("cache.api.team.wire"), route("cache.db.team.wire"), route("cache.team.wire")
            ]);
            let peer = session._endpoint.connect(gateway, b"basedef/wire/2/prod").await?;
            let iroh::endpoint::ConnectionError::ApplicationClosed(reason) = peer.closed().await else {
                anyhow::bail!("developer was not rejected as a Wire peer")
            };
            assert_eq!(reason.reason.as_ref(), b"unauthorized");
            let (mut forged, mut reply) = session.connection.open_bi().await?;
            forged.write_u16(u16::MAX).await?;
            assert!(reply.read_u8().await.is_err());
            let wrong_port = Route { port: port - 1, ..route("cache.team.wire") };
            for denied in [route("storage.team.wire"), route("127.0.0.1"), wrong_port] {
                let (mut caller, task) = open(&session, denied).await?;
                assert!(task.await?.is_err());
                assert!(caller.read_u8().await.is_err());
            }

            let (mut nearest, active) = open(&session, route("cache.team.wire")).await?;
            let mut local = api.replica.accept().await?.0;
            exchange(&session, route("cache.db.team.wire"), &db).await?;
            local.write_all(b"A").await?;
            assert_eq!(nearest.read_u8().await?, b'A');
            db.ctx.live.write().await.clear();
            let (_, failed) = open(&session, route("cache.db.team.wire")).await?;
            assert!(failed.await?.is_err(), "an exact route must not fall back");

            let owner = Credential::sign(&admin, "prod", "team", gateway)?;
            let full = join(&owner, &lookup).await?;
            exchange(&full, route("storage.team.wire"), &inference).await?;
            exchange(&full, route("storage.inference.team.wire"), &inference).await?;

            m.accessories.get_mut("storage").unwrap().callsign = Some("new-cache".into());
            let topology = Topology {
                bridge: Ipv4Addr::LOCALHOST,
                inbound: Ipv4Addr::LOCALHOST,
                destinations: Default::default(),
            };
            api.ctx.switchboard.lock().await.apply(&api.ctx, &m, topology, wire_key(&api.ctx)?).await?;
            session.closed().await;
            full.closed().await;
            assert!(active.await?.is_err());
            assert!(local.read(&mut [0]).await.is_err(), "revocation must reset an active backend");
            let refreshed = join(&scoped, &lookup).await?;
            assert!(!refreshed.routes.contains(&route("cache.team.wire")));
            exchange(&refreshed, route("new-cache.api.team.wire"), &api).await?;
            Ok(())
        }).await?
    }

    #[tokio::test]
    async fn single_host_grant_expiry_cuts_off_a_quiet_active_connection() -> Result<()> {
        timeout(Duration::from_secs(6), async {
            let mut api = Host::new("prod", "api", 4, "store").await?;
            let port = api.replica.local_addr()?.port();
            let m: Manifest = serde_json::from_value(json!({
                "base":"prod", "hosts":{"api":{}},
                "services":{"store":{"artifact":"db", "hosts":["api"], "callsign":"db", "port":port}}
            }))?;
            let controller = SecretKey::generate();
            let profile = Credential::sign(&controller, "prod", "default", api.id()?)?;
            let lookup = MemoryLookup::new();
            api.ctx.policy.controllers.push(control::Grant {
                id: controller.public().to_string(),
                scopes: vec!["wire".into()],
                wire: None,
                service: None,
                expires: Some(control::now()? + 2),
            });
            api.start(&m, &lookup).await?;
            let session = join(&profile, &lookup).await?;
            let (mut caller, task) = open(&session, Route { name: "db.wire".into(), port }).await?;
            let mut backend = api.replica.accept().await?.0;
            backend.write_all(b"A").await?;
            assert_eq!(caller.read_u8().await?, b'A');
            session.closed().await;
            assert!(task.await?.is_err());
            assert!(caller.read(&mut [0]).await.is_err());
            assert!(backend.read(&mut [0]).await.is_err());
            assert!(join(&profile, &lookup).await.is_err());
            Ok(())
        }).await?
    }
}
