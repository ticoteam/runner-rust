use crate::{
    accounts::{Accounts, Lease},
    admission::Permit,
    continuity,
    delivery::{Delivery, LeaseLost, Receipt, Stream, Upload},
    drain::Gate,
    hub::{Ack, Hub, Place, Refusal, Renewal, segment},
    integrations::Integrations,
    lifecycle::{Keeper, Phase},
    providers::{Adapter, Effect, choices},
    shared,
    state::{self, Store, flight},
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    path::Path,
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines},
    process::{Child, ChildStdout, Command},
    sync::{Notify, watch},
    time::{Instant, sleep, sleep_until},
};

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Control {
    Run,
    Interrupt,
    Stop(String),
    Drain { safe: bool },
    Lost,
}

struct Admission {
    gate: Gate,
    places: bool,
    routine: bool,
    resumable: bool,
    slot: Option<Permit>,
}

struct Worker {
    last_attempt: String,
    claude: bool,
    child: Child,
    output: Lines<BufReader<ChildStdout>>,
    adapter: Adapter,
}
impl Worker {
    fn launch(root: &Path, settings: &Value, relay: &crate::integrations::Lease) -> Result<Self> {
        let runtime = settings["runtime"].as_str().context("runtime missing")?;
        let adapter = Adapter::new(runtime, settings.clone())?;
        let mut cmd = Command::new(std::env::current_exe()?);
        cmd.args([
            "__synthetic",
            runtime,
            settings["synthetic_case"].as_str().unwrap_or("ok"),
        ])
        .args(adapter.args())
        .env_clear()
        .envs(relay.environment())
        .env("HOME", root)
        .env("TMPDIR", root)
        .current_dir(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
        let mut child = cmd.spawn()?;
        let output = BufReader::new(child.stdout.take().context("missing pipe")?).lines();
        Ok(Self {
            last_attempt: String::new(),
            claude: matches!(runtime, "claude" | "claude-code"),
            child,
            output,
            adapter,
        })
    }

    fn line(&mut self, store: &Store, id: &str, line: &str) -> Vec<Effect> {
        if !self.claude {
            return self.adapter.line(line);
        }
        let Ok(frame) = serde_json::from_str::<Value>(line) else {
            return Vec::new();
        };
        if frame["type"] == "system" && frame["subtype"] == "init" {
            flight::mark(store, id, "claude_init");
        }
        if frame["type"] == "result" && frame["parent_tool_use_id"].is_null() {
            flight::mark(store, id, "claude_result");
        }
        self.adapter.receive(frame)
    }

    async fn apply(
        &mut self,
        effects: Vec<Effect>,
        stream: &Stream,
        report: &mut Report,
        store: &Store,
        id: &str,
    ) -> Result<()> {
        for effect in effects {
            match effect {
                Effect::Write(frame) => {
                    let input = self.child.stdin.as_mut().context("closed child input")?;
                    input.write_all(format!("{frame}\n").as_bytes()).await?;
                }
                Effect::Close => {
                    self.child.stdin.take();
                }
                Effect::Terminate => {
                    let _ = self.child.kill().await;
                }
                Effect::Event(mut event) => {
                    if let Some(account) = &report.account {
                        account.try_record(&event)?;
                    }
                    let kind = event
                        .as_object_mut()
                        .and_then(|obj| obj.remove("kind"))
                        .context("invalid event")?;
                    let kind = kind.as_str().context("expected event name")?;
                    if matches!(kind, "message" | "delta") {
                        if !report.output_seen {
                            report.output_seen = true;
                            flight::mark(store, id, "first_output");
                        }
                        if !report.text_seen
                            && (kind == "message" || event["delta_kind"] != "thought")
                            && event["text"].as_str().is_some_and(|s| !s.trim().is_empty())
                        {
                            report.text_seen = true;
                            flight::mark(store, id, "first_text");
                        }
                    }
                    if kind == "tokens"
                        && let Some(requests) = event["usage"]["requests"].as_array()
                    {
                        flight::model_calls(store, id, requests.len());
                    }
                    match kind {
                        "turn_completed" => {
                            report.outcome = if event["status"] == "interrupted" {
                                "interrupted"
                            } else {
                                "completed"
                            };
                            continue;
                        }
                        "turn_failed" => {
                            report.outcome = "failed";
                            report.limit = event["limit"] == true;
                            report.error = event["error"].clone();
                            continue;
                        }
                        "thread_confirmed" => continue,
                        "message" => {
                            if let Some(text) = event["text"].as_str() {
                                report.text = text.into();
                            }
                        }
                        "delta" if event["delta_kind"] != "thought" => {
                            if event["delta_kind"].is_null() {
                                event["delta_kind"] = json!("text");
                            }
                            report
                                .partial
                                .push_str(event["text"].as_str().unwrap_or_default());
                        }
                        "tool" => report.used_tool = true,
                        "steer_refused" => {
                            report.refused = true;
                            continue;
                        }
                        _ => (),
                    }
                    stream.append(kind, event).await?;
                }
            }
        }
        Ok(())
    }
}

#[derive(Default)]
struct Report {
    output_seen: bool,
    text_seen: bool,
    account: Option<Lease>,
    outcome: &'static str,
    text: String,
    partial: String,
    error: Value,
    limit: bool,
    used_tool: bool,
    refused: bool,
    undelivered: Vec<(String, String)>,
}
impl Report {
    fn completion(self, session: Value) -> Value {
        let mut body = json!({"outcome":self.outcome,"text":if self.text.is_empty(){self.partial}else{self.text},
            "session":session});
        if self.error.is_string() {
            body["error"] = self.error;
        }
        if !self.undelivered.is_empty() {
            body["undelivered"] = json!(
                self.undelivered
                    .iter()
                    .map(|(id, _)| id)
                    .collect::<Vec<_>>()
            );
        }
        body
    }
}

#[derive(Clone)]
pub struct Engine {
    pub diagnostics: crate::perf::Diagnostics,
    pub snapshot_enabled: Arc<std::sync::atomic::AtomicBool>,
    pub hub: Hub,
    pub store: Store,
    pub accounts: Accounts,
    pub integrations: Integrations,
    pub slots: crate::admission::Slots,
    delivery: Delivery,
    keeper: Arc<Mutex<Keeper<Worker>>>,
}
impl Engine {
    pub fn new(config: &state::Config) -> Result<Self> {
        let hub = Hub::new(&config.url)?;
        let store = config.store()?;
        let integrations = Integrations::new(hub.clone(), &store.0)?;
        integrations.set_screen(config.screen);
        let slots = crate::admission::Slots::default();
        slots.set(config.capacity);
        Ok(Self {
            diagnostics: Default::default(),
            snapshot_enabled: Default::default(),
            slots,
            hub,
            store,
            accounts: Accounts::open(config)?,
            integrations,
            delivery: Delivery::with_retry_ms(config.upload_retry_ms),
            keeper: Arc::default(),
        })
    }
    fn snapshot(&self, body: Value) -> Value {
        self.diagnostics.with_snapshot(
            body,
            self.snapshot_enabled
                .load(std::sync::atomic::Ordering::Relaxed),
        )
    }
    pub fn reap(&self, end: &[String]) {
        self.keeper
            .lock()
            .unwrap()
            .reap(Duration::from_secs(300), |w| !end.contains(&w.last_attempt));
    }
    fn publisher(
        &self,
    ) -> impl Fn(Upload) -> std::pin::Pin<Box<dyn Future<Output = Result<Receipt>> + Send>>
    + Send
    + Sync
    + use<> {
        let hub = self.hub.clone();
        let store = self.store.clone();
        move |u| {
            let hub = hub.clone();
            let store = store.clone();
            Box::pin(async move {
                let path = format!("attempts/{}/events", segment(&u.attempt)?);
                match hub.post(&path, &json!({"events":u.events}), &u.key).await {
                    Ok(answer) => {
                        if u.events
                            .iter()
                            .any(|row| matches!(row.kind.as_str(), "delta" | "message"))
                        {
                            flight::mark(&store, &u.attempt, "first_delta_posted");
                        }
                        Ok(serde_json::from_value::<Ack>(answer)
                            .map_or(Receipt::Refused, |a| Receipt::Ack(a.ack_seq)))
                    }
                    Err(e) => match e.downcast_ref::<Refusal>() {
                        Some(r) if r.status == 413 => Ok(Receipt::TooLarge),
                        Some(r) if r.status == 422 && r.detail.contains("planned_drain") => {
                            Ok(Receipt::LegacyDrain)
                        }
                        Some(r) if r.lost() => Ok(Receipt::Lost),
                        Some(r) if r.retry() => Err(e),
                        _ => Ok(Receipt::Refused),
                    },
                }
            })
        }
    }
    async fn complete(&self, id: &str, body: &Value) -> Result<()> {
        match self
            .hub
            .post(
                &format!("attempts/{id}/complete"),
                body,
                &format!("complete:{id}"),
            )
            .await
        {
            Ok(_) => (),
            Err(e) if e.downcast_ref::<Refusal>().is_some_and(Refusal::lost) => {
                return Err(LeaseLost.into());
            }
            Err(e) => return Err(e),
        }
        flight::mark(&self.store, id, "complete_posted");
        continuity::settle(&self.store, id, true)?;
        shared::finish(&self.store, id)
    }
    pub async fn recover(&self) -> Result<()> {
        shared::restore(&self.store)?;
        continuity::prune(&self.store)?;
        let legacy = crate::delivery::compat::import_fixture(&self.store.0)?;
        self.delivery
            .recover(&self.store.0, self.publisher())
            .await?;
        for saved in legacy {
            let id = &saved.attempt;
            match self.delivery.start(&self.store.0, id, self.publisher()) {
                Err(e) if e.is::<LeaseLost>() => continue,
                opened => {
                    opened?.finish().await?;
                }
            }
            if let Err(error) = self
                .hub
                .post(&format!("attempts/{id}/complete"), &saved.body, &saved.key)
                .await
            {
                if error.downcast_ref::<Refusal>().is_some_and(Refusal::lost) {
                    self.delivery.retire(&self.store.0, id)?;
                    continue;
                }
                return Err(error);
            }
            crate::delivery::compat::complete(&self.store.0, id)?;
        }
        for entry in std::fs::read_dir(self.store.0.join("pending"))? {
            let path = entry?.path();
            if path.extension().is_none_or(|x| x != "json") {
                continue;
            }
            let id = segment(
                path.file_stem()
                    .and_then(|n| n.to_str())
                    .context("bad pending id")?,
            )?;
            let mut body: Value = state::read(&path)?;
            match self.delivery.start(&self.store.0, id, self.publisher()) {
                Ok(stream) => body["last_seq"] = json!(stream.finish().await?),
                Err(err) if err.is::<LeaseLost>() => {
                    self.delivery.retire(&self.store.0, id)?;
                    continuity::settle(&self.store, id, false)?;
                    shared::finish(&self.store, id)?;
                    continue;
                }
                Err(err) => return Err(err),
            }
            state::write(&path, &body)?;
            if let Err(e) = self.complete(id, &body).await {
                if e.is::<LeaseLost>() {
                    self.delivery.retire(&self.store.0, id)?;
                    continuity::settle(&self.store, id, false)?;
                    shared::finish(&self.store, id)?;
                } else {
                    return Err(e);
                }
            }
        }
        Ok(())
    }
    pub async fn run(
        &self,
        attempt: Value,
        control: watch::Sender<Control>,
        wake: Arc<Notify>,
        places: bool,
    ) -> Result<()> {
        self.managed(attempt, control, wake, places, Gate::default())
            .await
    }

    pub(crate) async fn managed(
        &self,
        mut attempt: Value,
        control: watch::Sender<Control>,
        wake: Arc<Notify>,
        places: bool,
        gate: Gate,
    ) -> Result<()> {
        continuity::apply_source(&mut attempt)?;
        let id = segment(attempt["id"].as_str().context("missing attempt id")?)?;
        if shared::finished(&self.store, id)? {
            return Ok(());
        }
        let lease = attempt["lease_seconds"].as_f64().unwrap_or(60.);
        if !self.store.pending(id)?.try_exists()? {
            shared::claim(&self.store, id, &attempt)?;
        }
        flight::mark(&self.store, id, "claimed");
        let mut lost = control.subscribe();
        let mut supervisors = tokio::task::JoinSet::new();
        supervisors.spawn(renew(self.hub.clone(), id.into(), control.clone(), lease));
        let interrupted = control.clone();
        let minutes = attempt["config"]["max_run_minutes"]
            .as_f64()
            .filter(|v| *v > 0.)
            .unwrap_or(1440.);
        supervisors.spawn(async move {
            sleep(Duration::from_secs_f64((minutes * 60.).min(86400.0 * 365.))).await;
            interrupted.send_if_modified(|v| {
                if *v == Control::Run {
                    *v = Control::Interrupt;
                    true
                } else {
                    false
                }
            });
        });
        let result = tokio::select! {
            biased;
            _=lost.wait_for(|v|*v==Control::Lost)=>Err(LeaseLost.into()),
            result=self.execute(id,&attempt,control.clone(),wake,places,gate)=>result,
        };
        supervisors.shutdown().await;
        flight::end(
            &self.store,
            id,
            attempt["bot"].as_str().unwrap_or_default(),
            attempt["config"]["runtime"].as_str().unwrap_or_default(),
            if result.is_ok() {
                "interrupted"
            } else {
                "failed"
            },
            result.is_ok(),
        );
        if result.as_ref().err().is_some_and(|e| {
            e.is::<LeaseLost>() || e.downcast_ref::<Refusal>().is_some_and(Refusal::lost)
        }) {
            self.delivery.retire(&self.store.0, id)?;
            continuity::settle(&self.store, id, false)?;
            shared::finish(&self.store, id)?;
            return Ok(());
        }
        result
    }

    async fn reserve(
        &self,
        id: &str,
        control: &mut watch::Receiver<Control>,
        routine: bool,
        managed: bool,
    ) -> Result<Option<Permit>> {
        loop {
            let slot = tokio::select! {
                biased;
                _=control.wait_for(|v| *v != Control::Run)=>return Ok(None),
                permit=self.slots.acquire(routine)=>permit,
            };
            if !managed {
                return Ok(Some(slot));
            }
            flight::mark(&self.store, id, "start_asked");
            let grant: Place = serde_json::from_value(
                self.hub
                    .post(&format!("attempts/{id}/start-place"), &json!({}), "")
                    .await?,
            )?;
            if grant.stop == Some(true) {
                return Ok(None);
            }
            if grant.reserved {
                return Ok(Some(slot));
            }
            drop(slot);
            tokio::select! {
                _=control.changed()=>return Ok(None),
                _=sleep(Duration::from_millis(250))=>(),
            }
        }
    }

    async fn start(
        &self,
        id: &str,
        body: &Value,
        admission: &mut Admission,
        control: &mut watch::Receiver<Control>,
    ) -> Result<bool> {
        let body = self.snapshot(body.clone());
        for pass in 0..5 {
            if pass > 0 {
                admission.slot.take();
                tokio::select! {
                    _=control.wait_for(|v|*v!=Control::Run)=>return Ok(false),
                    _=sleep(Duration::from_secs(1 << (pass-1)))=>(),
                }
                admission.slot = self
                    .reserve(id, control, admission.routine, admission.places)
                    .await?;
                if admission.slot.is_none() {
                    return Ok(false);
                }
            }
            if *control.borrow() != Control::Run {
                return Ok(false);
            }
            if !admission.gate.begin(admission.resumable) {
                return Ok(false);
            }
            shared::running(&self.store, id)?;
            let key = if pass == 0 {
                format!("started:{id}")
            } else {
                format!("started:{id}:{pass}")
            };
            match self
                .hub
                .post(&format!("attempts/{id}/started"), &body, &key)
                .await
            {
                Ok(_) => {
                    flight::mark(&self.store, id, "acknowledged");
                    return Ok(true);
                }
                Err(e) => match e.downcast_ref::<Refusal>().map(|r| r.code.as_str()) {
                    Some("start_wait") => {
                        admission.gate.refused();
                        continue;
                    }
                    Some("burst_draining") => return Ok(false),
                    _ => return Err(e),
                },
            }
        }
        Ok(false)
    }

    async fn unstarted(&self, id: &str, control: &watch::Receiver<Control>) -> Result<()> {
        if matches!(*control.borrow(), Control::Drain { .. }) {
            return self.hand_back(id).await;
        }
        let mut body = self.snapshot(json!({"outcome":"interrupted","text":"","last_seq":0}));
        if let Control::Stop(reason) = &*control.borrow() {
            body["error"] = json!(reason);
        }
        state::write(&self.store.pending(id)?, &body)?;
        self.complete(id, &body).await
    }

    pub(crate) async fn hand_back(&self, id: &str) -> Result<()> {
        if shared::finished(&self.store, id)? {
            return Ok(());
        }
        let pending = self.store.pending(id)?;
        let body = self.snapshot(json!({"outcome":"interrupted","text":"","yielded":true}));
        state::write(&pending, &body)?;
        let stream = self.delivery.start(&self.store.0, id, self.publisher())?;
        stream
            .append(
                "status",
                json!({"yielded":"Returning unstarted claim during drain","planned_drain":true}),
            )
            .await?;
        let mut body = body;
        body["last_seq"] = json!(stream.finish().await?);
        state::write(&pending, &body)?;
        self.complete(id, &body).await
    }

    async fn execute(
        &self,
        id: &str,
        attempt: &Value,
        signal: watch::Sender<Control>,
        wake: Arc<Notify>,
        places: bool,
        gate: Gate,
    ) -> Result<()> {
        let mut control = signal.subscribe();
        let routine = !attempt["routine"].is_null();
        let slot = self
            .reserve(
                id,
                &mut control,
                routine,
                places && attempt["start_reserved"] != true,
            )
            .await?;
        if slot.is_none() {
            return self.unstarted(id, &control).await;
        }
        let mut admission = Admission {
            places,
            gate,
            routine,
            slot,
            resumable: false,
        };
        let publisher = self.publisher();
        let stream = self.delivery.start(&self.store.0, id, move |upload| {
            let value = publisher(upload);
            let tx = signal.clone();
            async move {
                let receipt = value.await?;
                if matches!(receipt, Receipt::Lost) {
                    tx.send_replace(Control::Lost);
                }
                Ok(receipt)
            }
        })?;
        let mut parked = None;
        let mut source_continuation = None;
        let mut options = choices(&attempt["config"])
            .into_iter()
            .enumerate()
            .peekable();
        let mut report = Report {
            outcome: "failed",
            error: json!("no available provider"),
            ..Default::default()
        };
        let mut session = json!({"kind":"new","why":"first"});
        let mut first = true;
        while let Some((index, mut settings)) = options.next() {
            let account = match self.accounts.choose(attempt, &settings) {
                Ok(selected) => selected,
                Err(err) => {
                    report.error = json!(err.to_string());
                    if !attempt["continue_thread"].is_null() {
                        break;
                    }
                    continue;
                }
            };
            settings["profile"] = json!(account.profile);
            settings["source"] = json!(account.source);
            settings["subscription"] = json!(account.subscription);
            let relay = self.integrations.start_turn(id, &settings).await?;
            flight::mark(&self.store, id, "prepared");
            let mut plan =
                match continuity::Plan::open(&self.store, attempt, &mut settings, index > 0) {
                    Ok(value) => value,
                    Err(err) if err.is::<continuity::LostThread>() => {
                        if !self
                            .start(
                                id,
                                &json!({"thread_id":attempt["continue_thread"]}),
                                &mut admission,
                                &mut control,
                            )
                            .await?
                        {
                            report.outcome = "interrupted";
                        }
                        report.error = json!("continuation thread unavailable");
                        break;
                    }
                    Err(err) => return Err(err),
                };
            admission.resumable = plan.resumable();
            flight::mark(&self.store, id, "placed");
            if !first && !admission.gate.begin(admission.resumable) {
                report.outcome = "interrupted";
                break;
            }
            let keep = plan.keep && relay.environment().is_empty();
            let key = plan.key.clone();
            flight::mark(&self.store, id, "harness_started");
            if let Ok(Some(dir)) =
                crate::services::prepare_skills(&self.store.0, &self.hub, attempt).await
            {
                settings["skill_roots"] = json!([dir]);
            }
            flight::mark(&self.store, id, "skills_ready");
            let folder = self.store.0.join("work").join(&key);
            ensure!(!folder.is_symlink());
            std::fs::create_dir_all(&folder)?;
            let mut warm = if keep {
                self.keeper.lock().unwrap().take(&key)
            } else {
                None
            };
            let mut reused = false;
            let mut worker = if let Some(w) = warm.as_mut()
                && w.child.try_wait()?.is_none()
            {
                reused = true;
                warm.take().unwrap()
            } else {
                Worker::launch(&folder, &settings, &relay)?
            };
            if worker.claude && !reused {
                flight::mark(&self.store, id, "claude_spawned");
            }
            flight::mark(&self.store, id, "harness_spawned");
            flight::fact(&self.store, id, "warm", json!(reused));
            flight::fact(&self.store, id, "runtime", settings["runtime"].clone());
            if first {
                let started = json!({"thread_id":worker.adapter.thread_id()});
                if !self
                    .start(id, &started, &mut admission, &mut control)
                    .await?
                {
                    stream.abort().await;
                    return self.unstarted(id, &control).await;
                }
                stream.append("status", json!({"waiting":""})).await?;
            }
            let prompt = plan.prompt(attempt);
            let prompt =
                if let Some(goal) = crate::services::task_goal(&self.store.0, &key, attempt)? {
                    format!("{prompt}\n{goal}")
                } else {
                    prompt
                };
            report = Report {
                account: Some(account),
                undelivered: std::mem::take(&mut report.undelivered),
                ..Default::default()
            };
            self.drive(
                &mut worker,
                &stream,
                &mut control,
                &wake,
                (id, &prompt),
                &mut report,
            )
            .await?;
            if let Some(bot) = attempt["bot"].as_str()
                && report.outcome == "completed"
                && (settings["files"]["publish"].is_array()
                    || settings["synthetic_integrations"]["files"] == true)
            {
                self.integrations
                    .publish_turn(bot, id, &folder, &settings)
                    .await?;
            }
            report.account.take();
            let thread = worker
                .adapter
                .thread_id()
                .filter(|_| worker.adapter.confirmed());
            plan.stage(thread, report.outcome, &report.error)?;
            session = plan.session(reused);
            let has_text = !report.text.is_empty() || !report.partial.is_empty();
            if report.limit && (report.used_tool || has_text) {
                source_continuation = plan.source(thread);
            }
            if keep
                && report.outcome == "completed"
                && !worker.adapter.active()
                && worker.child.try_wait()?.is_none()
            {
                worker.last_attempt = id.to_owned();
                parked = Some((key, worker));
            }
            if !continuity::may_fallback(attempt, report.limit, report.used_tool, has_text)
                || options.peek().is_none()
            {
                break;
            }
            stream
                .append(
                    "diagnostic",
                    json!({"text":"Trying the next available provider."}),
                )
                .await?;
            first = false;
        }
        flight::mark(&self.store, id, "model_done");
        let mut body = report.completion(session);
        let stopped = control.borrow().clone();
        if let Control::Drain { safe } = stopped
            && body["outcome"] == "interrupted"
        {
            if safe {
                stream
                    .append("status", json!({"yielded":"Drain deadline reached"}))
                    .await?;
                body["yielded"] = json!(true);
                body["text"] = json!("");
            } else {
                body["error"] = json!(
                    "Interrupted during drain. This session requires review before continuing."
                );
                stream
                    .append("diagnostic", json!({"text":body["error"]}))
                    .await?;
            }
        }
        if let Some(source) = source_continuation {
            body["source_continuation"] = source;
        }
        body = self.snapshot(body);
        flight::fact(&self.store, id, "outcome", body["outcome"].clone());
        flight::mark(&self.store, id, "finished");
        if let Some(timings) = flight::timings(&self.store, id) {
            body["timings"] = timings;
        }
        let pending = self.store.pending(id)?;
        state::write(&pending, &body)?;
        flight::mark(&self.store, id, "saved");
        body["last_seq"] = json!(stream.finish().await?);
        flight::mark(&self.store, id, "flushed");
        state::write(&pending, &body)?;
        self.complete(id, &body).await?;
        if let Some((key, worker)) = parked {
            let result = self.keeper.lock().unwrap().park(
                &key,
                worker,
                Phase::Ended,
                *control.borrow() == Control::Lost,
            );
            if let Ok(ticket) = result {
                self.keeper
                    .lock()
                    .unwrap()
                    .resolve(ticket, *control.borrow() == Control::Lost);
            }
        }
        Ok(())
    }

    async fn drive(
        &self,
        worker: &mut Worker,
        stream: &Stream,
        control: &mut watch::Receiver<Control>,
        wake: &Notify,
        request: (&str, &str),
        report: &mut Report,
    ) -> Result<()> {
        let (id, prompt) = request;
        let mut sent = HashSet::new();
        let mut carrying = false;
        let mut effects = worker.adapter.begin(prompt);
        let mut poll = Instant::now() + Duration::from_secs(1);
        let mut grace = None;
        loop {
            worker
                .apply(effects, stream, report, &self.store, id)
                .await?;
            // A steer response is not proof of delivery. The matching main-thread
            // userMessage may arrive before that response or during interruption.
            let carried = carrying && worker.adapter.turn_id().is_some() && worker.adapter.active();
            let mut next = 0;
            while next < report.undelivered.len() {
                let mid = &report.undelivered[next].0;
                if !carried && !worker.adapter.input_recorded(mid) {
                    next += 1;
                    continue;
                }
                self.hub
                    .post(
                        &format!("attempts/{id}/inputs/{mid}/ack"),
                        &json!({}),
                        &format!("input-ack:{id}:{mid}"),
                    )
                    .await?;
                report.undelivered.remove(next);
            }
            if carried {
                carrying = false;
            }
            if !worker.adapter.active() {
                if report.outcome == "completed"
                    && !report.undelivered.is_empty()
                    && !carrying
                    && grace.is_none()
                    && *control.borrow() == Control::Run
                {
                    let followup = report
                        .undelivered
                        .iter()
                        .map(|(mid, text)| format!("Follow-up [{mid}]\n{text}"))
                        .collect::<Vec<_>>()
                        .join("\n\n");
                    carrying = true;
                    report.refused = false;
                    report.outcome = "";
                    report.text.clear();
                    report.partial.clear();
                    effects = worker.adapter.begin(&followup);
                    continue;
                }
                break;
            }
            if *control.borrow() != Control::Run && grace.is_none() {
                grace = Some(Instant::now() + Duration::from_secs(2));
                effects = worker.adapter.interrupt();
                continue;
            }
            effects = tokio::select! {
                line=worker.output.next_line()=>match line? {
                    Some(line)=>worker.line(&self.store,id,&line),
                    None=>{let code=worker.child.wait().await?.code().unwrap_or(-1); worker.adapter.exit(code,"")}
                },
                _=control.changed(),if grace.is_none()=>Vec::new(),
                _=async{if let Some(t)=grace{sleep_until(t).await}},if grace.is_some()=>{
                    let _=worker.child.kill().await;
                    worker.adapter.exit(-1,"")
                }
                _=async{tokio::select!{_=sleep_until(poll)=>(),_=wake.notified()=>()}},if grace.is_none() && !carrying && !report.refused=>{
                    poll=Instant::now()+Duration::from_secs(1);
                    if let Ok(body)=self.hub.post(&format!("attempts/{id}/inputs"),&json!({}),"").await{
                        for message in body["messages"].as_array().into_iter().flatten(){
                            let mid=segment(message["id"].as_str().context("missing input id")?)?;
                            if sent.contains(mid){continue;}
                            if *control.borrow() != Control::Run {break;}
                            let text = message["body"].as_str().unwrap_or_default();
                            let apply=worker.adapter.steer_message(mid, text);
                            if apply.is_empty(){break;}
                            worker.apply(apply,stream,report,&self.store,id).await?;
                            sent.insert(mid.to_owned());
                            if worker.adapter.needs_input_record() {
                                report.undelivered.push((mid.to_owned(), text.to_owned()));
                                continue;
                            }
                            self.hub.post(&format!("attempts/{id}/inputs/{mid}/ack"),&json!({}),&format!("input-ack:{id}:{mid}")).await?;
                        }
                    }
                    Vec::new()
                },
            }
        }
        if grace.is_some() || *control.borrow() != Control::Run {
            report.outcome = "interrupted";
            if let Control::Stop(reason) = &*control.borrow() {
                report.error = json!(reason);
            }
        }
        Ok(())
    }
}

async fn renew(hub: Hub, id: String, control: watch::Sender<Control>, lease: f64) {
    let mut remaining = lease.clamp(0.05, 86400.);
    let mut deadline = Instant::now() + Duration::from_secs_f64(remaining);
    loop {
        sleep(Duration::from_secs_f64(
            (remaining - 10.).max(remaining / 2.).min(30.),
        ))
        .await;
        let result = tokio::time::timeout_at(
            deadline,
            hub.post(&format!("attempts/{id}/renew"), &json!({}), ""),
        )
        .await;
        match result {
            Ok(Ok(body)) => {
                if let Ok(answer) = serde_json::from_value::<Renewal>(body) {
                    remaining = answer.lease_seconds.unwrap_or(60.).clamp(0.05, 86400.);
                    deadline = Instant::now() + Duration::from_secs_f64(remaining);
                    if answer.stop == Some(true) {
                        control.send_if_modified(|value| {
                            if *value != Control::Run {
                                return false;
                            }
                            *value = answer
                                .stop_reason
                                .filter(|s| !s.is_empty())
                                .map_or(Control::Interrupt, Control::Stop);
                            true
                        });
                    }
                    continue;
                }
            }
            Ok(Err(error)) if error.downcast_ref::<Refusal>().is_some_and(Refusal::retry) => (),
            _ => break,
        }
        remaining = deadline
            .saturating_duration_since(Instant::now())
            .as_secs_f64();
        if remaining < 0.05 {
            break;
        }
    }
    control.send_replace(Control::Lost);
}
