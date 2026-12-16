//! Validate public ingress addresses on every operator and Host.

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::net::IpAddr;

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
pub(crate) fn public(ip: IpAddr) -> bool {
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
