use runner_rust::perf::{
    AdmissionCache, Container, Cpu, Diagnostics, Disk, Frame, Memory, MemoryReading, Platform,
    Process, Reports, Resources, Sampler,
};
use serde_json::{Value, json};
use std::time::Duration;

fn seconds(s: u64) -> Duration {
    Duration::from_secs(s)
}

fn report(frame: &Frame) -> Value {
    let mut sampler = Sampler::default();
    assert!(
        sampler
            .sample(Duration::ZERO, 0, &Frame::default())
            .is_none()
    );
    sampler.sample(seconds(60), 3, frame).unwrap()
}

#[test]
fn instant_load_and_interval_reports() {
    let disk = Disk { total: 20, free: 7 };
    let mut frame = Frame {
        at: 100,
        resources: Resources {
            cores: 2,
            load: Some([2.5, 1.04, 0.77]),
            host: Memory {
                total: 3,
                used: 2,
                ..Memory::default()
            },
            ..Resources::default()
        },
        state: Some(disk),
        projects: Some(disk),
        ..Frame::default()
    };
    assert_eq!(
        frame.resources.snapshot(100, 3),
        json!({
            "at":100.0, "running_turns":3, "mem_pct":66.7, "cpu_pct":125.0,
        })
    );
    assert_eq!(
        Resources::default().snapshot(100, 0),
        json!({
            "at":100.0, "running_turns":0, "mem_pct":null, "cpu_pct":null,
        })
    );
    assert_eq!(
        report(&frame),
        json!({
            "at":100.0,"interval_s":60,"active":3,"scope":"host","cpu":0.0,"cores":2,
            "mem_total":3,"mem_used":2,"procs":[],"load":[2.5,1.0,0.8],
            "disk":[{"volume":"state","total_bytes":20,"free_bytes":7}],
        })
    );
    frame.projects.as_mut().unwrap().free -= 1;
    assert_eq!(report(&frame)["disk"][1]["volume"], "projects");
}

#[test]
fn snapshot_opt_in_and_capability() {
    let diag = Diagnostics::default();
    let other = Diagnostics::default();
    diag.set_active(4);
    let start = json!({"thread_id":"fixture"});
    assert_eq!(diag.with_snapshot(start.clone(), true), start);
    for on in [true, false] {
        diag.clone().set_enabled(on);
        assert_eq!(diag.with_snapshot(start.clone(), false), start);
        let m = diag.with_snapshot(start.clone(), true);
        if on {
            assert_eq!(m["thread_id"], "fixture");
            assert_eq!(m["load_snapshot"]["running_turns"], 4);
            assert!(m["load_snapshot"]["at"].as_f64().unwrap() > 0.);
            assert_eq!(m["load_snapshot"].as_object().unwrap().len(), 4);
        } else {
            assert_eq!(m, start);
        }
        assert_eq!(other.with_snapshot(start.clone(), true), start);
    }
}

#[test]
fn swap_by_platform() {
    let mut frame = Frame::default();
    frame.resources.host = Memory {
        total: 8,
        used: 4,
        swap_total: 7,
        swap_used: 6,
    };
    for platform in [Platform::Linux, Platform::Mac] {
        let mac = matches!(platform, Platform::Mac);
        frame.resources.platform = platform;
        let row = report(&frame);
        assert_eq!(row["load_swap_total"], 7);
        assert_eq!(row["load_swap_used"], 6);
        if mac {
            assert!(row.get("swap_total").is_none() && row.get("swap_used").is_none());
        } else {
            assert_eq!(row["swap_total"], 7);
            assert_eq!(row["swap_used"], 6);
        }
    }
    assert!(report(&Frame::default()).get("load_swap_total").is_none());
}

#[test]
fn executable_groups_and_ranking() {
    let mut frame = Frame {
        processes: vec![
            Process::new(1, 0, 18_000, 3, "fixture/bin/worker one"),
            Process::new(2, 0, 18_000, 4, "workerone"),
            Process::new(3, 0, 50, 20, "resident"),
            Process::new(4, 0, 0, 17, &"+._-".repeat(15)),
            Process::new(5, 0, 0, 99, "!@#"),
        ],
        ..Frame::default()
    };
    let sample = report(&frame);
    assert_eq!(
        sample["procs"],
        json!([
            {"name":"workerone", "cpu":60.0, "count":2, "mem":7},
            {"name":"resident", "cpu":0.1, "count":1, "mem":20},
            {"name":"+._-".repeat(10), "cpu":0.0, "count":1, "mem":17},
        ])
    );
    frame.processes = (0..13)
        .rev()
        .map(|n| {
            Process::new(
                n,
                0,
                if n < 9 { 600 } else { 599 },
                u64::from(n),
                &format!("w{n:02}"),
            )
        })
        .collect();
    let sample = report(&frame);
    let names: Vec<_> = sample["procs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "w00", "w01", "w02", "w03", "w04", "w05", "w06", "w07", "w12", "w11", "w10", "w09"
        ]
    );
}

#[test]
fn linux_counters_and_pressure() {
    let stat = "94 (a (test) job) S 3 0 0 0 0 0 0 0 0 0 80 20 0 0 0 0 1 0 42 0 11";
    assert!(Process::linux(94, &stat.replace("S 3", "S bad"), 100, 1024).is_none());
    assert!(Process::linux(94, "94 (broken", 100, 1024).is_none());
    let mut frame = Frame {
        processes: vec![Process::linux(94, stat, 100, 1024).unwrap()],
        ..Frame::default()
    };
    let mut sampler = Sampler::default();
    assert!(sampler.sample(seconds(0), 0, &frame).is_none());
    frame.processes = vec![Process::new(94, 42, 16_000, 1, "job")];
    assert_eq!(
        sampler.sample(seconds(60), 1, &frame).unwrap()["cpu"],
        json!(25.0)
    );
    frame.processes = vec![Process::linux(94, stat, 100, 1024).unwrap()];
    assert_eq!(
        report(&frame)["procs"][0],
        json!({"name":"atestjob","cpu":1.7,"count":1,"mem":11264})
    );
    assert_eq!(
        Cpu::linux("cpu 10 2 8 70 7 1 1 1 20 20"),
        Some(Cpu {
            busy: 23,
            total: 100
        })
    );
    assert_eq!(Cpu::linux("cpu0 1 2 3 4"), None);
    assert_eq!(Cpu::linux("cpu 1 2 3"), None);
    let mem = Memory::linux(
        "MemFree: 1 kB\nMemTotal: 20 kB\nMemAvailable: 5 kB\nSwapTotal: 9 kB\nSwapFree: 3 kB",
    );
    assert_eq!(
        mem,
        Memory {
            total: 20480,
            used: 15360,
            swap_total: 9216,
            swap_used: 6144
        }
    );
    assert_eq!(Memory::linux("MemTotal: 8 kB\nMemFree: 3 kB").used, 5120);
    let psi = "some avg10=3.74 avg300=0.1\nfull avg10=2.0 avg300=0.56";
    let r = &mut frame.resources;
    r.io_pressure = psi.into();
    r.memory_pressure = psi.into();
    assert_eq!(r.reading().psi_some10, Some(3.74));
    assert_eq!(r.io_psi(), Some(0.56));
    for invalid in [
        "full avg10=1",
        "some avg10=NaN",
        "some avg10=-1",
        "some avg10=101",
    ] {
        r.memory_pressure = invalid.into();
        assert_eq!(r.reading().psi_some10, None);
    }
    r.memory_pressure = "some avg10=0.00".into();
    assert_eq!(r.reading().psi_some10, Some(0.));
    r.platform = Platform::Sandbox;
    assert_eq!(r.reading().psi_some10, None);
    assert_eq!(r.io_psi(), None);
}

#[test]
fn mac_counters_and_pages() {
    let mut frame = Frame {
        processes: vec![Process::mac("35 1 128 1:02.50 fixture/bin/Example Helper").unwrap()],
        ..Frame::default()
    };
    assert!(Process::mac("35 invalid 128 1:02.50 helper").is_none());
    frame.resources.cores = 2;
    assert_eq!(
        report(&frame)["procs"][0],
        json!({
            "name":"ExampleHelper","cpu":104.2,"mem":131072,"count":1,
        })
    );
    let mut sampler = Sampler::default();
    assert!(sampler.sample(seconds(0), 0, &frame).is_none());
    frame.processes = vec![Process::mac("35 1 128 1-00:00:01 helper").unwrap()];
    let row = sampler
        .sample(Duration::from_millis(86_338_500), 0, &frame)
        .unwrap();
    assert_eq!(row["cpu"], json!(50.0));
    let vm = "vm (page size of 16384 bytes)\nPages purgeable: 2.\nAnonymous pages: 7.\nPages wired down: 4.\nPages occupied by compressor: 1.\nFile-backed pages: 400.";
    let mem = Memory::mac(1 << 30, vm, "total = 16.00M used = 1.50M free = 14.50M");
    assert_eq!(mem.used, 10 * 16384);
    assert_eq!((mem.swap_total, mem.swap_used), (16 * 1_048_576, 1_572_864));
}

#[test]
fn baseline_resets_and_cpu_precedence() {
    let mut sampler = Sampler::default();
    let mut frame = Frame {
        processes: vec![Process::new(1, 0, 7_000, 3, "fixture")],
        cpu: Some(Cpu {
            total: 100,
            busy: 10,
        }),
        ..Frame::default()
    };
    assert!(sampler.sample(seconds(0), 0, &frame).is_none());
    assert!(sampler.sample(seconds(0), 0, &frame).is_none());
    frame.processes = vec![Process::new(1, 1, 15_000, 3, "fixture")];
    frame.cpu = Some(Cpu {
        total: 200,
        busy: 80,
    });
    let next = sampler.sample(seconds(60), 1, &frame).unwrap();
    assert_eq!(next["cpu"], json!(70.0));
    assert_eq!(next["procs"][0]["cpu"], json!(25.0));
    frame.processes = vec![Process::new(1, 1, 0, 3, "fixture")];
    assert_eq!(
        sampler.sample(seconds(120), 0, &frame).unwrap()["cpu"],
        json!(0.0)
    );
    frame.processes = vec![Process::new(1, 1, 200_000, 3, "fixture")];
    assert_eq!(
        sampler.sample(seconds(180), 0, &frame).unwrap()["cpu"],
        json!(100.0)
    );
}

#[test]
fn separate_container_scopes() {
    let docker = |limit, quota, usage| {
        Platform::Docker(Container::parse(
            limit,
            "230",
            "inactive_file 30",
            "some avg10=15.29",
            quota,
            usage,
        ))
    };
    let mut frame = Frame {
        resources: Resources {
            platform: docker("500", "50000 100000", "usage_usec 0"),
            cores: 2,
            host: Memory {
                total: 1000,
                used: 700,
                ..Memory::default()
            },
            memory_pressure: "some avg10=5.53".into(),
            io_pressure: "full avg300=2.08".into(),
            ..Resources::default()
        },
        ..Frame::default()
    };
    let mut sampler = Sampler::default();
    assert!(sampler.sample(seconds(0), 0, &frame).is_none());
    assert_eq!(
        frame.resources.reading(),
        MemoryReading {
            mem_pct: Some(40.),
            psi_some10: Some(15.29)
        }
    );
    frame.resources.platform = docker("500", "50000 100000", "usage_usec 12000000");
    let row = sampler.sample(seconds(60), 0, &frame).unwrap();
    assert_eq!(row["scope"], "container");
    assert_eq!(row["memory_scope"], "container");
    assert_eq!(row["cpu"], json!(40.0));
    assert_eq!(row["mem_total"], 500);
    assert_eq!(row["mem_used"], 200);
    assert_eq!(row["mem_psi"], json!(15.3));
    assert_eq!(row["io_psi"], json!(2.1));
    frame.resources.platform = docker("max", "max 100000", "usage_usec 24000000");
    let row = sampler.sample(seconds(120), 0, &frame).unwrap();
    assert_eq!(row["scope"], "container");
    assert_eq!(row["memory_scope"], "host");
    assert_eq!(row["cpu"], json!(10.0));
    assert_eq!(row["mem_used"], 700);
    assert_eq!(row["mem_psi"], json!(5.5));
    frame.resources.platform = docker("1000", "", "");
    assert_eq!(report(&frame)["scope"], "host");
    frame.resources.platform = docker("150", "", "");
    assert_eq!(report(&frame)["mem_used"], 150);
}

#[test]
fn admission_has_its_own_one_second_cache() {
    let cache = AdmissionCache::default();
    let first = MemoryReading {
        mem_pct: Some(71.),
        psi_some10: None,
    };
    assert_eq!(cache.get(seconds(0), || first), first);
    assert_eq!(cache.get(Duration::from_millis(999), || panic!()), first);
    assert_eq!(
        cache.get(seconds(1), MemoryReading::default),
        MemoryReading::default()
    );
}

#[test]
fn report_retry_order_and_rejected_batches() {
    for status in [200, 204, 409, 422] {
        let mut queue = Reports::default();
        assert!(queue.tick(seconds(0), 0, Frame::default).is_none());
        for minute in 1..=12 {
            let now = seconds(minute * 60);
            let post = queue.tick(now, minute as usize, Frame::default).unwrap();
            let rows = post["samples"].as_array().unwrap();
            assert_eq!(rows.len(), minute.min(10) as usize);
            assert_eq!(
                rows.first().unwrap()["active"],
                minute.saturating_sub(9).max(1)
            );
            assert_eq!(rows.last().unwrap()["active"], minute);
            queue.finish(
                now,
                if minute == 12 {
                    status
                } else if minute % 2 == 0 {
                    0
                } else {
                    503
                },
            );
        }
        let post = queue.tick(seconds(13 * 60), 0, Frame::default).unwrap();
        assert_eq!(post["samples"].as_array().unwrap().len(), 1);
        queue.finish(seconds(13 * 60), 429);
        queue.reset();
        assert!(queue.tick(seconds(14 * 60), 0, Frame::default).is_none());
        let post = queue.tick(seconds(15 * 60), 0, Frame::default).unwrap();
        assert_eq!(post["samples"].as_array().unwrap().len(), 1);
    }
}

#[test]
fn unsupported_endpoint_suspends_sampling_and_requires_new_baseline() {
    for status in [404, 405] {
        let mut queue = Reports::default();
        assert!(queue.tick(seconds(0), 0, Frame::default).is_none());
        assert!(queue.tick(seconds(60), 0, Frame::default).is_some());
        queue.finish(seconds(60), status);
        assert!(queue.tick(seconds(659), 0, || panic!()).is_none());
        assert!(queue.tick(seconds(660), 0, Frame::default).is_none());
        let post = queue.tick(seconds(720), 1, Frame::default).unwrap();
        assert_eq!(post["samples"].as_array().unwrap().len(), 1);
    }
}

#[tokio::test(start_paused = true)]
async fn loopback_reports_one_interval_then_cancels_a_stalled_post() {
    use axum::{Json, Router, routing::post};
    use runner_rust::hub::Hub;
    use tokio::{
        net::TcpListener,
        sync::{mpsc, watch},
        time,
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hub = Hub::new(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
    let (send, mut receive) = mpsc::unbounded_channel();
    let route = post(move |Json(body): Json<Value>| async move {
        send.send(body).unwrap();
        std::future::pending::<()>().await
    });
    let router = Router::new().route("/api/v2/runners/performance", route);
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let (stop, rx) = watch::channel(false);
    let diag = Diagnostics::default();
    let worker = tokio::spawn(diag.clone().run(hub, rx));
    time::sleep(seconds(120)).await;
    assert!(receive.try_recv().is_err());
    diag.set_enabled(true);
    diag.set_active(7);
    time::sleep(seconds(30)).await;
    diag.set_enabled(true);
    time::sleep(seconds(29)).await;
    assert!(receive.try_recv().is_err());
    time::advance(seconds(2)).await;
    time::resume();
    let body = time::timeout(seconds(3), receive.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(body["samples"].as_array().unwrap().len(), 1);
    let row = &body["samples"][0];
    assert_eq!(row["active"], 7);
    assert_eq!(row["cpu"], json!(25.0));
    assert_eq!(row["procs"][0]["name"], "synthetic-runner");
    stop.send(true).unwrap();
    time::timeout(seconds(2), worker).await.unwrap().unwrap();
    server.abort();
}
