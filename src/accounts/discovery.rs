//! Synthetic Claude observations scoped to the registry's current identity.
use super::{Entry, Login};
use crate::providers::claude_models::{Discovery, Probe, Reply, SignIn};
use anyhow::{Result, ensure};
use serde::Deserialize;
use std::{collections::BTreeMap, time::Instant};
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Fixture {
    probe: Probe,
    reply: Option<Reply>,
}

pub(super) struct Catalog {
    fixtures: BTreeMap<String, Fixture>,
    identities: BTreeMap<String, (Uuid, u64)>,
    cache: Discovery,
}

impl Catalog {
    pub(super) fn new(fixtures: BTreeMap<String, Fixture>) -> Result<Self> {
        ensure!(
            fixtures.values().all(|fixture| fixture.probe.synthetic),
            "expected synthetic Claude model probes"
        );
        Ok(Self {
            fixtures,
            identities: BTreeMap::new(),
            cache: Discovery::default(),
        })
    }

    pub(super) fn refresh(&mut self, entries: &mut BTreeMap<Login, Entry>, now: i64) -> Result<()> {
        let observed = Instant::now();
        for (name, fixture) in &self.fixtures {
            let key = name
                .strip_prefix("plan:")
                .map(|id| format!("subscription:{id}"));
            let Some(entry) =
                entries.get_mut(&Login::new("claude", key.as_deref().unwrap_or(name)))
            else {
                continue;
            };
            let identity = (entry.state.id, entry.state.generation);
            if self.identities.insert(name.clone(), identity) != Some(identity) {
                self.cache.forget(name);
            }
            let mut probe = fixture.probe.clone();
            match entry.status(now) {
                "missing" => probe.sign_in = SignIn::Missing,
                "rejected" => probe.sign_in = SignIn::Rejected,
                _ => {}
            }
            let mut fields = self
                .cache
                .observe(name, &probe, observed, || fixture.reply.clone())?;
            entry.models = fields
                .as_object_mut()
                .and_then(|obj| obj.remove("listed_models"))
                .and_then(|value| {
                    if let serde_json::Value::Array(models) = value {
                        Some(models)
                    } else {
                        None
                    }
                });
            entry.claude_version = Some(fields);
        }
        Ok(())
    }
}
