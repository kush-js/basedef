//! Opt-in public ingress records. These are long-lived, unlike ACME TXT proofs.

pub(crate) mod address;
#[cfg(test)]
mod tests;

use super::Zone;
use crate::{Context, control, manifest::Manifest, rpc::audit};
use anyhow::{Context as _, Result, bail, ensure};
use reqwest::Method;
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, net::IpAddr};

// Stable across agent upgrades and address changes, but not an identity reset.
// Even a maximum-length Base fits Cloudflare's 100-character comment limit.
fn owner(base: &str, host: &str, endpoint: &str) -> String {
    let hash = Sha256::digest(format!("{host}/{endpoint}"));
    format!("basedef:{base}:{}", hex::encode(&hash[..16]))
}

struct Origin {
    owner: String,
    peers: BTreeSet<String>,
    ips: Vec<IpAddr>,
    proxied: bool,
}

#[derive(Default, Serialize)]
struct Changes {
    posts: Vec<Value>,
    patches: Vec<Value>,
}

fn family(ip: IpAddr) -> &'static str {
    if ip.is_ipv4() { "A" } else { "AAAA" }
}

impl Origin {
    fn plan(&self, name: &str, records: &[Value], changes: &mut Changes) -> Result<()> {
        let mut found = BTreeSet::new();
        for record in records {
            ensure!(
                record["name"] == name,
                "Cloudflare returned a different DNS name for {name}"
            );
            let kind = record["type"]
                .as_str()
                .context("missing Cloudflare record type")?;
            match kind {
                "CNAME" | "NS" => {
                    bail!("{name}: cannot publish addresses alongside a {kind} record")
                }
                "A" | "AAAA" => {}
                _ => continue,
            }
            let comment = record["comment"].as_str().unwrap_or_default();
            let current = record["content"]
                .as_str()
                .and_then(|s| s.parse::<IpAddr>().ok())
                .filter(|ip| family(*ip) == kind)
                .context("invalid Cloudflare address record")?;
            if self.peers.contains(comment) {
                ensure!(
                    !self.ips.contains(&current),
                    "{name}: another ingress Host already publishes this {kind} address"
                );
                continue;
            }
            // Cloudflare treats all addresses for one hostname as proxied if any
            // is proxied. Don't mix unrelated origins, even across families.
            ensure!(
                comment == self.owner,
                "{name}: refusing unmanaged {kind} record; leave manage_dns off or migrate the existing DNS explicitly"
            );
            ensure!(
                found.insert(kind),
                "{name}: multiple owned {kind} records; resolve the conflict in Cloudflare"
            );
            let ip = self.ips.iter().find(|ip| family(**ip) == kind)
                .with_context(|| format!("{name}: retire the old {kind} record in Cloudflare before removing that address family"))?;
            let id = record["id"]
                .as_str()
                .filter(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()))
                .context("invalid Cloudflare address record ID")?;
            let proxied = record["proxied"]
                .as_bool()
                .context("missing Cloudflare proxy state")?;
            if current != *ip || proxied != self.proxied {
                changes
                    .patches
                    .push(json!({"id": id, "content": ip, "proxied": self.proxied, "ttl": 1}));
            }
        }
        for ip in &self.ips {
            let kind = family(*ip);
            if !found.contains(kind) {
                changes
                    .posts
                    .push(json!({"type": kind, "name": name, "content": ip,
                    "proxied": self.proxied, "ttl": 1, "comment": self.owner}));
            }
        }
        Ok(())
    }
}

impl Zone {
    // Verify the entire routing table, including routes awaiting a first Release,
    // before an opted-in zone-wide SSL change or any public address update.
    pub(super) async fn validate_names<'a>(
        &self,
        names: impl Iterator<Item = &'a str>,
    ) -> Result<()> {
        let zone = Self::send(self.request(Method::GET, ""))
            .await
            .context("read Cloudflare zone; check zone_id and token scope")?;
        let domain = zone["name"]
            .as_str()
            .context("missing Cloudflare zone name")?;
        super::validate_domain(domain)?;
        let suffix = format!(".{domain}");
        for name in names {
            ensure!(
                name == domain || name.ends_with(&suffix),
                "{name} is outside Cloudflare zone {domain}"
            );
        }
        Ok(())
    }

    async fn records(&self, name: &str) -> Result<Vec<Value>> {
        let mut records = Vec::new();
        let mut page = 1u32;
        loop {
            let req = self
                .request(Method::GET, "dns_records")
                .query(&[("name", name)])
                .query(&[("per_page", 100), ("page", page)]);
            let mut response = Self::response(req)
                .await
                .with_context(|| format!("list Cloudflare records for {name}"))?;
            let page_records = response["result"]
                .as_array_mut()
                .context("invalid Cloudflare record list")?;
            let count = page_records.len();
            records.append(page_records);
            let info = &response["result_info"];
            let total = info["total_count"]
                .as_u64()
                .context("missing Cloudflare record count")?;
            ensure!(
                info["page"] == page && records.len() as u64 <= total,
                "inconsistent Cloudflare pagination"
            );
            if records.len() as u64 == total {
                return Ok(records);
            }
            ensure!(count > 0, "incomplete Cloudflare record list");
            page += 1;
        }
    }

    async fn publish(&self, origin: &Origin, names: &[&str]) -> Result<usize> {
        let mut changes = Changes::default();
        for &name in names {
            origin.plan(name, &self.records(name).await?, &mut changes)?;
        }
        let count = changes.posts.len() + changes.patches.len();
        if count == 0 {
            return Ok(0);
        }
        // One transaction after checking every route. Never submit a delete or
        // blindly retry an ambiguous POST: the next sync lists records afresh.
        let result = Self::send(
            self.request(Method::POST, "dns_records/batch")
                .json(&changes),
        )
        .await
        .context("publish Cloudflare addresses; check Zone DNS Edit and record conflicts")?;
        for (op, expected) in [("posts", changes.posts), ("patches", changes.patches)] {
            if expected.is_empty() {
                continue;
            }
            let actual = result[op]
                .as_array()
                .context("missing Cloudflare DNS batch results")?;
            ensure!(
                actual.len() == expected.len()
                    && actual.iter().zip(&expected).all(|(got, want)| {
                        got["comment"] == origin.owner
                            && got["proxied"] == origin.proxied
                            && got["content"] == want["content"]
                            && if op == "posts" {
                                got["name"] == want["name"] && got["type"] == want["type"]
                            } else {
                                got["id"] == want["id"]
                            }
                    }),
                "Cloudflare did not confirm all DNS changes; inspect the records before retrying"
            );
        }
        Ok(count)
    }
}

pub(super) async fn sync<'a>(
    ctx: &Context,
    m: &Manifest,
    zone: &Zone,
    proxied: bool,
    routes: impl Iterator<Item = &'a str>,
) -> Result<()> {
    let names: Vec<_> = routes.collect();
    if names.is_empty() {
        return Ok(());
    }
    let ingress = m.ingress.as_ref().context("no ingress for managed DNS")?;
    let mut peers = BTreeSet::new();
    for host in ingress.hosts.iter().filter(|h| *h != &ctx.host) {
        let endpoint = m.hosts[host]
            .endpoint
            .as_deref()
            .with_context(|| format!("enroll ingress Host {host} before enabling managed DNS"))?;
        peers.insert(owner(&m.base, host, endpoint));
    }
    let origin = Origin {
        owner: owner(&m.base, &ctx.host, &control::agent_id(ctx)?),
        peers,
        ips: address::resolve(m.hosts[&ctx.host].public_ips.as_deref()).await?,
        proxied,
    };
    let changed = zone.publish(&origin, &names).await?;
    if changed != 0
        && let Err(err) = audit(
            ctx,
            &format!("published {changed} Cloudflare ingress address record(s)"),
        )
    {
        // The provider has already committed; a local journal error cannot undo it.
        eprintln!("Cloudflare DNS published but audit failed: {err}");
    }
    Ok(())
}
