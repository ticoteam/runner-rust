"""Report only the five expected pairs for the current workflow attempt."""
from datetime import datetime
import json
import os
from statistics import median
from urllib.request import Request, urlopen


ENV = os.environ
REPO = ENV["GITHUB_REPOSITORY"]
RUN = ENV["GITHUB_RUN_ID"]
ATTEMPT = int(ENV["GITHUB_RUN_ATTEMPT"])
LINK = f"https://github.com/{REPO}/actions/runs/{RUN}/attempts/{ATTEMPT}"
STAGES = (
    "compiler_init fetch build_debug build_release verify_original check noop_check "
    "tests proof_setup proofs archive discard restore behavior_edit rebuild_debug "
    "rebuild_release verify_edit restore_source"
).split()


CANDIDATE = ENV.get("CANDIDATE_PAIR") == "1"
if CANDIDATE:
    STAGES.insert(STAGES.index("verify_original"), "noop_release")


def timestamp(value):
    if not value:
        return None
    if str(value).isdigit():
        return int(value)
    return datetime.fromisoformat(value).timestamp()


def difference(start, end):
    if start is None or end is None or end < start:
        return None
    return round(end - start, 3)


def job_timings():
    # Read only this attempt. The hosted jobs API supplies elapsed times, not
    # the account's billing statement. Do not print responses or credentials.
    api = f"https://api.github.com/repos/{REPO}/actions/runs/{RUN}/attempts/{ATTEMPT}"
    request = Request(
        api + "/jobs?per_page=100",
        headers={"Authorization": "Bearer " + ENV["GH_TOKEN"]},
    )
    timings = {}
    try:
        push = timestamp(ENV.get("PUSHED_AT")) if ATTEMPT == 1 else None
        with urlopen(request, timeout=15) as response:
            jobs = json.load(response)["jobs"]
        for job in jobs:
            if job["name"] not in {f"Pair {i}" for i in range(1, 6)}:
                continue
            number = int(job["name"].split()[-1])
            start = timestamp(job.get("started_at"))
            end = timestamp(job.get("completed_at"))
            timings[number] = {
                "job": job["html_url"],
                "conclusion": job["conclusion"],
                "queue": difference(timestamp(job.get("created_at")), start),
                "runner": difference(start, end),
                "push_to_result": difference(push, end),
                "billed": None,
            }
    except (OSError, KeyError, ValueError, TypeError):
        print("Job metadata unavailable. Unobserved times remain unknown.")
    print("TIMING_JSON", json.dumps(timings, separators=(",", ":")))
    return timings


def stats(values):
    values = [v for v in values if v is not None]
    if values:
        return {"n": len(values), "median": median(values), "min": min(values), "max": max(values)}
    return {"n": 0}


def format_stats(record):
    if not record["n"]:
        return "—"
    return "{median:.6f} [{min:.6f}, {max:.6f}] ({n})".format(**record)


def report():
    pairs = json.loads(ENV["PAIRS"])
    timings = job_timings()
    lines = [
        f"## [Five Rust CI pairs]({LINK}) at `{ENV['GITHUB_SHA']}`",
        "",
        "One cold pass and one restored pass per ubuntu-24.04 x64 job. "
        "Compiler preinstalled. Toolchain installation skipped. "
        "Dev and release profiles from the manifest, release debuginfo stripped.",
        "",
        "Pair | Cold | Warm | Cores | RAM KiB | Compiler | Image | Tests passed / ignored by pass",
        "---|---|---|---:|---:|---|---|---",
    ]
    rows = {"cold": [], "warm": []}
    valid = []
    test_counts = set()
    for i in range(1, 6):
        pair = json.loads(pairs.get(f"pair{i}") or "{}")
        job = timings.get(i, {})
        label = f"[{i}]({job.get('job', LINK)})"
        if (pair.get("revision") != ENV.get("SOURCE_SHA", ENV["GITHUB_SHA"]) or pair.get("instrumentation") != ENV["GITHUB_SHA"] or pair.get("attempt") != ATTEMPT
                or pair.get("round") != i or pair.get("arch") != "x86_64"
                or (CANDIDATE and pair.get("series") != "candidate")):
            lines.append(f"{label} | missing or mismatched | — | — | — | — | — | —")
            continue
        passes = pair["rows"]
        status = []
        for state in rows:
            row = next((r for r in passes if r["cache"] == state), None)
            required = set(STAGES) - ({"discard", "restore"} if state == "cold" else {"archive"})
            if row is None:
                status.append("skipped")
            elif row.get("failed"):
                status.append("failed " + row["failed"])
            elif CANDIDATE and (not row.get("passed") or row.get("ignored") != 0):
                status.append("missing or ignored tests")
            elif not required.issubset(row["seconds"]):
                status.append("incomplete")
            else:
                status.append("ok")
        if job.get("conclusion", "success") != "success":
            label += " " + str(job["conclusion"])
        elif status == ["ok", "ok"]:
            valid.append(i)
            for row in passes:
                rows[row["cache"]].append(row)
                test_counts.add(row.get("passed"))
        compiler = passes[0].get("rustc", "unknown")
        counts = ", ".join(f"{r['passed']} / {r['ignored']}" for r in passes if "passed" in r)
        lines.append(f"{label} | {status[0]} | {status[1]} | {pair['cores']} | "
                     f"{pair['memory_kib']} | {compiler} | {pair['image']} | {counts or '—'}")

    lines += [
        "",
        f"### Complete pairs ({len(valid)}/5)",
        "Median [min, max] (n), seconds unless marked. A dash indicates no sample.",
        "",
        "Stage | Cold | Warm",
        "---|---:|---:",
    ]
    summary = {"pairs": valid, "cold": {}, "warm": {}, "job": {}}
    for name in STAGES + ["pass_elapsed", "release_bytes", "archive_bytes"]:
        cells = [name]
        for state, samples in rows.items():
            if name == "pass_elapsed":
                data = [difference(timestamp(r["started"]), timestamp(r["ended"])) for r in samples]
            elif name.endswith("_bytes"):
                data = [r.get(name) for r in samples]
            else:
                data = [r["seconds"].get(name) for r in samples]
            result = stats(data)
            summary[state][name] = result
            cells.append(format_stats(result))
        lines.append(" | ".join(cells))
    lines += ["", "Job metric | Seconds for paired job", "---|---:"]
    for name in ("queue", "runner", "push_to_result", "billed"):
        result = stats(timings.get(i, {}).get(name) for i in valid)
        summary["job"][name] = result
        lines.append(f"{name} | " + (format_stats(result) if result["n"] else "unknown"))
    lines += [
        "",
        "Each pair shares one queue and one push. Push-to-result ends at job completion. "
        "It excludes the report job. Reruns omit push-to-result. "
        "Billing, cost and agent usage are unknown. "
        "Per-round measurements appear in the MEASURE_JSON log lines.",
    ]
    with open(ENV["GITHUB_STEP_SUMMARY"], "a") as output:
        print("\n".join(lines), file=output)
    print("SUMMARY_JSON", json.dumps(summary, separators=(",", ":")))
    if CANDIDATE and len(test_counts) > 1:
        raise SystemExit("Inconsistent candidate test counts")
    if len(valid) != 5:
        raise SystemExit("Incomplete comparison, see the workflow summary")


if __name__ == "__main__":
    report()
