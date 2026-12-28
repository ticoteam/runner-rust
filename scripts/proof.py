"""Check each upstream promise and each observed scheduler trace separately."""
import json
import os
from pathlib import Path
import subprocess
import tempfile

models = Path(os.environ["REFERENCE"]).resolve() / "formal"
traces = Path(os.environ["FV_TRACE_DIR"]).resolve()
schedules = {
    "CodexReleaseHost": "handoff lost-before-release lost-kept lost-after-park turn-running interrupt-ends interrupt-timeout",
    "RunnerUpdateDrain": "normal decide-race drain",
}


def check(config, expected, trace=None, promise=None, rejected_line=None):
    args = ["everystate"]
    if trace:
        args += ["conform", "-trace", str(trace)]
        if trace.stem.endswith("-interrupt-ends"):
            args += ["-hidden", "1"]
    result = subprocess.run(
        args + ["-json", "-config", str(config), model + ".tla"],
        cwd=models, capture_output=True, text=True,
    )
    lines = [json.loads(line) for line in result.stdout.splitlines() if line.startswith("{")]
    record = lines[-1] if lines else {}
    label = trace.stem if trace else promise or model
    print(label, "expected", expected, "observed", result.returncode, flush=True)
    if result.returncode != expected:
        raise SystemExit(f"{label} failed ({record.get('status', 'tool error')})")
    if expected == 12 and record.get("name") != promise:
        raise SystemExit(f"wrong counterexample for {promise}")
    if expected == 20 and record.get("line") != rejected_line:
        raise SystemExit(f"{label} rejected at the wrong step")


for model, names in schedules.items():
    good = models / (model + ".cfg")
    broken = models / (model + ".broken.cfg")
    check(good, 0)
    config = broken.read_text()
    invariants = next(line for line in config.splitlines() if line.startswith("INVARIANTS "))
    for promise in invariants.split()[2:]:
        with tempfile.NamedTemporaryFile("w", suffix=".cfg") as f:
            f.write(config.replace(invariants, f"INVARIANTS TypeOK {promise}"))
            f.flush()
            check(f.name, 0 if promise == "NeverParkWhileTurnStillRunning" else 12, promise=promise)
    for name in names.split():
        trace = traces / f"{model}-{name}.jsonl"
        check(good, 0, trace)
        if name == "decide-race":
            check(broken, 20, trace, rejected_line=6)
            # Change a single well-typed field at the first decision boundary.
            # Each trace has to fail precisely at that transition.
            rows = trace.read_text().splitlines()
            assert json.loads(rows[1])["action"] == "DecideStart"
            for key, wrong in {"epoch": 1, "dEpoch": 1, "dVerdict": "updating"}.items():
                changed = json.loads(rows[1])
                assert changed["state"][key] != wrong
                changed["state"][key] = wrong
                with tempfile.TemporaryDirectory() as root:
                    negative = Path(root) / f"incorrect-{key}.jsonl"
                    negative.write_text("\n".join([rows[0], json.dumps(changed), *rows[2:]]) + "\n")
                    check(good, 20, negative, rejected_line=2)
