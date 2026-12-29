//! A harness installation is a version in a disposable snapshot. Only the
//! loopback hub can supply actions. Manifests and probes are inert fixture data.
mod actions;
mod release;

use crate::{
    hub::Hub,
    manifest::{Catalog, Located, ToolStatus, newer},
    state::{self, Config},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet, VecDeque},
    path::PathBuf,
};

use actions::Receipt;
use release::Slot;

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Fixture {
    managed: Option<String>,
    external: Option<String>,
    latest: Option<String>,
    versions: Vec<String>,
    probe_output: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    manifests: BTreeMap<String, String>,
    #[serde(default)]
    fixtures: BTreeMap<String, Fixture>,
    #[serde(default)]
    owned: bool,
    needed: Option<Vec<String>>,
    #[serde(default)]
    defaults: Vec<String>,
    default_runtime: Option<String>,
    gateway_runtime: Option<String>,
}

#[derive(Default, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    assignments: Option<BTreeSet<String>>,
    choices: BTreeMap<String, bool>,
    slots: BTreeMap<String, Slot>,
    seen: BTreeSet<String>,
    pending: VecDeque<Receipt>,
}

pub struct Harnesses {
    catalog: Catalog,
    settings: Settings,
    snapshot: Snapshot,
    path: PathBuf,
    inventory: Option<BTreeSet<String>>,
    wake: bool,
}

impl Harnesses {
    pub(crate) fn codex_exclusions(&self) -> Value {
        self.catalog
            .runtime("codex")
            .map(|spec| json!(spec.version.broken()))
            .unwrap_or_default()
    }

    pub fn open(config: &Config) -> Result<Option<Self>> {
        let Some(value) = config
            .integrations
            .get("harnesses")
            .filter(|v| !v.is_null())
        else {
            return Ok(None);
        };
        ensure!(config.synthetic, "expected synthetic harness fixtures");
        let root = state::temporary(config.path.parent().context("missing fixture directory")?)?;
        let path = root.join("harness-state.json");
        let mut settings: Settings = serde_json::from_value(value.clone())?;
        let catalog = Catalog::parse(std::mem::take(&mut settings.manifests))?;
        let mut snapshot: Snapshot = if path.try_exists()? || path.is_symlink() {
            state::read(&path)?
        } else {
            Snapshot::default()
        };
        for spec in catalog.iter() {
            let fixture = settings.fixtures.entry(spec.id.clone()).or_default();
            for version in fixture
                .managed
                .iter()
                .chain(&fixture.external)
                .chain(&fixture.latest)
            {
                ensure!(
                    version.len() <= 100
                        && version
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || b".+-_".contains(&c)),
                    "expected a synthetic version label"
                );
            }
            snapshot
                .slots
                .entry(spec.id.clone())
                .or_insert_with(|| Slot::seed(fixture));
        }
        Ok(Some(Self {
            catalog,
            settings,
            snapshot,
            path,
            inventory: None,
            wake: false,
        }))
    }

    /// A missing response must never look like a successful empty inventory.
    pub fn assignments(&mut self, body: &Value) {
        let Some(rows) = body.get("assignments").unwrap_or(body).as_array() else {
            return;
        };
        let mut hosts = BTreeSet::new();
        for row in rows {
            let config = row.get("config").unwrap_or(row);
            let secondary = [&config["fallback"], &config["task_model"]]
                .into_iter()
                .filter(|hop| hop["model"].as_str().is_some_and(|s| !s.trim().is_empty()));
            for hop in std::iter::once(config).chain(secondary) {
                if let Some(alias) = hop["runtime"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .or_else(|| hop["harness"].as_str())
                    .filter(|s| !s.is_empty())
                {
                    hosts.insert(alias.to_owned());
                }
            }
        }
        self.inventory = Some(hosts);
    }

    pub fn wake(&mut self) {
        self.wake = self.settings.owned;
    }

    fn wanted(&self, snapshot: &Snapshot) -> BTreeSet<&str> {
        let required: Vec<_> = self
            .settings
            .needed
            .iter()
            .flatten()
            .chain(snapshot.assignments.iter().flatten())
            .collect();
        let mut defaults: Vec<_> = self.settings.defaults.iter().collect();
        defaults.extend(&self.settings.gateway_runtime);
        if required.is_empty() {
            defaults.extend(&self.settings.default_runtime);
        }
        let resolve = |alias: &String| self.catalog.resolve(alias).map(|m| m.runtime.as_str());
        self.catalog.wanted(
            &required.into_iter().filter_map(resolve).collect::<Vec<_>>(),
            &defaults.into_iter().filter_map(resolve).collect::<Vec<_>>(),
            &snapshot.choices,
        )
    }

    /// Synthetic clock in epoch seconds. Persist the transition and its
    /// receipts together before making the new state visible or posting it.
    pub fn advance(&mut self, reply: &Value, busy: &HashSet<String>, now: u64) -> Result<()> {
        let mut next = self.snapshot.clone();
        if let Some(inventory) = &self.inventory {
            next.assignments = Some(inventory.clone());
        }
        next.accept(&self.catalog, &self.settings, reply);
        let wanted = self.wanted(&next);
        // A saved inventory may inform doctor, but cannot authorize a removal
        // before the first successful inventory poll of this process.
        let loaded = self.settings.needed.is_some() || self.inventory.is_some();
        // Only one synthetic release is prepared per step. Owner requests
        // outrank automatic checks, even when a different host is busy.
        let mut requested = None;
        let mut automatic = None;
        for spec in self.catalog.iter() {
            let slot = next.slots.get_mut(&spec.id).expect("catalog slot");
            if self.wake {
                slot.next_check = 0;
            }
            let needed = wanted.contains(spec.id.as_str());
            let off = loaded && !needed && next.choices.get(&spec.id) == Some(&false);
            let active = busy.contains("*") || busy.contains(&spec.host);
            slot.settle(spec, active, off, now, &mut next.pending);
            if off || slot.staged.is_some() {
                continue;
            }
            if !slot.requests.is_empty() {
                requested.get_or_insert(spec);
            } else if automatic.is_none() && slot.due(spec, &self.settings, needed, now) {
                automatic = Some(spec);
            }
        }
        if let Some(spec) = requested.or(automatic) {
            next.slots.get_mut(&spec.id).expect("catalog slot").prepare(
                spec,
                &self.settings,
                now,
                &mut next.pending,
            );
        }
        if next != self.snapshot || !self.path.try_exists()? {
            state::write(&self.path, &next)?;
            self.snapshot = next;
        }
        self.wake = false;
        Ok(())
    }

    pub async fn tick(&mut self, hub: &Hub, busy: &HashSet<String>, now: u64) -> Result<()> {
        let reply = hub.get("runner-harness-actions").await.unwrap_or_default();
        self.advance(&reply, busy, now)?;
        self.flush(hub).await
    }

    pub fn report(&self, runtimes: &Value, now: u64) -> Value {
        let wanted = self.wanted(&self.snapshot);
        Value::Object(
            self.catalog
                .iter()
                .map(|spec| {
                    let slot = &self.snapshot.slots[&spec.id];
                    let observed = slot.current(&self.settings, spec);
                    let location = observed.map(|(_, managed)| Located {
                        path: PathBuf::new(),
                        managed,
                    });
                    let installed = observed.map_or("", |(version, _)| version);
                    let mut row = spec.report(
                        ToolStatus {
                            location: location.as_ref(),
                            installed_version: installed,
                            latest: &slot.latest,
                            wanted: wanted.contains(spec.id.as_str()),
                        },
                        &runtimes[&spec.host],
                    );
                    if let Some(pin) = &slot.override_pin {
                        row["pinned"] = json!(!pin.is_empty());
                        row["pin"] = json!(pin);
                        let newer = newer(&slot.latest, installed);
                        let hold = if pin.is_empty() && newer {
                            spec.held(&slot.latest, installed)
                        } else {
                            None
                        };
                        row["update_available"] =
                            json!(row["managed"] == true && newer && hold.is_none());
                        row["detail"] = json!(spec.problem(installed).or(hold).unwrap_or_default());
                    }
                    if let Some((state, detail)) = slot.status(now) {
                        row["state"] = json!(state);
                        row["detail"] = json!(detail);
                    }
                    (spec.id.clone(), row)
                })
                .collect(),
        )
    }
}
