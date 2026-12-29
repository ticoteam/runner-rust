//! Redaction for synthetic fixture data. Each owner explicitly supplies its
//! markers. Do not consult process state or retain a global history.
mod patterns;

use patterns::Forms;
use serde_json::Value;
use std::{
    borrow::Cow,
    collections::{BTreeSet, VecDeque},
    io::{self, Read},
    sync::OnceLock,
};

const MASK: &str = "••••";
const FIXTURE_MASK: &str = "[redacted]";
const FILE_LIMIT: u64 = 50_000_000;

#[derive(PartialEq, Eq, Debug)]
pub enum FileDecision {
    Clean,
    Omit,
    Replace(Vec<u8>),
}

#[derive(Default)]
pub struct Redactor {
    markers: BTreeSet<String>,
    numbers: VecDeque<String>,
    cache: OnceLock<Forms>,
}

fn ordinary(value: &str) -> bool {
    if value.chars().take(8).count() < 8
        || matches!(
            value.to_ascii_lowercase().as_str(),
            "localhost"
                | "127.0.0.1"
                | "production"
                | "development"
                | "password"
                | "username"
                | "disabled"
                | "undefined"
                | "identity"
                | "anonymous"
                | "internal"
                | "external"
                | "standard"
        )
    {
        return false;
    }
    let mut distinct = BTreeSet::new();
    value
        .chars()
        .any(|ch| distinct.insert(ch) && distinct.len() >= 3)
}

impl Redactor {
    pub fn new<'a>(values: impl IntoIterator<Item = &'a str>) -> Self {
        let mut result = Self::default();
        for value in values {
            result.add(value);
        }
        result
    }

    fn insert(&mut self, value: &str) {
        if !value.is_empty() && self.markers.insert(value.to_owned()) {
            self.cache.take();
        }
    }

    pub fn add(&mut self, value: &str) {
        let value = value.trim();
        if ordinary(value) {
            self.insert(value);
            if !value.contains('\n')
                && let Some((_, suffix)) = value.split_once(':')
                && ordinary(suffix)
            {
                self.insert(suffix);
            }
        }
    }

    /// An explicitly typed fixture value may be short or repetitive.
    pub fn typed(&mut self, value: &str) {
        self.add(value);
        let value = value.trim();
        if !value.contains('\n') && value.chars().take(4).count() == 4 {
            self.insert(value);
        }
    }

    /// Only complete ASCII digit runs in logs are eligible for masking.
    pub fn number(&mut self, value: &str) {
        let value = value.trim();
        if value.len() >= 6 && value.bytes().all(|b| b.is_ascii_digit()) {
            self.numbers.retain(|old| old != value);
            self.numbers.push_back(value.to_owned());
            if self.numbers.len() > 32 {
                self.numbers.pop_front();
            }
        }
    }

    pub fn browser_values(&self) -> impl Iterator<Item = &str> {
        self.markers.iter().chain(&self.numbers).map(String::as_str)
    }

    pub fn matcher_memory_bytes(&self) -> usize {
        self.forms().memory_usage()
    }

    fn forms(&self) -> &Forms {
        self.cache.get_or_init(|| Forms::new(&self.markers))
    }

    fn mask_numbers<'a>(&self, bytes: Cow<'a, [u8]>) -> Cow<'a, [u8]> {
        if self.numbers.is_empty() {
            return bytes;
        }
        let mut out = Vec::new();
        let mut copied = 0;
        let mut offset = 0;
        for part in bytes.chunk_by(|a, b| a.is_ascii_digit() == b.is_ascii_digit()) {
            if part[0].is_ascii_digit() && self.numbers.iter().any(|n| n.as_bytes() == part) {
                out.extend_from_slice(&bytes[copied..offset]);
                out.extend_from_slice(MASK.as_bytes());
                copied = offset + part.len();
            }
            offset += part.len();
        }
        if copied == 0 {
            return bytes;
        }
        out.extend_from_slice(&bytes[copied..]);
        Cow::Owned(out)
    }

    pub fn text<'a>(&self, line: &'a str) -> Cow<'a, str> {
        let data = self.forms().text.replace(line.as_bytes(), MASK);
        match self.mask_numbers(data) {
            Cow::Borrowed(_) => Cow::Borrowed(line),
            Cow::Owned(masked) => Cow::Owned(String::from_utf8(masked).unwrap()),
        }
    }

    pub fn bytes(&self, input: &[u8]) -> Vec<u8> {
        let forms = self.forms();
        let narrow = forms.wide.replace(input, MASK);
        self.mask_numbers(forms.text.replace(&narrow, MASK))
            .into_owned()
    }

    /// Preserve keys, numbers and the original allocation for a clean tree.
    pub fn json<'a>(&self, value: &'a Value) -> Cow<'a, Value> {
        let mut result = Cow::Borrowed(value);
        match value {
            Value::String(text) => {
                if let Cow::Owned(masked) = self.text(text) {
                    result = Cow::Owned(Value::String(masked));
                }
            }
            Value::Array(items) => {
                for (i, child) in items.iter().enumerate() {
                    if let Cow::Owned(replacement) = self.json(child) {
                        result.to_mut()[i] = replacement;
                    }
                }
            }
            Value::Object(map) => {
                for (key, child) in map {
                    if let Cow::Owned(replacement) = self.json(child) {
                        result.to_mut()[key] = replacement;
                    }
                }
            }
            _ => {}
        }
        result
    }

    /// Decide only. The caller owns the input, and this module never writes
    /// checkout files. Coalesce short reads so boundaries cannot hide a hit.
    pub fn file(&self, input: impl Read) -> io::Result<FileDecision> {
        let mut bytes = Vec::new();
        input.take(FILE_LIMIT + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > FILE_LIMIT {
            return Ok(FileDecision::Omit);
        }
        if !self.forms().contains_marker(&bytes) {
            return Ok(FileDecision::Clean);
        }
        if bytes[..bytes.len().min(8000)].contains(&0)
            || bytes.starts_with(&[0xff, 0xfe])
            || bytes.starts_with(&[0xfe, 0xff])
            || self.forms().wide.contains(&bytes)
        {
            return Ok(FileDecision::Omit);
        }
        let masked = self.bytes(&bytes);
        if self.forms().contains_marker(&masked) {
            Ok(FileDecision::Omit)
        } else {
            Ok(FileDecision::Replace(masked))
        }
    }
}

/// Parse NUL-delimited `git status --porcelain -z` output into workspace paths
/// that exist on disk and may need scrubbing. Rename/copy source paths are
/// skipped cleanly without splitting UTF-8 characters, and deletions are omitted.
pub fn changed_paths(porcelain_z: &[u8]) -> Vec<std::path::PathBuf> {
    let mut paths = Vec::new();
    let mut fields = porcelain_z.split(|&b| b == 0);
    while let Some(entry) = fields.next() {
        if entry.len() < 4 || entry[2] != b' ' {
            continue;
        }
        let (x, y) = (entry[0], entry[1]);
        if matches!(x, b'R' | b'C') || matches!(y, b'R' | b'C') {
            let _ = fields.next();
        }
        if x == b'D' || y == b'D' {
            continue;
        }
        let raw = &entry[3..];
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            paths.push(std::path::PathBuf::from(std::ffi::OsStr::from_bytes(raw)));
        }
        #[cfg(not(unix))]
        if let Ok(text) = std::str::from_utf8(raw) {
            paths.push(std::path::PathBuf::from(text));
        }
    }
    paths
}

/// Watcher and ACP fixtures already select literal values explicitly and
/// expect their own label. Honor those selections even for very short values.
pub(crate) fn mask_fixture<'a>(
    bytes: &[u8],
    markers: impl IntoIterator<Item = &'a str>,
    limit: usize,
) -> String {
    let mut filter = Redactor::default();
    let mut remaining = 64 * 1024_usize;
    let mut longest = 0;
    for value in markers {
        let Some(left) = remaining.checked_sub(value.len()) else {
            return FIXTURE_MASK.to_owned();
        };
        remaining = left;
        longest = longest.max(value.len());
        filter.insert(value);
        if filter.markers.len() > 256 {
            return FIXTURE_MASK.to_owned();
        }
    }
    // Each byte can expand to at most six bytes in a JSON escape. Read
    // ahead for matching without admitting later content into the report.
    let end = bytes.len().min(limit.saturating_add(longest * 6));
    let clean = filter
        .forms()
        .text
        .prefix(&bytes[..end], FIXTURE_MASK, limit);
    String::from_utf8_lossy(&clean).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn many_secrets_noted_at_once_are_all_hidden_after_one_build() {
        let mut filter = Redactor::new(["paper-boat"]);
        let labels: Vec<_> = (0..6)
            .map(|n| format!("{}{n}", "butterfly-".repeat(200)))
            .collect();
        for label in &labels {
            filter.add(label);
        }
        filter.typed("kite");
        assert!(filter.cache.get().is_none());
        assert_eq!(filter.text("kite paper-boat"), "•••• ••••");
        for label in labels {
            filter.add(&label);
            assert!(filter.cache.get().is_some());
            assert_eq!(filter.text(&label), MASK);
        }
    }

    #[test]
    fn fixture_prefix_uses_lookahead_only_for_matching() {
        let line = b"abc paper%2Fkite tail";
        for cut in 5..=16 {
            assert_eq!(mask_fixture(line, ["paper/kite"], cut), "abc [redacted]");
        }
        assert_eq!(mask_fixture(line, ["paper/kite"], 4), "abc ");
        assert_eq!(mask_fixture(line, [""], 7), "abc pap");
        assert_eq!(
            mask_fixture(line, [&"a".repeat(65537)[..]], 7),
            FIXTURE_MASK
        );
    }
}
