//! One owner for claiming, admission and draining. Workers own their leases.
mod heartbeat;
use crate::{
    delivery::notices::{self, Notice, Notices},
    drain::{Clock, Gate, Wake},
    hub::{Claim, Heartbeat, Hub, Listing, Refusal, segment},
    jobs::{Jobs, Probes, SideJobs, assignment_key},
    lifecycle::{Follower, Update},
    services::{self, Services},
    state::Config,
    turn::{Control, Engine},
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};
use tokio::{
    sync::{Notify, mpsc, watch},
    task::JoinSet,
    time::{Instant, sleep, sleep_until},
};
use uuid::Uuid;

async fn listen(hub: Hub, send: mpsc::Sender<Notice>) {
    let mut decoder = Notices::default();
    let mut failures = 0;
    loop {
        let start = Instant::now();
        if let Ok(mut response) = hub.events(decoder.cursor()).await {
            while let Ok(Some(chunk)) = response.chunk().await {
                let Ok(messages) = decoder.feed(&chunk) else {
                    break;
                };
                for m in messages {
                    if send.send(m).await.is_err() {
                        return;
                    }
                }
            }
        }
        decoder.disconnect();
        if start.elapsed() >= Duration::from_secs(30) {
            failures = 0;
        }
        let delay = notices::reconnect(
            failures,
            start.elapsed(),
            None,
            f64::from(Uuid::new_v4().as_bytes()[0]) / 255.,
        );
        failures = failures.saturating_add(1);
        tokio::select! {_=send.closed()=>return,_=sleep(delay)=>()}
    }
}

struct Active {
    gate: Gate,
    bot: String,
    wake: Arc<Notify>,
    control: watch::Sender<Control>,
}
struct Supervisor {
    config: Config,
    engine: Engine,
    jobs: Jobs,
    side: SideJobs,
    services: Services,
    active: BTreeMap<String, Active>,
    turns: JoinSet<(String, Result<()>)>,
    assigned: BTreeSet<String>,
    background: JoinSet<(String, Result<()>)>,
    update: Follower,
    desired: String,
    clock: Clock,
    start: Instant,
    limit: usize,
    places: bool,
    lanes: bool,
    closing: bool,
    report_shutdown: watch::Sender<bool>,
    negotiation: heartbeat::Negotiation,
    send_more: bool,
    assignments: Value,
    pending: Option<(String, Value, Instant)>,
}

fn missing(err: &anyhow::Error) -> bool {
    err.downcast_ref::<Refusal>()
        .is_some_and(|r| r.status == 404)
}

async fn compute(
    jobs: Jobs,
    hub: Hub,
    row: Listing,
    mut closing: watch::Receiver<bool>,
) -> Result<()> {
    let id = segment(&row.id)?;
    let path = format!("runners/compute/{id}");
    let mut input = match hub.get(&path).await {
        Ok(job) => job,
        Err(e) if missing(&e) => {
            return jobs.forget(id, row.assigned_at.as_deref().unwrap_or_default());
        }
        Err(e) => return Err(e),
    };
    ensure!(
        input["id"] == id
            && row
                .assigned_at
                .as_deref()
                .is_none_or(|at| input["assigned_at"] == at),
        "stale assignment"
    );
    if row.stop {
        input["stop"] = json!(true);
    }
    let at = input["assigned_at"].as_str().unwrap_or_default();
    let receipt = jobs
        .run_with_start(&input, || async {
            let mut start = json!({"state":"running","starting":true});
            let key = if at.is_empty() {
                String::new()
            } else {
                start["assigned_at"] = json!(at);
                assignment_key("start", id, at)
            };
            match hub.post(&path, &start, &key).await {
                Ok(reply) => reply["stop"]
                    .as_bool()
                    .context("invalid compute start reply"),
                Err(e) if missing(&e) => Ok(true),
                Err(e) => Err(e),
            }
        })
        .await?;
    let key = if at.is_empty() {
        Uuid::new_v4().to_string()
    } else {
        assignment_key("end", id, at)
    };
    let report = jobs.reporting(id, at)?;
    loop {
        match hub.post(&path, &receipt, &key).await {
            Ok(_) => break,
            Err(e) => {
                let Some(r) = e.downcast_ref::<Refusal>() else {
                    return Err(e);
                };
                if (400..500).contains(&r.status) && !r.retry() && r.fields["retryable"] != true {
                    break;
                }
            }
        }
        // The end is durable. A drain can leave it for the next process.
        tokio::select! {
            _ = closing.wait_for(|closing| *closing) => return Ok(()),
            _ = sleep(Duration::from_secs(60)) => (),
        }
    }
    drop(report);
    jobs.acknowledge(id, at)
}

impl Supervisor {
    async fn maintain(&mut self) -> Result<()> {
        let local = Config::open(&self.config.path)?;
        ensure!(local.url == self.config.url, "hub changed during run");
        if local.profiles != self.config.profiles
            || local.default_profile != self.config.default_profile
            || local.integrations["accounts"] != self.config.integrations["accounts"]
        {
            self.engine.accounts = crate::accounts::Accounts::open(&local)?;
            self.config.profiles.clone_from(&local.profiles);
            self.config
                .default_profile
                .clone_from(&local.default_profile);
            self.config.integrations.clone_from(&local.integrations);
        }
        let hub = &self.engine.hub;
        if let Ok(answer) = hub.get("runners/desired").await {
            let features = &answer["features"];
            crate::state::flight::set_timings(&self.engine.store, features["run_timings"] == true);
            self.engine.snapshot_enabled.store(
                features["load_snapshot"] == true,
                std::sync::atomic::Ordering::Relaxed,
            );
            if let Some(version) = answer["version"]
                .as_str()
                .filter(|v| !v.is_empty() && v.len() <= 128 && *v != self.desired)
            {
                self.desired = version.to_owned();
                let behind = version != "dev" && version != "0.5.4";
                self.update.decide(self.update.observe(), behind);
                if behind {
                    self.clock.update(Instant::now());
                } else {
                    self.clock.cancel_update();
                }
            }
        }
        if let Ok(rows) = hub.get("runners/assignments").await {
            self.assignments = rows;
        }
        let mut readiness = services::readiness(&self.assignments);
        readiness["runtimes"] = self.engine.accounts.readiness();
        let profiles = heartbeat::profiles(
            &mut readiness["runtimes"],
            self.config.profiles.keys().cloned(),
        );
        let work = self.jobs.report();
        readiness["compute"] = work["readiness"]["compute"].clone();
        let updates = self.services.tick(&self.assignments).await?;
        self.engine.integrations.set_screen(local.screen);
        if let Some(screen) = self.engine.integrations.screen_status() {
            readiness["screen"] = screen;
        }
        let mut body = json!({"version":"0.5.4","capacity":self.config.capacity,
            "platform":std::env::consts::OS,"readiness":readiness,
            "agent_instructions":updates["agent_instructions"],"mail_agent_instructions":updates["mail_agent_instructions"],
            "profiles":profiles,"compute_running":work["compute_running"],
            "capabilities":["task_lanes_v2","session_roots_v1","task_goals_v1","capacity_continue_v1",
                "turns_at_once_v1","private_lanes_v1","model_subscriptions_v1","threads_v1","fresh_session_v1","relay_hints_v1"]});
        self.negotiation.prepare(&mut body);
        let offered = body["agent_instructions"]
            .as_object()
            .map_or(0, |m| m.len());
        let started = Instant::now();
        let mut tries = 0;
        let heartbeat: Heartbeat = loop {
            tries += 1;
            match hub.post("runners/heartbeat", &body, "").await {
                Ok(value) => break serde_json::from_value(value)?,
                Err(e) => {
                    let Some(r) = e.downcast_ref::<Refusal>() else {
                        return Err(e);
                    };
                    if tries < 20 && self.negotiation.adapt(&mut body, r) {
                        continue;
                    }
                    self.engine.store.flight("runner.heartbeat",json!({"ok":false,"tries":tries,"ms":started.elapsed().as_millis(),"status":r.status,"code":r.code}))?;
                    return Err(e);
                }
            }
        };
        self.negotiation.accepted(&heartbeat);
        let sent = body["agent_instructions"]
            .as_object()
            .map_or(0, |m| m.len());
        self.send_more = sent > 0 && (sent < offered || updates["more"] == true);
        self.services
            .acknowledge_instructions(&body["agent_instructions"])?;
        self.engine.store.flight(
            "runner.heartbeat",
            json!({"ok":true,"tries":tries,"ms":started.elapsed().as_millis()}),
        )?;
        self.engine
            .diagnostics
            .set_enabled(heartbeat.performance == Some(true));
        self.engine.integrations.heartbeat(&heartbeat);
        self.engine
            .reap(heartbeat.end_kept.as_deref().unwrap_or_default());
        self.limit = heartbeat
            .turns_at_once
            .unwrap_or(self.config.capacity)
            .min(256);
        self.engine.slots.set(self.limit);
        self.places = heartbeat.start_places == Some(true);
        if heartbeat.restart == Some(true) {
            self.clock.update(Instant::now());
            self.closing = true;
        }
        if let Some(grant) = heartbeat.burst_lease {
            self.clock.confirm(started, grant);
            self.closing |= self.clock.burst_closed(Instant::now());
        }
        if let Some(list) = heartbeat.compute_jobs {
            self.jobs.reconcile(&json!(list))?;
            for row in list {
                if self.closing || !self.assigned.insert(row.id.clone()) {
                    continue;
                }
                let jobs = self.jobs.clone();
                let client = hub.clone();
                let shutdown = self.report_shutdown.subscribe();
                self.background.spawn(async move {
                    (row.id.clone(), compute(jobs, client, row, shutdown).await)
                });
            }
        }
        for mut progress in self.jobs.progress() {
            let raw = progress
                .as_object_mut()
                .unwrap()
                .remove("id")
                .context("missing job id")?;
            let id = segment(raw.as_str().context("missing job id")?)?;
            let at = progress["assigned_at"].as_str().unwrap_or_default();
            match hub
                .post(&format!("runners/compute/{id}"), &progress, "")
                .await
            {
                Ok(reply) if reply["stop"] == false => {
                    self.jobs.renew(id, at);
                }
                Ok(reply) if reply["stop"] == true => {
                    self.jobs.stop_assignment(id, at);
                }
                Err(e) if missing(&e) => {
                    self.jobs.stop_assignment(id, at);
                }
                _ => (),
            }
        }
        for row in heartbeat.worktree_actions.unwrap_or_default() {
            let op = row["operation"]
                .as_str()
                .or_else(|| row["action"].as_str())
                .context("missing action")?;
            let result = self.jobs.worktree(op, &row).await;
            if let Some(id) = row["id"].as_str() {
                let id = segment(id)?;
                let answer = result.unwrap_or_else(|_| json!({"state":"failed"}));
                hub.post(
                    &format!("runners/worktrees/{id}"),
                    &answer,
                    &format!("worktree:{id}"),
                )
                .await?;
            }
        }
        let events = self
            .side
            .tick_hub(self.start.elapsed().as_secs(), &local.integrations, hub)
            .await?;
        for row in events["reports"].as_array().into_iter().flatten() {
            let _ = hub.post(
                row["path"].as_str().context("invalid service report")?,
                &row["body"],
                "",
            )
            .await;
        }
        Ok(())
    }

    async fn claim(&mut self) -> Result<bool> {
        let mut body = json!({"next_run":true,"busy_bots":[]});
        if self.lanes {
            body["busy_lanes"] = json!(self.active.keys().collect::<Vec<_>>());
        } else {
            body["busy_bots"] = json!(
                self.active
                    .values()
                    .map(|v| &v.bot)
                    .collect::<BTreeSet<_>>()
            );
        }
        if self.places {
            body["start_places"] = json!(true);
        }
        let replay = self
            .pending
            .take()
            .filter(|(_, _, t)| t.elapsed() < Duration::from_secs(60));
        let repeated = replay.is_some();
        if !repeated && (self.closing || self.clock.closed(Instant::now())) {
            return Ok(false);
        }
        let (key, body, at) =
            replay.unwrap_or_else(|| (Uuid::new_v4().to_string(), body, Instant::now()));
        let sent = Instant::now();
        let answer: Claim = match self.engine.hub.post("jobs/claim", &body, &key).await {
            Ok(v) => serde_json::from_value(v)?,
            Err(e) => {
                if let Some(r) = e.downcast_ref::<Refusal>() {
                    if r.retry() {
                        self.pending = Some((key, body, at));
                        return Ok(false);
                    }
                    if r.status == 422 && (self.places || self.lanes) {
                        if self.places && (r.detail.contains("start_places") || !self.lanes) {
                            self.places = false;
                        } else {
                            self.lanes = false;
                        }
                        return Ok(true);
                    }
                }
                return Err(e);
            }
        };
        if let Some(burst) = answer.burst_lease {
            self.clock.confirm(sent, burst);
            self.closing |= self.clock.burst_closed(Instant::now());
        }
        let Some(map) = answer.attempt else {
            return Ok(false);
        };
        let mut attempt = Value::Object(map);
        if repeated {
            attempt["start_reserved"] = json!(false);
        }
        let bot = segment(attempt["bot"].as_str().context("missing bot")?)?.to_owned();
        let id = segment(attempt["id"].as_str().context("missing attempt")?)?;
        if crate::shared::finished(&self.engine.store, id)?
            || self.engine.store.pending(id)?.try_exists()?
        {
            return Ok(false);
        }
        crate::shared::claim(&self.engine.store, id, &attempt)?;
        let lane = format!("{}|{}", bot, attempt["lane"].as_str().unwrap_or("main"));
        if self.closing || self.clock.closed(Instant::now()) || self.active.contains_key(&lane) {
            self.engine.hand_back(id).await?;
            return Ok(false);
        }
        let gate = Gate::default();
        let (control, _) = watch::channel(Control::Run);
        let wake = Arc::new(Notify::new());
        self.active.insert(
            lane.clone(),
            Active {
                gate: gate.clone(),
                bot,
                control: control.clone(),
                wake: wake.clone(),
            },
        );
        let engine = self.engine.clone();
        let places = self.places;
        self.turns.spawn(async move {
            (
                lane,
                engine.managed(attempt, control, wake, places, gate).await,
            )
        });
        Ok(true)
    }

    async fn drive(&mut self, once: bool, shutdown: impl Future<Output = ()>) -> Result<()> {
        self.engine.recover().await?;
        let (tx, mut hints) = mpsc::channel(128);
        let mut listeners = JoinSet::new();
        listeners.spawn(listen(self.engine.hub.clone(), tx));
        listeners.spawn(
            self.engine
                .diagnostics
                .clone()
                .run(self.engine.hub.clone(), self.report_shutdown.subscribe()),
        );
        tokio::pin!(shutdown);
        let mut heartbeat = Instant::now();
        let mut next = heartbeat;
        let mut backoff = Duration::from_millis(250);
        let mut idle = false;
        let mut failure = None;
        loop {
            let now = Instant::now();
            self.engine.diagnostics.set_active(self.active.len());
            self.closing |= self.clock.burst_closed(now);
            let mut deadline: Option<Instant> = None;
            for active in self.active.values() {
                match active.gate.poll(&self.clock, now) {
                    Wake::Idle => (),
                    Wake::At(at) => deadline = Some(deadline.map_or(at, |t| t.min(at))),
                    Wake::Return { safe } => {
                        active.control.send_if_modified(|v| {
                            if *v != Control::Run {
                                return false;
                            }
                            *v = Control::Drain { safe };
                            true
                        });
                    }
                }
            }
            if self.closing && !*self.report_shutdown.borrow() {
                self.report_shutdown.send_replace(true);
                self.services.cancel_watchers();
                self.jobs.close(true);
            }
            let busy = !self.active.is_empty()
                || !self.assigned.is_empty()
                || self.services.watchers_busy();
            if self.closing && !busy && self.pending.is_none() {
                break;
            }
            if once && !self.send_more && (idle || self.limit == 0) && !busy && self.pending.is_none() {
                break;
            }
            let allow = !self.closing && self.update.allow_claim(busy || self.pending.is_some());
            if self.update.state == Update::Updating {
                let result = self
                    .engine
                    .hub
                    .post("synthetic/update", &json!({"release":self.desired}), "")
                    .await;
                let accepted = result.is_ok_and(|v| v["accepted"] == true);
                self.update.finished(accepted);
                self.clock.cancel_update();
                if accepted {
                    self.closing = true;
                    continue;
                }
            }
            let capacity = self.active.len() < self.limit * if self.places { 2 } else { 1 };
            let ask = (allow && capacity && !idle) || self.pending.is_some();
            tokio::select! {
                biased;
                _=async{if let Some(at)=deadline {sleep_until(at).await}},if deadline.is_some()=>(),
                _=&mut shutdown,if !self.closing=>{
                    self.closing=true;
                    self.jobs.close(true);
                    self.clock.stop(Instant::now());
                    for id in &self.assigned{self.jobs.stop(id);}
                },
                Some(done)=self.turns.join_next()=>{
                    let (lane,result)=done?;
                    self.active.remove(&lane);
                    if let Err(error) = result {
                        failure.get_or_insert(error);
                        self.closing = true;
                    }
                    next=Instant::now();
                    idle=false;
                },
                _=self.services.watcher_finished(),if self.services.watchers_busy()=>(),
                Some(done)=self.background.join_next()=>{
                    let (id,result)=done?;
                    self.assigned.remove(&id);
                    if let Err(error) = result {
                        // Re-evaluate only on an authoritative listing. Never log job contents.
                        let status = error.downcast_ref::<Refusal>().map(|r| r.status);
                        self.engine.store.flight("compute.deferred", json!({"status":status}))?;
                        if once { failure.get_or_insert(error); }
                    }
                },
                _=async {if heartbeat > now {sleep_until(heartbeat).await}},if !self.closing=>{
                    let result=self.maintain().await;
                    if let Err(e)=result {
                        if once || !e.downcast_ref::<Refusal>().is_some_and(Refusal::retry){return Err(e)}
                        heartbeat=Instant::now()+Duration::from_secs(2);
                        next=heartbeat;
                    }else if self.send_more {heartbeat=Instant::now();}
                    else{heartbeat=Instant::now()+Duration::from_secs(15);}
                },
                _=sleep_until(next),if ask=>{
                    if self.claim().await?{
                        backoff=Duration::from_millis(250);
                        next=Instant::now();
                    }else{
                        idle=once && self.pending.is_none();
                        next=Instant::now()+backoff;
                        backoff=(backoff*2).min(Duration::from_secs(2));
                    }
                },
                Some(hint)=hints.recv()=>{
                    self.engine.integrations.notice(&hint).await?;
                    if hint.channels.contains(&"importers") {self.side.hint();}
                    if hint.channels.contains(&"claim"){
                        crate::state::flight::mark(&self.engine.store, "-", "heard");
                        next=Instant::now();idle=false;
                    }
                    if hint.channels.iter().any(|c|*c!="claim"){heartbeat=Instant::now();}
                    if let Some(release)=hint.data["release"].as_str().filter(|s|!s.is_empty() && *s!="dev" && *s!=self.desired){
                        self.desired=release.into();
                        self.update.decide(self.update.observe(),true);
                        self.clock.update(Instant::now());
                    }
                    for active in self.active.values(){if hint.wakes_turn(&active.bot){active.wake.notify_one();}}
                },
            }
        }
        failure.map_or(Ok(()), Err)
    }
}

pub async fn run(config: Config, once: bool, shutdown: impl Future<Output = ()>) -> Result<()> {
    let engine = Engine::new(&config)?;
    let _lock = engine.store.acquire()?;
    let _flight = crate::state::flight::start(&engine.store);
    // Keep WAL sidecars open for the supervisor lifetime. Short-lived
    // per-turn connections can otherwise race with the last close.
    let _database = crate::shared::open(&engine.store.0)?;
    let jobs = Jobs::new(&engine.store.0)?;
    jobs.probes(Probes {
        work_bytes: Some(32 << 30),
        docker_bytes: None,
        residue: 0,
    });
    let services = Services::new(&engine.store.0, engine.hub.clone())?.background_watchers();
    let side = SideJobs::new(&engine.store.0)?;
    let mut runner = Supervisor {
        limit: config.capacity,
        config,
        engine,
        jobs,
        services,
        side,
        active: BTreeMap::new(),
        assigned: BTreeSet::new(),
        turns: JoinSet::new(),
        background: JoinSet::new(),
        update: Follower::default(),
        desired: String::new(),
        clock: Clock::default(),
        start: Instant::now(),
        places: false,
        lanes: true,
        closing: false,
        report_shutdown: watch::Sender::new(false),
        negotiation: heartbeat::Negotiation::default(),
        send_more: false,
        assignments: json!([]),
        pending: None,
    };
    let result = runner.drive(once, shutdown).await;
    runner.side.shutdown().await;
    result
}
