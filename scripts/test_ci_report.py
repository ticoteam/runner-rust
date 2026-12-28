"""Offline reporting controls for the hosted Ubuntu verification job."""
from copy import deepcopy
import json
from pathlib import Path
from ci_report import report, PHASES


def candidate_controls(baseline):
    data = deepcopy(baseline)
    for pair in data["MEASURE"]:
        pair["series"] = "candidate"
        pair["instrumentation"] = pair["revision"]
        for row in pair["rows"]:
            row["seconds"]["noop_release"] = 0.25
    # Candidate stage timers alone cannot stand in for the two commands.
    assert "Complete pairs 0/5" in report(data)
    for record in list(data["RESOURCE"]):
        if record["phase"].endswith(".build_release"):
            phase = record["phase"].replace("build_release", "noop_release")
            data["RESOURCE"].append(dict(record, phase=phase))
    assert "Complete pairs 5/5" in report(data)
    assert "| warm.noop_release | 5 |" in report(data)
    data["RESOURCE"].pop()
    assert "Complete pairs 4/5" in report(data)


def main():
    results = Path("docs/results")
    first = json.loads((results / "ci-trial-1.json").read_text())
    second = json.loads((results / "ci-trial-2.json").read_text())
    incomplete = report(first)
    assert "Complete pairs 1/5" in incomplete
    assert incomplete.count("| 101 |") == 4
    candidate_controls(second)
    complete = report(second)
    assert "Complete pairs 5/5" in complete
    assert "| cold.debug_bytes | 0 | unknown |" in complete
    assert "| worker.free_bytes | 0 | unknown |" in complete
    assert len(PHASES) == 35
    for name in PHASES:
        assert f"| {name} | 5 |" in complete
    for pair in second["MEASURE"]:
        pair["free_bytes"] = 1234
        for row in pair["rows"]:
            row["debug_bytes"] = 567
    missing = second["RESOURCE"].pop()
    changed = report(second)
    assert f"| {missing['phase']} | 4 |" in changed
    assert "| cold.debug_bytes | 5 | 567 " in changed
    assert "| worker.free_bytes | 5 | 1234 " in changed
    second["MEASURE"].append(second["MEASURE"][0])
    try:
        report(second)
    except ValueError as e:
        assert str(e) == "duplicate measurement"
    else:
        raise AssertionError("duplicate measurement accepted")
    print("Report controls passed, including partial data and a duplicate round.")


if __name__ == "__main__":
    main()
