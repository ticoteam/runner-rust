//! Synthetic upload workload. Run on trusted comparison workers only.

use anyhow::{Result, ensure};
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::{Json, Router, routing::post};
use clap::{Parser, ValueEnum};
use runner_rust::delivery::{Delivery, LIMIT, Receipt, Row, Stream, Upload};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant as Wall};
use tokio::sync::{Mutex, mpsc};
use tokio::time::{Instant, sleep, sleep_until};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum Mode {
    Elapsed,
    Accelerated,
    Simulated,
}

#[derive(Parser)]
struct Args {
    #[arg(long, value_enum, default_value = "elapsed")]
    mode: Mode,
    #[arg(long, value_delimiter = ',', default_value = "1,10,30")]
    turns: Vec<usize>,
    #[arg(long, default_value_t = 2000)]
    deltas: usize,
    #[arg(long, default_value_t = 1)]
    rounds: usize,
    #[arg(long)]
    fixed: bool,
}

#[derive(Default)]
struct Stats {
    arrivals: HashMap<String, Vec<(Row, Instant)>>,
    uploads: Vec<Duration>,
    polls: Vec<Duration>,
}

type Hub = Arc<Mutex<Stats>>;

#[derive(Deserialize)]
struct Body {
    events: Vec<Row>,
}

async fn store(hub: &Hub, attempt: String, events: Vec<Row>, key: &str) -> u64 {
    let start = Instant::now();
    let mut lock = hub.lock().await;
    sleep(Duration::from_micros(3000 + 15 * events.len() as u64)).await;
    let first = events.first().unwrap().seq;
    let last = events.last().unwrap().seq;
    assert_eq!(key, format!("events:{attempt}:{first}:{last}"));
    let rows = lock.arrivals.entry(attempt).or_default();
    for row in events {
        if let Some((stored, _)) = rows.get(row.seq as usize - 1) {
            assert_eq!(&row, stored);
        } else {
            assert_eq!(row.seq as usize, rows.len() + 1);
            rows.push((row, Instant::now()));
        }
    }
    lock.uploads.push(start.elapsed());
    last
}

async fn poll(hub: &Hub) {
    let start = Instant::now();
    let mut lock = hub.lock().await;
    sleep(Duration::from_micros(1500)).await;
    lock.polls.push(start.elapsed());
}

async fn events_http(
    State(hub): State<Hub>,
    Path(attempt): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Body>,
) -> Json<Value> {
    let key = headers["idempotency-key"].to_str().unwrap();
    let seq = store(&hub, attempt, body.events, key).await;
    Json(json!({"ack_seq":seq,"historical":false}))
}

async fn inputs_http(State(hub): State<Hub>) -> Json<Value> {
    poll(&hub).await;
    Json(json!({"messages":[]}))
}

#[derive(Clone)]
struct Transport {
    hub: Hub,
    http: Option<(reqwest::Client, String)>,
}

impl Transport {
    async fn send(&self, u: Upload) -> Result<Receipt> {
        let seq = if let Some((client, url)) = &self.http {
            let body = client
                .post(format!("{url}/attempts/{}/events", u.attempt))
                .header("idempotency-key", u.key)
                .json(&json!({"events":u.events}))
                .send()
                .await?
                .error_for_status()?
                .json::<Value>()
                .await?;
            body["ack_seq"].as_u64().unwrap()
        } else {
            store(&self.hub, u.attempt, u.events, &u.key).await
        };
        Ok(Receipt::Ack(seq))
    }

    async fn pass(&self, id: &str, stream: &Stream) -> Result<()> {
        loop {
            sleep(Duration::from_secs(1)).await;
            stream.flush().await?;
            if let Some((client, url)) = &self.http {
                client
                    .post(format!("{url}/attempts/{id}/inputs"))
                    .json(&json!({}))
                    .send()
                    .await?
                    .error_for_status()?
                    .json::<Value>()
                    .await?;
            } else {
                poll(&self.hub).await;
            }
        }
    }
}

type Step = (&'static str, Value);

fn workload(deltas: usize) -> Vec<Step> {
    let mut steps = vec![("status", json!({"waiting":""}))];
    for n in 0..deltas {
        if n != 0 && n % 400 == 0 {
            for phase in ["started", "completed"] {
                steps.push((
                    "tool",
                    json!({
                        "name":"shell", "phase":phase, "item_id":format!("call_{n}")
                    }),
                ));
            }
        }
        steps.push((
            "delta",
            json!({"text":format!("Acme renewal line {n:05} is on track. ")}),
        ));
    }
    steps.extend([
        (
            "message",
            json!({"text":"Acme's renewal summary is ready.", "final":true}),
        ),
        ("tokens", json!({"input":1200,"output":3400})),
        ("status", json!({"done":true})),
    ]);
    steps
}

#[derive(Clone, Copy)]
struct Stamp {
    emitted: Instant,
    written: Instant,
}

async fn emit(stream: &Stream, steps: Arc<Vec<Step>>, mode: Mode) -> Result<Vec<Stamp>> {
    let count = steps.len();
    let (tx, mut rx) = mpsc::channel(256);
    let producer = tokio::spawn(async move {
        let base = Instant::now();
        for (i, (kind, payload)) in steps.iter().enumerate() {
            if mode != Mode::Accelerated {
                let offset = i.min(count - 3) as u64 * 10;
                sleep_until(base + Duration::from_millis(offset)).await;
            }
            if tx
                .send((kind.to_string(), payload.clone(), Instant::now()))
                .await
                .is_err()
            {
                return;
            }
        }
    });
    let mut stamps = Vec::with_capacity(count);
    while let Some(first) = rx.recv().await {
        let mut batch = vec![first];
        while batch.len() < LIMIT {
            let Ok(next) = rx.try_recv() else { break };
            batch.push(next);
        }
        let mut emitted = Vec::new();
        let events = batch
            .into_iter()
            .map(|(kind, payload, when)| {
                emitted.push(when);
                (kind, payload)
            })
            .collect();
        let (last, written) = stream.append_timed(events).await?;
        stamps.extend(
            emitted
                .into_iter()
                .map(|emitted| Stamp { emitted, written }),
        );
        ensure!(last as usize == stamps.len(), "unexpected local sequence");
    }
    producer.await?;
    ensure!(stamps.len() == count, "producer ended early");
    Ok(stamps)
}

fn percentile(samples: &mut [Duration], percent: usize) -> Option<f64> {
    if samples.is_empty() {
        return None;
    }
    samples.sort_unstable();
    Some(ms(samples[(samples.len() * percent).div_ceil(100) - 1]))
}

fn ms(time: Duration) -> f64 {
    time.as_secs_f64() * 1000.
}

#[derive(Default)]
struct Latency {
    first: Vec<Duration>,
    first_commit: Vec<Duration>,
    control: Vec<Duration>,
    control_commit: Vec<Duration>,
}

impl Latency {
    fn check(&mut self, events: &[(Row, Instant)], stamps: &[Stamp], steps: &[Step]) -> Result<()> {
        ensure!(
            events.len() == steps.len() && stamps.len() == steps.len(),
            "missing rows"
        );
        let mut first = true;
        for (i, ((row, at), stamp)) in events.iter().zip(stamps).enumerate() {
            let (kind, expected) = &steps[i];
            ensure!(
                row.seq == i as u64 + 1 && row.kind == *kind && row.payload == *expected,
                "changed row {}",
                i + 1
            );
            let sent = at.saturating_duration_since(stamp.emitted);
            let committed = at.saturating_duration_since(stamp.written);
            match *kind {
                "delta" if first => {
                    self.first.push(sent);
                    self.first_commit.push(committed);
                    first = false;
                }
                "tokens" | "delta" => {}
                _ if i > 0 => {
                    self.control.push(sent);
                    self.control_commit.push(committed);
                }
                _ => {}
            }
        }
        Ok(())
    }
}

#[cfg(unix)]
fn resources() -> (Option<f64>, Option<u64>) {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
    // SAFETY: getrusage writes one rusage on success. No fields are read on failure.
    let usage = unsafe {
        if libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) != 0 {
            return (None, None);
        }
        usage.assume_init()
    };
    let cpu = |t: libc::timeval| (t.tv_sec as f64 * 1000.) + (t.tv_usec as f64 / 1000.);
    let rss = usage.ru_maxrss as u64 * if cfg!(target_os = "macos") { 1 } else { 1024 };
    (Some(cpu(usage.ru_utime) + cpu(usage.ru_stime)), Some(rss))
}

#[cfg(not(unix))]
fn resources() -> (Option<f64>, Option<u64>) {
    (None, None)
}

async fn measure(args: &Args, turns: usize, round: usize, startup: Option<Wall>) -> Result<Value> {
    let setup = Wall::now();
    let cpu = resources().0;
    let root = tempfile::tempdir()?;
    let delivery = if args.fixed {
        Delivery::benchmark_fixed()
    } else {
        Delivery::default()
    };
    let steps = Arc::new(workload(args.deltas));
    let hub = Hub::default();
    let mut server = None;
    let http = if args.mode == Mode::Simulated {
        None
    } else {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let url = format!("http://{}", listener.local_addr()?);
        let app = Router::new()
            .route("/attempts/{id}/events", post(events_http))
            .route("/attempts/{id}/inputs", post(inputs_http))
            .with_state(hub.clone());
        server = Some(tokio::spawn(
            async move { axum::serve(listener, app).await },
        ));
        Some((
            reqwest::Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(15))
                .build()?,
            url,
        ))
    };
    let transport = Transport {
        hub: hub.clone(),
        http,
    };
    let start_ms = startup.map(|start| ms(start.elapsed()));
    let setup_ms = ms(setup.elapsed());
    let elapsed = Wall::now();
    let clock = Instant::now();
    let mut runs = tokio::task::JoinSet::new();
    for n in 0..turns {
        let d = delivery.clone();
        let path = root.path().to_owned();
        let steps = steps.clone();
        let transport = transport.clone();
        let mode = args.mode;
        runs.spawn(async move {
            if mode != Mode::Accelerated {
                sleep_until(clock + Duration::from_millis(7 * n as u64)).await;
            }
            let id = format!("turn-{n:02}");
            let sender = transport.clone();
            let stream = d.start(path, &id, move |upload| {
                let sender = sender.clone();
                async move { sender.send(upload).await }
            })?;
            let stamps = tokio::select! {
                result = emit(&stream, steps, mode) => result?,
                err = transport.pass(&id, &stream) => return Err(err.unwrap_err()),
            };
            ensure!(
                stream.finish().await? == stamps.len() as u64,
                "incomplete upload"
            );
            Ok::<_, anyhow::Error>((id, stamps))
        });
    }
    let mut records = vec![];
    while let Some(run) = runs.join_next().await {
        records.push(run??);
    }
    let elapsed = elapsed.elapsed();
    let logical = clock.elapsed();
    if let Some(server) = server {
        server.abort();
        let _ = server.await;
    }
    let (end_cpu, rss) = resources();
    let mut stats = hub.lock().await;
    let mut latency = Latency::default();
    for (id, stamps) in records {
        latency.check(&stats.arrivals[&id], &stamps, &steps)?;
    }
    let virtual_clock = args.mode == Mode::Simulated;
    let events = turns * steps.len();
    Ok(json!({
        "mode":format!("{:?}",args.mode).to_ascii_lowercase(),
        "transport":if virtual_clock {"in-process"} else {"loopback-http"},
        "pacer":if args.fixed {"fixed"} else {"adaptive"},
        "round":round, "turns":turns, "deltas_per_turn":args.deltas,
        "events":events, "uploads":stats.uploads.len(),
        "input_polls":stats.polls.len(), "first_samples":latency.first.len(),
        "control_samples":latency.control.len(),
        "uploads_per_turn":stats.uploads.len() as f64 / turns as f64,
        "upload_p95_ms":percentile(&mut stats.uploads,95),
        "input_p95_ms":percentile(&mut stats.polls,95),
        "first_p50_ms":percentile(&mut latency.first,50),
        "first_p95_ms":percentile(&mut latency.first,95),
        "control_p95_ms":percentile(&mut latency.control,95),
        "first_after_commit_p95_ms":percentile(&mut latency.first_commit,95),
        "control_after_commit_p95_ms":percentile(&mut latency.control_commit,95),
        "elapsed_ms":ms(elapsed),
        "simulated_ms":virtual_clock.then(||ms(logical)),
        "wall_events_per_s":events as f64 / elapsed.as_secs_f64(),
        "cpu_ms":cpu.zip(end_cpu).map(|(a,b)| b-a),
        "peak_rss_bytes":rss, "setup_ms":setup_ms, "main_to_ready_ms":start_ms,
        "example_bytes":std::fs::metadata(std::env::current_exe()?)?.len(),
        "verified":true
    }))
}

fn main() -> Result<()> {
    let mut startup = Some(Wall::now());
    let args = Args::parse();
    ensure!(args.deltas > 0 && args.rounds > 0 && args.turns.iter().all(|&n| n > 0));
    let mut builder = if args.mode == Mode::Simulated {
        let mut builder = tokio::runtime::Builder::new_current_thread();
        builder.start_paused(true);
        builder
    } else {
        let mut builder = tokio::runtime::Builder::new_multi_thread();
        builder.worker_threads(4);
        builder
    };
    let runtime = builder.enable_all().build()?;
    for round in 1..=args.rounds {
        for &turns in &args.turns {
            let result = runtime.block_on(async {
                tokio::time::timeout(
                    Duration::from_secs(300),
                    measure(&args, turns, round, startup.take()),
                )
                .await?
            })?;
            println!("{result}");
        }
    }
    Ok(())
}
