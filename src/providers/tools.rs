use super::{Value, json, string};

/// Summaries are public. Never carry arbitrary command arguments or tool input
/// into them. A shell label is advisory recovery information, not authorization.
pub fn tool_summary(input: &Value) -> String {
    for key in ["file_path", "notebook_path", "path"] {
        let path = string(&input[key]).trim();
        if !path.is_empty() {
            return path.chars().take(120).collect();
        }
    }
    string(&shell_fields(string(&input["command"]))["summary"]).to_owned()
}

pub fn shell_fields(command: &str) -> Value {
    let normalized = command.replace(['\'', '"', '\\'], "");
    let mut summary = String::new();
    let mut actions = Vec::new();
    let mut reads = !normalized.is_empty() && !normalized.contains(['>', '$', '`', '(', ')']);
    for segment in normalized.split([';', '|', '&', '\n']) {
        let mut words = segment.split_whitespace().peekable();
        let mut program = "";
        while let Some(word) = words.next() {
            let name = word.rsplit('/').next().unwrap_or(word);
            if matches!(name, "sh" | "bash" | "zsh" | "env" | "sudo") {
                if words.peek().is_some_and(|w| w.starts_with('-')) {
                    words.next();
                }
            } else if !word.contains('=') {
                program = name;
                break;
            }
        }
        if program.is_empty() || program == "cd" {
            continue;
        }
        let args: Vec<_> = words.collect();
        let arg = |index| args.get(index).copied().unwrap_or("");
        let (first, second) = (arg(0), arg(1));
        let hub = matches!(program, "hub" | "tico");
        let topic = matches!(
            first,
            "needs-you"
                | "task"
                | "message"
                | "support"
                | "webhook"
                | "approval"
                | "release"
                | "page"
                | "file"
                | "goal"
                | "bot"
                | "repo"
                | "job"
                | "team"
                | "search"
                | "inbox"
                | "calendar"
                | "mail"
                | "drive"
                | "log"
                | "account"
                | "profile"
        );
        let query = matches!(
            second,
            "list" | "show" | "read" | "get" | "status" | "search" | "view"
        );
        if hub && topic {
            summary = format!("{program} {first}");
            if query
                || matches!(
                    second,
                    "send"
                        | "now"
                        | "close"
                        | "update"
                        | "create"
                        | "consume"
                        | "open"
                        | "add"
                        | "post"
                )
            {
                summary.push(' ');
                summary.push_str(second);
            }
        } else if summary.is_empty()
            && program.len() <= 64
            && program
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        {
            summary = program.to_owned();
        }
        reads &= matches!(
            program,
            "cat"
                | "ls"
                | "wc"
                | "head"
                | "tail"
                | "pwd"
                | "rg"
                | "grep"
                | "sort"
                | "cut"
                | "stat"
                | "du"
                | "df"
                | "which"
                | "tree"
                | "file"
                | "basename"
                | "dirname"
        ) || (hub && topic && query)
            || (program == "git"
                && matches!(first, "diff" | "log" | "status" | "show" | "rev-parse"));
        let label = match (program, first, second) {
            ("gh", "pr", "merge") => "merge pull request",
            ("gh", "api", _) if segment.contains("/merge") => "merge pull request",
            ("gh", "release", "create") | ("hub" | "tico", "release", "now") => "publish release",
            ("npm" | "cargo", "publish", _)
            | ("twine", "upload", _)
            | ("docker", "image", "push")
            | ("docker", "push", _) => "publish package",
            ("hub" | "tico", "support", "send") => "send support report",
            ("hub" | "tico", "webhook", "send") => "send webhook",
            ("hub" | "tico", "approval", "consume") | ("approval", "consume", _) => {
                "consume approval"
            }
            ("stripe", "payment_intents" | "charges", "create" | "confirm") => "make payment",
            ("sendmail" | "mail" | "mailx", _, _) | ("hub" | "tico", "mail", "send") => {
                "send email"
            }
            _ => continue,
        };
        if !actions.contains(&label) {
            actions.push(label);
        }
    }
    json!({"summary":summary,"outside_actions":actions,"reads_only":reads && !summary.is_empty()})
}
