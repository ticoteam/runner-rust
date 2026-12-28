use runner_rust::lifecycle::{Follower, Keeper, Phase, Update};
use serde_json::{Value, json};
use std::process::{Child, Command, Stdio};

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

// A real blocking pipe reader makes a premature stop observable via try_wait.
#[derive(Debug)]
struct Reader(&'static str, Child);
impl Reader {
    fn new(id: &'static str) -> Self {
        Self(
            id,
            Command::new("cat")
                .env_clear()
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .spawn()
                .unwrap(),
        )
    }
}
impl Drop for Reader {
    fn drop(&mut self) {
        self.1.stdin.take();
        assert!(self.1.wait().unwrap().success());
    }
}

#[test]
fn release_schedules() {
    for (name, script) in [
        ("handoff", "Park1 ReleaseIf Take2 Park2"),
        ("lost-before-release", "Lose Park1 Stop1 Fresh2 Park2"),
        ("lost-kept", "Park1 LoseKept Take2 Park2 ReleaseIf"),
        ("lost-after-park", "Park1 LoseKept ReleaseIf Fresh2 Park2"),
        ("turn-running", "Refuse1 Stop1 Fresh2 Park2"),
        ("interrupt-ends", "Interrupt1 Park1 ReleaseIf Take2 Park2"),
        ("interrupt-timeout", "Interrupt1 GiveUp1 Stop1 Fresh2 Park2"),
    ] {
        let mut trace = Trace::default();
        let mut keeper = Keeper::default();
        let mut current = Some(Reader::new("s1"));
        let mut phase = if script.starts_with("Interrupt") || script.starts_with("Refuse") {
            Phase::Running
        } else {
            Phase::Ended
        };
        let mut lost = false;
        let mut stopped = Vec::new();
        let mut ticket = None;
        let mut pc = "running";
        let mut second = "idle";
        for step in std::iter::once("").chain(script.split_whitespace()) {
            match step {
                "" => (),
                "Lose" | "LoseKept" => lost = true,
                "Interrupt1" => phase = Phase::Interrupted,
                "Refuse1" | "GiveUp1" | "Park1" => {
                    if step == "Park1" {
                        phase = Phase::Ended;
                    }
                    match keeper.park("lane", current.take().unwrap(), phase, lost) {
                        Ok(key) => {
                            ticket = Some(key);
                            pc = "releasing";
                        }
                        Err(child) => {
                            current = Some(child);
                            pc = "stopping";
                        }
                    }
                }
                "Stop1" => {
                    assert_eq!(pc, "stopping");
                    stopped.push(current.take().unwrap().0);
                    pc = "done";
                }
                "ReleaseIf" => {
                    if let Some(child) = keeper.resolve(ticket.take().unwrap(), lost) {
                        stopped.push(child.0);
                    }
                    pc = "done";
                }
                "Take2" | "Fresh2" => {
                    current = keeper.take("lane");
                    assert_eq!(current.is_some(), step == "Take2");
                    second = current.get_or_insert_with(|| Reader::new("s2")).0;
                }
                "Park2" => {
                    let mut process = current.take().unwrap();
                    assert!(process.1.try_wait().unwrap().is_none());
                    keeper.park("lane", process, Phase::Ended, false).unwrap();
                    second = "released";
                }
                _ => unreachable!(),
            }
            let parked = keeper.peek("lane").map_or("none", |child| child.0);
            let owner = if parked == "none" {
                "none"
            } else if second == "released" {
                "a2"
            } else {
                "a1"
            };
            trace.step(
                step,
                json!({"pc1":pc,"lost":lost,"turn1":format!("{phase:?}").to_lowercase(),
                "parked":parked,"parkedBy":owner,"a2":second,"killed":stopped,
                "foreignEvicted":second=="released" && parked=="none"}),
            );
        }
        assert_eq!(pc, "done");
        let mut survivor = keeper.take("lane").unwrap();
        assert!(survivor.1.try_wait().unwrap().is_none());
        trace.save("CodexReleaseHost", name);
    }
}

#[test]
fn update_schedules() {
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
        let mut drain = None;
        let mut decides = 0;
        let mut violation = false;
        for step in std::iter::once("").chain(script.split_whitespace()) {
            match step {
                "" => (),
                "DecideStart" => {
                    poll = Some(gate.observe());
                    decides += 1;
                }
                "DecideEnd" => gate.decide(poll.take().unwrap(), true),
                "IdleCheck" => violation |= gate.allow_claim(false) && gate.launches > 0,
                "DrainStart" => {
                    drain = Some(gate.observe());
                    assert!(!gate.allow_claim(true));
                }
                "DrainEnd" => gate.defer(drain.take().unwrap()),
                _ => unreachable!(),
            }
            trace.step(
                step,
                json!({"decides":decides,"launches":gate.launches,"updaterAlive":gate.launches>0,
                "running":gate.state==Update::Updating,"pending":gate.state==Update::Waiting,
                "state":format!("{:?}",gate.state).to_lowercase(),"claimedWhileUpdating":violation,
                "dpc":if poll.is_some() {"awaiting"} else {"idle"},
                "bpc":if drain.is_some() {"deferring"} else {"idle"}}),
            );
        }
        assert!(!violation);
        assert_eq!(gate.launches, u64::from(name != "drain"));
        trace.save("RunnerUpdateDrain", name);
    }
}
