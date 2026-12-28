"""Render one sanitized measure.yml attempt as Markdown, entirely offline."""
import argparse
from datetime import datetime
import json
import math
import re
from statistics import median


ROUNDS = range(1, 6)
CACHES = ("cold", "warm")
COMMON = (
    "compiler_init fetch build_debug build_release verify_original check "
    "noop_check tests proof_setup proofs"
).split()
EDIT = "behavior_edit rebuild_debug rebuild_release verify_edit restore_source".split()
STAGES = {
    "cold": COMMON + ["archive"] + EDIT,
    "warm": ["discard", "restore"] + COMMON + EDIT,
}
COMMANDS = {
    "compiler_init": ["compiler_init.rustc", "compiler_init.cargo"],
    "verify_original": ["verify_original.debug", "verify_original.release"],
    "verify_edit": ["verify_edit.debug", "verify_edit.release"],
    "behavior_edit": [],
    "restore_source": [],
}


def phases_for(stages):
    return [f"{cache}.{name}" for cache in CACHES for stage in stages[cache]
            for name in COMMANDS.get(stage, [stage])]


PHASES = phases_for(STAGES)
JOB_TIMES = ("queue", "runner", "push_to_result", "billed")


def unique(records, field):
    values = {r[field] for r in records if field in r}
    if len(values) > 1:
        raise ValueError(f"mixed {field}")
    return next(iter(values), "unknown")


def index(records, key):
    result = {}
    for record in records:
        name = key(record)
        if name in result:
            raise ValueError("duplicate measurement")
        result[name] = record
    return result


def number(value):
    if type(value) not in (float, int) or not math.isfinite(value) or value < 0:
        raise ValueError("invalid metric")
    return value


def stats(values):
    values = [number(v) for v in values if v is not None]
    if not values:
        return "unknown"

    def fmt(v):
        return str(v) if isinstance(v, int) else f"{v:.6f}".rstrip("0").rstrip(".")

    return f"{fmt(median(values))} [{fmt(min(values))}, {fmt(max(values))}]"


def table(lines, headers, rows):
    def line(cells):
        return "| " + " | ".join(str(c) for c in cells) + " |"

    lines.extend(["", line(headers), line(["---"] * len(headers))])
    lines.extend(line(row) for row in rows)
    lines.append("")


def elapsed(row):
    if row.get("started") and row.get("ended"):
        return (datetime.fromisoformat(row["ended"]) -
                datetime.fromisoformat(row["started"])).total_seconds()


def status(row, stages):
    if not row:
        return "skipped or missing"
    if row.get("failed"):
        return f"failed {row['failed']} (exit {row.get('exit_code', 'unknown')})"
    if not row.get("passed") or any(row.get("seconds", {}).get(s) is None for s in stages):
        return "incomplete"
    return "complete"


def resources(record):
    if any(record.get(k) is None for k in ("wall_s", "user_s", "system_s", "maxrss_kib")):
        return None
    wall = number(record["wall_s"])
    cpu = number(record["user_s"]) + number(record["system_s"])
    if wall:
        return wall, cpu, cpu / wall, number(record["maxrss_kib"])


def report(data):
    run = str(data["run"])
    if not re.fullmatch(r"[1-9][0-9]*", run):
        raise ValueError("invalid run")
    url = f"https://github.com/ticoteam/runner-rust/actions/runs/{run}"
    measures = data.get("MEASURE", [])
    candidate = any(pair.get("series") == "candidate" for pair in measures)
    stages = {cache: list(names) for cache, names in STAGES.items()}
    if candidate:
        if any(pair.get("series") != "candidate" for pair in measures):
            raise ValueError("mixed comparison series")
        for names in stages.values():
            names.insert(names.index("verify_original"), "noop_release")
    phases = phases_for(stages)
    commands = data.get("RESOURCE", [])
    controls = data.get("CONTROL", [])
    records = measures + commands + controls
    if any(str(r.get("run", run)) != run for r in records):
        raise ValueError("mixed run")
    revision = unique(records, "revision")
    attempt = unique(records, "attempt")
    instrumentation = unique(measures, "instrumentation")
    if candidate and revision != instrumentation:
        raise ValueError("candidate source differs from instrumentation")
    arch = unique(measures, "arch")
    cores = unique(measures, "cores")
    image = unique(measures, "image")
    pairs = index(measures, lambda p: p["round"])
    passes = {}
    for i, pair in pairs.items():
        rows = index(pair["rows"], lambda r: r["cache"])
        if i not in ROUNDS or not rows.keys() <= set(CACHES):
            raise ValueError("unexpected round or cache")
        passes.update({(i, cache): row for cache, row in rows.items()})
    rustc = unique(passes.values(), "rustc")
    cargo = unique(passes.values(), "cargo")
    flags = unique([{"flags": json.dumps(p["flags"], sort_keys=True)}
                    for p in measures if "flags" in p], "flags")

    timings = data.get("TIMING", [])
    if len(timings) > 1:
        raise ValueError("multiple timing series")
    jobs = timings[0] if timings else {}
    samples = index(commands, lambda r: (r["round"], r["phase"]))
    failed = []
    for (i, phase), record in sorted(samples.items()):
        if i not in ROUNDS or phase not in phases:
            raise ValueError("unexpected resource round or phase")
        if record.get("exit_code") != 0:
            failed.append((i, phase, record.get("exit_code", "unknown"), record.get("wall_s", "unknown")))

    outcomes = []
    workers = []
    valid = []
    for i in ROUNDS:
        pair = pairs.get(i, {})
        job = jobs.get(str(i), {})
        link = job.get("job")
        if link and not re.fullmatch(re.escape(url) + r"/job/[0-9]+", link):
            raise ValueError("job link outside run")
        label = f"[{i}]({link})" if link else i
        states = [status(passes.get((i, c)), stages[c]) for c in CACHES]
        conclusion = job.get("conclusion") or "unknown"
        measured = all(resources(samples.get((i, phase), {})) for phase in phases)
        if (states == ["complete", "complete"] and conclusion in ("success", "unknown")
                and (not candidate or (measured and conclusion == "success"
                                        and all(passes[i, c].get("ignored") == 0 for c in CACHES)))
                and not any(f[0] == i for f in failed)):
            valid.append(i)
        outcomes.append([label, conclusion, *states, "yes" if i in valid else "no",
                         *(job.get(k) if job.get(k) is not None else "unknown" for k in JOB_TIMES)])
        counts = []
        for cache in CACHES:
            row = passes.get((i, cache), {})
            counts.append(f"{row.get('passed', 'unknown')} / {row.get('ignored', 'unknown')}")
        workers.append([i, pair.get("memory_kib", "unknown"), pair.get("free_bytes", "unknown"), *counts])

    if candidate and len({passes[i, c]["passed"] for i in valid for c in CACHES}) > 1:
        raise ValueError("inconsistent candidate test counts")
    link = url if attempt == "unknown" else f"{url}/attempts/{attempt}"
    lines = [
        f"# Rust CI [run {run}]({link})", "",
        f"**Complete pairs {len(valid)}/5** · Attempt {attempt} · Source `{revision}` · "
        f"Instrumentation `{instrumentation}`", "",
        f"GitHub-hosted ubuntu-24.04 · {arch} · {cores} logical cores · Image {image}", "",
        f"`{rustc}` · `{cargo}` · Compiler installation skipped.", "",
        f"Cargo flags `{flags}`", "",
        "## Pair outcomes and job timings",
    ]
    table(lines, ["Round", "Job", "Cold", "Warm", "Included", "Queue s", "Runner s",
                  "Push to result s", "Billed s"], outcomes)
    table(lines, ["Round", "RAM KiB", "Free bytes", "Cold passed / ignored",
                  "Warm passed / ignored"], workers)
    lines.append("## Command failures")
    if failed:
        table(lines, ["Round", "Phase", "Exit", "Elapsed s"], failed)
    else:
        lines.extend(["", "No failed commands recorded.", ""])
    lines.append("## Controls")
    if controls:
        checks = []
        for r in controls:
            values = resources(r)
            ok = r["phase"] == "exit_control" and r.get("exit_code") == 7 and values and all(values)
            checks.append([r.get("round", "unknown"), r["phase"], r.get("exit_code", "unknown"),
                           "expected" if ok else "failed or incomplete"])
        table(lines, ["Round", "Control", "Exit", "Outcome"], checks)
    else:
        lines.extend(["", "No separate resource controls recorded.", ""])
    lines.extend([
        "Original and edited reply assertions and proof checks are timed below. "
        "Individual proof control outcomes are unavailable.", "",
        "## Complete pair measurements", "",
        "Each statistic is median [min, max]. Missing observations contribute no samples. "
        "Only complete pairs from this attempt contribute. The cold pass starts with empty "
        "Cargo directories. The warm pass restores a local compressed snapshot on the same worker.", "",
        "### Stage timers, sizes and job times", "",
        "Stage seconds include orchestration. Pass elapsed uses UTC timestamps. "
        "Queue, runner, push to pair completion and billing apply once per job. "
        "Cost is unknown.",
    ])
    metrics = []

    def add(name, observations):
        values = [v for v in observations if v is not None]
        metrics.append([name, len(values), stats(values)])

    for cache in CACHES:
        rows = [passes[i, cache] for i in valid]
        for stage in stages[cache]:
            add(f"{cache}.{stage} (s)", (r["seconds"][stage] for r in rows))
        add(f"{cache}.pass_elapsed (s)", map(elapsed, rows))
        if candidate:
            for profile in ("debug", "release", "noop_release"):
                add(f"{cache}.{profile} artifacts rebuilt",
                    (r.get("artifacts", {}).get(profile, {}).get("rebuilt") for r in rows))
        for field in ["debug_bytes", "release_bytes"] + (["archive_bytes"] if cache == "cold" else []):
            add(f"{cache}.{field}", (r.get(field) for r in rows))
    add("worker.free_bytes", (pairs[i].get("free_bytes") for i in valid))
    for field in JOB_TIMES:
        add(f"job.{field} (s)", (jobs.get(str(i), {}).get(field) for i in valid))
    table(lines, ["Metric", "n", "Median [min, max]"], metrics)

    lines.extend(["### Command resources", "",
                  "CPU seconds sum user and system time. Average cores equal CPU seconds "
                  "divided by command elapsed seconds per observation. Peak RSS is the "
                  "largest individual process reported by Linux wait4."])
    summary = []
    for phase in phases:
        observations = [resources(samples[i, phase]) for i in valid if (i, phase) in samples]
        complete = [v for v in observations if v is not None]
        cells = [stats(column) for column in zip(*complete)] if complete else ["unknown"] * 4
        summary.append([phase, len(complete), *cells])
    table(lines, ["Phase", "n", "Elapsed s", "CPU s", "Average cores", "Peak RSS KiB"], summary)
    return "\n".join(lines)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("series", type=argparse.FileType("r", encoding="utf-8"))
    args = parser.parse_args()
    try:
        print(report(json.load(args.series)), end="")
    except (KeyError, TypeError, ValueError, AttributeError) as error:
        parser.error(f"invalid CI series ({type(error).__name__})")
