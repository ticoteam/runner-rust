//! A shell lexer that keeps enough of the source to tell what was written
//! plainly from what quoting or expansion produced. It never runs anything.
//! Text it cannot delimit is swallowed into the current word, so an unusual
//! line loses its label rather than exposing an argument as a program.

/// What encloses the current character. An explicit stack keeps deeply nested
/// input off the thread's stack.
#[derive(Clone, Copy, PartialEq)]
enum Frame {
    Single,
    Double,
    /// `$'...'`, where a backslash can escape the closing quote.
    Ansi,
    Tick,
    Paren,
    Brace,
    /// `${...}` inside double quotes, where an apostrophe is ordinary text.
    QuotedBrace,
}

pub(super) struct Word<'a> {
    /// The word after quote removal. Expansions stay as written.
    pub text: String,
    pub raw: &'a str,
    /// An unquoted expansion held a blank.
    split: bool,
    next: Option<char>,
}

pub(super) enum Part<'a> {
    Word(Word<'a>),
    Redirect {
        op: &'a str,
        attached: bool,
        target: Option<Word<'a>>,
    },
    /// A background `&` or a parenthesis.
    Operator,
}

#[derive(Default)]
pub(super) struct Run<'a> {
    pub parts: Vec<Part<'a>>,
    /// Unquoted `*`, `?`, `[` or `~`.
    pub glob: bool,
    /// An unquoted `{` or `}`.
    pub braces: bool,
    open: bool,
}

/// A line cut at `;`, `|`, `||`, `&&` and newlines. Blank runs are dropped.
#[derive(Default)]
pub(super) struct Line<'a> {
    pub runs: Vec<Run<'a>>,
    /// A `$` or backtick stands where the shell could expand it.
    pub expands: bool,
    /// A quote, escape or substitution has no end.
    pub open: bool,
    comment: bool,
}

/// The command, followed by the script of each plain `sh -c` wrapper in turn.
pub(super) fn layers(command: &str) -> Vec<String> {
    let mut layers = vec![command.to_owned()];
    loop {
        let Some(script) = Line::parse(&layers[layers.len() - 1]).script() else {
            return layers;
        };
        layers.push(script);
    }
}

pub(super) fn assigns(text: &str) -> bool {
    text.split_once('=').is_some_and(|(name, _)| {
        name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    })
}

impl<'a> Line<'a> {
    pub fn parse(text: &'a str) -> Self {
        let mut lexer = Lexer {
            text,
            at: 0,
            run: Run::default(),
            line: Line::default(),
        };
        lexer.read();
        lexer.line
    }

    fn script(&self) -> Option<String> {
        if self.expands || self.open || self.comment {
            return None;
        }
        let [run] = self.runs.as_slice() else {
            return None;
        };
        let [Part::Word(shell), Part::Word(flag), Part::Word(script)] = run.parts.as_slice() else {
            return None;
        };
        // Only flag groups that take no value of their own are understood.
        (matches!(shell.program()?, "sh" | "bash" | "zsh" | "dash")
            && matches!(
                flag.raw,
                "-c" | "-lc" | "-ic" | "-ec" | "-xc" | "-lic" | "-ilc"
            ))
        .then(|| script.text.clone())
    }
}

impl<'a> Run<'a> {
    /// The program written at the start of the run and the words after it.
    /// Only literal assignments and a bare `env` may come first.
    pub fn command(&self) -> Option<(&'a str, Vec<&str>)> {
        let words: Vec<_> = self
            .parts
            .iter()
            .map_while(|part| match part {
                Part::Word(word) => Some(word),
                _ => None,
            })
            .collect();
        let mut at = 0;
        if words.first()?.raw == "env" {
            let past = words[1..]
                .iter()
                .take_while(|word| matches!(word.raw, "-i" | "-0") || word.literal_assignment())
                .count()
                + 1;
            // Another flag may take a private value, so `env` stays the label.
            if words
                .get(past)
                .is_some_and(|word| !word.raw.starts_with('-'))
            {
                at = past;
            }
        }
        at += words[at..]
            .iter()
            .take_while(|word| word.literal_assignment())
            .count();
        let name = words.get(at)?.program()?;
        let args = words[at + 1..].iter().map(|word| word.text.as_str());
        Some((name, args.collect()))
    }

    /// Whether every quote and substitution in the run ends.
    pub fn closed(&self) -> bool {
        !self.open
    }

    /// Whether the run only prepares for the next one.
    pub fn setup(&self) -> bool {
        let mut words = Vec::new();
        for part in &self.parts {
            match part {
                Part::Word(word) if !word.split => words.push(word),
                _ => return false,
            }
        }
        let Some((first, args)) = words.split_first() else {
            return false;
        };
        self.closed()
            && match first.text.as_str() {
                "cd" | "source" | "." => {
                    args.len() <= 1
                        && args
                            .iter()
                            .all(|arg| !arg.text.contains(['<', '>', '|', '&', ';']))
                }
                "export" => !args.is_empty() && args.iter().all(|arg| assigns(&arg.text)),
                "env" => args
                    .iter()
                    .all(|arg| assigns(&arg.text) || matches!(arg.raw, "-i" | "-0")),
                _ => words.iter().all(|word| assigns(word.raw)),
            }
    }

    /// Every word in order. A redirection counts as two, its operator and its
    /// target, so rules about argument counts see it.
    pub fn texts(&self) -> Vec<&str> {
        let mut texts = Vec::new();
        for part in &self.parts {
            match part {
                Part::Word(word) => texts.push(word.text.as_str()),
                Part::Redirect { op, target, .. } => {
                    texts.push(op);
                    texts.extend(target.iter().map(|word| word.text.as_str()));
                }
                Part::Operator => {}
            }
        }
        texts
    }
}

impl<'a> Word<'a> {
    /// The file name of a plainly written program, or None if quoting,
    /// expansion or an attached operator makes it anything else.
    fn program(&self) -> Option<&'a str> {
        let plain = |b: u8| b.is_ascii_alphanumeric() || b"._+/-".contains(&b);
        let ends = matches!(self.next, None | Some(' ' | '\t' | '\n' | ';' | '|' | '&'));
        let name = self.raw.rsplit('/').next()?;
        (ends && self.raw.bytes().all(plain) && (1..=40).contains(&name.len())).then_some(name)
    }

    /// `NAME=value` whose value is fully visible: nothing in it can expand and
    /// its end is certain.
    fn literal_assignment(&self) -> bool {
        if !assigns(self.raw) {
            return false;
        }
        let value = self.raw.split_once('=').map_or("", |(_, value)| value);
        let mut quote = None;
        for c in value.chars() {
            match quote {
                Some(q) if c == q => quote = None,
                Some('"') if matches!(c, '\\' | '$' | '`') => return false,
                Some(_) => {}
                None if matches!(c, '\'' | '"') => quote = Some(c),
                None if c.is_ascii_alphanumeric() || "._/:@%+,-".contains(c) => {}
                None => return false,
            }
        }
        quote.is_none()
    }
}

struct Lexer<'a> {
    text: &'a str,
    at: usize,
    run: Run<'a>,
    line: Line<'a>,
}

impl<'a> Lexer<'a> {
    fn rest(&self) -> &'a str {
        &self.text[self.at..]
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn cut(&mut self, separator: usize) {
        self.at += separator;
        let run = std::mem::take(&mut self.run);
        if !run.parts.is_empty() {
            self.line.runs.push(run);
        }
    }

    fn read(&mut self) {
        while let Some(c) = self.peek() {
            let rest = self.rest();
            match c {
                ' ' | '\t' => self.at += 1,
                '\\' if rest.starts_with("\\\n") => self.at += 2,
                '#' => {
                    let end = rest.find('\n').unwrap_or(rest.len());
                    self.line.expands |= rest[..end].contains(['$', '`']);
                    self.line.comment = true;
                    self.at += end;
                }
                '\n' | ';' => self.cut(1),
                '|' => self.cut(if rest.starts_with("||") { 2 } else { 1 }),
                '&' if rest.starts_with("&&") => self.cut(2),
                '&' if rest.starts_with("&>") => self.redirect(),
                '<' | '>' => self.redirect(),
                '&' | '(' | ')' => {
                    self.run.parts.push(Part::Operator);
                    self.at += 1;
                }
                _ => {
                    let word = self.word();
                    let descriptor = word.raw.bytes().all(|b| b.is_ascii_digit())
                        && matches!(word.next, Some('<' | '>'));
                    if descriptor {
                        self.redirect();
                    } else {
                        self.run.parts.push(Part::Word(word));
                    }
                }
            }
        }
        self.cut(0);
    }

    fn redirect(&mut self) {
        // Longer operators come before their prefixes.
        const OPERATORS: [&str; 14] = [
            "&>>", "&>", "<<<", "<<-", "<<", "<&", "<>", "<(", "<", ">>", ">&", ">|", ">(", ">",
        ];
        let rest = self.rest();
        let len = OPERATORS
            .iter()
            .find(|op| rest.starts_with(**op))
            .map_or(1, |op| op.len());
        self.at += len;
        let blanks = self.rest().len() - self.rest().trim_start_matches([' ', '\t']).len();
        self.at += blanks;
        let target = match self.peek() {
            None | Some('\n' | ';' | '|' | '&' | '(' | ')' | '<' | '>' | '#') => None,
            Some(_) => Some(self.word()),
        };
        self.run.parts.push(Part::Redirect {
            op: &rest[..len],
            attached: blanks == 0,
            target,
        });
    }

    fn word(&mut self) -> Word<'a> {
        use Frame::*;
        let start = self.at;
        let mut text = String::new();
        let mut stack: Vec<Frame> = Vec::new();
        let mut split = false;
        let mut unfinished = false;
        while let Some(c) = self.peek() {
            let top = stack.last().copied();
            let blank = matches!(c, ' ' | '\t' | '\n');
            if top.is_none() && (blank || matches!(c, ';' | '|' | '&' | '(' | ')' | '<' | '>')) {
                break;
            }
            split |= blank && stack[0] != Double && matches!(top, Some(Paren | Tick | Brace));
            self.at += c.len_utf8();
            let next = self.peek();
            match (top, c) {
                (Some(Single | Ansi), '\'') | (Some(Double), '"') => {
                    stack.pop();
                }
                (Some(Tick), '`') | (Some(Paren), ')') | (Some(Brace | QuotedBrace), '}') => {
                    stack.pop();
                    text.push(c);
                }
                (Some(Single), _) => text.push(c),
                (_, '\\') => {
                    let Some(escaped) = next else {
                        unfinished = true;
                        break;
                    };
                    self.at += escaped.len_utf8();
                    if escaped == '\n' && top != Some(Ansi) {
                        continue;
                    }
                    let removed = match top {
                        None => true,
                        Some(Double) => matches!(escaped, '$' | '`' | '"' | '\\'),
                        _ => false,
                    };
                    if !removed {
                        text.push(c);
                    }
                    text.push(escaped);
                }
                (Some(Ansi), _) => text.push(c),
                (_, '$') => {
                    self.line.expands = true;
                    text.push(c);
                    let quoted = matches!(top, Some(Double | QuotedBrace));
                    let frame = match next {
                        Some('(') => Paren,
                        Some('{') if quoted => QuotedBrace,
                        Some('{') => Brace,
                        Some('\'') if !quoted => Ansi,
                        _ => continue,
                    };
                    stack.push(frame);
                    self.at += 1;
                    if frame != Ansi {
                        text.extend(next);
                    }
                }
                (_, '`') => {
                    self.line.expands = true;
                    stack.push(Tick);
                    text.push(c);
                }
                (_, '"') => stack.push(Double),
                (Some(Double | QuotedBrace), _) => text.push(c),
                (_, '\'') => stack.push(Single),
                (Some(Paren), '(') => {
                    stack.push(Paren);
                    text.push(c);
                }
                (Some(_), _) => text.push(c),
                (None, _) => {
                    self.run.glob |= matches!(c, '*' | '?' | '[' | '~');
                    self.run.braces |= matches!(c, '{' | '}');
                    text.push(c);
                }
            }
        }
        if unfinished || !stack.is_empty() {
            self.run.open = true;
            self.line.open = true;
        }
        Word {
            text,
            raw: &self.text[start..self.at],
            split,
            next: self.peek(),
        }
    }
}
