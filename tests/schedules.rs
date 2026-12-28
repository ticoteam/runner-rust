use runner_rust::{
    lifecycle::{Follower, Keeper, Phase, Update},
    providers::{Adapter, Effect},
    turn::Control,
};
use serde_json::{Value, json};
use std::{cell::RefCell, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines},
    process::{Child, ChildStdout, Command},
    sync::watch,
    time::timeout,
};

#[derive(Default)]
struct Trace(Vec<Value>);
impl Trace {
    fn step(&mut self, action: &str, state: Value) {
        let mut row = json!({"state":state});
        if !action.is_empty() {
            row["action"] = json!(action);
        }
        self.0.push(row);
    }
    fn save(self, model: &str, name: &str) {
        if let Some(dir) = std::env::var_os("FV_TRACE_DIR") {
            let path = std::path::Path::new(&dir).join(format!("{model}-{name}.jsonl"));
            let lines: String = self.0.into_iter().map(|line| format!("{line}\n")).collect();
            std::fs::write(path, lines).unwrap();
        }
    }
}

// Keep the process, adapter and last attempt together through every handoff.
struct Session {
    id: &'static str,
    owner: &'static str,
    child: RefCell<Child>,
    output: Lines<BufReader<ChildStdout>>,
    adapter: Adapter,
}
impl Session {
    fn new(id: &'static str, case: &str, thread: Option<&str>) -> Self {
        let adapter = Adapter::new("codex", json!({"thread_id":thread})).unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_tico-runner"))
            .args(["__synthetic", "codex", case])
            .args(adapter.args())
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let output = BufReader::new(child.stdout.take().unwrap()).lines();
        Self {
            id,
            owner: "none",
            child: RefCell::new(child),
            output,
            adapter,
        }
    }

    // Keeper::peek lends a shared reference. Poll without taking the entry.
    fn live_pid(&self) -> u32 {
        let mut child = self.child.borrow_mut();
        assert!(
            child.try_wait().unwrap().is_none(),
            "premature exit of {}",
            self.id
        );
        child.id().unwrap()
    }

    async fn send(&mut self, effects: Vec<Effect>) {
        for effect in effects {
            match effect {
                Effect::Write(frame) => {
                    let input = self.child.get_mut().stdin.as_mut().unwrap();
                    input
                        .write_all(format!("{frame}\n").as_bytes())
                        .await
                        .unwrap();
                }
                Effect::Event(event) => assert_ne!(event["kind"], "turn_failed"),
                _ => panic!("unexpected shutdown during turn"),
            }
        }
    }

    async fn receive(&mut self) -> Value {
        let line = self.output.next_line().await.unwrap().expect("early EOF");
        let frame: Value = serde_json::from_str(&line).unwrap();
        let effects = self.adapter.line(&line);
        if frame["method"] == "turn/completed" {
            let turn = &frame["params"]["turn"];
            assert!(
                effects
                    .iter()
                    .any(|effect| matches!(effect, Effect::Event(event)
                if event["kind"] == "turn_completed" && event["turn_id"] == turn["id"]
                    && event["status"] == turn["status"]))
            );
        }
        self.send(effects).await;
        frame
    }

    async fn begin(&mut self, owner: &'static str) {
        let effects = self.adapter.begin(owner);
        self.send(effects).await;
        loop {
            let frame = self.receive().await;
            if frame["method"] == "turn/started" {
                assert_eq!(
                    self.adapter.turn_id(),
                    frame["params"]["turn"]["id"].as_str()
                );
                assert!(self.adapter.confirmed());
                assert_eq!(self.adapter.phase(), Phase::Running);
                self.owner = owner;
                break;
            }
        }
    }

    async fn interrupt(&mut self) {
        let effects = self.adapter.interrupt();
        let [Effect::Write(request)] = effects.as_slice() else {
            panic!("missing interrupt request");
        };
        assert_eq!(request["method"], "turn/interrupt");
        let id = request["id"].as_u64().unwrap();
        self.send(effects).await;
        let ack = self.receive().await;
        assert_eq!(ack["id"], id);
        assert_eq!(ack["result"]["turnId"].as_str(), self.adapter.turn_id());
        assert_eq!(self.adapter.phase(), Phase::Interrupted);
    }

    async fn complete(&mut self, status: &str) {
        while self.adapter.active() {
            let frame = self.receive().await;
            if !self.adapter.active() {
                assert_eq!(frame["method"], "turn/completed");
                assert_eq!(frame["params"]["turn"]["status"], status);
            }
        }
        assert_eq!(self.adapter.phase(), Phase::Ended);
    }

    async fn stop(self) -> &'static str {
        self.live_pid();
        let mut child = self.child.into_inner();
        child.start_kill().unwrap();
        let status = child.wait().await.unwrap();
        assert!(!status.success());
        assert!(child.id().is_none());
        self.id
    }
}

#[tokio::test]
async fn release_schedules() {
    for (name, case, script) in [
        ("handoff", "ok", "Park1 ReleaseIf Take2 Park2"),
        ("lost-before-release", "ok", "Lose Park1 Stop1 Fresh2 Park2"),
        (
            "lost-after-park",
            "ok",
            "Park1 LoseKept Take2 Park2 ReleaseIf",
        ),
        ("lost-kept", "ok", "Park1 LoseKept ReleaseIf Fresh2 Park2"),
        ("turn-running", "hang", "Refuse1 Stop1 Fresh2 Park2"),
        (
            "interrupt-ends",
            "hang-first",
            "Interrupt1 Park1 ReleaseIf Take2 Park2",
        ),
        (
            "interrupt-timeout",
            "hang-interrupt",
            "Interrupt1 GiveUp1 Stop1 Fresh2 Park2",
        ),
    ] {
        timeout(Duration::from_secs(15), release_case(name, case, script))
            .await
            .unwrap_or_else(|_| panic!("synthetic provider stalled in {name}"));
    }
}

async fn release_case(name: &str, case: &str, script: &str) {
    let mut trace = Trace::default();
    let mut keeper = Keeper::default();
    let mut session = Session::new("s1", case, None);
    session.begin("a1").await;
    let thread = session.adapter.thread_id().unwrap().to_owned();
    let pid = session.live_pid();
    if case == "ok" {
        session.complete("completed").await;
    }
    let mut phase = session.adapter.phase();
    let mut first = Some(session);
    let mut second = None;
    let mut refused = None;
    let (lease, control) = watch::channel(Control::Run);
    let lost = || *control.borrow() == Control::Lost;
    let mut stopped = Vec::new();
    let mut ticket = None;
    let mut foreign_evicted = false;
    for step in std::iter::once("").chain(script.split_whitespace()) {
        let prior = keeper
            .peek("lane")
            .map(|s: &Session| (s.owner, s.live_pid()));
        match step {
            "" => (),
            "Lose" | "LoseKept" => lease.send(Control::Lost).unwrap(),
            "Interrupt1" => {
                let session = first.as_mut().unwrap();
                session.interrupt().await;
                assert!(
                    session.adapter.active(),
                    "interrupt reply ended the turn early"
                );
            }
            "Refuse1" | "GiveUp1" | "Park1" => {
                let mut session = first.take().unwrap();
                if step == "GiveUp1" {
                    assert!(
                        timeout(Duration::from_secs(2), session.receive())
                            .await
                            .is_err()
                    );
                } else if step == "Park1" && session.adapter.active() {
                    // EveryState permits the one hidden TurnEnds1 transition.
                    session.complete("interrupted").await;
                }
                phase = session.adapter.phase();
                let result = keeper.park("lane", session, phase, lost());
                assert_eq!(result.is_ok(), step == "Park1" && !lost());
                match result {
                    Ok(key) => ticket = Some(key),
                    Err(child) => refused = Some(child),
                }
            }
            "Stop1" => {
                stopped.push(refused.take().unwrap().stop().await);
            }
            "ReleaseIf" => {
                if let Some(child) = keeper.resolve(ticket.take().unwrap(), lost()) {
                    stopped.push(child.stop().await);
                }
            }
            "Take2" | "Fresh2" => {
                let entry = keeper.take("lane");
                assert_eq!(entry.is_some(), step == "Take2");
                let mut session = entry.unwrap_or_else(|| Session::new("s2", "ok", Some(&thread)));
                if step == "Take2" {
                    assert_eq!(session.live_pid(), pid);
                }
                session.begin("a2").await;
                assert_eq!(session.adapter.thread_id(), Some(thread.as_str()));
                second = Some(session);
            }
            "Park2" => {
                let mut session = second.take().unwrap();
                session.complete("completed").await;
                let ended = session.adapter.phase();
                assert!(keeper.park("lane", session, ended, false).is_ok());
            }
            _ => unreachable!(),
        }
        let entry = keeper.peek("lane");
        let parked = entry.map_or("none", |s| s.id);
        let owner = entry.map_or("none", |s| s.owner);
        let after = entry.map(|s| (s.owner, s.live_pid()));
        foreign_evicted |= matches!(prior, Some(("a2", _))) && prior != after;
        for session in first.iter().chain(&refused).chain(&second) {
            session.live_pid();
        }
        // Once a2 takes the child, turn1 retains its last observed phase.
        if let Some(session) = first.as_ref() {
            phase = session.adapter.phase();
        }
        let pc = if first.is_some() {
            "running"
        } else if refused.is_some() {
            "stopping"
        } else if ticket.is_some() {
            "releasing"
        } else {
            "done"
        };
        let a2 = second
            .as_ref()
            .map_or(if owner == "a2" { "released" } else { "idle" }, |s| s.id);
        trace.step(
            step,
            json!({"pc1":pc,"lost":lost(),"turn1":format!("{phase:?}").to_lowercase(),
                "parked":parked,"parkedBy":owner,"a2":a2,"killed":stopped,
                "foreignEvicted":foreign_evicted}),
        );
    }
    assert!(first.is_none() && refused.is_none() && ticket.is_none());
    assert!(!foreign_evicted);
    let survivor = keeper.take("lane").unwrap();
    assert_eq!(survivor.owner, "a2");
    let survivor_pid = survivor.live_pid();
    assert_eq!(stopped.len(), usize::from(script.contains("Fresh2")));
    if script.contains("Take2") {
        assert_eq!(survivor_pid, pid);
    }
    let mut child = survivor.child.into_inner();
    child.stdin.take();
    assert!(child.wait().await.unwrap().success());
    trace.save("CodexReleaseHost", name);
}

#[tokio::test]
async fn update_schedules() {
    for (name, script) in [
        (
            "normal",
            "IdleCheck DecideStart DecideEnd IdleCheck IdleCheck DecideStart DecideEnd IdleCheck",
        ),
        (
            "decide-race",
            "DecideStart DecideEnd DecideStart IdleCheck DecideEnd IdleCheck DecideStart DecideEnd IdleCheck",
        ),
        (
            "drain",
            "DecideStart DecideEnd DrainStart DrainEnd IdleCheck",
        ),
    ] {
        let mut gate = Follower::default();
        let mut trace = Trace::default();
        let mut poll = None;
        let mut snapshot = gate.observe();
        let mut drain = None;
        let mut decides = 0;
        let mut violation = false;
        let mut updater: Option<Child> = None;
        for step in std::iter::once("").chain(script.split_whitespace()) {
            let launches = gate.launches;
            let mut claimed = false;
            match step {
                "" => (),
                "DecideStart" => {
                    assert!(poll.is_none());
                    snapshot = gate.observe();
                    poll = Some(snapshot);
                    decides += 1;
                }
                // The simulated release is newer during every poll.
                "DecideEnd" => gate.decide(poll.take().unwrap(), true),
                "IdleCheck" => {
                    assert!(drain.is_none());
                    claimed = gate.allow_claim(false);
                }
                "DrainStart" => {
                    assert_eq!(gate.state, Update::Waiting);
                    assert!(drain.is_none());
                    drain = Some(gate.observe());
                    assert!(!gate.allow_claim(true));
                }
                "DrainEnd" => gate.defer(drain.take().unwrap()),
                _ => unreachable!(),
            }
            if gate.launches != launches {
                assert_eq!(step, "IdleCheck");
                assert_eq!(gate.launches, launches + 1);
                assert!(updater.is_none(), "second updater launch");
                // Stand in for an outstanding update. No release or installer runs.
                updater = Some(
                    Command::new("cat")
                        .env_clear()
                        .stdin(Stdio::piped())
                        .stdout(Stdio::null())
                        .kill_on_drop(true)
                        .spawn()
                        .unwrap(),
                );
            }
            let alive = updater
                .as_mut()
                .is_some_and(|child| child.try_wait().unwrap().is_none());
            violation |= claimed && alive;
            assert_eq!(gate.state == Update::Updating, alive);
            assert_eq!(gate.launches, u64::from(updater.is_some()));
            trace.step(
                step,
                json!({"decides":decides,"launches":gate.launches,"updaterAlive":alive,
                "epoch":gate.observe().launch_epoch(),"dEpoch":snapshot.launch_epoch(),
                "dVerdict":format!("{:?}",snapshot.verdict(true)).to_lowercase(),
                "running":gate.state==Update::Updating,"pending":gate.state==Update::Waiting,
                "state":format!("{:?}",gate.state).to_lowercase(),"claimedWhileUpdating":violation,
                "dpc":if poll.is_some() {"awaiting"} else {"idle"},
                "bpc":if drain.is_some() {"deferring"} else {"idle"}}),
            );
        }
        assert!(poll.is_none() && drain.is_none());
        assert!(!violation);
        assert_eq!(gate.launches, u64::from(name != "drain"));
        if let Some(mut child) = updater {
            child.stdin.take();
            assert!(child.wait().await.unwrap().success());
        }
        trace.save("RunnerUpdateDrain", name);
    }
}

#[test]
fn observations_expire_on_deferral_and_update_exit() {
    let mut gate = Follower::default();
    gate.decide(gate.observe(), true);
    let before = gate.observe();
    gate.defer(before);
    gate.decide(before, true);
    assert_eq!(gate.state, Update::Deferred);
    assert_eq!(gate.observe().launch_epoch(), 0);
    gate.decide(gate.observe(), true);
    assert!(!gate.allow_claim(false));
    let active = gate.observe();
    assert_eq!(active.verdict(false), Update::Updating);
    assert_eq!(active.launch_epoch(), 1);
    gate.finished(true);
    gate.decide(active, true);
    assert_eq!(gate.state, Update::Idle);
    assert!(gate.allow_claim(false));
    assert_eq!(gate.observe().launch_epoch(), 1);
}
