//! One owner for claiming, admission and draining. Workers own their leases.
mod burst;
mod checkouts;
mod heartbeat;
mod idle;
mod offers;
mod polling;
mod side;
use crate::{
    delivery::notices::{self, Notice, Notices},
    drain::{Clock, Gate, Wake},
    follow::Policy,
    hub::{Heartbeat, Hub, Listing, Refusal, segment},
    jobs::{Jobs, SideJobs, assignment_key},
    placement::{self, Lane},
    services::{self, Services},
    state::Config,
    turn::{Control, Engine, PendingCompletion, SavedResult},
};
use anyhow::{Context, Result, ensure};
use futures_util::{Stream, StreamExt};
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

enum Signal {
    Frame(Notice),
    Dropped,
    Failed(anyhow::Error),
}

fn jitter() -> f64 {
    f64::from(Uuid::new_v4().as_bytes()[0]) / 255.
}

async fn listen(
    hub: Hub,
    integrations: crate::integrations::Integrations,
    send: mpsc::Sender<Signal>,
) {
    let mut decoder = Notices::default();
    let mut failures = 0;
    let mut dropped = None;
    loop {
        let start = Instant::now();
        let mut rollover = false;
        let mut unreachable = false;
        match hub.events(decoder.cursor()).await {
            Ok(mut response) => 'stream: loop {
                let chunk = match response.chunk().await {
                    Ok(Some(chunk)) => chunk,
                    Ok(None) => {
                        rollover = decoder.live() && start.elapsed() >= Duration::from_secs(240);
                        break;
                    }
                    Err(_) => break,
                };
                let Ok(messages) = decoder.feed(&chunk) else {
                    break;
                };
                if decoder.take_keepalive() && messages.is_empty() {
                    integrations.heard();
                }
                for m in messages {
                    if m.kind == "expired" {
                        break 'stream;
                    }
                    // Voice deadlines must follow the stream even during a slow heartbeat.
                    if m.kind == "ready" {
                        integrations.stream_ready(&m.data["release"]);
                    } else {
                        integrations.heard();
                    }
                    if let Err(error) = integrations.notice(&m).await {
                        let _ = send.send(Signal::Failed(error)).await;
                        return;
                    }
                    if send.send(Signal::Frame(m)).await.is_err() {
                        return;
                    }
                }
            },
            Err(error) => {
                unreachable = error.downcast_ref::<reqwest::Error>().is_some_and(|e| {
                    e.status()
                        .is_none_or(|code| matches!(code.as_u16(), 502..=504))
                });
            }
        }
        if rollover {
            decoder.disconnect();
            failures = 0;
            dropped = None;
            continue;
        }
        if decoder.live() {
            dropped = Some(Instant::now());
        }
        integrations.disconnected();
        if send.send(Signal::Dropped).await.is_err() {
            return;
        }
        decoder.disconnect();
        let lived = start.elapsed().min(Duration::from_secs(239));
        if lived >= Duration::from_secs(30) {
            failures = 0;
        }
        let outage = dropped.filter(|_| unreachable).map(|at| at.elapsed());
        let delay = notices::reconnect(failures, lived, outage, jitter());
        failures = failures.saturating_add(1);
        tokio::select! {_=send.closed()=>return,_=sleep(delay)=>()}
    }
}

struct Active {
    burst: bool,
    gate: Gate,
    lane: Lane,
    id: String,
    wake: Arc<Notify>,
    control: watch::Sender<Control>,
}
struct Supervisor {
    faults: crate::faults::Faults,
    config: Config,
    engine: Engine,
    jobs: Jobs,
    side: side::Imports,
    services: Services,
    active: BTreeMap<String, Active>,
    turns: JoinSet<(String, Result<()>)>,
    assigned: BTreeSet<String>,
    background: JoinSet<(String, Result<()>)>,
    update: Policy,
    host: crate::host_readiness::HostReadiness,
    publications: JoinSet<Result<()>>,
    backlog_pending: bool,
    logins: crate::profiles::Logins,
    plans: Option<crate::accounts::claude::Logins>,
    next_plan_poll: Instant,
    computer: offers::ComputerLogin,
    model_fields: crate::providers::claude_models::Accepts,
    inbox: Option<services::inbox::Inbox>,
    burst: burst::Preparation,
    report_compute: bool,
    disk: Option<crate::disk_cleanup::DiskCleanup>,
    disk_details: bool,
    departed: crate::jobs::SessionSweep,
    clock: Clock,
    start: Instant,
    limit: usize,
    claims: placement::Claims,
    closing: bool,
    report_shutdown: watch::Sender<bool>,
    negotiation: heartbeat::Negotiation,
    restart: heartbeat::Restart,
    cleanup_retries: checkouts::CleanupRetries,
    send_more: bool,
    refreshes: JoinSet<Result<()>>,
    refresh_due: bool,
    assignments: Value,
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
    async fn maintain(
        &mut self,
        polls: &mut polling::Polling,
        full: bool,
        forced: bool,
    ) -> Result<()> {
        let hub = &self.engine.hub;
        let mut full = full;
        self.faults.report(hub).await;
        let desired = self.update.poll(hub).await?;
        let features = desired
            .as_ref()
            .map_or(&Value::Null, |answer| &answer["features"]);
        let paused = self.update.draining() || self.restart.pending();
        if desired.is_some() {
            self.restart.configure(features);
            if self.burst.configure(features) {
                full = true;
                polls.hinted(Instant::now());
            }
            self.engine.thread_features(features);
            *self.engine.usage_features.lock().unwrap() = crate::meter::Features {
                usage_requests: features["usage_requests"] == true,
                usage_request_main: features["usage_request_main"] == true,
                usage_cache_writes: features["usage_cache_writes"] == true,
                usage_cache_write_1h: features["usage_cache_write_1h"] == true,
            };
            self.report_compute = features["readiness_compute_jobs"] == true;
            self.disk_details = features["readiness_disk_cleanup_details"] == true;
            crate::state::flight::set_timings(&self.engine.store, features["run_timings"] == true);
            self.engine.notes_enabled.store(
                features["run_notes"] == true,
                std::sync::atomic::Ordering::Relaxed,
            );
            self.engine.session_enabled.store(
                features["run_session"] == true,
                std::sync::atomic::Ordering::Relaxed,
            );
            self.engine.snapshot_enabled.store(
                features["load_snapshot"] == true,
                std::sync::atomic::Ordering::Relaxed,
            );
        }
        let mut loaded = crate::profiles::reload(&self.config);
        if loaded.fresh
            && loaded.config.integrations["profile_logins"] == true
            && !paused
            && self.logins.poll(&loaded.config, hub).await?
        {
            loaded = crate::profiles::reload(&loaded.config);
        }
        let local = loaded.config;
        let logins_enabled = loaded.fresh && local.integrations["profile_logins"] == true;
        let antigravity = crate::accounts::antigravity::enabled(&local);
        if antigravity != crate::accounts::antigravity::enabled(&self.config)
            || local.profiles != self.config.profiles
            || local.default_profile != self.config.default_profile
            || local.integrations["accounts"] != self.config.integrations["accounts"]
        {
            self.engine.accounts = crate::accounts::Accounts::open(&local)?;
            self.plans = None;
            self.config.profiles.clone_from(&local.profiles);
            self.config
                .default_profile
                .clone_from(&local.default_profile);
        }
        self.config.integrations.clone_from(&local.integrations);
        self.config.screen = local.screen;
        self.engine
            .pressure
            .sample(crate::perf::MemoryReading::for_admission(
                &local.integrations["memory"],
            ));
        self.departed.observe();
        let refreshed = if full && let Ok(rows) = hub.get("runners/assignments").await {
            self.departed.answer(&rows);
            polls.synced(Instant::now());
            self.assignments = offers::candidates(rows);
            self.burst.refresh(hub).await;
            true
        } else {
            false
        };
        let retry_files = self.publications.is_empty();
        if refreshed && !paused {
            self.engine.catalog.bootstrap(&mut self.assignments).await;
            if self.backlog_pending {
                self.backlog_pending = false;
                let jobs = self.jobs.clone();
                let rows = self.assignments.clone();
                let stop = self.report_shutdown.subscribe();
                let store = self.engine.store.clone();
                self.publications.spawn(async move {
                    let published = jobs.publish_backlog(&rows, &stop).await;
                    if !published.is_empty() {
                        store.flight("backlog.published", json!({"count":published.len()}))?;
                    }
                    Ok(())
                });
            }
        }
        let candidates = self.burst.candidates(&self.assignments, &self.jobs).await;
        let computer = self
            .computer
            .allowed(
                hub,
                &self.assignments,
                self.engine.integrations.relay_pushed(),
            )
            .await
            && self.burst.computer_logins();
        let mut readiness = self.engine.accounts.assignment_readiness_at(
            &candidates.rows,
            computer,
            chrono::Utc::now().timestamp(),
        )?;
        candidates.add_tickets(&mut readiness);
        if computer {
            readiness["computer_profile"] =
                json!(local.default_profile.as_deref().unwrap_or_default());
        }
        self.engine.catalog.readiness(&mut readiness);
        if let Some(bots) = readiness["bots"].as_object_mut() {
            let assignments = self
                .assignments
                .get("assignments")
                .unwrap_or(&self.assignments);
            let repos: BTreeMap<_, _> = assignments
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|a| Some((a["bot"].as_str()?, a["config"]["repo"].as_str()?)))
                .collect();
            for (bot, row) in bots {
                let repo = repos.get(bot.as_str()).copied().unwrap_or_default();
                services::add_skill_commands(&self.engine.store.0, bot, repo, row);
                if let Some(warning) = self.engine.checkout_warning(bot)
                    && let Some(warnings) = row["warnings"].as_array_mut()
                {
                    warnings.push(json!(warning));
                }
            }
        }
        let profiles = heartbeat::profiles(
            &mut readiness["runtimes"],
            self.config.profiles.keys().cloned(),
        );
        self.model_fields
            .update(desired.as_ref().map(|answer| &answer["features"]));
        self.model_fields.filter(&mut readiness["runtimes"]);
        self.engine.codex_exclusions = Value::Null;
        if let Some(mut manager) = crate::harnesses::Harnesses::open(&local)? {
            self.engine.codex_exclusions = manager.codex_exclusions();
            let mut busy = std::collections::HashSet::new();
            if self.engine.has_kept() || !self.active.is_empty() {
                busy.insert("*".to_owned());
            }
            if refreshed {
                manager.assignments(&self.assignments);
            }
            let now = chrono::Utc::now().timestamp().max(0) as u64;
            manager.tick(hub, &busy, now).await?;
            readiness["harnesses"] = manager.report(&readiness["runtimes"], now);
        }
        if let Some(fixture) = local.integrations.get("disk").filter(|v| v.is_object()) {
            let mut reading = crate::disk_cleanup::Snapshot::from_fixture(fixture)?;
            reading.protect_lanes(self.active.values().map(|active| &active.lane));
            if local.integrations["departed_sessions"] == true
                && self.active.is_empty()
                && !self.engine.has_kept()
                && !paused
                && !self.jobs.busy()
                && reading.mounts.is_empty()
                && reading.locked.is_empty()
                && reading.keep.is_empty()
                && reading.busy_tasks.is_empty()
                && reading.busy_bots.is_empty()
            {
                self.departed.schedule(
                    &self.jobs,
                    reading.held.clone(),
                    reading.free_bytes < crate::disk_cleanup::low_mark(reading.total_bytes),
                );
            } else {
                self.departed.protect();
            }
            let owner = self.disk.take();
            let (owner, report) = tokio::task::spawn_blocking(move || -> std::io::Result<_> {
                let mut owner = match owner {
                    Some(active) => active,
                    None => crate::disk_cleanup::DiskCleanup::new()?,
                };
                owner.check(&reading)?;
                let report = owner.report();
                Ok((owner, report))
            })
            .await??;
            self.disk = Some(owner);
            if let Some(report) = report {
                readiness["disk_cleanup"] = if self.disk_details {
                    report
                } else {
                    crate::disk_cleanup::without_details(report)
                };
            }
        } else {
            self.departed.protect();
            self.disk = None;
        }
        let work = self.jobs.report();
        if self.report_compute {
            readiness["compute"] = work["readiness"]["compute"].clone();
        }
        if let Some(inbox) = &mut self.inbox {
            inbox.pause(paused);
        }
        if local.integrations["claude_login"] != true {
            self.plans = None;
        } else if self.plans.is_none() {
            self.plans = Some(crate::accounts::claude::Logins::new(
                local.root(),
                self.engine.accounts.clone(),
            )?);
            self.next_plan_poll = Instant::now();
        }
        if !paused {
            if let Some(plans) = &mut self.plans {
                let now = Instant::now();
                let ask = self.refresh_due || now >= self.next_plan_poll;
                if ask {
                    self.next_plan_poll = now + Duration::from_secs(60);
                }
                if plans
                    .poll(hub, ask, || {
                        if let Some(inbox) = &mut self.inbox {
                            inbox.trigger();
                        }
                    })
                    .await
                    .is_err()
                {
                    self.engine.store.flight("plans.deferred", json!({}))?;
                }
            } else if let Some(inbox) = &mut self.inbox {
                inbox.poll().await;
            }
        }
        let updates = self.services.tick(&self.assignments).await?;
        let displays = crate::integrations::DisplayFixture::from_setting(
            &local.integrations["screen_fixture"],
        );
        let described = displays.is_some();
        self.engine
            .integrations
            .screen_displays(displays.unwrap_or_default());
        let screen = self
            .engine
            .integrations
            .managed_screen(local.screen, described, features);
        let offers_screen = screen
            .as_ref()
            .is_some_and(|report| report["available"] == true);
        if let Some(report) = screen {
            readiness["screen"] = report;
        }
        let browser = self
            .engine
            .integrations
            .managed_browser(&local.integrations["browser_fixture"]);
        let offers_browser = browser["chrome"] == true;
        if features["readiness_browser"] == true {
            readiness["browser"] = browser;
        }
        let offers = offers::Enabled {
            browser_exit: local.integrations["browser_exit_fixture"] == true,
            model_exit: local.integrations["model_exit_fixture"] == true,
            logins: logins_enabled,
            claude: self.plans.is_some(),
            screen: offers_screen,
            browser: offers_browser,
            plain: self.report_compute && self.jobs.offers_plain(),
            computer,
            inbox: self.inbox.is_some(),
            antigravity,
            grants: self.engine.attempt_grants,
            burst: self.clock.burst_managed(),
        };
        let mut body = json!({"version":"0.5.4","capacity":self.config.capacity,
            "platform":std::env::consts::OS,"readiness":readiness,
            "agent_instructions":updates["agent_instructions"],"mail_agent_instructions":updates["mail_agent_instructions"],
            "profiles":profiles,
            "capabilities":offers.advertised()});
        if self.report_compute {
            body["compute_running"] = work["compute_running"].clone();
        }
        let mut worktrees = self.jobs.heartbeat_worktrees();
        self.jobs.report_copies(&mut worktrees);
        if !worktrees.is_empty() {
            body["worktrees"] = Value::Array(worktrees);
        }
        self.update.fields(&mut body);
        self.restart.describe(&mut body);
        self.host
            .update(&self.engine.store.0, &local.integrations, &mut body);
        let kept = self.engine.working();
        if !kept.is_empty() {
            body["kept_sessions"] = json!(kept);
        }
        let outcome = self
            .host
            .report(
                crate::host_readiness::Context {
                    store: &self.engine.store.0,
                    assignments: &self.assignments,
                    integrations: &local.integrations,
                    features: desired.as_ref().map(|answer| &answer["features"]),
                },
                &mut body,
            )
            .await?;
        let actions = if polls.should_post(Instant::now(), full || forced, &body) {
            let actions = self
                .check_in(body.clone(), outcome.more || updates["more"] == true)
                .await?;
            if burst::wakes_claim(&body["readiness"]["bots"]) {
                polls.hinted(Instant::now());
            }
            polls.posted(Instant::now(), body);
            actions
        } else {
            Vec::new()
        };
        let hub = &self.engine.hub;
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
        for row in actions {
            if self.closing || self.restart.pending() || self.update.draining() {
                break;
            }
            if row["action"].is_string() && row["link_id"].is_string() {
                let lanes: Vec<_> = self.active.values().map(|turn| turn.lane.clone()).collect();
                if checkouts::apply(hub, &self.jobs, &lanes, &row, &mut self.cleanup_retries)
                    .await
                    .is_err()
                {
                    // A later heartbeat can repeat this action from the last accepted phase.
                    eprintln!("tico-runner: worktree action deferred");
                }
                continue;
            }
            if let Some(bot) = row["bot"].as_str()
                && self.active.values().any(|turn| {
                    turn.lane
                        .blocks(bot, row["task_id"].as_str().unwrap_or_default())
                })
            {
                continue;
            }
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
        if !self.closing && !self.restart.pending() && !self.update.draining() {
            if retry_files {
                if features["run_diagnostics"] == true {
                    let engine = self.engine.clone();
                    let mut stop = self.report_shutdown.subscribe();
                    self.publications.spawn(async move {
                        tokio::select! {
                            _=stop.wait_for(|closed| *closed) => (),
                            _=engine.upload_failed_tools(None) => (),
                        }
                        Ok(())
                    });
                }
                let files = self.engine.integrations.clone();
                let mut shutdown = self.report_shutdown.subscribe();
                self.publications.spawn(async move {
                    tokio::select! {
                        _=shutdown.wait_for(|closed|*closed)=>Ok(()),
                        result=files.retry_files()=>result.map(|_| ()),
                    }
                });
            }
            if self.refreshes.is_empty() {
                self.refresh_due = false;
                let accounts = self.engine.accounts.clone();
                let hub = hub.clone();
                let mut shutdown = self.report_shutdown.subscribe();
                self.refreshes.spawn(async move {
                    tokio::select! {
                        _=shutdown.wait_for(|closed|*closed)=>Ok(()),
                        result=accounts.poll_refreshes(&hub,true)=>result
                    }
                });
            }
            let mut side_config = local.integrations;
            if side_config.is_object() {
                side_config["pushed"] = json!(self.engine.integrations.relay_pushed());
            }
            self.side.schedule(
                hub,
                side_config,
                self.start.elapsed().as_secs(),
                self.report_shutdown.subscribe(),
            );
        }
        Ok(())
    }

    async fn check_in(&mut self, mut body: Value, more: bool) -> Result<Vec<Value>> {
        let hub = &self.engine.hub;
        self.negotiation.prepare(&mut body);
        let offered = body["agent_instructions"]
            .as_object()
            .map_or(0, |m| m.len());
        let started = Instant::now();
        let mut tries = 0;
        let heartbeat: Heartbeat = loop {
            tries += 1;
            if body["readiness"]["screen"]["available"] != true
                && let Some(names) = body["capabilities"].as_array_mut()
            {
                names.retain(|name| name != "screen_v1");
            }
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
        self.engine
            .integrations
            .exits_accepted(&body["capabilities"], &heartbeat);
        self.engine
            .integrations
            .accepted_offers(&body["capabilities"]);
        self.engine
            .integrations
            .screen_accepted(&body["capabilities"]);
        self.engine
            .integrations
            .browser_accepted(&body["capabilities"]);
        let sent = body["agent_instructions"]
            .as_object()
            .map_or(0, |m| m.len());
        self.send_more = sent > 0 && (sent < offered || more);
        self.services
            .acknowledge_instructions(&body["agent_instructions"])?;
        self.host.acknowledge(&body["agent_instructions"]);
        self.engine.store.flight(
            "runner.heartbeat",
            json!({"ok":true,"tries":tries,"ms":started.elapsed().as_millis()}),
        )?;
        self.engine
            .diagnostics
            .set_enabled(heartbeat.performance == Some(true));
        self.engine.integrations.heartbeat(&heartbeat);
        self.send_more |= self
            .engine
            .reap(heartbeat.end_kept.as_deref().unwrap_or_default())
            > 0;
        self.limit = heartbeat
            .turns_at_once
            .unwrap_or(self.config.capacity)
            .min(256);
        self.engine.slots.set(self.limit);
        self.claims.advertise(heartbeat.start_places);
        if heartbeat.restart == Some(true)
            && !self.restart.pending()
            && self.config.integrations["follow"]["supervised"] != false
        {
            self.restart.request();
            // Give an active turn a chance to report the restart. Repeated
            // requests must neither reset the clock nor force a busy loop.
            self.send_more |= !self.active.is_empty();
        }
        if let Some(grant) = heartbeat.burst_lease {
            self.clock.confirm(started, grant);
            self.closing |= self.clock.burst_closed(Instant::now());
        }
        if let Some(list) = heartbeat.compute_jobs {
            self.jobs.reconcile(&json!(list))?;
            for row in list {
                if self.closing
                    || self.restart.pending()
                    || self.update.draining()
                    || !self.assigned.insert(row.id.clone())
                {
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
        Ok(heartbeat.worktree_actions.unwrap_or_default())
    }

    fn sync_drain(&mut self, now: Instant) {
        if !self.closing {
            if self.restart.draining() || self.update.blocks_turns() {
                self.clock.update(now);
            } else {
                self.clock.cancel_update();
            }
            self.jobs
                .close(self.restart.pending() || self.update.draining());
        }
    }

    async fn claim(&mut self) -> Result<bool> {
        let Some((answer, sent)) = self
            .claims
            .next(
                &self.engine.hub,
                self.active.values().map(|a| &a.lane),
                std::iter::empty::<&str>(),
                !self.closing && !self.clock.closed(Instant::now()),
            )
            .await?
        else {
            return Ok(false);
        };
        if let Some(burst) = answer.burst_lease {
            self.clock.confirm(sent, burst);
            self.closing |= self.clock.burst_closed(Instant::now());
        }
        let Some(map) = answer.attempt else {
            return Ok(false);
        };
        let mut attempt = Value::Object(map);
        let lane_info = Lane::of(&attempt)?;
        let lane = lane_info.key();
        let id = segment(attempt["id"].as_str().context("missing attempt")?)?;
        if self.active.values().any(|active| active.id == id)
            || crate::shared::finished(&self.engine.store, id)?
            || self.engine.store.pending(id)?.try_exists()?
            // Imported attempts have a delivery journal without native
            // pending/done files. Never grant a duplicate claim its log.
            || self.engine.store.0.join("delivery").join(format!("{id}.jsonl")).try_exists()?
        {
            return Ok(false);
        }
        crate::shared::claim(&self.engine.store, id, &attempt)?;
        if self.closing
            || self.restart.blocks_claims()
            || *self.engine.burst_fence.borrow()
            || self.clock.closed(Instant::now())
            || self.active.contains_key(&lane)
        {
            self.engine.hand_back(id).await?;
            return Ok(false);
        }
        let id = id.to_owned();
        attempt["_names"] = self.computer.names.clone();
        attempt["_login_holds"] = json!(self.computer.login_holds);
        if !self.computer.fallback_models.is_empty()
            && attempt["config"].is_object()
            && attempt["config"]["fallback_models"].is_null()
            && attempt["config"]["default_fallbacks"].is_null()
        {
            attempt["config"]["fallback_models"] = json!(self.computer.fallback_models);
        }
        attempt["bot"] = json!(lane_info.bot);
        attempt["lane"] = json!(lane_info.name);
        self.departed.protect();
        let gate = Gate::default();
        let (control, _) = watch::channel(Control::Run);
        let wake = Arc::new(Notify::new());
        self.active.insert(
            lane.clone(),
            Active {
                burst: attempt["burst_repository"].is_string(),
                gate: gate.clone(),
                id,
                lane: lane_info,
                control: control.clone(),
                wake: wake.clone(),
            },
        );
        let engine = self.engine.clone();
        let places = placement::managed(&attempt);
        self.turns.spawn(async move {
            (
                lane,
                engine.managed(attempt, control, wake, places, gate).await,
            )
        });
        Ok(true)
    }

    async fn drive(&mut self, once: bool, stops: impl Stream<Item = ()>) -> Result<()> {
        let watch =
            crate::turn::afterwatch::Watch::open(&self.engine.store.0, self.engine.hub.clone())?;
        let shells = crate::turn::background::Shells::new(watch);
        self.engine.shells = Some(shells.clone());
        let mut delivery = JoinSet::new();
        let mut ready = shells.watch.busy();
        let mut due = Instant::now();
        let mut deferred = self.engine.recover_startup(!once).await?;
        let (tx, mut hints) = mpsc::channel(128);
        let mut listeners = JoinSet::new();
        listeners.spawn(listen(
            self.engine.hub.clone(),
            self.engine.integrations.clone(),
            tx,
        ));
        listeners.spawn(
            self.engine
                .diagnostics
                .clone()
                .run(self.engine.hub.clone(), self.report_shutdown.subscribe()),
        );
        listeners.spawn(idle::monitor(
            self.engine.hub.clone(),
            self.config.path.clone(),
            self.report_shutdown.subscribe(),
        ));
        // Keep Git inspection off the admission loop. Coalesce maintenance
        // requests while a pass is running and stop the copy owner on exit.
        let (schedule, mut passes) = watch::channel(false);
        let mut backups = self.jobs.backups();
        listeners.spawn(async move {
            while passes.changed().await.is_ok() {
                if *passes.borrow_and_update() {
                    let _ = backups.pass().await;
                }
            }
        });
        let stops = stops.fuse();
        tokio::pin!(stops);
        let mut stopping = false;
        let mut forced_stop = false;
        let mut burst_fence = self.engine.burst_fence.subscribe();
        let mut heartbeat = Instant::now();
        let mut prune = heartbeat;
        let mut polls = polling::Polling::new(heartbeat);
        let mut retry_after = heartbeat;
        let mut force = false;
        let mut sync = false;
        let mut idle = false;
        let mut failure = None;
        loop {
            let now = Instant::now();
            self.sync_drain(now);
            if now >= prune {
                self.engine.prune_kept();
                prune = now + Duration::from_secs(15);
            }
            self.engine.diagnostics.set_active(self.active.len());
            self.closing |=
                self.clock.burst_closed(now) || (self.restart.pending() && self.active.is_empty());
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
                self.departed.protect();
                self.services.cancel_watchers();
                if let Some(inbox) = &mut self.inbox {
                    inbox.close();
                }
                self.jobs.close(true);
            }
            let running = shells.running();
            if ready && delivery.is_empty() && now >= due {
                let watch = shells.watch.clone();
                delivery.spawn(async move { watch.tick().await });
                ready = false;
            }
            let busy = running
                || ready
                || !delivery.is_empty()
                || !self.active.is_empty()
                || !self.assigned.is_empty()
                || self.services.watchers_busy()
                || self
                    .inbox
                    .as_ref()
                    .is_some_and(services::inbox::Inbox::busy)
                || self.side.busy()
                || !self.publications.is_empty()
                || !self.refreshes.is_empty();
            if self.closing && !busy && !self.claims.pending() {
                break;
            }
            if once
                && !self.send_more
                && !self.update.draining()
                && (idle || self.limit == 0)
                && !busy
                && !self.claims.pending()
            {
                break;
            }
            let allow = !self.closing
                && !self.restart.blocks_claims()
                && self.update.allow_claim(busy || self.claims.pending())?;
            if !self.closing && !self.restart.pending() && self.update.launch_pending() {
                self.closing = self.update.launch(&self.engine.hub).await?;
                // The launch consumed the decision that blocked claims. On
                // refusal, recheck admission and any new hold before sleeping.
                continue;
            }
            self.sync_drain(Instant::now());
            let capacity = self.claims.available(self.active.len(), self.limit);
            let pending = self.claims.pending();
            let ask = polls.can_ask(pending, allow && capacity && !idle, !hints.is_empty());
            let next = polls.next(pending).max(retry_after);
            tokio::select! {
                biased;
                _=async{if let Some(at)=deadline {sleep_until(at).await}},if deadline.is_some()=>(),
                _=burst_fence.wait_for(|closed| *closed), if !self.closing=>{
                    self.closing = true;
                    self.clock.stop(Instant::now());
                },
                Some(())=stops.next(),if !forced_stop=>{
                    if stopping {
                        forced_stop = true;
                        for turn in self.active.values() {
                            turn.control.send_if_modified(|control| {
                                if *control != Control::Run { return false; }
                                *control = Control::Stop("Runner stopped".to_owned());
                                true
                            });
                        }
                    }
                    stopping = true;
                    self.closing=true;
                    self.jobs.close(true);
                    self.clock.stop(Instant::now());
                    for id in &self.assigned{self.jobs.stop(id);}
                },
                Some(done)=self.turns.join_next()=>{
                    let (lane,result)=done?;
                    let finished = self.active.remove(&lane).context("missing active lane")?;
                    if finished.burst {
                        heartbeat = Instant::now();
                        force = true;
                    }
                    if let Err(error) = result {
                        if !once && error.is::<PendingCompletion>() {
                            deferred.push(SavedResult::Native(finished.id));
                        } else {
                            failure.get_or_insert(error);
                            self.closing = true;
                        }
                    }
                    polls.wake(Instant::now());
                    idle=false;
                },
                _=sleep(Duration::from_millis(50)),if running=>{
                    shells.reap()?;
                    if !shells.running() {ready=true;due=Instant::now();}
                },
                Some(outcome)=delivery.join_next()=>{
                    let result = outcome?;
                    if once { result?; }
                    if !once && !self.closing && !shells.running() && shells.watch.busy(){
                        ready=true;
                        due=Instant::now()+Duration::from_secs(10);
                    }
                },
                _=sleep_until(due),if ready && delivery.is_empty()=>(),
                _=self.services.watcher_finished(),if self.services.watchers_busy()=>(),
                _=self.burst.completed(),if !self.closing=>{heartbeat=Instant::now();force=true;idle=false;},
                _=async { if let Some(inbox) = &mut self.inbox { inbox.finished().await; } },if self.inbox.as_ref().is_some_and(services::inbox::Inbox::busy)=>(),
                Some(result)=self.publications.join_next()=>{
                    if result?.is_err() {
                        self.engine.store.flight("files.deferred",json!({}))?;
                    }
                },
                Some(result)=self.refreshes.join_next()=>{
                    // Status refresh is advisory. Keep the next periodic retry
                    // available when an old hub lacks the endpoint.
                    let _=result?;
                    if self.refresh_due {heartbeat=Instant::now();force=true;idle=false;}
                },
                result=self.side.finished(),if self.side.busy()=>{
                    if result? {heartbeat=Instant::now();force=true;idle=false;}
                },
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
                    let full = sync || polls.sync_due(Instant::now());
                    let result = self.maintain(&mut polls, full, force || self.send_more).await;
                    schedule.send_replace(result.is_ok() && !self.restart.pending() && !self.update.draining()
                        && !self.closing && !self.clock.closed(Instant::now()));
                    if let Err(e)=result {
                        if once || !e.downcast_ref::<Refusal>().is_some_and(Refusal::retry){return Err(e)}
                        heartbeat=Instant::now()+Duration::from_secs(2);
                        retry_after=heartbeat;
                        force=true;
                    }else{
                        // Retry once per successful pass, even if a live stream
                        // suppressed an unchanged heartbeat. A pending journal
                        // prevents duplicate admission for this id.
                        for item in std::mem::take(&mut deferred) {
                            match self.engine.retry_output(&item).await {
                                Err(error) if error.is::<PendingCompletion>() => deferred.push(item),
                                result => result?,
                            }
                        }
                        force=false;
                        sync=false;
                        heartbeat=Instant::now();
                        if !self.send_more {heartbeat+=polling::MAINTENANCE;}
                    }
                },
                _=async {if next > now {sleep_until(next).await}},if ask=>{
                    let got = self.claim().await?;
                    polls.answered(Instant::now(), got);
                    idle = !got && once && !self.claims.pending();
                },
                Some(signal)=hints.recv()=>{
                    polls.received_notice();
                    let hints = &self.engine.integrations;
                    let hint = match signal {
                        Signal::Dropped => {
                            hints.wake_screen();
                            polls.dropped(Instant::now(), jitter());
                            continue;
                        }
                        Signal::Failed(error) => return Err(error),
                        Signal::Frame(hint) => hint,
                    };
                    if matches!(hint.kind.as_str(),"ready"|"reset"|"assignments"){self.departed.wake();}
                    if hint.kind == "ready" {
                        polls.ready();
                    }
                    if hint.kind == "pushed" && let Some(bots) = hint.data["bots"].as_array() {
                        self.engine.pushed(bots);
                    }
                    if hint.channels.contains(&"config") { self.computer.refresh(); }
                    if hint.channels.contains(&"refresh") {self.refresh_due=true;}
                    if hint.channels.contains(&"importers") {self.side.hint();}
                    if hint.channels.contains(&"claim"){
                        crate::state::flight::mark(&self.engine.store, "-", "heard");
                        polls.hinted(Instant::now());idle=false;
                    }
                    sync |= hint.channels.contains(&"sync");
                    force |= hint.channels.contains(&"heartbeat");
                    if hint.channels.iter().any(|c|*c!="claim"){heartbeat=Instant::now();}
                    if let Some(release)=hint.data["release"].as_str(){
                        self.update.observe(&self.engine.hub,release).await?;
                    }
                    for active in self.active.values(){if hint.wakes_turn(&active.lane.bot){active.wake.notify_one();}}
                },
            }
        }
        failure.map_or(Ok(()), Err)
    }
}

pub async fn run(config: Config, once: bool, shutdown: impl Future<Output = ()>) -> Result<()> {
    run_with_faults(config, once, shutdown, crate::faults::Faults::default()).await
}

pub async fn run_with_faults(
    config: Config,
    once: bool,
    shutdown: impl Future<Output = ()>,
    faults: crate::faults::Faults,
) -> Result<()> {
    run_with_stops(config, once, futures_util::stream::once(shutdown), faults).await
}

/// A first stop drains active work. A second interrupts each running turn
/// while leaving the provider's final read and durable settlement intact.
pub async fn run_with_stops(
    config: Config,
    once: bool,
    stops: impl Stream<Item = ()>,
    faults: crate::faults::Faults,
) -> Result<()> {
    let engine = Engine::new(&config)?;
    let _lock = engine.store.acquire()?;
    let _flight = crate::state::flight::start(&engine.store);
    // Keep WAL sidecars open for the supervisor lifetime. Short-lived
    // per-turn connections can otherwise race with the last close.
    let _database = crate::shared::open(&engine.store.0)?;
    let jobs = Jobs::new(&engine.store.0)?;
    jobs.configure_compute(&config.integrations["compute_jobs_v2"])?;
    let services = Services::new(&engine.store.0, engine.hub.clone())?.background_watchers();
    let side = SideJobs::new(&engine.store.0)?;
    let update = Policy::new(&config)?;
    let clock = Clock::new(config.integrations["follow"]["drain_timeout_seconds"].as_u64());
    let mut runner = Supervisor {
        faults,
        limit: config.capacity,
        burst: Default::default(),
        computer: Default::default(),
        model_fields: Default::default(),
        plans: None,
        next_plan_poll: Instant::now(),
        inbox: (config.integrations["inbox_rewrites"] == true)
            .then(|| services::inbox::Inbox::new(config.root(), engine.hub.clone()))
            .transpose()?,
        config,
        engine,
        jobs,
        services,
        side: side::Imports::new(side),
        active: BTreeMap::new(),
        assigned: BTreeSet::new(),
        turns: JoinSet::new(),
        background: JoinSet::new(),
        update,
        host: Default::default(),
        publications: JoinSet::new(),
        backlog_pending: true,
        logins: crate::profiles::Logins::default(),
        report_compute: false,
        disk: None,
        disk_details: false,
        departed: Default::default(),
        clock,
        start: Instant::now(),
        claims: placement::Claims::default(),
        closing: false,
        report_shutdown: watch::Sender::new(false),
        negotiation: heartbeat::Negotiation::default(),
        restart: heartbeat::Restart::default(),
        cleanup_retries: checkouts::CleanupRetries::default(),
        send_more: false,
        refreshes: JoinSet::new(),
        refresh_due: false,
        assignments: json!([]),
    };
    let result = runner.drive(once, stops).await;
    runner.departed.finish().await;
    runner.report_shutdown.send_replace(true);
    runner.side.stop().await;
    runner.faults.report(&runner.engine.hub).await;
    result.and(runner.engine.close_kept().await)
}
