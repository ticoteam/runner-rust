//! The teamwork CLI's public command words, the only arguments a summary shows.
use std::collections::HashMap;
use std::sync::OnceLock;

/// The longest command path that `words` starts with and whether it only reads.
/// Reading stops at the first word that does not continue a known path.
pub(super) fn resolve<'a>(words: &[&'a str]) -> (Vec<&'a str>, bool) {
    static PATHS: OnceLock<HashMap<String, bool>> = OnceLock::new();
    let paths = PATHS.get_or_init(|| {
        let mut paths = HashMap::new();
        for line in include_str!("commands.txt").lines() {
            let Some((parent, words)) = line.split_once(':') else {
                continue;
            };
            for word in words.split_whitespace() {
                let name = word.trim_end_matches('*');
                let path = format!("{parent} {name}").trim_start().to_owned();
                paths.insert(path, name != word);
            }
        }
        paths
    });
    let (mut known, mut reads) = (Vec::new(), false);
    for word in words.iter().take(3) {
        known.push(*word);
        match paths.get(&known.join(" ")) {
            Some(only_reads) => reads = *only_reads,
            None => {
                known.pop();
                break;
            }
        }
    }
    (known, reads)
}
