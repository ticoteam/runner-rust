"""One cold/warm pair on a disposable GitHub-hosted worker."""
from contextlib import contextmanager
from datetime import datetime, timezone
import json
import os
from pathlib import Path
import platform
import re
import subprocess
import tempfile
import time
from sample import sample


def utc():
    return datetime.now(timezone.utc).isoformat(timespec="milliseconds")


@contextmanager
def stage(row, name):
    global phase
    phase = row["cache"] + "." + name
    start = time.perf_counter()
    try:
        yield
    except Exception as exc:
        row["failed"] = name
        row["error"] = type(exc).__name__
        if isinstance(exc, subprocess.CalledProcessError):
            row["exit_code"] = exc.returncode
        raise
    finally:
        row["seconds"][name] = round(time.perf_counter() - start, 6)


def run(*args, stdin=None):
    # Only explicitly selected fields leave the worker. Compiler output, tests
    # and proof output may contain absolute paths or synthetic identifiers.
    label = phase
    if phase.endswith("compiler_init"):
        label += "." + args[0]
    if ".verify_" in phase:
        label += "." + args[0].parent.name
    return sample(label, args, stdin=stdin, capture=True)


def check_reply(binary, expected):
    frames = run(binary, "__synthetic", "claude", "normal", stdin='{"type":"user"}\n')
    last = json.loads(frames.splitlines()[-1])
    if last.get("type") != "result" or last.get("result") != expected:
        raise ValueError("unexpected synthetic reply")


def build(row, binary, *, noop=False):
    optimized = binary.parent.name == "release"
    args = ["cargo", "build", "--frozen"]
    if optimized:
        args.append("--release")
    if os.getenv("CANDIDATE_PAIR") != "1":
        run(*args)
        return
    # The first restored build may recompile. Count this separately from
    # the explicit no-op so a stale cache cannot masquerade as a fresh one.
    output = run(*args, "--message-format=json")
    artifacts = [frame for line in output.splitlines()
                 if (frame := json.loads(line)).get("reason") == "compiler-artifact"]
    if not any(frame.get("executable") == str(binary) for frame in artifacts):
        raise ValueError("missing executable")
    rebuilt = sum(not frame["fresh"] for frame in artifacts)
    key = "noop_release" if noop else binary.parent.name
    row.setdefault("artifacts", {})[key] = {"total": len(artifacts), "rebuilt": rebuilt}
    if noop and rebuilt:
        raise ValueError("unexpected optimized rebuild")


def edit_and_rebuild(row, debug, release):
    source = Path("src/synthetic.rs")
    original = source.read_bytes()
    stat = source.stat()
    try:
        with stage(row, "behavior_edit"):
            needle = b'let text = "Synthetic reply";'
            if original.count(needle) != 1:
                raise ValueError("edit site changed")
            source.write_bytes(original.replace(needle, b'let text = "Measured reply";'))
        with stage(row, "rebuild_debug"):
            run("cargo", "build", "--frozen")
        with stage(row, "rebuild_release"):
            run("cargo", "build", "--frozen", "--release")
        with stage(row, "verify_edit"):
            for binary in (debug, release):
                check_reply(binary, "Measured reply")
    finally:
        with stage(row, "restore_source"):
            source.write_bytes(original)
            os.utime(source, ns=(stat.st_atime_ns, stat.st_mtime_ns))


def measure(row, root):
    warm = row["cache"] == "warm"
    cache = root / "cache"
    snapshot = root / "snapshot.tar.zst"
    target = cache / "target"
    debug = target / "debug/tico-runner"
    release = target / "release/tico-runner"
    tools = root / row["cache"] / "tools"
    traces = root / row["cache"] / "traces"
    traces.mkdir(parents=True)
    os.environ.update(
        CARGO_HOME=str(cache / "cargo"),
        CARGO_TARGET_DIR=str(target),
        CARGO_TERM_COLOR="never",
        npm_config_cache=str(cache / "npm"),
        FV_TRACE_DIR=str(traces),
    )
    if warm:
        with stage(row, "discard"):
            run("python3", "-c", "import shutil,sys; shutil.rmtree(sys.argv[1])", cache)
        with stage(row, "restore"):
            run("tar", "--zstd", "-xf", snapshot, "-C", root)
            if not (cache / "cargo/registry").is_dir() or not all(
                binary.is_file() for binary in (debug, release)
            ):
                raise ValueError("incomplete snapshot")
    with stage(row, "compiler_init"):
        row["rustc"] = run("rustc", "-V").strip()
        row["cargo"] = run("cargo", "-V").strip()
    with stage(row, "fetch"):
        run("cargo", "fetch", "--locked", "--target", "x86_64-unknown-linux-gnu",
            *(["--offline"] if warm else []))
    with stage(row, "build_debug"):
        build(row, debug)
    with stage(row, "build_release"):
        build(row, release)
    if os.getenv("CANDIDATE_PAIR") == "1":
        with stage(row, "noop_release"):
            build(row, release, noop=True)
    row["debug_bytes"] = debug.stat().st_size
    row["release_bytes"] = release.stat().st_size
    with stage(row, "verify_original"):
        for binary in (debug, release):
            check_reply(binary, "Synthetic reply")
    with stage(row, "check"):
        run("cargo", "check", "--frozen", "--all-targets")
    with stage(row, "noop_check"):
        run("cargo", "check", "--frozen", "--all-targets")
    with stage(row, "tests"):
        # Only the optional single-worker comparison opts in. Keep fetch,
        # checks, normal builds and both edited builds on their usual profiles.
        reduced = os.getenv("TEST_PROFILE_TRIAL") == "reduced"
        if reduced:
            assert "CARGO_PROFILE_TEST_DEBUG" not in os.environ
            os.environ["CARGO_PROFILE_TEST_DEBUG"] = "0"
        try:
            tests = run("cargo", "test", "--frozen", "--all-targets", "--no-fail-fast")
        finally:
            if reduced:
                del os.environ["CARGO_PROFILE_TEST_DEBUG"]
        counts = re.findall(
            r"^test result: ok\. (\d+) passed; 0 failed; (\d+) ignored; 0 measured; 0 filtered out;", tests, re.M
        )
        row["passed"] = sum(int(p) for p, _ in counts)
        row["ignored"] = sum(int(i) for _, i in counts)
        if not row["passed"]:
            raise ValueError("no observed tests")
    with stage(row, "proof_setup"):
        run("npm", "install", "--prefix", tools, "--ignore-scripts", "--no-audit",
            "--no-fund", *(["--offline"] if warm else []), "everystate@0.4.14")
    with stage(row, "proofs"):
        os.environ["PATH"] = str(tools / "node_modules/.bin") + ":" + BASE_PATH
        run("python3", "scripts/proof.py")
        os.environ["PATH"] = BASE_PATH
    if not warm:
        # Snapshot before editing. POSIX tar preserves nanosecond mtimes used
        # for Cargo freshness. No shared cache service or external archives.
        with stage(row, "archive"):
            run("tar", "--format=posix", "--zstd", "-cf", snapshot, "-C", root, "cache")
            row["archive_bytes"] = snapshot.stat().st_size
    edit_and_rebuild(row, debug, release)


def main():
    if os.getenv("GITHUB_ACTIONS") != "true" or platform.machine() != "x86_64":
        raise SystemExit("GitHub Actions x64 only")
    disk = os.statvfs(os.environ["RUNNER_TEMP"])
    pair = {
        "round": int(os.environ["ROUND"]),
        "revision": os.getenv("SOURCE_SHA", os.environ["GITHUB_SHA"]),
        "instrumentation": os.environ["GITHUB_SHA"],
        "attempt": int(os.environ["GITHUB_RUN_ATTEMPT"]),
        "arch": platform.machine(),
        "cores": len(os.sched_getaffinity(0)),
        "memory_kib": int(Path("/proc/meminfo").read_text().splitlines()[0].split()[1]),
        "image": os.environ.get("ImageVersion", "unknown"),
        "free_bytes": disk.f_bavail * disk.f_frsize,
        "flags": {
            "build": ["--frozen"],
            "optimized": ["--frozen", "--release"],
            "check": ["--frozen", "--all-targets"],
            "test": ["--frozen", "--all-targets", "--no-fail-fast"],
        },
        "rows": [],
    }
    if os.getenv("CANDIDATE_PAIR") == "1":
        pair["series"] = "candidate"
        pair["flags"]["initial_debug"] = ["--frozen", "--message-format=json"]
        pair["flags"]["initial_release"] = ["--frozen", "--release", "--message-format=json"]
        pair["flags"]["noop_release"] = pair["flags"]["initial_release"]
        if os.getenv("TEST_PROFILE_TRIAL") or pair["revision"] != pair["instrumentation"]:
            raise ValueError("candidate must use the current source and default test profile")
    if trial := os.getenv("TEST_PROFILE_TRIAL"):
        assert trial in {"normal", "reduced"}
        pair["test_debug"] = "0" if trial == "reduced" else "default"
    with tempfile.TemporaryDirectory(dir=os.environ["RUNNER_TEMP"]) as tmp:
        for cache in ("cold", "warm"):
            row = {"cache": cache, "started": utc(), "seconds": {}}
            pair["rows"].append(row)
            try:
                measure(row, Path(tmp))
            except Exception as exc:
                row.setdefault("failed", "setup")
                row.setdefault("error", type(exc).__name__)
            if os.getenv("TEST_PROFILE_TRIAL") and "failed" not in row:
                if row["passed"] != 564 or row["ignored"] != 0:
                    row["failed"] = "unexpected_test_count"
            row["ended"] = utc()
            if "failed" in row:
                break
    data = json.dumps(pair, separators=(",", ":"))
    print("MEASURE_JSON", data, flush=True)
    with open(os.environ["GITHUB_OUTPUT"], "a") as output:
        print(f"pair{pair['round']}={data}", file=output)
    if "failed" in row:
        raise SystemExit(f"{row['cache']} failed at {row['failed']}")


if __name__ == "__main__":
    BASE_PATH = os.environ["PATH"]
    main()
