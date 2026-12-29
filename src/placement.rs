//! A live lane lasts until its worker exits. A lease lasts until the hub's
//! deadline. A local permit and a short start grant may come and go while
//! both the lane and lease are still owned.
use crate::{
    admission::Permit,
    hub::{Claim, Hub, Place, Refusal, Renewal, segment},
    perf::MemoryReading,
    state::flight,
    turn::{Control, Engine},
};
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::{collections::BTreeSet, sync::Mutex, time::Duration};
use tokio::{
    sync::{Notify, watch},
    time::{Instant, sleep, timeout_at},
};
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lane {
    pub bot: String,
    pub name: String,
    child: Option<String>,
}

fn nonempty(v: &Value) -> Option<&str> {
    v.as_str().filter(|s| !s.is_empty())
}

fn inferred_lane(attempt: &Value) -> String {
    let config = &attempt["config"];
    let room = &attempt["conversation"];
    let task = &attempt["task"];
    let private = task["private"] == true
        || task["private"].as_i64().is_some_and(|p| p != 0)
        || (nonempty(&room["root_id"]).is_some() && room["audience_class"] == "private");
    let shared = config["session"] == "bot" && config["stateless"] != true;
    if !attempt["make_page"]["task"].is_object()
        && (!shared || private)
        && let Some(id) = nonempty(&task["session_task_id"]).or_else(|| nonempty(&task["id"]))
    {
        return format!("task:{id}");
    }
    "main".into()
}

impl Lane {
    pub fn of(attempt: &Value) -> Result<Self> {
        let bot = nonempty(&attempt["bot"]).context("missing bot")?;
        Ok(Self {
            bot: segment(bot.trim_start_matches("bot:"))?.into(),
            name: nonempty(&attempt["lane"])
                .map(str::to_owned)
                .unwrap_or_else(|| inferred_lane(attempt)),
            child: nonempty(&attempt["task"]["id"]).map(str::to_owned),
        })
    }

    pub fn key(&self) -> String {
        format!("{}|{}", self.bot, self.name)
    }

    pub(crate) fn on_task(&self, task: &str) -> bool {
        self.child.as_deref() == Some(task) || self.name.strip_prefix("task:") == Some(task)
    }

    pub fn blocks(&self, bot: &str, task: &str) -> bool {
        bot.trim_start_matches("bot:") == self.bot
            && (task.is_empty() || self.name == "main" || self.on_task(task))
    }
}

pub fn managed(attempt: &Value) -> bool {
    attempt.get("start_reservation_seconds").is_some()
}

pub fn routine(attempt: &Value) -> bool {
    let message = &attempt["message"];
    let human = |v: &Value| v.as_str().is_some_and(|s| s.starts_with("human:"));
    let carried = message["sender_id"] == "keeper"
        && !message["refs"]["carries"].is_null()
        && human(&message["refs"]["from"]);
    !human(&message["from_actor"]) && !carried
}

struct Poll {
    key: String,
    body: Value,
    began: Instant,
}

impl Poll {
    fn new(body: Value) -> Self {
        Self {
            key: Uuid::new_v4().to_string(),
            body,
            began: Instant::now(),
        }
    }
}

#[derive(Default)]
pub struct Claims {
    offers_places: bool,
    retry_lanes: Option<Instant>,
    unresolved: Option<Poll>,
}

impl Claims {
    pub fn advertise(&mut self, places: Option<bool>) {
        self.offers_places = places == Some(true);
    }

    pub fn pending(&self) -> bool {
        self.unresolved
            .as_ref()
            .is_some_and(|p| p.began.elapsed() < Duration::from_secs(60))
    }

    fn lanes_enabled(&self) -> bool {
        self.retry_lanes.is_none_or(|at| at <= Instant::now())
    }

    pub fn available(&self, active: usize, limit: usize) -> bool {
        let overbook = self.offers_places && self.lanes_enabled();
        active < limit.saturating_mul(if overbook { 2 } else { 1 })
    }

    /// A retry can resolve an outstanding grant even during a drain. Only a
    /// new claim may use a fresh snapshot of local ownership.
    pub async fn next<'a>(
        &mut self,
        hub: &Hub,
        active: impl IntoIterator<Item = &'a Lane>,
        maintenance: impl IntoIterator<Item = &'a str>,
        open: bool,
    ) -> Result<Option<(Claim, Instant)>> {
        let mut bots = maintenance.into_iter().collect::<BTreeSet<_>>();
        let mut lanes = BTreeSet::new();
        let mut body = json!({"next_run":true, "busy_bots":bots});
        for lane in active {
            bots.insert(&lane.bot);
            lanes.insert(lane.key());
        }
        // Do not truncate a set of exclusions and risk a conflicting claim.
        // A prior unanswered claim still has to be resolved verbatim.
        let open = open && bots.len() <= 32 && lanes.len() <= 256;
        let legacy = json!({"next_run":true, "busy_bots":bots});
        if self.lanes_enabled() {
            body["busy_lanes"] = json!(lanes);
            if self.offers_places {
                body["start_places"] = json!(true);
            }
        } else {
            body = legacy.clone();
        }
        let mut replay = self.pending();
        let mut poll = match self.unresolved.take() {
            Some(old) if replay => old,
            _ if open => Poll::new(body),
            _ => return Ok(None),
        };
        loop {
            let sent = Instant::now();
            match hub.post("jobs/claim", &poll.body, &poll.key).await {
                Ok(value) => {
                    let mut claim: Claim = serde_json::from_value(value)?;
                    if replay && let Some(attempt) = &mut claim.attempt {
                        attempt.remove("start_reserved");
                    }
                    return Ok(Some((claim, sent)));
                }
                Err(error) => {
                    let Some(refusal) = error.downcast_ref::<Refusal>() else {
                        return Err(error);
                    };
                    if refusal.retry() {
                        self.unresolved = Some(poll);
                        return Ok(None);
                    }
                    if refusal.status != 422 || poll.body.get("busy_lanes").is_none() {
                        return Err(error);
                    }
                    if refusal.detail.contains("start_places") && poll.body["start_places"] == true
                    {
                        self.offers_places = false;
                    } else {
                        self.retry_lanes = Some(Instant::now() + Duration::from_secs(600));
                    }
                    if !open {
                        return Ok(None);
                    }
                    replay = false;
                    poll = Poll::new(legacy.clone());
                }
            }
        }
    }
}

/// A synthetic Linux reading shared by all the engine's workers. Missing
/// readings fail open without resetting hysteresis. Never sample the host.
#[derive(Default)]
pub struct Pressure {
    reading: Mutex<Reading>,
    recovered: Notify,
}

#[derive(Default)]
struct Reading {
    memory: bool,
    psi: bool,
    waiting: Option<u8>,
}

impl Pressure {
    pub fn sample(&self, reading: MemoryReading) {
        let mut state = self.reading.lock().unwrap();
        let held = state.waiting.is_some();
        let memory = reading.mem_pct.filter(|v| v.is_finite());
        let psi = reading.psi_some10.filter(|v| v.is_finite());
        if let Some(value) = memory {
            state.memory = value >= if state.memory { 80. } else { 85. };
        }
        if let Some(value) = psi {
            state.psi = value >= if state.psi { 5. } else { 10. };
        }
        state.waiting = if (memory.is_some() && state.memory) || (psi.is_some() && state.psi) {
            memory.or(psi).map(|v| v.clamp(0., 100.).round() as u8)
        } else {
            None
        };
        if held && state.waiting.is_none() {
            self.recovered.notify_waiters();
        }
    }

    pub fn waiting(&self) -> Option<u8> {
        self.reading.lock().unwrap().waiting
    }
}

pub struct Start {
    managed: bool,
    routine: bool,
    allocated: bool,
    slot: Option<Permit>,
    grant: Option<Instant>,
    validity: Duration,
}

fn stop(signal: &watch::Sender<Control>, reason: Option<String>) {
    signal.send_if_modified(|v| {
        if *v != Control::Run {
            return false;
        }
        *v = reason
            .filter(|s| !s.is_empty())
            .map_or(Control::Interrupt, Control::Stop);
        true
    });
}

impl Start {
    pub fn new(attempt: &Value, managed: bool) -> Self {
        let seconds = attempt["start_reservation_seconds"].as_f64().unwrap_or(30.);
        Self {
            managed,
            routine: routine(attempt),
            allocated: false,
            slot: None,
            grant: (managed && attempt["start_reserved"] == true).then(Instant::now),
            validity: Duration::from_secs_f64(seconds.clamp(0., 30.)),
        }
    }

    pub fn allocated(&mut self) {
        self.allocated = true;
    }

    pub fn decorate(&self, body: &mut Value) {
        if self.allocated {
            body["harness_allocated"] = json!(true);
        }
    }

    pub fn release(&mut self) {
        self.slot = None;
        self.grant = None;
    }

    pub(crate) async fn defer_preparation(
        &mut self,
        hub: &Hub,
        id: &str,
        signal: &watch::Sender<Control>,
    ) -> Result<()> {
        self.release();
        if self.managed {
            let path = format!("attempts/{}/start-place", segment(id)?);
            let waiting = json!({"waiting":"pre-start requirements"});
            let mut control = signal.subscribe();
            // This request can only relinquish a reservation. A pending
            // response must never delay a stop or a planned handback.
            let reply = tokio::select! {
                biased;
                _ = control.wait_for(|v| *v != Control::Run) => return Ok(()),
                reply = hub.post(&path, &waiting, "") => reply?,
            };
            if reply["stop"] == true {
                stop(signal, reply["stop_reason"].as_str().map(str::to_owned));
            }
        }
        Ok(())
    }

    /// Acknowledgement already consumed the grant. A delayed first spawn
    /// (including a replacement for a failed spawn) retains its running slot.
    pub(crate) async fn ready_after_ack(
        &self,
        pressure: &Pressure,
        control: &mut watch::Receiver<Control>,
    ) -> bool {
        loop {
            let recovered = pressure.recovered.notified();
            if *control.borrow() != Control::Run {
                return false;
            }
            if self.allocated || pressure.waiting().is_none() {
                return true;
            }
            tokio::select! {
                _ = control.wait_for(|v| *v != Control::Run) => return false,
                _ = recovered => (),
            }
        }
    }

    async fn report_wait(&self, hub: &Hub, path: &str, percent: u8) -> Result<bool> {
        if !self.managed {
            return Ok(true);
        }
        let waiting = json!({"waiting":format!("computer busy: memory {percent}%")});
        let reply = match hub.post(path, &waiting, "").await {
            Err(e) if e.downcast_ref::<Refusal>().is_some_and(|r| r.status == 422) => {
                hub.post(path, &json!({"waiting":"pre-start requirements"}), "")
                    .await?
            }
            other => other?,
        };
        Ok(reply["stop"] != true)
    }

    pub async fn acquire(
        &mut self,
        engine: &Engine,
        id: &str,
        control: &mut watch::Receiver<Control>,
    ) -> Result<bool> {
        let path = format!("attempts/{}/start-place", segment(id)?);
        loop {
            if *control.borrow() != Control::Run {
                return Ok(false);
            }
            if let Some(pct) = engine.pressure.waiting().filter(|_| !self.allocated) {
                self.release();
                let proceed = tokio::select! {
                    biased;
                    _ = control.wait_for(|v| *v != Control::Run) => return Ok(false),
                    reply = self.report_wait(&engine.hub,&path,pct)=>reply?,
                };
                if !proceed {
                    return Ok(false);
                }
            } else {
                if self.slot.is_none() {
                    self.slot = Some(tokio::select! {
                        biased;
                        _ = control.wait_for(|v| *v != Control::Run) => return Ok(false),
                        permit = engine.slots.acquire(self.routine) => permit,
                    });
                    // Recheck pressure and the grant after a queued wait.
                    continue;
                }
                if !self.managed || self.grant.is_some_and(|t| t.elapsed() < self.validity) {
                    return Ok(true);
                }
                let mut body = json!({});
                self.decorate(&mut body);
                flight::mark(&engine.store, id, "start_asked");
                let sent = Instant::now();
                // A reservation never authorizes execution by itself. We can
                // abandon its read on drain. The /started decision is distinct.
                let place: Place = tokio::select! {
                    biased;
                    _ = control.wait_for(|v| *v != Control::Run) => {
                        self.release();
                        return Ok(false);
                    }
                    reply = engine.hub.post(&path,&body,"") => serde_json::from_value(reply?)?,
                };
                if place.stop == Some(true) || *control.borrow() != Control::Run {
                    self.release();
                    return Ok(false);
                }
                if place.reserved {
                    self.grant = Some(sent);
                    // Pressure can change while the hub is deciding. Give
                    // the place back before permitting a first allocation.
                    if !self.allocated && engine.pressure.waiting().is_some() {
                        continue;
                    }
                    return Ok(true);
                }
                self.release();
            }
            tokio::select! {
                _ = control.wait_for(|v| *v != Control::Run) => return Ok(false),
                _ = sleep(Duration::from_secs(1)) => (),
            }
        }
    }
}

/// Bound both sleep and HTTP time by the current lease. Synthetic short leases
/// scale the safety margin down so fixtures can exercise renewal in milliseconds.
fn lifetime(seconds: f64, margin: f64) -> Duration {
    let seconds = seconds.clamp(0., 86400.);
    Duration::from_secs_f64(seconds - margin.min(seconds / 4.))
}

pub async fn renew(hub: Hub, id: String, control: watch::Sender<Control>, lease: f64) {
    let path = format!("attempts/{id}/renew");
    let mut deadline = Instant::now() + lifetime(lease, 15.);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left < Duration::from_millis(1) {
            break;
        }
        sleep((left / 2).min(Duration::from_secs(10))).await;
        if *control.borrow() == Control::Lost {
            return;
        }
        let sent = Instant::now();
        if sent >= deadline {
            break;
        }
        let body = json!({});
        let reply = timeout_at(deadline, hub.post(&path, &body, "")).await;
        match reply {
            Ok(Ok(value)) if Instant::now() < deadline => {
                let Ok(answer) = serde_json::from_value::<Renewal>(value) else {
                    break;
                };
                deadline = sent + lifetime(answer.lease_seconds.unwrap_or(60.), 10.);
                if answer.stop == Some(true) {
                    stop(&control, answer.stop_reason);
                }
            }
            Ok(Err(e)) if e.downcast_ref::<Refusal>().is_some_and(Refusal::retry) => (),
            _ => break,
        }
    }
    control.send_replace(Control::Lost);
}
