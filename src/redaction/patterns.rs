//! Literal matching over fixture encodings. No decoding or reserialization
//! of the surrounding message, which may contain arbitrary binary data.
use aho_corasick::{AhoCorasick, AhoCorasickKind, MatchKind};
use base64::{Engine, engine::general_purpose};
use std::{borrow::Cow, collections::BTreeSet, fmt::Write, ops::Range};

#[derive(Default)]
pub(super) struct Patterns {
    index: Option<AhoCorasick>,
    fallback: Vec<Vec<u8>>,
}

impl Patterns {
    fn compile(input: BTreeSet<Vec<u8>>) -> Self {
        if input.is_empty() {
            return Self::default();
        }
        // Avoid a dense transition table. On a construction limit, retain
        // all literals for direct matching instead of dropping any marker.
        match AhoCorasick::builder()
            .match_kind(MatchKind::LeftmostLongest)
            .kind(Some(AhoCorasickKind::ContiguousNFA))
            .build(&input)
        {
            Ok(index) => Self {
                index: Some(index),
                fallback: Vec::new(),
            },
            Err(_) => Self::linear(input),
        }
    }

    fn linear(input: BTreeSet<Vec<u8>>) -> Self {
        // A longer string sorts after every proper prefix.
        Self {
            index: None,
            fallback: input.into_iter().rev().collect(),
        }
    }

    fn next(&self, bytes: &[u8]) -> Option<Range<usize>> {
        if let Some(index) = &self.index {
            return index.find(bytes).map(|hit| hit.range());
        }
        if self.fallback.is_empty() {
            return None;
        }
        (0..bytes.len()).find_map(|offset| {
            self.fallback
                .iter()
                .find(|item| bytes[offset..].starts_with(item))
                .map(|item| offset..offset + item.len())
        })
    }

    pub(super) fn contains(&self, bytes: &[u8]) -> bool {
        self.next(bytes).is_some()
    }

    pub(super) fn replace<'a>(&self, bytes: &'a [u8], label: &str) -> Cow<'a, [u8]> {
        self.prefix(bytes, label, bytes.len())
    }

    pub(super) fn prefix<'a>(
        &self,
        mut bytes: &'a [u8],
        label: &str,
        limit: usize,
    ) -> Cow<'a, [u8]> {
        let mut result = Vec::new();
        let mut left = limit.min(bytes.len());
        while let Some(span) = self.next(bytes) {
            if span.start >= left {
                break;
            }
            result.extend_from_slice(&bytes[..span.start]);
            result.extend_from_slice(label.as_bytes());
            bytes = &bytes[span.end..];
            left = left.saturating_sub(span.end);
        }
        if result.is_empty() {
            return Cow::Borrowed(&bytes[..left]);
        }
        result.extend_from_slice(&bytes[..left]);
        Cow::Owned(result)
    }
}

pub(super) struct Forms {
    pub text: Patterns,
    pub wide: Patterns,
    latin: Patterns,
    lossy: bool,
}

impl Forms {
    pub fn new(values: &BTreeSet<String>) -> Self {
        let mut text = BTreeSet::new();
        let mut wide = BTreeSet::new();
        for value in values {
            text.insert(value.as_bytes().to_vec());
            let quoted = quote(value);
            text.insert(quoted.replace("%20", "+").into_bytes());
            text.insert(quoted.into_bytes());

            for alphabet in [general_purpose::STANDARD, general_purpose::URL_SAFE] {
                let encoded = alphabet.encode(value);
                text.insert(encoded.trim_end_matches('=').as_bytes().to_vec());
                text.insert(encoded.into_bytes());
            }
            json_spellings(value, &mut text);
            for order in [u16::to_be_bytes, u16::to_le_bytes] {
                let bytes: Vec<_> = value.encode_utf16().flat_map(order).collect();
                // Logs may have already mapped every byte to its own scalar.
                text.insert(latin1(&bytes).into_bytes());
                wide.insert(bytes);
            }
        }
        // Encode the small dictionary once, instead of widening every
        // non-ASCII file to inspect it as Latin-1.
        let latin = text
            .iter()
            .filter(|form| !form.is_ascii())
            .filter_map(|form| {
                std::str::from_utf8(form)
                    .ok()?
                    .chars()
                    .map(|ch| u8::try_from(ch).ok())
                    .collect::<Option<Vec<_>>>()
            })
            .filter(|form| !wide.contains(form))
            .collect();
        Self {
            text: Patterns::compile(text),
            wide: Patterns::compile(wide),
            latin: Patterns::compile(latin),
            lossy: values
                .iter()
                .any(|s| s.contains(char::REPLACEMENT_CHARACTER)),
        }
    }

    pub fn contains_marker(&self, data: &[u8]) -> bool {
        self.text.contains(data)
            || self.wide.contains(data)
            || self.latin.contains(data)
            || (self.lossy && self.text.contains(String::from_utf8_lossy(data).as_bytes()))
    }
}

fn latin1(bytes: &[u8]) -> String {
    bytes.iter().copied().map(char::from).collect()
}

fn quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || b"._~-".contains(&b) {
            out.push(char::from(b));
        } else {
            write!(out, "%{b:02X}").unwrap();
        }
    }
    out
}

fn json_spellings(value: &str, into: &mut BTreeSet<Vec<u8>>) {
    for upper in [false, true] {
        let mut plain = String::new();
        let mut ascii = String::new();
        let mut all = String::new();
        for ch in value.chars() {
            let start = all.len();
            for unit in ch.encode_utf16(&mut [0; 2]) {
                if upper {
                    write!(all, "\\u{unit:04X}").unwrap();
                } else {
                    write!(all, "\\u{unit:04x}").unwrap();
                }
            }
            let escaped = &all[start..];
            let piece = match ch {
                '\n' => "\\n",
                '\r' => "\\r",
                '\t' => "\\t",
                '"' => "\\\"",
                '\\' => "\\\\",
                '\u{8}' => "\\b",
                '\u{c}' => "\\f",
                '\0'..='\u{1f}' => escaped,
                _ => {
                    plain.push(ch);
                    if ch.is_ascii() {
                        ascii.push(ch);
                    } else {
                        ascii.push_str(escaped);
                    }
                    continue;
                }
            };
            plain.push_str(piece);
            ascii.push_str(piece);
        }
        into.insert(plain.replace('/', "\\/").into_bytes());
        into.insert(plain.into_bytes());
        into.insert(ascii.replace('/', "\\/").into_bytes());
        into.insert(ascii.into_bytes());
        into.insert(all.into_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_masker_over_long_secrets_is_a_contiguous_nfa_not_a_dfa() {
        let values = BTreeSet::from(["paper/kite-".repeat(50), "winter-book-".repeat(40)]);
        let forms = Forms::new(&values);
        for patterns in [forms.text, forms.wide] {
            assert_eq!(
                patterns.index.unwrap().kind(),
                AhoCorasickKind::ContiguousNFA
            );
        }
    }

    #[test]
    fn literal_fallback_resolves_prefixes_and_adjacent_matches() {
        let patterns = Patterns::linear(BTreeSet::from([
            b"paper".to_vec(),
            b"paper-plane".to_vec(),
            b"plane".to_vec(),
        ]));
        assert_eq!(
            patterns.replace(b"paper-planepaper plane", "*").as_ref(),
            b"** *"
        );
    }
}
