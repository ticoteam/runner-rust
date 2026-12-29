use runner_rust::redaction::{FileDecision, Redactor, changed_paths};
use std::{fs, path::PathBuf, process::Command};

fn git(dir: &std::path::Path, args: &[&str]) -> Vec<u8> {
    let out = Command::new("git")
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", "Fixture")
        .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
        .env("GIT_COMMITTER_NAME", "Fixture")
        .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
        .args(["-c", "commit.gpgSign=false", "-c", "core.quotepath=false"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

#[test]
fn masker_tables_stay_small_however_long_its_secrets_are() {
    let short = Redactor::new(["paper/kite-short-1", "winter-book-short-2"]);
    let tokens: Vec<String> = (0..6)
        .map(|i| {
            format!(
                "eyJzeW50aGV0aWMiOiJoZWFkZXIiLCJhbGciOiJub25lIn0.{i:04}{}",
                "aB3_xY9-".repeat(500)
            )
        })
        .collect();
    let long = Redactor::new(tokens.iter().map(String::as_str));
    assert!(
        long.matcher_memory_bytes() < 256 * 1024,
        "expected compact prefix NFA tables, got {} bytes",
        long.matcher_memory_bytes()
    );
    assert!(
        long.matcher_memory_bytes() <= short.matcher_memory_bytes().saturating_mul(8).max(65_536),
        "long={} short={}",
        long.matcher_memory_bytes(),
        short.matcher_memory_bytes()
    );
    for token in &tokens {
        assert_eq!(
            long.text(&format!("prefix {token} suffix")),
            "prefix •••• suffix"
        );
        let mut near_miss = token.clone();
        near_miss.pop();
        near_miss.push('!');
        assert_eq!(long.text(&near_miss), near_miss);
    }
}

#[test]
fn renamed_non_ascii_file_is_parsed_from_porcelain_z_and_scrubbed_preserving_non_utf8_bytes() {
    let sample = "R  new.txt\0漢字.txt\0 M a b.txt\0?? 漢字2.txt\0 D gone.txt\0".as_bytes();
    let names: Vec<String> = changed_paths(sample)
        .iter()
        .map(|p| p.display().to_string())
        .collect();
    assert_eq!(names, ["new.txt", "a b.txt", "漢字2.txt"]);
    assert!(changed_paths(b"R").is_empty());
    assert!(changed_paths("漢".as_bytes()).is_empty());

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    git(root, &["init", "-q", "-b", "main"]);
    let body = "a line that stays the same\n".repeat(20);
    fs::write(root.join("漢字.txt"), &body).unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-q", "-m", "add"]);
    git(root, &["mv", "漢字.txt", "新しい.txt"]);

    let mut content = body.into_bytes();
    content.extend_from_slice(b"key=granted-secret-value \xff\n");
    fs::write(root.join("新しい.txt"), &content).unwrap();
    git(root, &["add", "-A"]);

    let status = git(root, &["status", "--porcelain", "-z"]);
    assert!(
        status.starts_with(b"R  "),
        "{}",
        String::from_utf8_lossy(&status)
    );
    let paths = changed_paths(&status);
    assert_eq!(paths, vec![PathBuf::from("新しい.txt")]);

    let filter = Redactor::new(["granted-secret-value"]);
    let decision = filter
        .file(fs::File::open(root.join(&paths[0])).unwrap())
        .unwrap();
    let FileDecision::Replace(masked) = decision else {
        panic!("expected FileDecision::Replace, got {decision:?}");
    };
    assert!(
        masked.ends_with(b"key=\xe2\x80\xa2\xe2\x80\xa2\xe2\x80\xa2\xe2\x80\xa2 \xff\n"),
        "non-UTF-8 bytes kept, secret masked"
    );
}
