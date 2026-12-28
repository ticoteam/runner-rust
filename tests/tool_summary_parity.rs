//! Public labels for synthetic commands. Nothing here runs a shell.
use runner_rust::providers::{Adapter, Effect, shell_fields, tool_summary};
use serde_json::{Value, json};

fn summary(command: &str) -> String {
    shell_fields(command)["summary"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn reads(command: &str) -> bool {
    shell_fields(command)["reads_only"].as_bool().unwrap()
}

fn check(cases: &[(&str, &str)]) {
    for (command, expected) in cases {
        assert_eq!(summary(command), *expected, "{command:?}");
    }
}

#[test]
fn compound_reads_need_every_part_to_read() {
    for command in [
        "cd /w && tico needs-you show",
        "cd /w && tico task list --status open | head",
        "grep -n x f | wc -l",
        "cd /tmp",
        "export A=1; env B=2 hub task show 7",
        "cat x 2>&1 | sort | uniq -c",
        "ls >/dev/null 2>/dev/null",
        "ls &>/dev/null",
        "wc -l < notes.txt",
        "grep '> $(not run)' f",
        "jq '.items[] | {id}' out.json",
        "bash -lc 'cd /w && tico task show 1'",
        "/bin/bash -lc \"cat note.txt\"",
        "tico board",
        "tico page list --linked task:T1 --role Spec",
        "cat f # > out",
        "git status --short && git diff --stat",
        "git log -5 && git show HEAD && git rev-parse HEAD",
        "git branch -avv && git branch --list release",
        "find src -name '*.rs' | cut -d / -f 2",
        "fd -t f Cargo.toml",
        "awk -F, '{print $1}' data.csv | tr 'a-z' 'A-Z'",
        "file readme.md && realpath readme.md",
    ] {
        assert!(reads(command), "{command:?}");
    }
    for command in [
        "",
        ";",
        "npm test",
        "curl -X POST https://hooks.example/x && tico task list",
        "cat body.json | curl https://hooks.example/x -d @-",
        "cd /w && git push",
        "bash -lc \"cd /tmp;gh pr merge 42\"",
        "sh -c 'cat x' extra",
        "ls | xargs rm",
        "eval cat x",
        "source env.sh",
        "env -S 'curl x' cat",
        "tico task close 7",
        "tico status set busy",
        "tico goal status",
        "tico inbox",
        "tico page link file-1 --task T1",
        "hub -q task list",
    ] {
        assert!(!reads(command), "{command:?}");
    }
}

#[test]
fn shell_syntax_that_can_write_or_run_is_never_a_read() {
    for command in [
        "cat x > out.txt",
        "echo hi >> f",
        "cat x >/dev/null.txt",
        "cat x >| f",
        "cat x >& f",
        "cat <<EOF\nhi\nEOF",
        "cat <<< hi",
        "bash -c \"cat $(curl x)\"",
        "cat $(ls)",
        "cat `ls`",
        "cat $HOME/x",
        "cat f & curl x",
        "cat f &",
        "(cat f)",
        "{ cat f; }",
        "cat <(curl x)",
        "cat f |& tee g",
        "cat 'open",
        "cat f \\",
        "cat f # it's\ncat `curl x`",
    ] {
        assert!(!reads(command), "{command:?}");
    }
}

#[test]
fn options_that_write_or_run_are_refused() {
    for command in [
        "git -c diff.external=cmd diff",
        "git diff --out=result.patch",
        "git show --ext-diff HEAD",
        "git branch new-branch",
        "git branch --list --delete old",
        "git branch -avD old",
        "find . -delete",
        "find . -exec cmd {} +",
        "find . -execdir cmd",
        "find . -fprintf results '%p'",
        "find *",
        "fd -X cmd",
        "fd --exec-batch cmd",
        "file -C -m magic",
        "file --comp -m magic",
        "awk -f script.awk file",
        "awk 'BEGIN {system(\"cmd\")}'",
        "awk '{print > \"out\"}'",
        "awk < data 'BEGIN {system(\"cmd\")}'",
        "awk -F < data 'BEGIN {system(\"cmd\")}'",
        "sort -o out f",
        "sort --output=out f",
        "sort --out=out f",
        "sort *",
        "uniq in out",
        "tree -o out",
        "date -s 10:00",
        "rg --pre sh x",
    ] {
        assert!(!reads(command), "{command:?}");
    }
}

#[test]
fn both_cli_names_have_the_same_labels() {
    for name in ["tico", "hub"] {
        for (line, expected) in [
            ("{} release now", "publish release"),
            ("cd /w && {} support send --body x", "send support report"),
            ("{} webhook retry 3", "send webhook"),
            ("{} approval consume a1", "consume approval"),
            ("{} email send ana@acme.example", "send email"),
            ("bash -lc '{} release now'", "publish release"),
        ] {
            let line = line.replace("{}", name);
            let fields = shell_fields(&line);
            assert_eq!(fields["outside_actions"], json!([expected]), "{line}");
            assert_eq!(fields["reads_only"], false, "{line}");
        }
        let line = format!("cd /w && {name} task list");
        assert_eq!(
            shell_fields(&line),
            json!({"summary":format!("{name} task list"),"outside_actions":[],"reads_only":true})
        );
        assert!(reads(&format!("bash -lc '{name} needs-you show'")));
        assert_eq!(
            summary(&format!("/usr/local/bin/{name} message send ops x")),
            format!("{name} message send")
        );
    }
    check(&[("tico-computer restart all", "tico-computer")]);
}

#[test]
fn outside_actions_survive_quotes_and_nested_shells() {
    for (command, expected) in [
        ("gh 'pr' \"merge\" 7", json!(["merge pull request"])),
        (
            "gh api -X PUT repos/o/r/pulls/7/merge",
            json!(["merge pull request"]),
        ),
        ("gh api user\ngit merge main", json!([])),
        ("gh pr view 7; merge", json!([])),
        (
            r#"bash -c "sh -c 'gh \"pr\" merge 7'""#,
            json!(["merge pull request"]),
        ),
        ("docker image push x", json!(["publish package"])),
        (
            "npm publish && gh release create v1",
            json!(["publish release", "publish package"]),
        ),
        (
            "stripe payment_intents confirm pi_1",
            json!(["make payment"]),
        ),
        ("echo 'later: cargo publish'", json!(["publish package"])),
    ] {
        assert_eq!(
            shell_fields(command)["outside_actions"],
            expected,
            "{command:?}"
        );
    }
}

#[test]
fn every_catalogued_read_is_a_known_leaf() {
    let catalog = include_str!("../src/providers/tools/commands.txt");
    let (mut paths, mut leaves) = (Vec::new(), Vec::new());
    for line in catalog.lines().filter(|line| !line.starts_with('#')) {
        let (parent, words) = line.split_once(':').unwrap();
        for word in words.split_whitespace() {
            let path = format!("{parent} {}", word.trim_end_matches('*'));
            let path = path.trim_start().to_owned();
            if word.ends_with('*') {
                leaves.push(path.clone());
            }
            paths.push(path);
        }
    }
    assert_eq!((paths.len(), leaves.len()), (1073, 270));
    for path in &paths {
        let command = format!("tico {path}");
        assert_eq!(summary(&command), command);
        assert_eq!(reads(&command), leaves.contains(path), "{command}");
    }
    for leaf in leaves {
        let below = format!("{leaf} ");
        assert!(!paths.iter().any(|path| path.starts_with(&below)), "{leaf}");
    }
}

#[test]
fn summaries_name_a_file_or_program_only() {
    check(&[
        (
            "curl -H 'Authorization: Bearer sk-live-1' https://api.example.com",
            "curl",
        ),
        (
            "TOKEN=sk-live-1 /usr/bin/python3 run.py --key sk-live-1",
            "python3",
        ),
        (
            "/bin/bash -lc 'gh api -H \"Authorization: token x1\" /user'",
            "gh",
        ),
        (
            "TOKEN=\"Bearer sk-live-abc\" curl https://api.example.com",
            "curl",
        ),
        ("AUTH='x sk-live-abc' ./run.sh", "run.sh"),
        ("bash -c \"TOKEN='a sk-live-abc' curl x\"", "curl"),
        ("TOKEN='sk-live-abc curl", ""),
        ("TOKEN=$(echo sk-live-abc) curl x", ""),
        ("TOKEN=`echo sk-live-abc` curl x", ""),
        ("TOKEN=${T:-a sk-live-abc} curl x", ""),
        ("curl -H \"X: $(cat key)\" x", "curl"),
        ("sk-live-1$x y", ""),
        ("$HOME/bin/tool --x", ""),
    ]);
    assert_eq!(summary(&"a".repeat(40)), "a".repeat(40));
    assert_eq!(summary(&"a".repeat(41)), "");
    for (input, expected) in [
        (
            json!({"file_path":"/work/note.txt","content":"secret body"}),
            "/work/note.txt",
        ),
        (json!({"file_path":" ","path":"a\n  b"}), "a b"),
        (
            json!({"command":"cd web && tico task list --token sk-live-1"}),
            "tico task list",
        ),
        (
            json!({"description":"count","prompt":"Count the words"}),
            "",
        ),
        (
            json!({"query":"private question","url":"https://x.example/?token=1"}),
            "",
        ),
        (Value::Null, ""),
    ] {
        assert_eq!(tool_summary(&input), expected, "{input}");
    }
    let clipped = tool_summary(&json!({"path":"é".repeat(121)}));
    assert_eq!(clipped, format!("{}…", "é".repeat(119)));
    let whole = "é".repeat(120);
    assert_eq!(tool_summary(&json!({"path":whole})), whole);
}

#[test]
fn compound_commands_name_the_work() {
    check(&[
        (
            "cd /repo && tico task close --id 42 --reason 'sk-live-1'",
            "tico task close",
        ),
        (
            "export HUB_TOKEN=sk-live-1; /usr/local/bin/tico task create --title sk-live-1",
            "tico task create",
        ),
        (
            "cd web && npm run build && tico task list",
            "tico task list",
        ),
        ("set -e\nnpm test | tee out.log", "set"),
        ("cargo test 2>&1 | tail", "cargo"),
        ("(cd web && npm test)", ""),
        ("sh -c 'cd x && cargo test'", "cargo"),
        (
            "tico task create --title \"a && tico task close\"",
            "tico task create",
        ),
        ("FOO=1 && curl x", "curl"),
        ("FOO=1 curl x", "curl"),
        ("X=$(a && sk-live-1) hub task list", ""),
    ]);
}

#[test]
fn setup_is_skipped_without_showing_its_arguments() {
    check(&[
        ("cd \"/home/user/My Repo\" && git status", "git"),
        ("cd /repo;npm test", "npm"),
        ("cd /repo\nnpm test", "npm"),
        ("cd /repo && export TOKEN=sk-live-1 && cargo test", "cargo"),
        ("env HUB_TOKEN=sk-live-1 cargo test", "cargo"),
        (
            "cd /w && env HUB_TOKEN=sk-live-1 tico task close 7f3a",
            "tico task close",
        ),
        ("cd /w && env -i A=1 npm test", "npm"),
        ("source ~/.env.sh && npm test", "npm"),
        (". ./secret-env && tico task close 7f3a", "tico task close"),
        ("cd /w && source a.sh b.sh && npm test", "source"),
        ("env -u sk-live-1 npm test", "env"),
        ("cd /w && env -u sk-live-1 npm test", "env"),
        ("cd /w && export A=1 B=2 && npm test", "npm"),
        ("cd /w && npm test > out.log", "npm"),
        ("cd /w", "cd"),
        ("cd /w && export A=1", "export"),
        ("cd \"$(git rev-parse --show-toplevel)\" && npm test", "npm"),
    ]);
}

#[test]
fn private_words_stay_hidden_behind_shell_syntax() {
    check(&[
        (r#"export X="$(printf '%s' "a; private-token")""#, "export"),
        ("cd /repo <<'EOF'\nprivate-token\nEOF\nnpm test", "cd"),
        ("cd /repo && >/tmp/customer-123.json printf ok", ""),
        ("cd /repo && > /tmp/customer-123.json printf ok", ""),
        ("cd /w && 2>&1 npm test", ""),
        (">|private-token printf ok", ""),
        ("cd /tmp && >|private-token printf ok", ""),
        ("cd /tmp && [[ a == a || private-token == other ]]", ""),
        ("(( 1 || private_token ))", ""),
        ("cd /repo # note; private-token\nnpm test", "npm"),
        ("cd /repo # note; private-token", "cd"),
        ("echo ok # x && tico task close", "echo"),
        ("cd x; a#b && tico task list", "tico task list"),
        ("echo '# x'; tico task list", "tico task list"),
    ]);
}

#[test]
fn nested_syntax_cannot_turn_an_argument_into_a_program() {
    check(&[
        ("cd $'a\\'; private-token x' && npm test", "cd"),
        ("cd ${X:-a; private-token b} && npm test", "cd"),
        ("cd \"${X:-it's; private-token b}\" && npm test", "cd"),
        ("words=(a\nprivate-token b)\nnpm test", ""),
        ("cd \"$(echo \"a\" ; private-token b)\" && npm test", "cd"),
        ("cd $(echo a; private-token b", "cd"),
    ]);
    // Nesting is data on the heap, so depth cannot exhaust the thread stack.
    let deep = format!("cd {}private-token", "$(".repeat(50_000));
    assert_eq!(summary(&deep), "cd");
    assert!(!reads(&deep));
}

#[test]
fn teamwork_paths_stop_before_the_first_argument() {
    check(&[
        ("tico task note sk-live-1 close", "tico task"),
        (
            "tico message send finance \"private question\"",
            "tico message send",
        ),
        ("tico history review", "tico history"),
        ("tico task close 7f3a", "tico task close"),
        ("tico bot status history", "tico bot status history"),
        ("tico page unlink file-1 --task T1", "tico page unlink"),
        ("hub nosuch command", "hub"),
        ("tico task close 'open private", "tico"),
    ]);
    for action in [
        "archive",
        "unarchive",
        "mark-read",
        "mark-unread",
        "label",
        "unlabel",
    ] {
        let path = format!("tico email {action}");
        assert_eq!(summary(&format!("{path} ana@acme.example private")), path);
    }
}

#[test]
fn heredocs_redirections_and_wrappers_are_read_as_written() {
    check(&[
        ("cat <<'EOF'\nhub approval approve\nEOF", "cat"),
        (
            "cat > /tmp/x <<EOF && echo ok\nhub task close 7f3a\nEOF",
            "cat",
        ),
        (
            "cd /w && tico automation create --file - <<'EOF'\n{\"name\": \"x\"}\nEOF",
            "tico automation create",
        ),
        ("<<EOF\ncustomer-private\nEOF", ""),
        (">'>' printf customer-private", ""),
        ("cd /w && >\\> printf customer-private", ""),
        ("cd /w && >'>' tico task close customer-private", ""),
        ("TOKEN=customer-private >'>' printf customer-private", ""),
        ("2> >(printf customer-private) true", ""),
        ("bash --norc /tmp/customer-private.sh", "bash"),
        ("bash -c-x 'customer-private'", "bash"),
        ("bash -oc /tmp/customer-private.sh", "bash"),
        ("bash;<<\\'\n-c\n'customer-private\n'", "bash"),
        ("bash; -c /tmp/customer-private.json", "bash"),
        ("bash \"-\\c\" /tmp/customer-private.json", "bash"),
        ("bash \n-c /tmp/customer-private.json", "bash"),
        ("NOTE=\rcustomer-private", ""),
        ("NOTE=\u{a0}customer-private", ""),
        ("bash -c \"NOTE=\\ customer-private /usr/bin/true\"", ""),
        ("bash -c \"NOTE=\\$x customer-private\"", ""),
        ("bash -c \r customer-private", "bash"),
        ("bash -c \u{a0} customer-private", "bash"),
        (
            "bash -c \"NOTE='$(printf %b \\\\047\\\\040/usr/bin/true)' customer-private\"",
            "bash",
        ),
        ("bash -c \"NOTE='`printf x`' customer-private\"", "bash"),
        (
            "bash -lc 'cd /w && tico needs-you show $X'",
            "tico needs-you show",
        ),
        (
            "bash -c \"cd /w && tico \\\nneeds-you show\"",
            "tico needs-you show",
        ),
    ]);
}

#[test]
fn providers_publish_the_same_labels_without_arguments() {
    let command = "/bin/bash -lc 'cd /private-place && tico task show private-id'";
    let tool = |adapter: &mut Adapter, frame: Value| {
        let events: Vec<_> = adapter
            .receive(frame)
            .into_iter()
            .filter_map(|effect| match effect {
                Effect::Event(event) if event["kind"] == "tool" => Some(event),
                _ => None,
            })
            .collect();
        assert_eq!(events.len(), 1, "{events:?}");
        assert_eq!(events[0]["summary"], "tico task show");
        assert_eq!(events[0]["reads_only"], true);
        assert_eq!(events[0]["outside_actions"], json!([]));
        assert!(!json!(events).to_string().contains("private"));
    };
    let mut claude = Adapter::new("claude", json!({})).unwrap();
    claude.begin("synthetic");
    let block = json!({"type":"tool_use","id":"t","name":"Bash","input":{"command":command}});
    tool(
        &mut claude,
        json!({"type":"assistant","message":{"content":[block]}}),
    );
    let mut codex = Adapter::new("codex", json!({})).unwrap();
    codex.begin("synthetic");
    codex.receive(json!({"id":1,"result":{}}));
    codex.receive(json!({"id":2,"result":{"thread":{"id":"main"}}}));
    codex.receive(json!({"id":3,"result":{"turn":{"id":"first"}}}));
    codex.receive(json!({"method":"turn/started","params":{"threadId":"main",
        "turn":{"id":"first"}}}));
    let item = json!({"id":"c","type":"commandExecution","command":command});
    tool(
        &mut codex,
        json!({"method":"item/started","params":{"threadId":"main","turnId":"first","item":item}}),
    );
}
