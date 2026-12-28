use super::{Harnesses, Settings, Snapshot};
use crate::{
    hub::{Hub, segment},
    manifest::Catalog,
    state,
};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Serialize, Deserialize, PartialEq)]
pub(super) struct Receipt {
    id: String,
    state: String,
    message: String,
}

impl Receipt {
    pub(super) fn new(id: String, state: &str, message: &str) -> Self {
        Self {
            id,
            state: state.into(),
            message: message.chars().take(300).collect(),
        }
    }
}

impl Snapshot {
    pub(super) fn accept(&mut self, catalog: &Catalog, settings: &Settings, reply: &Value) {
        if let Some(choices) = reply["choices"].as_object() {
            self.choices = catalog
                .iter()
                .filter_map(|m| choices.get(&m.id)?.as_bool().map(|on| (m.id.clone(), on)))
                .collect();
        }
        for row in reply["actions"].as_array().into_iter().flatten() {
            let Some(id) = row["id"].as_str().filter(|id| segment(id).is_ok()) else {
                continue;
            };
            if !self.seen.insert(id.into()) {
                continue;
            }
            let spec = catalog.iter().find(|m| row["harness"] == m.id);
            let action = row["action"].as_str().unwrap_or_default();
            let Some(spec) = spec.filter(|_| matches!(action, "pin" | "unpin" | "update")) else {
                self.pending.push_back(Receipt::new(
                    id.into(),
                    "failed",
                    "This computer does not know that harness",
                ));
                continue;
            };
            let slot = self.slots.get_mut(&spec.id).expect("catalog slot");
            let name = &spec.name;
            let (state, message) = match (action, slot.current(settings, spec)) {
                ("unpin", _) => {
                    slot.override_pin = Some(String::new());
                    ("done", format!("{name} follows the newest release again"))
                }
                (_, None) => (
                    "failed",
                    format!("{name} is not installed on this computer"),
                ),
                (_, Some((_, false))) => ("failed", format!("{name} was installed outside Tico")),
                ("pin", Some(("", true))) => (
                    "failed",
                    format!("Could not read the installed version of {name}"),
                ),
                ("pin", Some((version, true))) => {
                    let pin = version.to_owned();
                    slot.override_pin = Some(pin.clone());
                    ("done", format!("{name} is pinned to {pin}"))
                }
                _ => {
                    // Multiple owner requests for one release all receive an outcome.
                    if slot.requests.is_empty() {
                        slot.staged = None;
                    }
                    slot.requests.push(id.to_owned());
                    (
                        "running",
                        format!("{name} updates when no turn is using it"),
                    )
                }
            };
            self.pending
                .push_back(Receipt::new(id.into(), state, &message));
        }
    }
}

impl Harnesses {
    /// A lost acknowledgement replays the same key. A failed report blocks
    /// later reports so that running cannot arrive after a terminal state.
    pub(super) async fn flush(&mut self, hub: &Hub) -> Result<()> {
        while let Some(receipt) = self.snapshot.pending.front() {
            let id = segment(&receipt.id)?;
            let key = format!("harness/{id}/{}", receipt.state);
            let path = format!("runner-harness-actions/{id}/report");
            let body = json!({"state":receipt.state, "message":receipt.message});
            if hub.post(&path, &body, &key).await.is_err() {
                break;
            }
            let sent = self
                .snapshot
                .pending
                .pop_front()
                .expect("unacknowledged receipt");
            if let Err(error) = state::write(&self.path, &self.snapshot) {
                self.snapshot.pending.push_front(sent);
                return Err(error);
            }
        }
        Ok(())
    }
}
