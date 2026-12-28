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


def check(config, expected, trace=None, promise=None):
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
    if expected == 20 and record.get("line") != 6:
        raise SystemExit("update race rejected at the wrong step")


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
            check(broken, 20, trace)
