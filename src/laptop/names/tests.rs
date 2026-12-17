use super::*;
use std::{fs, io::Write as _, path::Path};

const FIRST: &str = "0123456789abcdef0123456789abcdef";
const SECOND: &str = "fedcba9876543210fedcba9876543210";

fn route(name: &str) -> Route {
    Route {
        name: name.into(),
        port: 5432,
    }
}

fn publish(path: &Path, id: &str, plan: &Plan<'_>) -> Result<()> {
    hosts::Pending::prepare(path, id, plan)?.publish()
}

#[test]
fn accepts_only_exact_names_for_this_wire() {
    for name in [
        "",
        ".data.wire",
        "cache..data.wire",
        "cache.api.extra.data.wire",
        "cache.wire",
        "cache.prod.wire",
        "cache.data.wire.",
        "Cache.data.wire",
        "cache.-api.data.wire",
        "localhost.data.wire",
        "switchboard.db.data.wire",
        "dns.data.wire",
        "cache\n127.0.0.1 evil.data.wire",
        "cache\0.data.wire",
        "cache#api.data.wire",
    ] {
        assert!(
            Plan::new(FIRST, "data", &[route(name)]).is_err(),
            "{name:?}"
        );
    }
    let mut routes = [route("cache.data.wire"), route("cache.data.wire")];
    routes[1].port = 6379;
    assert!(Plan::new(FIRST, "data", &routes).is_err());
    routes[1].name = "cache.db.data.wire".into();
    assert!(Plan::new(FIRST, "data", &routes).is_ok());
    assert!(Plan::new(FIRST, "default", &routes).is_err());
    routes[1].port = 0;
    assert!(Plan::new(FIRST, "data", &routes).is_err());
    assert!(Plan::new("../", "default", &[]).is_err());
    assert!(Plan::new(FIRST, "a.b", &[]).is_err());
}

#[test]
fn independent_sessions_preserve_encoding_and_unterminated_lines() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("hosts");
    crate::state::private_file(&path)?;
    let routes = [route("cache.wire"), route("cache.db.wire")];
    let first = Plan::new(FIRST, "default", &routes)?;
    let other = [route("cache.data.wire")];
    let second = Plan::new(SECOND, "data", &other)?;
    let wide = "\u{feff}# café\r\n127.0.0.1 localhost";
    for original in [
        vec![],
        b"\xef\xbb\xbf# cache.wire\r\n127.0.0.1 localhost\r\n".to_vec(),
        b"# ANSI: \xff\n127.0.0.1 localhost".to_vec(),
        wide.encode_utf16().flat_map(u16::to_le_bytes).collect(),
        wide.encode_utf16().flat_map(u16::to_be_bytes).collect(),
    ] {
        fs::write(&path, &original)?;
        publish(&path, FIRST, &first)?;
        assert!(publish(&path, SECOND, &Plan::new(SECOND, "default", &routes)?).is_err());
        publish(&path, SECOND, &second)?;
        assert!(hosts::remove(&path, FIRST)?);
        assert!(!hosts::remove(&path, FIRST)?);
        assert!(publish(&path, SECOND, &second).is_err());
        assert!(hosts::remove(&path, SECOND)?);
        assert_eq!(fs::read(&path)?, original);
    }
    Ok(())
}

#[test]
fn case_dots_and_address_collisions_do_not_override_local_hosts() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("hosts");
    crate::state::private_file(&path)?;
    let routes = [route("cache.wire")];
    let plan = Plan::new(FIRST, "default", &routes)?;
    for line in [
        "::1 localhost\tCaChe.WIRE. # dev".into(),
        format!("{} local", plan.ips[0]),
        format!("::ffff:{} local", plan.ips[0]),
    ] {
        fs::write(&path, &line)?;
        assert!(publish(&path, FIRST, &plan).is_err());
        assert_eq!(fs::read_to_string(&path)?, line);
    }
    Ok(())
}

#[test]
fn never_remove_user_edits_or_a_damaged_block() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("hosts");
    crate::state::private_file(&path)?;
    let routes = [route("cache.wire")];
    let plan = Plan::new(FIRST, "default", &routes)?;
    publish(&path, FIRST, &plan)?;
    let block = fs::read_to_string(&path)?;
    assert!(block.contains(&format!("{}\tcache.wire", plan.ips[0])));
    let after = "192.0.2.1 added-later # local";
    File::options()
        .append(true)
        .open(&path)?
        .write_all(after.as_bytes())?;
    assert!(hosts::remove(&path, FIRST)?);
    assert_eq!(fs::read_to_string(&path)?, after);
    for damaged in [
        block.split_once('\n').unwrap().1.to_owned(),
        block.trim_end().rsplit_once('\n').unwrap().0.to_owned(),
        block.replace("cache.wire", "cache.wire\n192.0.2.1 local"),
        block.repeat(2),
    ] {
        fs::write(&path, &damaged)?;
        assert!(hosts::remove(&path, FIRST).is_err());
        assert_eq!(fs::read_to_string(&path)?, damaged);
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn rejects_links_and_concurrent_in_place_edits() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("hosts");
    crate::state::private_file(&path)?.write_all(b"# old")?;
    let routes = [route("cache.wire")];
    let plan = Plan::new(FIRST, "default", &routes)?;
    let pending = hosts::Pending::prepare(&path, FIRST, &plan)?;
    fs::write(&path, "# new")?;
    assert!(pending.publish().is_err());
    let link = dir.path().join("link");
    std::os::unix::fs::symlink(&path, &link)?;
    assert!(publish(&link, FIRST, &plan).is_err());
    fs::hard_link(&path, dir.path().join("hard"))?;
    assert!(publish(&path, FIRST, &plan).is_err());
    assert_eq!(fs::read_to_string(&path)?, "# new");
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn same_port_listeners_are_private_ordered_and_released_on_failure() -> Result<()> {
    use std::os::fd::AsRawFd;
    let mut routes = [route("db.wire"), route("cache.api.wire")];
    let ips = Plan::new(FIRST, "default", &routes)?.ips;
    assert_ne!(ips[0], ips[1]);
    let occupied = TcpListener::bind((ips[1], 0))?;
    let port = occupied.local_addr()?.port();
    for route in &mut routes {
        route.port = port;
    }
    let plan = Plan::new(FIRST, "default", &routes)?;
    assert!(plan.bind().is_err());
    drop(occupied);
    let listeners = plan.bind()?;
    assert_eq!(listeners.len(), routes.len());
    for ((ip, listener), expected) in listeners.iter().zip(ips) {
        assert!(ip.is_loopback());
        assert_eq!(*ip, expected);
        assert_eq!(
            listener.local_addr()?,
            std::net::SocketAddr::from((expected, port))
        );
        let flags = unsafe { libc::fcntl(listener.as_raw_fd(), libc::F_GETFL) };
        assert!(flags >= 0 && flags & libc::O_NONBLOCK != 0);
    }
    Ok(())
}
