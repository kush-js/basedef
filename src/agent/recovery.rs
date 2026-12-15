//! Recovery runs only in the Host supervisor, under the same gate as a Deploy.

use super::Context;
use crate::{
    deploy::{self, History, Rollout},
    manifest::{Manifest, OnFailure},
    rpc::audit,
};
use anyhow::Result;
use std::{collections::BTreeMap, time::Duration};
use tokio::time::Instant;

#[derive(Default)]
pub(super) struct Monitor {
    // Container IDs, not replica positions, identify a failure across probes.
    // None means an action was already attempted for this incident.
    failures: BTreeMap<String, Option<Instant>>,
}

fn can_rollback(history: &History) -> bool {
    !history.rolled_back
        && matches!(&history.releases[..], [current, previous, ..] if current.image != previous.image)
}

impl Monitor {
    // Only continuously failing IDs carry their clock into the next pass.
    fn due(
        &mut self,
        m: &Manifest,
        report: deploy::Refresh,
        now: Instant,
    ) -> BTreeMap<String, Vec<String>> {
        let mut previous = std::mem::take(&mut self.failures);
        let mut failures = report.unhealthy;
        // Docker resets HEALTHCHECK to "starting" after a restart. That isn't
        // evidence of recovery: don't re-arm until the process actually passes.
        for id in report.starting {
            if previous.get(&id) == Some(&None) {
                self.failures.insert(id, None);
            }
        }
        failures.retain(|name, ids| {
            let default = crate::manifest::Health::default();
            let health = m.services[name].health.as_ref().unwrap_or(&default);
            if health.on_failure == Some(OnFailure::None) {
                return false;
            }
            let grace = Duration::from_secs(health.timeout);
            ids.retain(|id| {
                let since = previous.remove(id).unwrap_or(Some(now));
                let due = since.is_some_and(|start| now.duration_since(start) >= grace);
                self.failures
                    .insert(id.clone(), if due { None } else { since });
                due
            });
            !ids.is_empty()
        });
        failures
    }

    pub(super) async fn recover(
        &mut self,
        ctx: &Context,
        m: &Manifest,
        report: deploy::Refresh,
    ) -> Result<()> {
        if report.unhealthy.is_empty() && self.failures.is_empty() {
            return Ok(());
        }
        if ctx.root.join("deploy.lock").try_exists()? {
            self.failures.clear();
            return Ok(());
        }
        for (name, ids) in self.due(m, report, Instant::now()) {
            let policy = m.services[&name].health.as_ref().and_then(|h| h.on_failure);
            if policy == Some(OnFailure::Rollback) && can_rollback(&deploy::history(ctx, &name)?) {
                // The normal rollback path gates all new replicas before switching.
                let event = format!("health rollback {name}");
                record(
                    ctx,
                    &event,
                    deploy::roll(ctx, m, &name, Rollout::Rollback(None), None),
                )
                .await?;
            } else {
                for id in ids {
                    let event = format!("health restart {name} {id}");
                    record(ctx, &event, ctx.docker.restart(&id, m.boot.stop_timeout)).await?;
                }
            }
        }
        Ok(())
    }
}

async fn record(
    ctx: &Context,
    event: &str,
    action: impl Future<Output = Result<()>>,
) -> Result<()> {
    audit(ctx, &format!("start {event}"))?;
    let outcome = match action.await {
        Ok(()) => "ok",
        Err(err) => {
            eprintln!("{event} failed: {err:#}");
            "failed"
        }
    };
    audit(ctx, &format!("{outcome} {event}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn manifest() -> Manifest {
        serde_json::from_value(json!({
            "base":"lab", "hosts":{"edge":{}},
            "services":{
                "web":{"artifact":"web","hosts":["edge"]},
                "jobs":{"artifact":"jobs","hosts":["edge"],"health":{"timeout":3}},
                "manual":{"artifact":"manual","hosts":["edge"],"health":{"on_failure":"none"}}
            }
        }))
        .unwrap()
    }

    #[test]
    fn recovery_waits_for_continuous_failure_of_the_same_container() {
        let m = manifest();
        let mut monitor = Monitor::default();
        let start = Instant::now();
        let mut check = |seconds, ids: &[&str]| {
            let failed =
                BTreeMap::from([("web".into(), ids.iter().map(|id| id.to_string()).collect())]);
            let report = deploy::Refresh {
                unhealthy: failed,
                ..Default::default()
            };
            monitor
                .due(&m, report, start + Duration::from_secs(seconds))
                .remove("web")
                .unwrap_or_default()
        };
        assert!(check(0, &["a", "b"]).is_empty());
        assert!(check(59, &["a"]).is_empty());
        assert_eq!(check(60, &["a", "b"]), ["a"]);
        assert_eq!(check(120, &["a", "b"]), ["b"]);
        assert!(check(180, &["a", "b"]).is_empty());
        assert!(check(181, &[]).is_empty());
        assert!(check(182, &["a"]).is_empty());
        assert_eq!(check(242, &["a", "replacement"]), ["a"]);
    }

    #[test]
    fn per_service_timeout_and_monitor_only_policy() {
        let m = manifest();
        let mut monitor = Monitor::default();
        let start = Instant::now();
        let bad = || deploy::Refresh {
            unhealthy: BTreeMap::from([
                ("jobs".into(), vec!["a".into()]),
                ("manual".into(), vec!["b".into()]),
            ]),
            ..Default::default()
        };
        assert!(monitor.due(&m, bad(), start).is_empty());
        assert_eq!(
            monitor.due(&m, bad(), start + Duration::from_secs(3)),
            BTreeMap::from([("jobs".into(), vec!["a".into()])])
        );
        let starting = deploy::Refresh {
            starting: vec!["a".into()],
            ..Default::default()
        };
        assert!(
            monitor
                .due(&m, starting, start + Duration::from_secs(4))
                .is_empty()
        );
        assert!(
            monitor
                .due(&m, bad(), start + Duration::from_secs(5))
                .is_empty()
        );
        assert!(
            monitor
                .due(&m, bad(), start + Duration::from_secs(90))
                .is_empty()
        );
    }

    #[test]
    fn recovery_needs_a_distinct_retained_image_and_never_reverses_a_rollback() {
        let mut h: History = serde_json::from_value(json!({"stopped":false,"releases":[
            {"version":"v2","image":"sha256:b","containers":["a"]},
            {"version":"v1","image":"sha256:a","containers":["b"]}
        ]}))
        .unwrap();
        assert!(can_rollback(&h));
        h.rolled_back = true;
        assert!(!can_rollback(&h));
        h.rolled_back = false;
        h.releases[1].image = "sha256:b".into();
        assert!(!can_rollback(&h));
        h.releases.pop();
        assert!(!can_rollback(&h));
    }
}
