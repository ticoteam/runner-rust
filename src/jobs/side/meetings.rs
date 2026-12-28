use super::{
    SideState,
    sync::{Fault, Uploader, moment, text},
};
use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Duration, Utc};
use serde_json::{Value, json};
use std::collections::HashSet;

fn turns(rows: &Value) -> Result<Vec<Value>> {
    let mut result: Vec<Value> = Vec::new();
    let mut size = 0;
    for row in rows.as_array().into_iter().flatten() {
        let words = text(&row["text"], 20_000);
        if words.is_empty() {
            continue;
        }
        size += words.chars().count();
        let speaker = text(&row["speaker"], 100);
        let start = row["start_ms"]
            .as_i64()
            .unwrap_or_default()
            .clamp(0, 86_400_000);
        let end = row["end_ms"]
            .as_i64()
            .unwrap_or_default()
            .clamp(start, 86_400_000);
        if let Some(last) = result.last_mut()
            && last["speaker"] == speaker
            && start <= last["end_ms"].as_i64().unwrap_or_default() + 8000
            && last["text"].as_str().unwrap_or_default().chars().count() < 1500
        {
            size += 1;
            last["text"] = json!(format!(
                "{} {words}",
                last["text"].as_str().unwrap_or_default()
            ));
            last["end_ms"] = json!(end.max(last["end_ms"].as_i64().unwrap_or_default()));
        } else {
            result.push(json!({"speaker":speaker,"start_ms":start,"end_ms":end,"text":words}));
        }
        ensure!(
            size <= 1_000_000 && result.len() <= 10_000,
            Fault("bad_response")
        );
    }
    Ok(result)
}

fn meeting(
    source: &str,
    data: &Value,
    row: &Value,
    at: DateTime<Utc>,
    id: &str,
) -> Result<Option<Value>> {
    let owner = text(&row["owner_email"], 320).to_lowercase();
    let mut people = Vec::new();
    let mut known = HashSet::new();
    for person in row["participants"].as_array().into_iter().flatten() {
        let name = if person.is_string() {
            text(person, 120)
        } else {
            text(&person["name"], 120)
        };
        let email = text(&person["email"], 320).to_lowercase();
        let key = if email.is_empty() {
            name.to_lowercase()
        } else {
            email.clone()
        };
        if !key.is_empty() && known.insert(key) {
            people.push(match (email.is_empty(), name.is_empty()) {
                (true, _) => json!(name),
                (_, true) => json!(email),
                _ => json!({"email":email,"name":name}),
            });
        }
    }
    if !owner.is_empty() && known.insert(owner.clone()) {
        people.push(json!(owner));
    }
    people.truncate(100);
    let mut title = text(&row["title"], 300);
    if title.is_empty() {
        title = match source {
            "zoom" => "Zoom meeting",
            "granola" => "Granola meeting",
            _ => "Google Meet",
        }
        .into();
    }
    let mut body = json!({"source":source,"external_id":id,"owner_email":owner,
        "title":title,"participants":people,"started_at":at.to_rfc3339(),
        "media_url":"","context":{}});
    if data["private"].as_bool().unwrap_or(source == "granola") {
        body["private"] = json!(true);
    }
    if let Some(seconds) = row["duration_seconds"]
        .as_f64()
        .filter(|v| *v > 0. && *v <= 86400.)
    {
        body["duration_seconds"] = json!(seconds);
    }
    if source == "zoom" {
        let vtt = row["transcript"].as_str().unwrap_or_default();
        if !vtt.contains("-->") {
            return Ok(None);
        }
        body["format"] = json!("vtt");
        body["transcript"] = json!(vtt);
    } else {
        let transcript = turns(&row["transcript"])?;
        if source == "granola" {
            body["notes"] = json!(text(&row["notes"], 200_000));
        }
        if transcript.is_empty() && body["notes"].as_str().is_none_or(str::is_empty) {
            return Ok(None);
        }
        body["transcript"] = if transcript.is_empty() {
            json!("")
        } else {
            json!(transcript)
        };
    }
    Ok(Some(body))
}

pub(super) async fn run(
    db: &mut SideState,
    upload: &mut Uploader<'_>,
    source: &str,
    data: &Value,
) -> Result<usize> {
    let until = upload.now;
    let lookback = Duration::days(if source == "google-meet" { 30 } else { 365 });
    let window = Duration::days(if source == "granola" { 1 } else { 7 });
    let backfill = data["backfill_days"]
        .as_i64()
        .filter(|d| *d > 0)
        .map(|days| Duration::days(days.min(365)));
    let mut imported = 0;
    for scope in data["scopes"].as_array().context(Fault("bad_response"))? {
        let scope_id = scope["id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .context(Fault("bad_response"))?;
        let key = format!("meetings:{source}:{scope_id}");
        let cursor = db
            .import_cursor(&key, None)?
            .as_deref()
            .and_then(moment)
            .unwrap_or(until - Duration::days(30));
        let since = backfill.map_or(cursor.min(until - Duration::hours(72)), |days| until - days);
        let mut start = since.max(until - lookback);
        let mut hold = until;
        let mut rows = Vec::new();
        for row in scope["records"].as_array().context(Fault("bad_response"))? {
            let at = row["started_at"]
                .as_str()
                .and_then(moment)
                .context(Fault("bad_response"))?;
            if (start..until).contains(&at) {
                rows.push((at, row));
            }
        }
        rows.sort_by_key(|(at, row)| (*at, row["external_id"].as_str()));
        let mut items = rows.into_iter().peekable();
        while start < until {
            let end = (start + window).min(until);
            while let Some((at, row)) = items.next_if(|(at, _)| *at < end) {
                let id = row["external_id"]
                    .as_str()
                    .filter(|id| !id.is_empty())
                    .context(Fault("bad_response"))?;
                let revision = row["revision"].as_str().unwrap_or_default();
                if !revision.is_empty()
                    && db.import_phase(&key, id, None, None)?.as_deref() == Some(revision)
                {
                    continue;
                }
                if row["pending"] == true {
                    if until - at <= Duration::days(7) {
                        hold = hold.min(at);
                    }
                    continue;
                }
                if let Some(body) = meeting(source, data, row, at, id)? {
                    imported += usize::from(upload.file(body).await?);
                    if !revision.is_empty() {
                        db.import_phase(&key, id, Some(revision), None)?;
                    }
                }
            }
            if backfill.is_none() {
                db.import_cursor(&key, Some(&cursor.max(end.min(hold)).to_rfc3339()))?;
            }
            start = end;
        }
    }
    Ok(imported)
}
