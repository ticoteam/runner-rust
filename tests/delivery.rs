use anyhow::{Result, bail};
use runner_rust::delivery::{BODY_BYTES, Delivery, LeaseLost, Receipt, Row, Upload};
use serde_json::json;
use std::fs::OpenOptions;
use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tempfile::tempdir;
use tokio::sync::Notify;
use tokio::time::{Instant, timeout};

fn ack(upload: Upload) -> impl Future<Output = Result<Receipt>> {
    std::future::ready(Ok(Receipt::Ack(upload.events.last().unwrap().seq)))
}

#[derive(Default)]
struct Store {
    rows: Vec<Row>,
    calls: Vec<(String, Instant)>,
}

impl Store {
    fn commit(&mut self, upload: Upload) -> u64 {
        let begin = upload.events.first().unwrap().seq;
        let end = upload.events.last().unwrap().seq;
        assert_eq!(
            upload.key,
            format!("events:{}:{begin}:{end}", upload.attempt)
        );
        for row in upload.events {
            let i = row.seq as usize - 1;
            if i == self.rows.len() {
                self.rows.push(row);
            } else {
                assert_eq!(self.rows[i], row);
            }
        }
        end
    }
}

#[tokio::test(start_paused = true)]
async fn unavailable_then_lost_reply_retry_after_one_second_with_matching_content() -> Result<()> {
    check_retry(Delivery::default(), Duration::from_secs(1)).await
}

#[tokio::test(start_paused = true)]
async fn configured_delay_applies_to_each_upload_retry() -> Result<()> {
    let delivery = Delivery::with_retry_ms(37_u32.try_into()?);
    check_retry(delivery, Duration::from_millis(37)).await
}

async fn check_retry(delivery: Delivery, expected: Duration) -> Result<()> {
    let dir = tempdir()?;
    let db = Arc::new(Mutex::new(Store::default()));
    let out = db.clone();
    let stream = delivery.start(dir.path(), "retry", move |upload| {
        let db = out.clone();
        async move {
            let mut db = db.lock().unwrap();
            db.calls.push((upload.key.clone(), Instant::now()));
            if db.calls.len() == 1 {
                bail!("busy");
            }
            let seq = db.commit(upload);
            if db.calls.len() == 2 {
                bail!("lost answer");
            }
            Ok(Receipt::Ack(seq))
        }
    })?;
    stream.append("status", json!({"waiting":""})).await?;
    assert_eq!(stream.finish().await?, 1);
    let db = db.lock().unwrap();
    assert_eq!(db.rows.len(), 1);
    assert_eq!(db.calls.len(), 3);
    for pair in db.calls.windows(2) {
        assert_eq!(pair[0].0, pair[1].0);
        let delay = pair[1].1 - pair[0].1;
        assert!((expected..=expected + Duration::from_millis(2)).contains(&delay));
    }
    Ok(())
}

#[tokio::test]
async fn recovery_preserves_inflight_range_later_writes_and_next_sequence() -> Result<()> {
    let dir = tempdir()?;
    let delivery = Delivery::default();
    let db = Arc::new(Mutex::new(Store::default()));
    let arrived = Arc::new(Notify::new());
    let stream = delivery.start(dir.path(), "a1", {
        let db = db.clone();
        let arrived = arrived.clone();
        move |upload| {
            db.lock().unwrap().commit(upload);
            arrived.notify_one();
            std::future::pending()
        }
    })?;
    assert!(delivery.start(dir.path(), "a1", ack).is_err());
    stream.append("delta", json!({"text":"one"})).await?;
    timeout(Duration::from_secs(5), arrived.notified()).await?;
    stream.append("message", json!({"text":"two"})).await?;
    stream.abort().await;

    // A process killed while writing the next record can leave an incomplete tail.
    let path = dir.path().join("delivery/a1.jsonl");
    OpenOptions::new()
        .append(true)
        .open(path)?
        .write_all(br#"{"Append":["#)?;
    let restart = Delivery::default();
    restart
        .recover(dir.path(), {
            let db = db.clone();
            move |upload| {
                let mut db = db.lock().unwrap();
                db.calls.push((upload.key.clone(), Instant::now()));
                std::future::ready(Ok(Receipt::Ack(db.commit(upload))))
            }
        })
        .await?;
    {
        let db = db.lock().unwrap();
        assert_eq!(db.rows.len(), 2);
        assert_eq!(db.calls[0].0, "events:a1:1:1");
        assert_eq!(db.calls[1].0, "events:a1:2:2");
        assert_eq!(db.rows[1].payload["text"], "two");
    }
    restart
        .recover(dir.path(), |_| async {
            panic!("acknowledged row replayed")
        })
        .await?;
    let stream = restart.start(dir.path(), "a1", ack)?;
    assert_eq!(stream.append("status", json!({"done":true})).await?, 3);
    assert_eq!(stream.finish().await?, 3);
    Ok(())
}

#[tokio::test]
async fn closing_fixes_the_last_sequence_before_the_hub_answers() -> Result<()> {
    let dir = tempdir()?;
    let answer = Arc::new(Notify::new());
    let stream = Delivery::default().start(dir.path(), "a", {
        let answer = answer.clone();
        move |upload| {
            let answer = answer.clone();
            async move {
                answer.notified().await;
                ack(upload).await
            }
        }
    })?;
    let rows = vec![("delta".into(), json!(1)), ("message".into(), json!(2))];
    stream.append_batch(rows).await?;
    let draining = stream.close().await;
    assert_eq!(draining.last_seq(), 2);
    answer.notify_one();
    draining.finish().await?;

    // Dropping a closed stream leaves its rows for recovery.
    let stream = Delivery::default().start(dir.path(), "b", |_| std::future::pending())?;
    stream.append("status", json!({})).await?;
    let draining = stream.close().await;
    assert_eq!(draining.last_seq(), 1);
    drop(draining);
    let replay = async {
        loop {
            match Delivery::default().start(dir.path(), "b", ack) {
                Ok(stream) => break stream.finish().await,
                Err(_) => tokio::time::sleep(Duration::from_millis(5)).await,
            }
        }
    };
    assert_eq!(timeout(Duration::from_secs(5), replay).await??, 1);
    Ok(())
}

#[tokio::test]
async fn corrupt_record_and_unsafe_names_fail_closed() -> Result<()> {
    let dir = tempdir()?;
    let d = Delivery::default();
    for name in ["", ".", "..", "../a", "a/b", "a\\b", "a\nb"] {
        assert!(d.start(dir.path(), name, ack).is_err());
    }
    d.start(dir.path(), "a", ack)?.finish().await?;
    let path = dir.path().join("delivery/a.jsonl");
    std::fs::write(path, b"{\"Ack\":1}\n")?;
    assert!(d.recover(dir.path(), ack).await.is_err());
    Ok(())
}

#[tokio::test]
async fn lease_loss_is_terminal_and_does_not_block_other_recovery() -> Result<()> {
    let dir = tempdir()?;
    let d = Delivery::default();
    let stream = d.start(dir.path(), "a", |_| async { Ok(Receipt::Lost) })?;
    stream.append("tool", json!({})).await?;
    assert!(stream.finish().await.unwrap_err().is::<LeaseLost>());
    assert!(matches!(d.start(dir.path(), "a", ack), Err(e) if e.is::<LeaseLost>()));
    let stream = d.start(dir.path(), "b", |_| std::future::pending())?;
    stream.append("status", json!({})).await?;
    stream.abort().await;
    d.recover(dir.path(), |upload| {
        assert_eq!(upload.attempt, "b");
        ack(upload)
    })
    .await?;
    Ok(())
}

#[tokio::test]
async fn backpressure_precedes_commit_abort_preserves_every_accepted_row() -> Result<()> {
    let dir = tempdir()?;
    let d = Delivery::default();
    let started = Arc::new(Notify::new());
    let stream = d.start(dir.path(), "a", {
        let started = started.clone();
        move |_| {
            started.notify_one();
            std::future::pending()
        }
    })?;
    stream.append("status", json!({})).await?;
    timeout(Duration::from_secs(5), started.notified()).await?;
    for seq in 2..=33 {
        assert_eq!(stream.append("delta", json!({"n":seq})).await?, seq);
    }
    assert!(
        timeout(Duration::from_millis(20), stream.append("delta", json!({})))
            .await
            .is_err()
    );
    stream.abort().await;
    assert_eq!(d.active(), 0);
    let replay = d.start(dir.path(), "a", ack)?;
    assert_eq!(replay.finish().await?, 33);
    Ok(())
}

#[tokio::test]
async fn body_budget_and_413_split_keep_order() -> Result<()> {
    let dir = tempdir()?;
    let db = Arc::new(Mutex::new(Store::default()));
    let stream = Delivery::default().start(dir.path(), "large", {
        let db = db.clone();
        move |upload| {
            let bytes = serde_json::to_vec(&json!({"events":upload.events}))
                .unwrap()
                .len();
            assert!(bytes <= BODY_BYTES);
            let mut db = db.lock().unwrap();
            db.calls.push((upload.key.clone(), Instant::now()));
            std::future::ready(Ok(if bytes > 450_000 {
                Receipt::TooLarge
            } else {
                Receipt::Ack(db.commit(upload))
            }))
        }
    })?;
    let rows = (0..10).map(|n| ("delta".into(), json!({"n":n, "text":"x".repeat(200_000)})));
    stream.append_batch(rows.collect()).await?;
    assert_eq!(stream.finish().await?, 10);
    let db = db.lock().unwrap();
    assert_eq!(db.calls[0].0, "events:large:1:8");
    assert_eq!(db.calls[1].0, "events:large:1:4");
    assert_eq!(db.calls[2].0, "events:large:1:2");
    assert_eq!(db.rows.len(), 10);
    Ok(())
}

#[tokio::test]
async fn invalid_ack_and_single_oversize_leave_rows_pending() -> Result<()> {
    let dir = tempdir()?;
    let d = Delivery::default();
    for bad in [Receipt::Ack(0), Receipt::Ack(2), Receipt::TooLarge] {
        let stream = d.start(dir.path(), "a", move |_| async move { Ok(bad) })?;
        if matches!(bad, Receipt::Ack(0)) {
            stream.append("status", json!({})).await?;
        }
        assert!(stream.finish().await.is_err());
    }
    assert_eq!(d.start(dir.path(), "a", ack)?.finish().await?, 1);
    Ok(())
}

#[tokio::test]
async fn legacy_hub_retry_only_strips_planned_drain() -> Result<()> {
    let dir = tempdir()?;
    let stream = Delivery::default().start(dir.path(), "a", |u| async move {
        assert_eq!(u.key, "events:a:1:1");
        let body = &u.events[0].payload;
        if body.get("planned_drain").is_some() {
            Ok(Receipt::LegacyDrain)
        } else {
            assert_eq!(*body, json!({"reason":"restart"}));
            Ok(Receipt::Ack(1))
        }
    })?;
    stream
        .append("status", json!({"planned_drain":true,"reason":"restart"}))
        .await?;
    assert_eq!(stream.flush().await?, 1);
    assert_eq!(stream.finish().await?, 1);
    Ok(())
}

#[tokio::test]
async fn partial_ack_and_concurrent_publishers_do_not_skip_rows() -> Result<()> {
    let dir = tempdir()?;
    let stream = Delivery::default().start(dir.path(), "a", |u| async move {
        Ok(Receipt::Ack(u.events[0].seq))
    })?;
    stream
        .append_batch(vec![("delta".into(), json!(1)), ("delta".into(), json!(2))])
        .await?;
    let (a, b) = tokio::join!(
        stream.append("tool", json!({})),
        stream.append("status", json!({}))
    );
    let mut seqs = [a?, b?];
    seqs.sort_unstable();
    assert_eq!(seqs, [3, 4]);
    assert_eq!(stream.flush().await?, 4);
    assert_eq!(stream.finish().await?, 4);
    Ok(())
}
