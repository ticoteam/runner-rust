//! Which shell lines only read. Recovery may repeat such a line, so anything
//! not understood in full is treated as a write.
use super::catalog;
use super::shell::{Line, Part, Run, Word, assigns};

pub(super) fn reads_only(command: &str) -> bool {
    let line = Line::parse(command);
    !command.contains("<<")
        && !line.expands
        && !line.open
        && !line.runs.is_empty()
        && line.runs.iter().all(run)
}

fn run(run: &Run) -> bool {
    let harmless = |part: &Part| match part {
        Part::Word(_) => true,
        Part::Redirect {
            op,
            attached,
            target,
        } => target
            .as_ref()
            .is_some_and(|target| redirect(op, *attached, target)),
        Part::Operator => false,
    };
    if run.braces || !run.parts.iter().all(harmless) {
        return false;
    }
    let assignments = run
        .parts
        .iter()
        .take_while(|part| matches!(part, Part::Word(word) if assigns(word.raw)))
        .count();
    words(&run.texts()[assignments..], run)
}

fn redirect(op: &str, attached: bool, target: &Word) -> bool {
    let all = |allowed: fn(u8) -> bool| target.raw.bytes().all(allowed);
    match op {
        ">" | ">>" | "&>" | "&>>" => target.raw == "/dev/null",
        ">&" => attached && (target.raw == "-" || all(|b| b.is_ascii_digit())),
        "<" => all(|b| b.is_ascii_alphanumeric() || b"._/~+-".contains(&b)),
        _ => false,
    }
}

fn words(words: &[&str], run: &Run) -> bool {
    let Some((program, args)) = words.split_first() else {
        return true;
    };
    let short = |letters: &[char]| {
        args.iter()
            .any(|arg| arg.starts_with('-') && !arg.starts_with("--") && arg.contains(letters))
    };
    let long = |names: &[&str]| args.iter().any(|arg| names.iter().any(|n| option(arg, n)));
    // A file name could expand to one of the options refused below.
    let pattern = args.iter().any(|arg| arg.contains(['*', '?', '[']));
    match *program {
        "ls" | "pwd" | "cat" | "head" | "tail" | "grep" | "wc" | "jq" | "stat" | "which"
        | "diff" | "du" | "df" | "echo" | "printf" | "cut" | "tr" | "realpath" => true,
        "cd" => args.len() <= 1,
        "export" => !args.is_empty() && args.iter().all(|arg| assigns(arg)),
        "env" => {
            let own = args
                .iter()
                .take_while(|arg| assigns(arg) || matches!(**arg, "-i" | "-0"))
                .count();
            // Any other option, such as -S, may name a program.
            !args.get(own).is_some_and(|arg| arg.starts_with('-')) && self::words(&args[own..], run)
        }
        "hub" | "tico" => catalog::resolve(args).1,
        "sort" => !pattern && !short(&['o']) && !long(&["--output", "--compress-program"]),
        "tree" => !pattern && !short(&['o', 'R']) && !long(&["--output"]),
        // A second file name is an output file.
        "uniq" => !pattern && args.iter().all(|arg| arg.starts_with('-')),
        "date" => !pattern && !short(&['s']) && !long(&["--set"]),
        "rg" => !pattern && !long(&["--pre", "--pre-glob", "--hostname-bin"]),
        "fd" => !pattern && !short(&['x', 'X']) && !long(&["--exec", "--exec-batch"]),
        "file" => !pattern && !short(&['C']) && !long(&["--compile"]),
        "git" => !pattern && git(args),
        "find" => {
            !run.glob
                && !args.iter().any(|arg| {
                    ["-delete", "-exec", "-ok", "-fls", "-fprint"]
                        .iter()
                        .any(|action| arg.starts_with(action))
                })
        }
        "awk" => !run.glob && redirects_come_last(run) && awk(args),
        _ => false,
    }
}

/// Whether `arg` is the long option `name`, or an abbreviation of it.
fn option(arg: &str, name: &str) -> bool {
    let given = arg.split('=').next().unwrap_or(arg);
    given.len() > 2 && given.starts_with("--") && name.starts_with(given)
}

fn git(args: &[&str]) -> bool {
    let Some((subcommand, args)) = args.split_first() else {
        return false;
    };
    match *subcommand {
        "status" | "rev-parse" => true,
        "log" | "diff" | "show" => !args.iter().any(|arg| {
            ["--output", "--ext-diff", "--textconv"]
                .iter()
                .any(|name| option(arg, name))
        }),
        "branch" => {
            // A bare name creates a branch unless --list makes it a filter.
            let list = args.contains(&"--list");
            args.iter().all(|arg| match arg.strip_prefix('-') {
                Some(long) if long.starts_with('-') => matches!(
                    long,
                    "-list" | "-all" | "-remotes" | "-verbose" | "-no-color" | "-show-current"
                ),
                Some(flags) => flags.chars().all(|flag| "arlv".contains(flag)),
                None => list,
            })
        }
        _ => false,
    }
}

/// An earlier redirection would be mistaken for the script, leaving the real
/// script unchecked.
fn redirects_come_last(run: &Run) -> bool {
    run.parts
        .iter()
        .skip_while(|part| matches!(part, Part::Word(_)))
        .all(|part| matches!(part, Part::Redirect { .. }))
}

fn awk(args: &[&str]) -> bool {
    let args = match args {
        ["-F", _, rest @ ..] => rest,
        [flag, rest @ ..] if flag.starts_with("-F") => rest,
        _ => args,
    };
    let Some((script, files)) = args.split_first() else {
        return false;
    };
    // These are awk's ways to write a file, run a program or load code.
    !script.starts_with(['-', '<'])
        && !script.contains(['>', '|', '@'])
        && !script.contains("system")
        && !files.iter().any(|file| file.starts_with('-'))
}
