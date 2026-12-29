//! Checkout-local preservation and recovery of the short action note.
use super::{Tree, directory, save, text};
use crate::disk_cleanup::rebuildable;
use anyhow::{Context, Result, ensure};
use chrono::Utc;
use serde_json::Value;
use std::{
    fs, io,
    path::{Path, PathBuf},
};

#[cfg(test)]
mod tests;

const HOLDER: &str = ".left-behind";

pub(super) fn reserved(component: &str) -> bool {
    component.eq_ignore_ascii_case(HOLDER)
}

// Plain labels cannot contain the hash marker or the Health note delimiter.
fn label(name: &str) -> String {
    let allowed = |c: char| c.is_ascii_alphanumeric() || "._-".contains(c);
    if name.len() <= 40 && name.chars().all(allowed) {
        return name.to_owned();
    }

    // The public on-disk format uses 32-bit FNV-1a over the original UTF-8.
    let mut fingerprint = 2_166_136_261_u32;
    for &byte in name.as_bytes() {
        fingerprint ^= u32::from(byte);
        fingerprint = fingerprint.wrapping_mul(16_777_619);
    }
    let mut prefix = String::with_capacity(40);
    for ch in name.chars().take(31) {
        prefix.push(if allowed(ch) { ch } else { '_' });
    }
    format!("{prefix}~{fingerprint:08x}")
}

fn location(checkout: &Path) -> Option<(&Path, String)> {
    Some((checkout.parent()?, label(checkout.file_name()?.to_str()?)))
}

fn available(workspace: &Path, checkout: &Path, timestamp: &str) -> Result<PathBuf> {
    let (parent, name) = location(checkout).context("missing checkout name")?;
    parent.strip_prefix(workspace)?;
    for ancestor in parent.ancestors().take_while(|dir| *dir != workspace) {
        ensure!(!rebuildable(ancestor), "rebuildable preservation parent");
    }
    let holder = directory(parent, HOLDER)?;
    let base = format!("{name}-{timestamp}");
    let mut candidate = holder.join(&base);
    let mut counter = 1_u32;
    // All entries, including dangling links, occupy their name.
    loop {
        match candidate.symlink_metadata() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(candidate),
            Err(e) => return Err(e.into()),
            Ok(_) => {
                counter = counter.checked_add(1).context("no preservation slot")?;
                candidate = holder.join(format!("{base}-{counter}"));
            }
        }
    }
}

impl Tree {
    pub(super) fn kept_slot(&self) -> Result<PathBuf> {
        let stamp = Utc::now().format("%Y%m%dT%H%M%SZ").to_string();
        available(&self.repo.workspace, &self.dir, &stamp)
    }

    pub(super) fn record_slot(&mut self, slot: &Path) -> Result<()> {
        let relative = text(slot.strip_prefix(&self.repo.workspace)?)?;
        self.marker.kept_folders.push(relative.to_owned());
        save(&self.file, &self.marker)
    }
}

fn order(suffix: &str) -> Option<(&str, u32)> {
    let (stamp, counter) = suffix.split_once('-').unwrap_or((suffix, "1"));
    let valid = stamp.len() == 16
        && stamp.bytes().enumerate().all(|(index, b)| match index {
            8 => b == b'T',
            15 => b == b'Z',
            _ => b.is_ascii_digit(),
        });
    if !valid || !counter.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((stamp, counter.parse().ok()?))
}

// A crash can leave a real folder on disk before its marker is updated.
// Use the checkout's own sibling directories as the authority for the note.
fn newest(checkout: &Path) -> Option<String> {
    let (parent, name) = location(checkout)?;
    let holder = parent.join(HOLDER);
    if !holder.symlink_metadata().ok()?.is_dir() {
        return None;
    }
    let prefix = format!("{name}-");
    let (_, _, folder) = fs::read_dir(holder)
        .ok()?
        .filter_map(|entry| {
            let entry = entry.ok()?;
            if !entry.file_type().ok()?.is_dir() {
                return None;
            }
            let folder = entry.file_name().into_string().ok()?;
            let (stamp, counter) = order(folder.strip_prefix(&prefix)?)?;
            Some((stamp.to_owned(), counter, folder))
        })
        .max()?;
    Some(format!("{HOLDER}/{folder}"))
}

pub(super) fn annotate(checkout: &Path, input: &Value, answer: &mut Value) {
    let Some(folder) = newest(checkout) else {
        return;
    };
    let mut note = format!("Kept earlier files in {folder}");
    if let Some(previous) = input["restore_source"].as_str().filter(|s| !s.is_empty()) {
        note.push_str("; ");
        note.push_str(previous);
    }
    answer["restore_source"] = Value::String(note.chars().take(100).collect());
}
