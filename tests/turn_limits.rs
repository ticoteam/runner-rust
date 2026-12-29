//! Every machine fact is a setting or a file in a temporary directory. The
//! managed cases run the real runner and its synthetic Codex child, but no
//! cgroup, service manager or process table is read.
use anyhow::{Result, ensure};
use axum::{
    Json, Router,
    extract::{Path as Route, State},
    routing::{get, post},
};
use runner_rust::{
    state::Config,
    turn::limits::{
        CATEGORY, Ceiling, DOCKER_SLICE, GIB, JobStart, Limits, NOT_KEPT, Owned, Request,
        WORK_SLICE, Wrapped, in_unit, job_stem, memory_message, oom_kills, turn_stem, turn_unit,
    },
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, VecDeque},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tempfile::TempDir;
use tokio::{process::Command, time::timeout};

const MANAGER: &str = "/user.slice/user-1000.slice/user@1000.service";
const RUNNER: &str = "tico-bot.service";
const FIRST: u32 = 4100;

struct Machine {
    root: TempDir,
    settings: Value,
}

impl Machine {
    /// A 16 GiB cloud machine whose work slice holds 8 GiB.
    fn new() -> Result<Self> {
        let machine = Self {
            root: tempfile::tempdir()?,
            settings: json!({
                "linux":true,"cloud":true,"systemd":true,"runner_unit":RUNNER,
                "process":format!("0::{MANAGER}/app.slice/{RUNNER}\n"),
                "work_slice":work(),"ram":16 * GIB,"cores":8,"first_process":FIRST
            }),
        };
        machine.control(
            &format!("{MANAGER}/app.slice"),
            "cgroup.controllers",
            "cpu memory pids\n",
        )?;
        machine.bound(&work(), 8 * GIB)?;
        Ok(machine)
    }

    fn path(&self, kind: &str) -> PathBuf {
        self.root.path().join("turn-limits").join(kind)
    }

    fn control(&self, group: &str, file: &str, text: &str) -> Result<()> {
        let dir = self.path("cgroup").join(group.trim_start_matches('/'));
        fs::create_dir_all(&dir)?;
        fs::write(dir.join(file), text)?;
        Ok(())
    }

    fn bound(&self, group: &str, bytes: u64) -> Result<()> {
        self.control(group, "memory.max", &format!("{bytes}\n"))?;
        self.control(group, "memory.swap.max", "0\n")?;
        self.control(group, "pids.max", "16384\n")
    }

    fn failed(&self, unit: &str, result: &str) -> Result<PathBuf> {
        let dir = self.path("failed");
        fs::create_dir_all(&dir)?;
        let path = dir.join(unit);
        fs::write(&path, result)?;
        Ok(path)
    }

    fn write(&self, url: &str) -> Result<PathBuf> {
        let path = self.root.path().join("runner.json");
        fs::write(
            &path,
            json!({"synthetic":true,"url":url,"capacity":1,"integrations":{
                "faults":{"synthetic":true},"turn_limits":self.settings}})
            .to_string(),
        )?;
        Ok(path)
    }

    fn limits(&self) -> Result<Limits> {
        Limits::open(&Config::open(&self.write("http://127.0.0.1:39009")?)?)
    }

    fn with(&self, changes: &[(&str, Value)]) -> Result<Limits> {
        let mut changed = self.settings.clone();
        for (name, value) in changes {
            changed[*name] = value.clone();
        }
        let copy = Config::open(&self.write("http://127.0.0.1:39009")?)?;
        Limits::open(&Config {
            integrations: json!({"turn_limits":changed}),
            ..copy
        })
    }
}

fn work() -> String {
    format!("{MANAGER}/tico.slice/{WORK_SLICE}")
}

fn events(kills: u64) -> String {
    format!("low 0\nhigh 0\nmax 12\noom 1\noom_kill {kills}\noom_group_kill 0\n")
}

#[test]
fn default_limits_leave_room_for_the_runner() {
    let large = Ceiling::for_machine(16 * GIB, 8);
    assert_eq!(large.memory_max, 16 * GIB / 10 * 6);
    assert_eq!(large.cpu_usec, Some(6_000_000));
    assert_eq!(Ceiling::for_machine(6 * GIB, 2).memory_max, 4 * GIB);
    let small = Ceiling::for_machine(4 * GIB, 0);
    assert_eq!(small.memory_max, 4 * GIB / 10 * 9);
    assert_eq!(small.cpu_usec, Some(750_000));
}

#[test]
fn overrides_change_one_limit_and_bad_values_disable_all() -> Result<()> {
    let ram = 16 * GIB;
    let usual = Ceiling::for_machine(ram, 8);
    let read = |memory, cpu| Ceiling::configured(ram, 8, memory, cpu);
    assert_eq!(read(None, None), Ok(usual));
    assert_eq!(read(Some("  "), Some("")), Ok(usual));
    for (text, bytes) in [
        ("12G", 12 * GIB),
        ("6144M", 6 * GIB),
        ("1.5 gb", GIB / 2 * 3),
        ("50%", 8 * GIB),
        ("268435456", GIB / 4),
    ] {
        let ceiling = read(Some(text), None).unwrap();
        assert_eq!(ceiling.memory_max, bytes, "{text}");
        assert_eq!(ceiling.cpu_usec, usual.cpu_usec);
    }
    for (text, usec) in [("400%", Some(4_000_000)), ("0", None), ("off", None)] {
        let ceiling = read(None, Some(text)).unwrap();
        assert_eq!(ceiling.cpu_usec, usec, "{text}");
        assert_eq!(ceiling.memory_max, usual.memory_max);
    }
    for text in [
        "lots",
        "1M",
        "255M",
        "-1G",
        "0%",
        "101%",
        "NaN%",
        "1.2.3G",
        "9P",
        "99999999999T",
    ] {
        let why = read(Some(text), None).unwrap_err();
        assert!(why.starts_with("TICO_TURN_MEMORY_MAX="), "{why}");
    }
    for text in ["6", "-5%", "0%", "inf%", "NaN%", "fast"] {
        let why = read(None, Some(text)).unwrap_err();
        assert!(why.starts_with("TICO_TURN_CPU_QUOTA="), "{why}");
    }

    // A typo leaves turns running without limits, and says so.
    let limits = Machine::new()?.with(&[("memory_max", json!("lots"))])?;
    assert!(!limits.active() && limits.launch("turn").is_none());
    assert_eq!(
        limits.notices(),
        [
            "turn_limits_unavailable: turns run without memory or CPU limits: \
          TICO_TURN_MEMORY_MAX=lots is not a size of at least 256M"
        ]
    );
    Ok(())
}

#[test]
fn scope_names_contain_only_the_attempt_and_process() -> Result<()> {
    assert_eq!(turn_stem("a1b2-c3/../x y"), "tico-turn-a1b2c3xy");
    assert_eq!(turn_stem(&"x".repeat(90)).len(), "tico-turn-".len() + 40);
    assert_eq!(
        job_stem("11111111-1111-4111-8111-111111111111").len(),
        "tico-job-".len() + 32
    );
    for (stem, unit) in [
        (Some("tico-turn-a1b2"), "tico-turn-a1b2-42.scope"),
        (Some("other.service"), "tico-turn-42.scope"),
        (Some("tico-turn-x;rm"), "tico-turn-42.scope"),
        (None, "tico-turn-42.scope"),
    ] {
        assert_eq!(turn_unit(stem, 42), unit);
    }
    let limits = Machine::new()?.limits()?;
    let units = ["a-1", "a-1", "b"].map(|id| limits.launch(id).unwrap().request().unit.clone());
    assert_eq!(
        units,
        [
            "tico-turn-a1-4100.scope",
            "tico-turn-a1-4101.scope",
            "tico-turn-b-4102.scope"
        ]
    );
    Ok(())
}

#[test]
fn a_reused_process_is_owned_by_its_launch_scope() {
    let kept = "tico-turn-attempt1-4242.scope".to_owned();
    let owned = Owned::turn("attempt-2", std::slice::from_ref(&kept));
    assert!(owned.contains("tico-turn-attempt2-77.scope"));
    assert!(owned.contains(&kept));
    for other in [
        "tico-turn-attempt1-5000.scope",
        "tico-turn-attempt22-1.scope",
        "tico-turn-attempt2-77.service",
        "tico-turn-attempt2-.scope",
        "tico-turn-attempt2-7x.scope",
        "tico-job-attempt2-77.scope",
    ] {
        assert!(!owned.contains(other), "{other}");
    }
    assert!(!Owned::turn("attempt-2", &[]).contains(&kept));
}

#[test]
fn the_scope_request_carries_limits_and_the_runner_binding() -> Result<()> {
    let mut request = Request {
        unit: "tico-turn-a-9.scope".into(),
        process: 9,
        ceiling: Ceiling {
            memory_max: 10 * GIB,
            cpu_usec: Some(6_000_000),
        },
        runner_unit: RUNNER.into(),
        slice: None,
    };
    assert_eq!(
        request.arguments("unix:path=/fixture/bus").join(" "),
        "--address=unix:path=/fixture/bus --timeout=5 call org.freedesktop.systemd1 \
         /org/freedesktop/systemd1 org.freedesktop.systemd1.Manager StartTransientUnit \
         ssa(sv)a(sa(sv)) tico-turn-a-9.scope fail 6 PIDs au 1 9 MemoryMax t 10737418240 \
         OOMPolicy s stop BindsTo as 1 tico-bot.service Description s Tico turn \
         CPUQuotaPerSecUSec t 6000000 0"
    );
    request.ceiling.cpu_usec = None;
    let names =
        |request: &Request| -> Vec<_> { request.properties().iter().map(|p| p.name).collect() };
    let without = names(&request);
    assert_eq!(without.len(), 5);
    assert!(!without.contains(&"CPUQuotaPerSecUSec") && !without.contains(&"MemoryHigh"));
    request.slice = Some(WORK_SLICE.into());
    assert_eq!(names(&request).last(), Some(&"Slice"));

    // The slice is requested only when its own reading proved it bounded.
    let machine = Machine::new()?;
    let shared = machine.limits()?.launch("a").unwrap();
    assert_eq!(shared.request().slice.as_deref(), Some(WORK_SLICE));
    assert_eq!(shared.request().runner_unit, RUNNER);
    let alone = machine.with(&[("work_slice", Value::Null)])?;
    assert_eq!(alone.launch("a").unwrap().request().slice, None);
    Ok(())
}

#[test]
fn wrapped_arguments_round_trip_and_malformed_ones_are_refused() -> Result<()> {
    let words = |list: &[&str]| list.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    let mut wrapped = Wrapped {
        ceiling: Ceiling {
            memory_max: 5,
            cpu_usec: None,
        },
        runner_unit: RUNNER.into(),
        address: "fixture-bus".into(),
        shared: false,
        // Only the first separator belongs to the wrapper.
        command: words(&["provider", "--", "argument"]),
    };
    let command = ["--", "provider", "--", "argument"];
    let mut expected = words(&["5", "0", RUNNER, "fixture-bus"]);
    expected.extend(words(&command));
    assert_eq!(wrapped.encode(), expected);
    assert_eq!(Wrapped::decode(&expected)?, wrapped);
    wrapped.shared = true;
    wrapped.ceiling.cpu_usec = Some(750_000);
    let args = wrapped.encode();
    assert_eq!(args[4], WORK_SLICE);
    assert_eq!(Wrapped::decode(&args)?, wrapped);
    for bad in [
        &["a", "b"][..],
        &["5", "0", RUNNER, "bus", "--"],
        &["5", "0", RUNNER, "bus", "provider"],
        &["0", "0", RUNNER, "bus", "--", "provider"],
        &["5G", "0", RUNNER, "bus", "--", "provider"],
        &["5", "0", RUNNER, "bus", "other.slice", "--", "provider"],
    ] {
        assert!(Wrapped::decode(&words(bad)).is_err(), "{bad:?}");
    }
    Ok(())
}

#[test]
fn a_required_job_starts_only_inside_a_bounded_work_slice() -> Result<()> {
    let machine = Machine::new()?;
    let limits = machine.limits()?;
    let slice = work();
    let unit = "tico-job-a1-7.scope";
    let inside = format!("0::{slice}/{unit}\n");
    let start = |place: &str, must| limits.start_job("a-1", 7, GIB, place, must).unwrap();
    assert_eq!(
        start(&inside, true),
        JobStart::Limited { unit: unit.into() }
    );
    assert_eq!(limits.work_bytes(), Ok(8 * GIB));
    for elsewhere in [
        format!("0::{MANAGER}/app.slice/{RUNNER}\n"),
        format!("0::{slice}/tico-job-a1-8.scope\n"),
        format!("0::{slice}.d/{unit}\n"),
        format!("0::{slice}/nested/{unit}\n"),
        format!("0::/../{WORK_SLICE}/{unit}\n"),
        "1:memory:/x\n".into(),
        String::new(),
    ] {
        let refused = start(&elsewhere, true);
        assert_eq!(refused.exit_code(), Some(NOT_KEPT), "{elsewhere}");
        let optional = start(&elsewhere, false);
        assert!(matches!(optional, JobStart::Unlimited { .. }));
        assert_eq!(optional.exit_code(), None);
    }
    // The right place is not enough. Each limit is read again.
    for (file, good, open) in [
        ("memory.max", "8589934592\n", ["max\n", "", "0\n"]),
        ("memory.swap.max", "0\n", ["max\n", "", "4096\n"]),
        ("pids.max", "16384\n", ["max\n", "", "many\n"]),
    ] {
        for text in open {
            machine.control(&slice, file, text)?;
            assert_eq!(
                start(&inside, true).exit_code(),
                Some(NOT_KEPT),
                "{file} {text:?}"
            );
            assert!(limits.work_bytes().is_err());
        }
        let path = machine.path("cgroup").join(&slice[1..]).join(file);
        fs::remove_file(path)?;
        assert_eq!(
            start(&inside, true).exit_code(),
            Some(NOT_KEPT),
            "no {file}"
        );
        machine.control(&slice, file, good)?;
        assert_eq!(start(&inside, true).exit_code(), None);
    }
    assert!(limits.start_job("a-1", 7, 0, &inside, true).is_err());
    assert!(limits.start_job("--", 7, GIB, &inside, true).is_err());
    let off = machine.with(&[("switch", json!("0"))])?;
    assert_eq!(
        off.start_job("a-1", 7, GIB, &inside, true)?.exit_code(),
        Some(NOT_KEPT)
    );
    Ok(())
}

#[test]
fn a_memory_kill_is_read_from_live_and_finished_scopes() -> Result<()> {
    let own = format!("0::{MANAGER}/app.slice/{RUNNER}\n");
    assert!(in_unit(&own, RUNNER));
    assert!(!in_unit("0::/user.slice/x/tico-bot.service.d\n", RUNNER));
    assert_eq!(oom_kills(&events(1)), 1);
    for none in ["low 0\noom 3\noom_kill 0\n", "oom_kill many\n", ""] {
        assert_eq!(oom_kills(none), 0);
    }
    assert!(
        memory_message(16 * GIB / 10 * 6)
            .starts_with("This turn used more than 9.6 GB of memory and was stopped")
    );

    let machine = Machine::new()?;
    // A record from before this runner must not explain its first failure.
    let stale = machine.failed("tico-turn-a-4100.scope", "oom-kill\n")?;
    let unrelated = machine.failed("another.service", "oom-kill\n")?;
    let limits = machine.limits()?;
    assert!(!stale.exists() && unrelated.exists());
    let scope = limits.launch("a").unwrap();
    let failure = json!({"kind":"turn_failed","error":"Process exited","class":"provider_error",
        "code":"api_error_429","retryable":true,"capacity":true,"limit":true,
        "auth_retry":true,"auth_rejected":true,"resets_at":"2099-01-01T00:00:00Z"});
    let check = |attempt: &str| {
        let mut event = failure.clone();
        let note = scope.explain(attempt, &mut event);
        assert_eq!(note.is_none(), event == failure);
        note.map(|note| (note, event))
    };
    assert!(check("a").is_none());

    // systemd keeps a finished scope until its result has been read.
    let path = machine.failed("tico-turn-a-4100.scope", "exit-code\n")?;
    assert!(check("a").is_none() && !path.exists());
    let path = machine.failed("tico-turn-a-4100.scope", "oom-kill\n")?;
    let (note, event) = check("a").unwrap();
    assert!(!path.exists() && unrelated.exists());
    assert_eq!(note["category"], CATEGORY);
    assert_eq!(note["end_reason"], event["error"]);
    assert_eq!(event["limit"], false);
    // The hub has not said it knows this kind of failure.
    for name in [
        "class",
        "code",
        "retryable",
        "capacity",
        "auth_retry",
        "auth_rejected",
        "resets_at",
    ] {
        assert!(event[name].is_null(), "{name}");
    }
    assert!(check("a").is_none(), "the result was consumed");

    // Another process of the same earlier attempt explains nothing about a
    // later attempt which reuses this one.
    let sibling = format!("{}/tico-turn-a-4199.scope", work());
    machine.control(&sibling, "memory.events", &events(1))?;
    assert!(check("later").is_none());
    let group = format!("{}/{}", work(), scope.request().unit);
    machine.control(&group, "memory.events", &events(0))?;
    assert!(check("later").is_none());
    machine.control(&group, "memory.events", &events(1))?;
    limits.negotiate(true);
    assert_eq!(check("later").unwrap().1["class"], CATEGORY);
    let mut done = json!({"kind":"turn_completed"});
    assert!(scope.explain("later", &mut done).is_none());

    assert!(!limits.job_killed("a"));
    machine.failed("tico-job-a-12.scope", "oom-kill\n")?;
    assert!(limits.job_killed("a") && !limits.job_killed("a"));
    Ok(())
}

#[test]
fn only_a_capable_cloud_machine_is_limited() -> Result<()> {
    let machine = Machine::new()?;
    let limits = machine.limits()?;
    assert_eq!(limits.ceiling(), Some(Ceiling::for_machine(16 * GIB, 8)));
    assert_eq!(
        limits.notices(),
        ["turn limits on: 9.6 GB of memory and 600% CPU per turn"]
    );
    // The absent fixture is the ordinary case for this runner.
    let absent = Config::open(&machine.write("http://127.0.0.1:39009")?)?;
    let absent = Limits::open(&Config {
        integrations: Value::Null,
        ..absent
    })?;
    assert!(!absent.active() && absent.notices().is_empty());
    for changes in [
        vec![("linux", json!(false)), ("switch", json!("1"))],
        vec![("cloud", json!(false))],
        vec![("switch", json!("OFF"))],
        vec![("systemd", json!(false))],
    ] {
        let off = machine.with(&changes)?;
        assert!(!off.active() && off.launch("turn").is_none());
        assert!(off.notices().is_empty(), "{changes:?}");
        assert!(off.work_bytes().is_err() && off.docker_bytes().is_err());
    }
    let forced = [("cloud", json!(false)), ("switch", json!("Yes"))];
    assert!(machine.with(&forced)?.active());
    for (changes, reason) in [
        (
            vec![("systemd", json!(false)), ("switch", json!("1"))],
            "systemd does not run this computer",
        ),
        (vec![("runner_unit", json!("bot"))], "not a systemd service"),
        (vec![("process", json!("1:memory:/x\n"))], "is not in"),
        (
            vec![("process", json!(format!("0::/bare.slice/{RUNNER}\n")))],
            "memory controller is not delegated",
        ),
        (vec![("ram", Value::Null)], "cannot read MemTotal"),
        (vec![("cpu_quota", json!("6"))], "TICO_TURN_CPU_QUOTA=6"),
    ] {
        let limits = machine.with(&changes)?;
        assert!(!limits.active(), "{reason}");
        let notices = limits.notices();
        assert_eq!(notices.len(), 1);
        assert!(notices[0].starts_with("turn_limits_unavailable: "));
        assert!(notices[0].contains(reason), "{notices:?}");
    }
    assert!(machine.with(&[("first_process", json!(0))]).is_err());
    assert!(machine.with(&[("unknown", json!(true))]).is_err());
    Ok(())
}

#[test]
fn docker_and_turns_together_leave_the_system_its_share() -> Result<()> {
    let machine = Machine::new()?;
    let limits = machine.limits()?;
    assert!(limits.docker_bytes().is_err(), "no Docker slice");
    machine.bound(DOCKER_SLICE, 4 * GIB)?;
    assert_eq!(machine.limits()?.docker_bytes(), Ok(4 * GIB));
    // A later change to either slice is noticed.
    machine.bound(DOCKER_SLICE, 7 * GIB)?;
    assert!(limits.docker_bytes().unwrap_err().contains("over 90%"));
    machine.bound(&work(), 2 * GIB)?;
    assert_eq!(limits.work_bytes(), Ok(2 * GIB));
    assert_eq!(limits.docker_bytes(), Ok(7 * GIB));
    machine.bound(&work(), 9 * GIB)?;
    assert_eq!(limits.work_bytes(), Ok(8 * GIB), "never above the plan");

    // Without a usable work slice, each turn still has its own limit.
    for (docker, slice, reason) in [
        (7 * GIB, json!(work()), "did not take its memory limit"),
        (14 * GIB, json!(work()), "leaves under 1 GB"),
        (GIB, json!("/elsewhere.slice"), "has no cgroup"),
        (GIB, json!(format!("/../{WORK_SLICE}")), "not a cgroup path"),
    ] {
        machine.bound(DOCKER_SLICE, docker)?;
        let limits = machine.with(&[("work_slice", slice)])?;
        assert!(limits.active() && limits.work_bytes().is_err());
        assert_eq!(limits.launch("a").unwrap().request().slice, None);
        let notices = limits.notices();
        assert_eq!(notices.len(), 2);
        assert!(notices[1].contains(reason), "{notices:?}");
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn links_cannot_redirect_a_reading() -> Result<()> {
    let machine = Machine::new()?;
    let outside = tempfile::tempdir()?;
    let target = outside.path().join("result");
    fs::write(&target, "oom-kill\n")?;
    fs::write(outside.path().join("memory.events"), events(1))?;
    let limits = machine.limits()?;
    let mut event = json!({"kind":"turn_failed","error":"Process exited"});
    let scope = limits.launch("a").unwrap();
    fs::create_dir_all(machine.path("failed"))?;
    let unit = &scope.request().unit;
    std::os::unix::fs::symlink(&target, machine.path("failed").join(unit))?;
    let group = machine.path("cgroup").join(&work()[1..]).join(unit);
    std::os::unix::fs::symlink(outside.path(), group)?;
    assert!(scope.explain("a", &mut event).is_none());
    assert!(target.exists());
    Ok(())
}

#[derive(Default)]
struct Trace {
    queue: VecDeque<Value>,
    features: Value,
    /// A record left when the hub accepts this attempt's start.
    record: Option<(String, PathBuf, &'static str)>,
    starts: usize,
    events: BTreeMap<String, Vec<Value>>,
    results: BTreeMap<String, Value>,
}

type Shared = Arc<Mutex<Trace>>;

async fn answer(
    State(hub): State<Shared>,
    Route(path): Route<String>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let mut hub = hub.lock().unwrap();
    let parts: Vec<_> = path.split('/').collect();
    Json(match parts.as_slice() {
        ["jobs", "claim"] => {
            // Both turns share a lane. Its release follows parking.
            let busy = body["busy_lanes"].as_array().is_some_and(|l| !l.is_empty());
            let next = if busy { None } else { hub.queue.pop_front() };
            json!({"attempt":next})
        }
        ["attempts", id, "started"] => {
            hub.starts += 1;
            if let Some((_, path, result)) = hub.record.take_if(|row| row.0 == **id) {
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, result).unwrap();
            }
            json!({"started":true})
        }
        ["attempts", _, "start-place"] => json!({"reserved":true}),
        ["attempts", _, "renew"] => json!({"lease_seconds":60}),
        ["attempts", _, "inputs"] => json!({"messages":[]}),
        ["attempts", id, "events"] => {
            let rows = hub.events.entry((*id).to_owned()).or_default();
            for row in body["events"].as_array().unwrap() {
                assert_eq!(row["seq"], rows.len() + 1);
                rows.push(row.clone());
            }
            json!({"ack_seq":rows.len()})
        }
        ["attempts", id, "complete"] => {
            assert!(hub.results.insert((*id).to_owned(), body).is_none());
            json!({"accepted":true})
        }
        _ => json!({}),
    })
}

fn turn(id: &str, case: &str) -> Value {
    json!({"id":id,"bot":"ops","lane":"main","lease_seconds":60,
        "conversation":{"id":"demo"},
        "message":{"id":id,"from_actor":"human:test","body":"reply"},
        "config":{"runtime":"codex","model":"synthetic","synthetic_case":case}})
}

/// Run the shipped command to completion against a loopback hub.
async fn manage(machine: &Machine, trace: Trace) -> Result<(Trace, String)> {
    let hub = Arc::new(Mutex::new(trace));
    let app = Router::new()
        .route("/api/v2/{*path}", post(answer))
        .route(
            "/api/v2/runners/desired",
            get(|State(hub): State<Shared>| async move {
                Json(json!({"features":hub.lock().unwrap().features}))
            }),
        )
        .route(
            "/api/v2/runners/assignments",
            get(|| async { Json(json!([])) }),
        )
        .with_state(hub.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let config = machine.write(&format!("http://{}", listener.local_addr()?))?;
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut command = Command::new(env!("CARGO_BIN_EXE_tico-runner"));
    command
        .env_clear()
        .env("TMPDIR", std::env::temp_dir())
        .current_dir(machine.root.path())
        .arg("--config")
        .arg(config)
        .args(["run", "--once"])
        .kill_on_drop(true);
    let output = timeout(Duration::from_secs(25), command.output()).await;
    server.abort();
    let output = output??;
    let said = String::from_utf8_lossy(&output.stderr).into_owned();
    ensure!(output.status.success(), "unexpected runner status: {said}");
    Ok((std::mem::take(&mut *hub.lock().unwrap()), said))
}

fn notes(trace: &Trace, id: &str) -> Vec<Value> {
    trace.events[id]
        .iter()
        .filter(|row| row["payload"]["category"] == CATEGORY)
        .map(|row| {
            assert_eq!(row["kind"], "diagnostic");
            row["payload"]["end_reason"].clone()
        })
        .collect()
}

fn record(path: &Path, result: &'static str) -> Option<(String, PathBuf, &'static str)> {
    Some(("cold".into(), path.to_owned(), result))
}

#[tokio::test]
async fn managed_failure_reports_its_recorded_memory_kill() -> Result<()> {
    let text = memory_message(16 * GIB / 10 * 6);
    for (result, known) in [("oom-kill", true), ("oom-kill", false), ("exit-code", true)] {
        let machine = Machine::new()?;
        let path = machine.path("failed").join("tico-turn-cold-4100.scope");
        let (trace, said) = manage(
            &machine,
            Trace {
                queue: [turn("cold", "crash")].into(),
                features: json!({"run_failure":true,"turn_memory_limit":known}),
                record: record(&path, result),
                ..Trace::default()
            },
        )
        .await?;
        assert!(said.contains("turn limits on: 9.6 GB"), "{said}");
        assert_eq!(trace.starts, 1);
        assert!(!path.exists(), "the finished scope was read");
        let done = &trace.results["cold"];
        assert_eq!(done["outcome"], "failed");
        assert!(done.get("limited").is_none() && done.get("retryable").is_none());
        if result == "exit-code" {
            assert!(done["text"].as_str().unwrap().contains("Process exited"));
            assert_ne!(done["failure"]["kind"], CATEGORY);
            assert!(notes(&trace, "cold").is_empty());
            continue;
        }
        assert_eq!(done["text"], text);
        assert_eq!(notes(&trace, "cold"), [json!(text)]);
        // An older hub gets the explanation without an unknown kind.
        assert_eq!(done.get("failure").is_some(), known);
        if known {
            assert_eq!(
                done["failure"],
                json!({"kind":CATEGORY,"code":null,"retryable":null,"capacity":false})
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn managed_reuse_blames_only_the_launch_scope() -> Result<()> {
    for (unit, blamed) in [
        ("tico-turn-first-4100.scope", true),
        ("tico-turn-first-4999.scope", false),
    ] {
        let machine = Machine::new()?;
        let group = format!("{}/{unit}", work());
        machine.control(&group, "memory.events", &events(1))?;
        let (trace, _) = manage(
            &machine,
            Trace {
                queue: ["first", "second"]
                    .map(|id| turn(id, "exit-after-start"))
                    .into(),
                features: json!({"run_timings":true}),
                ..Trace::default()
            },
        )
        .await?;
        assert_eq!(trace.results["first"]["outcome"], "completed");
        assert!(notes(&trace, "first").is_empty());
        let done = &trace.results["second"];
        assert_eq!(done["timings"]["warm"], true);
        assert_eq!(done["outcome"], "failed");
        assert_eq!(notes(&trace, "second").len(), usize::from(blamed));
        let text = done["text"].as_str().unwrap();
        assert_eq!(text.contains("9.6 GB of memory"), blamed, "{text}");
        assert_eq!(text.contains("Process exited"), !blamed, "{text}");
    }
    Ok(())
}

#[tokio::test]
async fn managed_memory_kill_is_not_a_quota_fallback() -> Result<()> {
    for killed in [false, true] {
        let machine = Machine::new()?;
        let group = format!("{}/tico-turn-quota-4100.scope", work());
        machine.control(&group, "memory.events", &events(u64::from(killed)))?;
        let mut row = turn("quota", "limit");
        row["config"]["fallback"] =
            json!({"harness":"antigravity","model":"side","synthetic_case":"ok"});
        let (trace, _) = manage(
            &machine,
            Trace {
                queue: [row].into(),
                features: json!({}),
                ..Trace::default()
            },
        )
        .await?;
        let done = &trace.results["quota"];
        assert_eq!(notes(&trace, "quota").len(), usize::from(killed));
        if killed {
            assert_eq!(done["outcome"], "failed");
            assert!(done.get("fallback").is_none() && done.get("limited").is_none());
        } else {
            assert_eq!(done["outcome"], "completed");
            assert_eq!(done["fallback"], "antigravity");
        }
    }
    Ok(())
}
