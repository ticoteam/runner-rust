//! Fixed labels for commands that act outside the computer. A mention in an
//! argument also counts. Holding recovery needlessly is the safe mistake.
use super::shell::Line;

const LABELS: [(&str, &[&str]); 8] = [
    ("merge pull request", &["gh pr merge"]),
    (
        "publish release",
        &["gh release create", "hub release now", "tico release now"],
    ),
    (
        "publish package",
        &[
            "npm publish",
            "cargo publish",
            "twine upload",
            "docker push",
            "docker image push",
        ],
    ),
    ("consume approval", &["approval consume"]),
    ("send email", &["mail send", "email send", "sendmail"]),
    (
        "send webhook",
        &["webhook send", "webhook retry", "webhook recover"],
    ),
    (
        "send support report",
        &["hub support send", "tico support send"],
    ),
    (
        "make payment",
        &[
            "stripe payments create",
            "stripe payments confirm",
            "stripe payment_intents create",
            "stripe payment_intents confirm",
        ],
    ),
];

struct Token {
    text: String,
    /// Only blanks separate this token from the one before it.
    follows: bool,
    line: usize,
}

/// The labels for a command and the scripts inside its shell wrappers. Both the
/// source and its unquoted words are searched.
pub(super) fn outside(layers: &[String]) -> Vec<&'static str> {
    let mut texts = Vec::new();
    for layer in layers {
        texts.push(tokens(layer));
        let runs = Line::parse(layer).runs;
        let words: Vec<_> = runs.iter().map(|run| run.texts().join(" ")).collect();
        texts.push(tokens(&words.join(" ;\n")));
    }
    LABELS
        .iter()
        .filter(|(label, phrases)| {
            texts.iter().any(|text| {
                phrases.iter().any(|phrase| contains(text, phrase))
                    || *label == "merge pull request" && merges_by_api(text)
            })
        })
        .map(|(label, _)| *label)
        .collect()
}

fn tokens(text: &str) -> Vec<Token> {
    let mut tokens: Vec<Token> = Vec::new();
    let (mut inside, mut follows, mut line) = (false, false, 0);
    for c in text.chars() {
        if c.is_alphanumeric() || c == '_' {
            if !inside {
                tokens.push(Token {
                    text: String::new(),
                    follows,
                    line,
                });
            }
            if let Some(token) = tokens.last_mut() {
                token.text.extend(c.to_lowercase());
            }
            inside = true;
        } else {
            follows = (inside || follows) && c.is_whitespace();
            inside = false;
            line += usize::from(c == '\n');
        }
    }
    tokens
}

fn starts(tokens: &[Token], phrase: &str) -> bool {
    let mut tokens = tokens.iter();
    phrase.split(' ').enumerate().all(|(index, word)| {
        tokens
            .next()
            .is_some_and(|token| token.text == word && (index == 0 || token.follows))
    })
}

fn contains(tokens: &[Token], phrase: &str) -> bool {
    (0..tokens.len()).any(|at| starts(&tokens[at..], phrase))
}

/// `gh api` names the merge in its endpoint or query, on the same line. Only
/// the last call before each merge word matters, which keeps this linear.
fn merges_by_api(tokens: &[Token]) -> bool {
    let mut call = None;
    tokens.iter().enumerate().any(|(at, token)| {
        if starts(&tokens[at..], "gh api") {
            call = Some(tokens[at + 1].line);
        }
        call == Some(token.line) && matches!(token.text.as_str(), "merge" | "merged" | "merging")
    })
}
