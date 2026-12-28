//! Offers participate in readiness only. Keeping them out of the assignment
//! snapshot also keeps them out of normal setup, services and publication.
use crate::{
    hub::{Hub, segment},
    jobs::Jobs,
};
use serde_json::{Value, json};
use std::{borrow::Cow, collections::BTreeMap, future::pending, time::Duration};
use tokio::{task::JoinSet, time::timeout};

#[derive(Default)]
pub(super) struct Preparation {
    enabled: bool,
    offers: Vec<Value>,
    fetching: JoinSet<()>,
    legacy_guest: bool,
}

pub(super) struct Candidates<'a> {
    pub(super) rows: Cow<'a, Value>,
    tickets: Vec<(String, String)>,
}

impl Candidates<'_> {
    pub(super) fn add_tickets(&self, report: &mut Value) {
        for (bot, ticket) in &self.tickets {
            let row = &mut report["bots"][bot];
            if row["configuration_valid"] == true {
                row["burst_preparation"] = json!(ticket);
            }
        }
    }
}

pub(super) fn wakes_claim(bots: &Value) -> bool {
    bots.as_object()
        .into_iter()
        .flat_map(|rows| rows.values())
        .any(|row| row["burst_preparation"].is_string())
}

fn repository(entry: &Value) -> Option<&str> {
    let name = entry["repository"].as_str()?;
    if let Some(configured) = entry["config"]["repo"].as_str()
        && !configured.is_empty()
        && !configured.eq_ignore_ascii_case(name)
    {
        return None;
    }
    Some(name)
}

impl Preparation {
    pub(super) fn configure(&mut self, features: &Value) -> bool {
        let was = self.enabled;
        self.enabled = features["burst_preparation"] == true;
        was != self.enabled
    }

    pub(super) fn computer_logins(&self) -> bool {
        !self.legacy_guest
    }

    pub(super) async fn refresh(&mut self, hub: &Hub) {
        if !self.fetching.is_empty() {
            return;
        }
        self.offers.clear();
        if self.enabled
            && let Ok(request) = hub.request("runners/assignments", None)
            && let Ok(Value::Array(rows)) = Hub::response(request.query(&[("burst", true)])).await
        {
            self.offers = rows;
        }
    }

    /// A batch that outlasted the heartbeat budget requests another heartbeat.
    pub(super) async fn completed(&mut self) {
        if self.fetching.join_next().await.is_none() {
            pending::<()>().await;
        }
    }

    pub(super) async fn candidates<'a>(
        &mut self,
        assignments: &'a Value,
        jobs: &Jobs,
    ) -> Candidates<'a> {
        self.legacy_guest = false;
        if self.offers.is_empty() {
            return Candidates {
                rows: Cow::Borrowed(assignments),
                tickets: Vec::new(),
            };
        }
        let primary = assignments.get("assignments").unwrap_or(assignments);
        let mut rows: BTreeMap<_, _> = primary
            .as_array()
            .into_iter()
            .flatten()
            .filter(|row| row["state"] != "archived")
            .filter_map(|row| Some((row["bot"].as_str()?, row.clone())))
            .collect();
        let mut guests = Vec::new();
        let mut checkouts = BTreeMap::new();
        for offer in &self.offers {
            let Some(bot) = offer["bot"].as_str() else {
                continue;
            };
            if segment(bot).is_err() || rows.contains_key(bot) {
                continue;
            }
            self.legacy_guest |= offer["computer_logins_v1"] != true;
            if let Some(name) = repository(offer) {
                checkouts.insert(name, None);
            }
            rows.insert(bot, offer.clone());
            guests.push(bot);
        }

        // The supervisor owns one cancellable batch. An overlapping sync keeps
        // the same offers, and a busy checkout cannot assert readiness.
        if self.fetching.is_empty() && !checkouts.is_empty() {
            let names: Vec<_> = checkouts.keys().map(|name| name.to_string()).collect();
            let worker = jobs.clone();
            self.fetching.spawn(async move {
                for name in names {
                    let _ = worker.fetch_burst(&name).await;
                }
            });
            let _ = timeout(Duration::from_secs(20), self.fetching.join_next()).await;
        }
        for (name, state) in &mut checkouts {
            *state = jobs.burst_state(name).await.ok();
        }
        let mut tickets = Vec::new();
        for bot in guests {
            let row = rows.get_mut(bot).unwrap();
            let state = repository(row)
                .and_then(|name| checkouts.get(name))
                .and_then(Option::as_ref);
            row["repository_present"] = json!(state.is_some());
            row["repository_revision"] = json!(state.map(|(head, _)| head));
            if let Some((_, true)) = state
                && let Some(ticket) = row["burst_preparation"].as_str()
            {
                tickets.push((bot.to_owned(), ticket.to_owned()));
            }
        }
        Candidates {
            rows: Cow::Owned(Value::Array(rows.into_values().collect())),
            tickets,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Result;

    #[test]
    fn only_string_tickets_wake_claims() {
        assert!(!wakes_claim(&json!({"ops":{"ready":true}})));
        assert!(!wakes_claim(&json!({"ops":{"burst_preparation":true}})));
        assert!(wakes_claim(&json!({"ops":{"burst_preparation":"offer"}})));
    }

    #[tokio::test(start_paused = true)]
    async fn a_late_fetch_pins_the_offer_until_the_wakeup() -> Result<()> {
        let mut burst = Preparation::default();
        let hub = Hub::new("http://127.0.0.1:12345")?;
        burst.offers.push(json!({"bot":"late"}));
        burst
            .fetching
            .spawn(tokio::time::sleep(Duration::from_secs(21)));
        assert!(
            timeout(Duration::from_secs(20), burst.completed())
                .await
                .is_err()
        );
        burst.refresh(&hub).await;
        assert_eq!(burst.offers[0]["bot"], "late");
        burst.completed().await;
        burst.refresh(&hub).await;
        assert!(burst.offers.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn computer_logins_depend_only_on_distinct_prepared_guests() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let jobs = Jobs::new(dir.path())?;
        let mut burst = Preparation::default();
        assert!(burst.computer_logins());
        let assignments = json!({"assignments":[{"bot":"a"},{"bot":"b","state":"archived"}]});
        burst.offers = vec![
            json!({"bot":"a"}),
            json!({"bot":"b","computer_logins_v1":true}),
            json!({"bot":"b"}),
        ];
        burst.candidates(&assignments, &jobs).await;
        assert!(burst.computer_logins());
        burst.offers.push(json!({"bot":"c"}));
        burst.candidates(&assignments, &jobs).await;
        assert!(!burst.computer_logins());
        Ok(())
    }
}
