//! Convert inspect output back to create requests on the same Engine. Preserve
//! opaque configuration (including Env and HostConfig), not runtime addresses.

use super::id;
use anyhow::{Context as _, Result, ensure};
use serde_json::{Value, json};

pub(super) fn check_networks(container: &Value, prefix: &str, owns_wire: bool) -> Result<()> {
    let networks = &container["NetworkSettings"]["Networks"];
    ensure!(networks[prefix].is_object(), "missing Base bridge");
    let wire = &networks[format!("{prefix}-wire")];
    if owns_wire {
        ensure!(
            wire["IPAddress"].as_str().is_some_and(|s| !s.is_empty())
                && wire["IPAMConfig"]["IPv4Address"] == wire["IPAddress"]
                && wire["MacAddress"].as_str().is_some_and(|s| !s.is_empty()),
            "missing Switchboard or fixed Wire bridge IP and MAC"
        );
    } else {
        ensure!(
            wire.is_null(),
            "both agent and Switchboard attached to Wire"
        );
    }
    Ok(())
}

// Only the one-time migration produces a Switchboard create request. On a live
// upgrade the worker gets a fresh Base address while the old one still runs.
pub(super) fn replacement(
    mut current: Value,
    prefix: &str,
    image: &str,
    migrate: bool,
) -> Result<(Value, Option<Value>)> {
    let mut spec = current["Config"].take();
    spec["HostConfig"] = current["HostConfig"].take();
    let mut networks = current["NetworkSettings"]["Networks"].take();
    let short = &id(&current)?[..12];
    let config = spec.as_object_mut().context("missing agent config")?;
    if config.get("Hostname").and_then(Value::as_str) == Some(short) {
        config.remove("Hostname");
    }
    config.remove("MacAddress");
    let wire = format!("{prefix}-wire");
    for (name, settings) in networks.as_object_mut().context("missing agent networks")? {
        settings
            .as_object_mut()
            .context("invalid network endpoint")?
            .retain(|key, _| {
                matches!(
                    key.as_str(),
                    "IPAMConfig" | "Aliases" | "Links" | "DriverOpts" | "GwPriority"
                ) || (name == &wire && key == "MacAddress")
            });
        // API 1.44 includes the old short container ID in Aliases.
        if let Some(aliases) = settings["Aliases"].as_array_mut() {
            aliases.retain(|alias| alias != short);
        }
    }
    spec["Image"] = image.into();
    spec["Entrypoint"] = json!(["/basedef"]);
    spec["Cmd"] = json!(["agent"]);
    spec["NetworkingConfig"]["EndpointsConfig"] = networks;
    if !migrate {
        return Ok((spec, None));
    }

    // The old network owner keeps Wire's fixed IP/MAC, the optional Tailscale
    // host binding and NET_ADMIN. The worker needs only the ordinary Base bridge.
    let mut board = spec.clone();
    board["Cmd"] = json!(["internal-switchboard"]);
    board["Labels"]["basedef.component"] = "switchboard".into();
    spec["NetworkingConfig"]["EndpointsConfig"]
        .as_object_mut()
        .context("missing agent networks")?
        .retain(|name, _| name == prefix);
    spec["ExposedPorts"] = Value::Null;
    let host = &mut spec["HostConfig"];
    host["NetworkMode"] = prefix.into();
    host["PortBindings"] = Value::Null;
    host["PublishAllPorts"] = false.into();
    if let Some(caps) = host["CapAdd"].as_array_mut() {
        caps.retain(|cap| cap != "NET_ADMIN" && cap != "CAP_NET_ADMIN");
    }
    Ok((spec, Some(board)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standby_does_not_duplicate_live_docker_addresses() -> Result<()> {
        let current = json!({
            "Id": "a".repeat(64),
            "Config": {"Hostname":"aaaaaaaaaaaa"},
            "HostConfig": {"NetworkMode":"bd-test"},
            "NetworkSettings": {"Networks": {"bd-test":{
                "IPAddress":"172.18.0.3", "MacAddress":"02:42:ac:12:00:03",
                "Aliases":["operator-alias","aaaaaaaaaaaa"]
            }}}
        });
        // A missing Switchboard must not turn this layout into a migration.
        assert!(check_networks(&current, "bd-test", true).is_err());
        let (worker, board) = replacement(current, "bd-test", "new", false)?;
        assert!(board.is_none());
        assert!(worker["Hostname"].is_null());
        let base = &worker["NetworkingConfig"]["EndpointsConfig"]["bd-test"];
        assert!(base["IPAddress"].is_null() && base["MacAddress"].is_null());
        assert_eq!(base["Aliases"], json!(["operator-alias"]));
        Ok(())
    }

    #[test]
    fn migration_moves_fixed_dns_and_tailnet_only_to_switchboard() -> Result<()> {
        let current = json!({
            "Id": "b".repeat(64),
            "Config": {"Labels":{"basedef.component":"agent"},"Env":["VALUE=a\nb=c"]},
            "HostConfig": {
                "CapAdd":["NET_ADMIN","SYS_NICE"],
                "Binds":["bd-test-state:/state"],
                "PortBindings":{"16421/tcp":[{"HostIp":"100.64.0.1","HostPort":"16421"}]}
            },
            "NetworkSettings": {"Networks": {
                "bd-test": {},
                "bd-test-wire": {
                    "IPAddress":"10.128.0.2", "MacAddress":"02:bd:0a:80:00:02",
                    "IPAMConfig":{"IPv4Address":"10.128.0.2"}
                }
            }}
        });
        check_networks(&current, "bd-test", true)?;
        let (worker, board) = replacement(current, "bd-test", "new", true)?;
        let board = board.unwrap();
        let wire = &board["NetworkingConfig"]["EndpointsConfig"]["bd-test-wire"];
        assert_eq!(wire["IPAMConfig"]["IPv4Address"], "10.128.0.2");
        assert_eq!(wire["MacAddress"], "02:bd:0a:80:00:02");
        assert!(worker["NetworkingConfig"]["EndpointsConfig"]["bd-test-wire"].is_null());
        assert_eq!(
            board["HostConfig"]["PortBindings"]["16421/tcp"][0]["HostIp"],
            "100.64.0.1"
        );
        assert!(worker["HostConfig"]["PortBindings"].is_null());
        assert_eq!(worker["HostConfig"]["CapAdd"], json!(["SYS_NICE"]));
        for spec in [&worker, &board] {
            assert_eq!(spec["HostConfig"]["Binds"][0], "bd-test-state:/state");
            assert_eq!(spec["Env"][0], "VALUE=a\nb=c");
        }
        Ok(())
    }
}
