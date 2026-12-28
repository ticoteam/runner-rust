use super::{Value, json, string};

mod actions;
mod catalog;
mod reads;
mod shell;

const SUMMARY_CHARS: usize = 120;

pub(super) fn tool_path(input: &Value) -> Option<&str> {
    ["file_path", "notebook_path", "path"]
        .iter()
        .map(|key| string(&input[*key]))
        .find(|path| !path.trim().is_empty())
}

/// Summaries are public. They name the file or program a tool acts on and never
/// carry arbitrary command arguments or tool input.
pub fn tool_summary(input: &Value) -> String {
    tool_path(input).map(clip).unwrap_or_else(|| {
        let layers = shell::layers(string(&input["command"]));
        command_summary(&layers[layers.len() - 1])
    })
}

/// The labels of one shell command. They are advisory recovery information, not
/// authorization.
pub fn shell_fields(command: &str) -> Value {
    let layers = shell::layers(command);
    let script = &layers[layers.len() - 1];
    json!({
        "summary": command_summary(script),
        "outside_actions": actions::outside(&layers),
        "reads_only": reads::reads_only(script),
    })
}

/// A teamwork command anywhere in the line names it. Otherwise the first run
/// that does more than set up the next one does.
fn command_summary(command: &str) -> String {
    // A heredoc body is data, and nothing after it is read either.
    let visible = if command.contains("<<") {
        command.split('\n').next().unwrap_or("")
    } else {
        command
    };
    let runs = shell::Line::parse(visible).runs;
    for run in runs.iter().filter(|run| run.closed()) {
        if let Some((name @ ("hub" | "tico"), args)) = run.command() {
            let (mut words, _) = catalog::resolve(&args);
            words.insert(0, name);
            return words.join(" ");
        }
    }
    runs.iter()
        .find(|run| !run.setup())
        .or(runs.last())
        .and_then(|run| run.command())
        .map(|(name, _)| name.to_owned())
        .unwrap_or_default()
}

/// One line of at most `SUMMARY_CHARS`, marked when it was cut.
pub(super) fn clip(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= SUMMARY_CHARS {
        return line;
    }
    line.chars().take(SUMMARY_CHARS - 1).chain(['…']).collect()
}
