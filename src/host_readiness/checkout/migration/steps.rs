//! Old templates told a bot to keep its status in state.md. Once that note is
//! archived, those steps would recreate it. Only known template phrases change.
use regex::Regex;
use std::sync::LazyLock;

struct Rule {
    find: Regex,
    replace: String,
}

/// A space in a phrase matches any whitespace, because templates wrap lines.
fn pattern(phrase: &str) -> String {
    let words: Vec<_> = phrase.split(' ').map(regex::escape).collect();
    let edge = |c: Option<char>| match c {
        Some(c) if c.is_ascii_alphanumeric() => r"\b",
        _ => "",
    };
    format!(
        "{}{}{}",
        edge(phrase.chars().next()),
        words.join(r"\s+"),
        edge(phrase.chars().next_back())
    )
}

/// Replace `old` after `lead`. The lead keeps its own words and line breaks.
fn after(lead: &str, old: &str, new: &str) -> Rule {
    let gap = if new.is_empty() { "" } else { " " };
    Rule {
        find: Regex::new(&format!(r"({})\s+{}", pattern(lead), pattern(old)))
            .expect("fixed phrase"),
        replace: format!("${{1}}{gap}{new}"),
    }
}

fn whole(old: &str, new: &str) -> Rule {
    Rule {
        find: Regex::new(&pattern(old)).expect("fixed phrase"),
        replace: new.to_owned(),
    }
}

static RULES: LazyLock<Vec<Rule>> = LazyLock::new(|| {
    let mut rules = vec![
        // A numbered step that did nothing else disappears with its line.
        Rule {
            find: Regex::new(r"(?m)^[ \t]*[0-9]+\.[ \t]+Read[ \t]+`state\.md`\.[ \t]*(?:\r?\n|\z)")
                .expect("fixed phrase"),
            replace: String::new(),
        },
        after(
            "Record the bet's id and statement",
            "in `state.md` under Answers",
            "in `knowledge/`",
        ),
        whole(
            "Update `state.md`: current focus, open threads, next step.",
            "Note progress and the next step on the task.",
        ),
        whole("Rewrite `state.md`", "Note progress on the task"),
        whole("rewrite `state.md`", "note progress on the task"),
        after("Keep", "state.md,", ""),
        after("If the owner pauses,", "`state.md` says", "the task says"),
    ];
    for stage in ["setup", "onboarding"] {
        rules.push(after(
            "If",
            &format!("`state.md` says {stage} has not finished"),
            &format!("{stage} has not finished (Tico marks you Needs setup)"),
        ));
    }
    for lead in [
        "Record each answer",
        "Record every answer",
        "record each answer",
        "record every answer",
    ] {
        rules.push(after(lead, "in `state.md`", "in `knowledge/`"));
    }
    // The longer separator goes first.
    for lead in ["Read", "read"] {
        for old in ["`state.md`, then", "`state.md`,", "`state.md` and"] {
            rules.push(after(lead, old, ""));
        }
    }
    for lead in ["Never mention", "Never name"] {
        for old in ["`state.md`,", "state.md,"] {
            rules.push(after(lead, old, ""));
        }
    }
    // Contacts recorded during setup are in the archived note.
    for lead in [
        "named human",
        "person",
        "broker",
        "owners",
        "approvers",
        "readers named",
        "relations owner",
        "the id",
    ] {
        rules.push(after(lead, "in `state.md`", "in `memory/archive/`"));
    }
    rules
});

pub(super) fn retire(text: &str) -> String {
    let mut text = text.to_owned();
    for rule in RULES.iter() {
        if !text.contains("state.md") {
            break;
        }
        text = rule
            .find
            .replace_all(&text, rule.replace.as_str())
            .into_owned();
    }
    text
}

#[cfg(test)]
mod tests {
    use super::retire;

    #[test]
    fn template_phrases_change_once_and_other_mentions_stay() {
        for (old, new) in [
            (
                "If `state.md` says setup has not finished, begin.",
                "If setup has not finished (Tico marks you Needs setup), begin.",
            ),
            (
                "If `state.md` says onboarding\nhas not finished, begin.",
                "If onboarding has not finished (Tico marks you Needs setup), begin.",
            ),
            (
                "Record each\nanswer in `state.md`, dated.",
                "Record each\nanswer in `knowledge/`, dated.",
            ),
            (
                "record every answer in `state.md`.",
                "record every answer in `knowledge/`.",
            ),
            (
                "Record the bet's id and statement in `state.md` under Answers.",
                "Record the bet's id and statement in `knowledge/`.",
            ),
            ("1. Read `state.md`, then the task.", "1. Read the task."),
            (
                "1. Read `state.md`, `knowledge/a.md`, then work.",
                "1. Read `knowledge/a.md`, then work.",
            ),
            (
                "First read `state.md` and the task.",
                "First read the task.",
            ),
            (
                "1. Go.\r\n2. Read `state.md`.\r\n3. End.\r\n",
                "1. Go.\r\n3. End.\r\n",
            ),
            (
                "Rewrite `state.md`, then push.",
                "Note progress on the task, then push.",
            ),
            (
                "Save; rewrite\n   `state.md`; push.",
                "Save; note progress on the task; push.",
            ),
            (
                "Update `state.md`: current focus, open threads, next step.",
                "Note progress and the next step on the task.",
            ),
            (
                "Never mention state.md, memory or ids.",
                "Never mention memory or ids.",
            ),
            (
                "Never name `state.md`, memory or ids.",
                "Never name memory or ids.",
            ),
            (
                "Keep state.md, notes and files short.",
                "Keep notes and files short.",
            ),
            (
                "Tell the named human in `state.md` today.",
                "Tell the named human in `memory/archive/` today.",
            ),
            (
                "If the owner pauses, `state.md` says where you were.",
                "If the owner pauses, the task says where you were.",
            ),
        ] {
            assert_eq!(retire(old), new);
            assert_eq!(retire(new), new);
        }
        for own in [
            "A copy of state.md lives in our wiki.",
            "Look in `state.md` of the previous export.",
            "Compare answers in `state.md` of the previous export.",
            "Already read `state.md`? Good.",
        ] {
            assert_eq!(retire(own), own);
        }
    }
}
