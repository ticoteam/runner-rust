use super::{
    SideState,
    sync::{Uploader, moment, text},
};
use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Duration, Utc};
use serde_json::{Value, json};
use std::collections::BTreeSet;

fn ident(value: &Value) -> Option<&str> {
    value.as_str().filter(|s| {
        !s.is_empty() && s.len() <= 80 && s.bytes().all(|b| b == b'_' || b.is_ascii_alphanumeric())
    })
}

fn timestamp(value: &Value) -> Option<DateTime<Utc>> {
    value.as_str().and_then(moment)
}

fn millis(value: &Value) -> Option<i64> {
    let seconds = if value.is_null() {
        0.
    } else {
        value.as_f64().or_else(|| value.as_str()?.parse().ok())?
    };
    seconds
        .is_finite()
        .then(|| (seconds * 1000.).round_ties_even().clamp(0., 86_400_000.) as i64)
}

fn turns(part: &Value) -> Result<Vec<Value>> {
    let Some(rows) = part["utterances"].as_array() else {
        return Ok(Vec::new());
    };
    ensure!(rows.len() <= 10_000, "too many turns");
    let mut turns = Vec::new();
    let mut size = 0;
    for row in rows {
        let words = row["text"].as_str().unwrap_or_default().trim();
        if words.is_empty() {
            continue;
        }
        let len = words.chars().count();
        ensure!(len <= 20_000, "turn too large");
        let (Some(start), Some(end)) = (millis(&row["start"]), millis(&row["end"])) else {
            continue;
        };
        size += len;
        ensure!(size <= 1_000_000, "transcript too large");
        turns.push(
            json!({"text":words, "start_ms":start, "end_ms":end.max(start),
            "speaker":text(&row["speaker_label"],100),"side":text(&row["speaker_side"],40)}),
        );
    }
    Ok(turns)
}

fn activity(kind: &str, id: &str, row: &Value, now: DateTime<Utc>) -> Value {
    let call = kind == "call";
    let started = timestamp(&row[if call { "activity_at" } else { "starts_at" }])
        .or_else(|| timestamp(&row["date_created"]))
        .unwrap_or(now);
    let owner = text(&row["owner_email"], 320).to_lowercase();
    let lead = text(&row["lead_name"], 300);
    let mut context =
        json!({"close_activity_id":id,"close_type":kind,"close_user":owner,"lead_name":lead});
    if let Some(lead_id) = ident(&row["lead_id"]) {
        context["lead_id"] = json!(lead_id);
        context["lead_url"] = json!(format!("https://app.close.com/lead/{lead_id}/"));
    }
    let mut title = text(&row["title"], 300);
    let mut attached = Vec::new();
    let mut event = String::new();
    if call {
        let direction = text(&row["direction"], 40).to_lowercase();
        let name = if lead.is_empty() {
            "an unnamed lead"
        } else {
            &lead
        };
        let label = if direction.is_empty() {
            "call"
        } else {
            &direction
        };
        title = format!("Call with {name} ({label})");
        context["direction"] = json!(direction);
        context["contact_name"] = json!(text(&row["contact_name"], 300));
        context["phone"] = json!(text(&row["remote_phone"], 80));
    } else {
        if title.is_empty() {
            title = format!(
                "Close meeting with {}",
                if lead.is_empty() { "a lead" } else { &lead }
            );
        }
        event = text(&row["provider_calendar_event_id"], 500);
        attached.extend(
            row["attached_call_ids"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(ident)
                .take(20),
        );
    }
    if let Some(fields) = context.as_object_mut() {
        fields.retain(|_, v| v != "");
    }
    json!({"source":"close","resource_type":kind,"external_id":id,"owner_email":owner,
        "title":title.chars().take(300).collect::<String>(), "started":started.to_rfc3339(),
        "context":context, "source_updated_at":timestamp(&row["date_updated"]).unwrap_or(now).to_rfc3339(),
        "calendar_event_id":event,"attached_call_ids":attached})
}

async fn import(
    db: &mut SideState,
    upload: &mut Uploader<'_>,
    kind: &str,
    id: &str,
    row: &Value,
) -> Result<bool> {
    let mut usable = Vec::new();
    if row["status"]
        .as_str()
        .is_some_and(|s| s.eq_ignore_ascii_case("completed"))
    {
        let parts = if kind == "call" {
            std::slice::from_ref(&row["recording_transcript"])
        } else {
            row["transcripts"].as_array().map_or(&[][..], Vec::as_slice)
        };
        for (index, part) in parts.iter().enumerate() {
            let speech = turns(part)?;
            if !speech.is_empty() {
                usable.push((index, part, speech));
            }
        }
    }
    let ends = if kind == "meeting" {
        timestamp(&row["ends_at"])
    } else {
        None
    };
    if usable.is_empty() {
        let created = ends
            .or_else(|| timestamp(&row["date_created"]))
            .unwrap_or(upload.now);
        db.check_close(
            kind,
            id,
            &created.to_rfc3339(),
            Some(&upload.now.to_rfc3339()),
        )?;
        return Ok(false);
    }
    let mut body = activity(kind, id, row, upload.now);
    let started = timestamp(&body["started"]).context("bad start")?;
    let mut changed = false;
    for (index, part, speech) in usable {
        let summary = part["summary_text"].as_str().unwrap_or_default();
        ensure!(summary.chars().count() <= 200_000, "summary too large");
        let duration = ends
            .filter(|end| *end > started)
            .map(|end| (end - started).num_milliseconds())
            .or_else(|| millis(&row["actual_duration"]).filter(|n| *n > 0))
            .or_else(|| millis(&row["duration"]).filter(|n| *n > 0))
            .or_else(|| {
                speech
                    .iter()
                    .filter_map(|turn| turn["end_ms"].as_i64())
                    .max()
            })
            .unwrap_or_default();
        body["ended"] = json!(
            ends.unwrap_or_else(|| started + Duration::milliseconds(duration))
                .to_rfc3339()
        );
        body["duration_ms"] = json!(duration.min(86_400_000));
        body["transcript_index"] = json!(index);
        body["summary_text"] = json!(summary);
        body["turns"] = json!(speech);
        changed |= upload.file(body.clone()).await?;
    }
    db.remove_close(kind, id)?;
    db.import_phase(
        &format!("close-transcripts:{kind}"),
        id,
        Some("finished"),
        None,
    )?;
    Ok(changed)
}

pub(super) async fn run(
    db: &mut SideState,
    upload: &mut Uploader<'_>,
    data: &Value,
) -> Result<Value> {
    let until = upload.now;
    let mut seen = BTreeSet::new();
    let mut imported = 0;
    for kind in ["call", "meeting"] {
        let key = format!("close-transcripts:{kind}");
        let cursor = db
            .import_cursor(&key, None)?
            .as_deref()
            .and_then(moment)
            .unwrap_or(until - Duration::days(30));
        let mut start = cursor.min(until - Duration::days(1));
        let mut rows = Vec::new();
        for row in data[kind].as_array().context("missing activity list")? {
            if let Some(id) = ident(&row["id"]) {
                let created = timestamp(&row["date_created"]).context("missing date")?;
                if (start..=until).contains(&created) {
                    rows.push((created, id, row));
                }
            }
        }
        rows.sort_by_key(|(created, id, _)| (*created, *id));
        let mut rows = rows.into_iter().peekable();
        while start < until {
            let end = (start + Duration::days(1)).min(until);
            let mut count = 0;
            while let Some((_, id, row)) = rows.next_if(|(created, _, _)| *created <= end) {
                count += 1;
                ensure!(count <= 5000, "incomplete pull");
                seen.insert((kind, id));
                imported += usize::from(import(db, upload, kind, id, row).await?);
            }
            db.import_cursor(&key, Some(&cursor.max(end).to_rfc3339()))?;
            start = end;
        }
    }
    for pending in db.close_pending(100)? {
        let kind = pending.resource_type.as_str();
        let id = pending.external_id.as_str();
        if seen.contains(&(kind, id)) {
            continue;
        }
        if moment(&pending.created).is_some_and(|at| until - at > Duration::days(30)) {
            db.remove_close(kind, id)?;
            continue;
        }
        if moment(&pending.last_checked).is_some_and(|at| until - at < Duration::minutes(5)) {
            continue;
        }
        let detail = &data["details"][kind][id];
        if detail["http_status"] == 404 {
            db.remove_close(kind, id)?;
        } else if !detail.is_object() || detail["http_status"].as_u64().is_some_and(|n| n >= 400) {
            db.check_close(kind, id, &pending.created, Some(&until.to_rfc3339()))?;
        } else {
            imported += usize::from(import(db, upload, kind, id, detail).await?);
        }
    }
    Ok(json!({"state":"ok","imported":imported,"pending":db.close_pending(1_000_000)?.len()}))
}
