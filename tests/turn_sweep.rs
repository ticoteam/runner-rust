//! Which processes an ended turn left behind, decided from invented tables.
//! No test starts, inspects or signals a process.
use anyhow::Result;
use runner_rust::{
    redaction::Redactor,
    turn::sweep::{Identity, MarkFailure, Process, Report, Snapshot, Sweep, Turn},
};
use serde_json::json;

const MARK: &str = "this-turn";
const RUNNER: Identity = id(10);
const LEADER: Identity = id(100);

/// Numbers double as start times unless a test uses one twice.
const fn id(pid: u32) -> Identity {
    Identity {
        pid,
        start: pid as u64,
    }
}

/// A process in a group and session of the same number.
fn process(pid: u32, parent: u32, group: u32) -> Process {
    Process {
        id: id(pid),
        parent,
        group,
        session: Some(group),
        zombie: false,
        mark: None,
        scoped: false,
    }
}

fn marked(row: Process, mark: &str) -> Process {
    Process {
        mark: Some(mark.into()),
        ..row
    }
}

fn view(rows: impl IntoIterator<Item = Process>) -> Snapshot {
    let runner = process(RUNNER.pid, 1, RUNNER.pid);
    Snapshot::new(RUNNER, rows.into_iter().chain([runner])).unwrap()
}

fn sweep(turn: Turn) -> Sweep {
    Sweep::new(turn, Redactor::default()).unwrap()
}

fn led() -> Turn {
    Turn {
        mark: MARK.into(),
        leaders: vec![LEADER],
        ..Turn::default()
    }
}

fn pids(found: &[Identity]) -> Vec<u32> {
    found.iter().map(|p| p.pid).collect()
}

/// Report these commands as if every one of them was stopped.
fn stopped(commands: &[&str], redactor: Redactor) -> Report {
    let numbers = 101..;
    let rows: Vec<_> = numbers
        .zip(commands)
        .map(|(pid, _)| process(pid, 100, 100))
        .collect();
    let mut sweep = Sweep::new(led(), redactor).unwrap();
    let left = sweep.leftovers(&view(rows));
    assert_eq!(left.len(), commands.len());
    for (process, command) in left.into_iter().zip(commands) {
        sweep.signaled(process, command).unwrap();
    }
    sweep.finish(&view([])).unwrap()
}

#[test]
fn only_the_turns_own_processes_are_left_over() {
    let mut turn = led();
    turn.keep = vec![LEADER, id(101)];
    let rows = [
        process(100, 10, 100),
        process(101, 100, 100),
        process(102, 100, 100),
        // Detached by a new session, and by a parent that exited.
        marked(process(103, 1, 103), MARK),
        process(104, 1, 100),
        marked(process(200, 10, 200), "another-turn"),
        // Its mark counts for more than the group it is in.
        marked(process(201, 1, 100), "another-turn"),
        process(300, 1, 300),
        Process {
            zombie: true,
            ..process(105, 100, 100)
        },
        Process {
            scoped: true,
            ..process(106, 1, 106)
        },
    ];
    assert_eq!(
        pids(&sweep(turn).leftovers(&view(rows))),
        [102, 103, 104, 106]
    );
}

#[test]
fn processes_seen_during_the_turn_are_known_after_the_harness_is_reaped() {
    let own_group = Process {
        session: Some(100),
        ..process(102, 100, 102)
    };
    let own_session = process(103, 100, 103);
    let mut sweep = sweep(led());
    sweep.observe(&view([
        process(100, 10, 100),
        process(101, 100, 100),
        own_group.clone(),
        own_session.clone(),
    ]));
    let orphan = |row: Process| Process { parent: 1, ..row };
    let after = view([
        orphan(process(101, 100, 100)),
        orphan(own_group),
        orphan(own_session),
        // Started since, by a process that was already known.
        process(104, 103, 104),
        process(200, 10, 200),
    ]);
    assert_eq!(pids(&sweep.leftovers(&after)), [101, 102, 103, 104]);
}

#[test]
fn a_replacement_harness_is_not_part_of_the_crashed_ones_sweep() {
    let mut sweep = sweep(led());
    let job = process(101, 100, 100);
    sweep.observe(&view([process(100, 10, 100), job.clone()]));
    let after = view([
        Process { parent: 1, ..job },
        process(200, 10, 200),
        process(201, 200, 200),
    ]);
    assert_eq!(pids(&sweep.leftovers(&after)), [101]);
}

#[test]
fn an_exited_leader_still_identifies_its_session_until_it_is_reaped() {
    let mut sweep = sweep(led());
    let job = Process {
        session: Some(100),
        ..process(102, 1, 102)
    };
    // The shell between them, 101, exited before any snapshot.
    sweep.observe(&view([
        Process {
            zombie: true,
            ..process(100, 10, 100)
        },
        job.clone(),
    ]));
    assert_eq!(pids(&sweep.leftovers(&view([job]))), [102]);
}

#[test]
fn a_mark_alone_identifies_a_job_whose_parents_were_never_seen() {
    let turn = Turn {
        mark: MARK.into(),
        ..Turn::default()
    };
    let rows = || view([marked(process(102, 1, 102), MARK), process(103, 1, 103)]);
    assert_eq!(pids(&sweep(turn).leftovers(&rows())), [102]);
    assert!(sweep(Turn::default()).leftovers(&rows()).is_empty());
}

#[test]
fn a_failed_mark_read_keeps_known_jobs_and_marks_the_report_incomplete() -> Result<()> {
    let turn = Turn {
        mark: MARK.into(),
        ..Turn::default()
    };
    let job = || marked(process(102, 1, 102), MARK);
    let mut first = sweep(turn.clone());
    assert_eq!(pids(&first.leftovers(&view([job()]))), [102]);
    first.signaled(id(102), "/bin/sleep 900")?;
    let failed =
        view([job(), marked(process(103, 1, 103), MARK)]).without_marks(MarkFailure::TimedOut);
    // 103 was never read successfully, so it cannot be claimed.
    assert_eq!(pids(&first.leftovers(&failed)), [102]);
    first.signaled(id(102), "/bin/sleep 900")?;
    let report = first.finish(&view([])).unwrap();
    assert_eq!(
        report.diagnostic,
        json!({
            "text":"Turn ended: stopped 1 process it left running: /bin/sleep 900 (1). Process cleanup incomplete. Timed out reading Docker turn marks.",
            "leftover_processes":{"count":1,"top":[{"command":"/bin/sleep 900","count":1}]}
        })
    );

    let mut nothing = sweep(turn);
    assert!(nothing.leftovers(&failed).is_empty());
    let report = nothing.finish(&view([])).unwrap();
    assert_eq!(
        report.diagnostic,
        json!({"text":"Process cleanup incomplete. Timed out reading Docker turn marks."})
    );
    assert_eq!(report.programs, "");
    Ok(())
}

#[test]
fn a_kept_tree_stays_whole_while_the_rest_of_its_group_goes() {
    let turn = Turn {
        keep: vec![LEADER],
        keep_trees: vec![id(101)],
        ..led()
    };
    let rows = [
        process(100, 10, 100),
        process(101, 100, 100),
        marked(process(102, 101, 102), MARK),
        process(103, 102, 100),
        process(104, 100, 100),
        // Two rows read mid-change can name each other as parent.
        process(105, 106, 100),
        Process {
            id: Identity {
                pid: 106,
                start: 105,
            },
            ..process(106, 105, 100)
        },
    ];
    assert_eq!(pids(&sweep(turn).leftovers(&view(rows))), [104, 105, 106]);
}

#[test]
fn a_reused_leader_number_retires_the_group_for_good() {
    let mut sweep = sweep(led());
    let reused = Process {
        id: Identity {
            pid: 100,
            start: 500,
        },
        ..process(100, 10, 100)
    };
    let tool = process(600, 100, 100);
    assert!(sweep.leftovers(&view([reused, tool.clone()])).is_empty());
    // The new leader exits too. Its group is still not this turn's.
    let orphan = Process { parent: 1, ..tool };
    assert!(sweep.leftovers(&view([orphan])).is_empty());
}

#[test]
fn a_reused_process_number_is_neither_stopped_nor_spared() -> Result<()> {
    let job = process(101, 100, 100);
    let stranger = Process {
        id: Identity {
            pid: 101,
            start: 900,
        },
        ..process(101, 1, 101)
    };
    let mut ended = sweep(led());
    assert_eq!(pids(&ended.leftovers(&view([job]))), [101]);
    ended.signaled(id(101), "job")?;
    assert!(ended.leftovers(&view([stranger.clone()])).is_empty());
    assert!(ended.signaled(stranger.id, "stranger").is_err());
    let report = ended.finish(&view([stranger.clone()])).unwrap();
    assert_eq!(report.diagnostic["leftover_processes"]["count"], 1);

    let mut turn = led();
    turn.keep = vec![id(101)];
    turn.keep_trees = vec![id(101)];
    let mine = marked(stranger, MARK);
    let left = sweep(turn).leftovers(&view([mine.clone()]));
    assert_eq!(left, [mine.id]);
    Ok(())
}

#[test]
fn a_shared_group_never_claims_the_runner_or_its_neighbours() -> Result<()> {
    for shared in [RUNNER.pid, 1] {
        let rows = [
            process(RUNNER.pid, 1, shared),
            process(100, 10, shared),
            process(101, 100, shared),
            process(20, 1, shared),
        ];
        let view = Snapshot::new(RUNNER, rows)?;
        assert_eq!(pids(&sweep(led()).leftovers(&view)), [100, 101]);
    }
    assert!(Snapshot::new(RUNNER, [process(100, 10, 100)]).is_err());
    let twice = [process(10, 1, 10), process(10, 1, 10)];
    assert!(Snapshot::new(RUNNER, twice).is_err());
    let turn = Turn {
        leaders: vec![id(1)],
        ..Turn::default()
    };
    assert!(Sweep::new(turn, Redactor::default()).is_err());
    Ok(())
}

#[test]
fn a_process_that_survived_is_not_counted() -> Result<()> {
    let rows = || [process(101, 1, 100), process(102, 1, 100)];
    let mut sweep = sweep(led());
    for process in sweep.leftovers(&view(rows())) {
        sweep.signaled(process, "/opt/tool")?;
    }
    let [gone, survivor] = rows();
    let zombie = Process {
        zombie: true,
        ..gone
    };
    let report = sweep.finish(&view([zombie, survivor])).unwrap();
    assert_eq!(report.diagnostic["leftover_processes"]["count"], 1);
    Ok(())
}

#[test]
fn nothing_left_over_reports_nothing() {
    let mut sweep = sweep(led());
    assert!(sweep.leftovers(&view([])).is_empty());
    assert!(sweep.finish(&view([])).is_none());
}

#[test]
fn reports_count_and_shorten_commands_and_logs_name_programs() {
    let long = format!("/usr/bin/node server.js {}", "x".repeat(200));
    let mut commands = vec![long.as_str()];
    commands.extend(["sh -c 'while :; do :; done'"; 18]);
    let report = stopped(&commands, Redactor::default());
    let left = &report.diagnostic["leftover_processes"];
    assert_eq!(left["count"], 19);
    assert_eq!(
        left["top"][0],
        json!({"command":"sh -c 'while :; do :; done'","count":18})
    );
    let shown = left["top"][1]["command"].as_str().unwrap();
    assert_eq!(shown.chars().count(), 80);
    assert!(shown.ends_with('…'));
    assert!(report.diagnostic["text"].as_str().unwrap().starts_with(
        "Turn ended: stopped 19 processes it left running: sh -c 'while :; do :; done' (18); /usr"
    ));
    assert_eq!(report.programs, "node, sh");

    let report = stopped(&["a", "b", "", "c", "d", "e", "e"], Redactor::default());
    let left = &report.diagnostic["leftover_processes"];
    assert_eq!(left["count"], 7);
    let top: Vec<_> = left["top"].as_array().unwrap().iter().collect();
    let names: Vec<_> = top.iter().map(|row| &row["command"]).collect();
    assert_eq!(names, ["e", "a", "b", "", "c"]);
    let text = report.diagnostic["text"].as_str().unwrap();
    assert!(text.ends_with(": e (2); a (1); b (1); ? (1); c (1)."));
    assert_eq!(report.programs, "a, b, ?, c, d, e");
}

#[test]
fn secrets_are_masked_before_a_command_is_shortened() {
    let known = "synthetic phrase with spaces ".repeat(5);
    let padding = "x".repeat(60);
    let crossing = format!("tool {padding} {known} end");
    let report = stopped(&[&crossing], Redactor::new([known.as_str()]));
    let text = report.diagnostic.to_string();
    assert!(
        text.contains("••••") && !text.contains("synthetic"),
        "{text}"
    );

    let value = "Zq9".repeat(12);
    for command in [
        format!("tool {padding} token={value}"),
        format!("tool --api-key {value} run"),
        format!("tool --config {{\"password\": \"{value} {value}\"}}"),
        format!("curl -H Authorization: Bearer {value}"),
        format!("curl https://user:{value}@example.invalid/path"),
        format!("git push ghp_{value}"),
        format!("tool\u{1b}bearer {value}"),
    ] {
        let report = stopped(&[&command], Redactor::default());
        let text = report.diagnostic.to_string();
        assert!(text.contains("••••"), "{text}");
        assert!(!text.contains("Zq9") && !text.contains("\\u001b"), "{text}");
    }
    let plain = "python3 -m http.server --max-tokens 5";
    let report = stopped(&[plain], Redactor::default());
    let left = &report.diagnostic["leftover_processes"];
    assert_eq!(left["top"][0]["command"], plain);
}
