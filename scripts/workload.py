"""One measured round per disposable x64 worker. Emit only public metrics."""
import json
import os
import platform
from pathlib import Path
import subprocess
import time
from statistics import median
from sample import sample

if os.environ.get("GITHUB_ACTIONS") != "true" or platform.machine() != "x86_64":
    raise SystemExit("Use the hosted measurement workflow")
round_id = int(os.environ["ROUND"])
binary = Path("target/release/tico-runner")
example = Path("target/release/examples/pace")
samples = []
for _ in range(10):
    start = time.perf_counter_ns()
    version = subprocess.check_output([binary, "--version"], text=True)
    samples.append((time.perf_counter_ns() - start) / 1e6)
    assert "0.5.4" in version
worker = dict(revision=os.environ["GITHUB_SHA"], run=os.environ["GITHUB_RUN_ID"],
              round=round_id, image=os.getenv("ImageVersion"), arch=platform.machine(),
              cores=len(os.sched_getaffinity(0)),
              memory_kib=int(Path("/proc/meminfo").read_text().splitlines()[0].split()[1]),
              rustc=subprocess.check_output(["rustc", "-V"], text=True).strip(),
              profile="release", runner_bytes=binary.stat().st_size,
              runner_version_process_ms=median(samples))
print("WORKER_JSON", json.dumps(worker), flush=True)
for index, size in enumerate((1, 10, 30)):
    for fixed in ((False, True) if (round_id + index) % 2 == 0 else (True, False)):
        for mode in (["elapsed", "accelerated", "simulated"] if round_id == 1 else ["elapsed"]):
            cmd = [example, "--turns", str(size), "--mode", mode, "--deltas", "2000"]
            if fixed:
                cmd.append("--fixed")
            start = time.perf_counter()
            label = f"{mode}.{'fixed' if fixed else 'adaptive'}.{size}"
            record = json.loads(sample(label,cmd,capture=True))
            record.update(round=round_id, process_wall_s=time.perf_counter()-start)
            if (record["events"] != size * 2012 or not record["verified"]
                    or record["deltas_per_turn"] != 2000 or record["turns"] != size
                    or record["first_samples"] != size or record["control_samples"] != size * 10):
                raise SystemExit("incomplete workload")
            print("PACE_JSON", json.dumps(record), flush=True)
