"""Elapsed full-process controls, barriers, and paced Python Pi workloads."""
import json
import os
from pathlib import Path
import platform
import resource
import sys
import subprocess
import tempfile
import threading
import time

from idle import Hub, Idle, exited
from pi_latency import Sample


def rss(pid):
    for line in Path(f"/proc/{pid}/status").read_text().splitlines():
        if line.startswith("VmRSS:"):
            return int(line.split()[1])
    raise RuntimeError("process exited before admission")


def rollup(pid):
    values = {}
    for line in Path(f"/proc/{pid}/smaps_rollup").read_text().splitlines():
        if line.startswith(("Rss:", "Pss:")):
            field, value, unit = line.split()
            assert unit == "kB"
            values[field[:-1].lower()] = int(value)
    assert 0 < values["pss"] <= values["rss"]
    return values


class Turns(Hub):
    request_queue_size = 128

    def __init__(self, count, row):
        self.count = count
        self.record = row
        self.guard = threading.Lock()
        self.done = threading.Event()
        self.all_ready = threading.Barrier(count, action=self.snapshot, timeout=8)
        self.starts = set()
        self.deferred = set()
        self.completions = set()
        self.events = {}
        self.retry = row["mix"] in ("python-retry", "python-delayed", "python-buffered")
        self.controls = self.retry or row["mix"] == "python-controls"
        self.lost = {}
        self.replays = []
        self.sample = Sample(controls=self.controls) if self.controls or row["mix"] == "python-paced" else None
        self.owner = None
        self.prompted = set()
        self.acked = set()
        self.children = set()
        super().__init__(("127.0.0.1", 0), Handler)

    def snapshot(self):
        # All /started requests are pending, before any prompt. Cold Claude
        # workers allocate only after acceptance. Count those separately.
        children = set()
        for thread in Path(f"/proc/{self.owner}/task").iterdir():
            try:
                children.update((thread / "children").read_text().split())
            except FileNotFoundError:
                pass
        self.children = children
        if self.record["mix"].startswith("python"):
            self.record["python_processes"] = sum(
                Path(f"/proc/{pid}/exe").resolve() == Path("/usr/bin/python3").resolve()
                for pid in children)
            assert self.record["python_processes"] == self.count
        self.record.update(snapshot_point="before_started_ack", deferred_claude=len(self.deferred))
        assert len(children) + len(self.deferred) == self.count
        sizes = [rss(pid) for pid in children]
        self.record.update(children=len(children), child_rss_sum_kib=sum(sizes),
                           runner_rss_kib=rss(self.owner))
        self.record["admitted_ms"] = self.ms()

    def after_prompt(self):
        # Every Pi process has produced a delta and is waiting for a steer.
        assert len(self.children) == self.count and not self.completions
        self.record["prompted_ms"] = self.ms()
        for role, pids in (("runner", [self.owner]), ("hub", [os.getpid()]),
                           ("providers", self.children)):
            readings = list(map(rollup, pids))
            for field in ("rss", "pss"):
                self.record[f"prompt_{role}_{field}_kib"] = sum(r[field] for r in readings)
        self.record["snapshot_ms"] = self.ms() - self.record["prompted_ms"]

    def ms(self):
        return (time.monotonic() - self.begin) * 1000

    def exchange(self, path, body, received, raw, request_key):
        with self.guard:
            if path == "/api/v2/runners/heartbeat":
                return {"turns_at_once": self.count, "start_places": True}
            if path == "/api/v2/jobs/claim":
                i = len(self.events)
                if i >= self.count:
                    return {"attempt": None}
                key = f"job{i}"
                self.events[key] = []
                runtime = ("codex", "claude", "antigravity", "pi")[i % 4]
                if self.record["mix"] != "mixed":
                    runtime = "pi"
                return {"attempt": {
                    "id": key, "bot": f"demo{i}", "lane": "main",
                    "conversation": {"id": key}, "lease_seconds": 60,
                    "config": {"runtime": runtime, "model": "fixture",
                               "synthetic_case": "measure-prompt" if self.record["mix"] == "pi-held" else "ok"},
                    "message": {"id": key, "from_actor": "human:test", "body": (
                        f"fixture-paced-2000-tools-{i} {self.record['mix']}" if self.controls else
                        "fixture-paced-2000" if self.sample else
                        "hold-for-pi-measurement" if self.record["mix"] == "python-held" else "reply")},
                    "start_reservation_seconds": 30,
                }}
            if path.endswith("/inputs/release/ack"):
                key = path.split("/")[4]
                assert key in self.prompted and key not in self.acked
                self.acked.add(key)
                return {}
            _, prefix, version, group, key, op = path.split("/")
            assert (prefix, version, group) == ("api", "v2", "attempts")
            rows = self.events[key]
            assert key not in self.completions
            if op == "start-place":
                return {"reserved": True}
            if op == "started":
                assert body["thread_id"] and key not in self.starts
                cold_claude = self.record["mix"] == "mixed" and int(key[3:]) % 4 == 1
                if cold_claude:
                    assert "harness_allocated" not in body
                    self.deferred.add(key)
                else:
                    assert body["harness_allocated"] is True
                self.starts.add(key)
            elif op == "inputs":
                if len(self.prompted) == self.count and key not in self.acked:
                    return {"messages": [{"id": "release", "body": "continue"}]}
                return {"messages": []}
            elif op == "renew":
                return {"lease_seconds": 60}
            elif op == "events":
                assert key in self.starts
                if self.controls:
                    # One serialized synthetic hub service time per request.
                    # Timestamp after the delay, before acknowledging the batch.
                    time.sleep(0.003 + 0.000015 * len(body["events"]))
                    received = time.time_ns()
                if self.lost.get(key):
                    saved, original, ack, closed = self.lost[key]
                    assert raw == saved and request_key == original
                    self.lost[key] = None
                    self.replays.append((received - closed) / 1e6)
                    return {"ack_seq": ack}
                if self.sample:
                    self.sample.accept(key, body, received)
                for event in body["events"]:
                    assert event["seq"] == len(rows) + 1
                    rows.append(event)
                    if self.record["mix"].endswith("-held") and event["kind"] == "delta":
                        assert key not in self.prompted
                        self.prompted.add(key)
                        if len(self.prompted) == self.count:
                            self.after_prompt()
                if (self.retry and key not in self.lost
                        and any(e["kind"] == "tool" for e in body["events"])):
                    assert request_key
                    self.sample.expect_retry(key, body)
                    self.lost[key] = (raw, request_key, len(rows), time.time_ns())
                    return None
                return {"ack_seq": len(rows)}
            elif op == "complete":
                assert not self.lost.get(key)
                assert body["outcome"] == "completed" and body["text"] == "Synthetic reply"
                assert body["last_seq"] == len(rows) > 0
                assert any(event["kind"] in ("message", "delta") for event in rows)
                self.completions.add(key)
                self.record.setdefault("first_completed_ms", self.ms())
                self.record["last_completed_ms"] = self.ms()
                return {"accepted": True}
            else:
                raise ValueError("unexpected request")
        # Do not hold the hub lock while awaiting the other provider processes.
        self.all_ready.wait()
        return {"started": True}


class Handler(Idle):
    disable_nagle_algorithm = True
    timeout = 15

    def do_GET(self):
        if self.path.startswith("/api/v2/attempts/") and self.path.endswith("/skills"):
            return self.reply(b'{"skills":[]}')
        super().do_GET()

    def do_POST(self):
        raw = self.rfile.read(int(self.headers["Content-Length"]))
        answer = self.server.exchange(self.path, json.loads(raw), time.time_ns(),
                                      raw, self.headers.get("Idempotency-Key"))
        if answer is None:
            self.close_connection = True
            return
        self.reply(json.dumps(answer).encode())


def measure(count, mix):
    # The coordinator invokes a fresh Python process per sample. RUSAGE_SELF
    # excludes waited children and includes the HTTP server threads.
    before = resource.getrusage(resource.RUSAGE_SELF)
    start = time.monotonic()
    row = dict(turns=count, mix=mix, round=int(os.environ["ROUND"]), revision=os.environ["GITHUB_SHA"],
               run=os.environ["GITHUB_RUN_ID"], errors=0, assignments=0, desired=0,
               streams=0, verified=False, exit_code=None, timed_out=False)
    binary = Path("target/release/tico-runner").resolve()
    try:
        with tempfile.TemporaryDirectory() as root, Turns(count, row) as hub, tempfile.TemporaryFile() as trace:
            config = Path(root, "runner.json")
            config.write_text(json.dumps(dict(synthetic=True, capacity=count,
                                              integrations={"python_pi_fixture": mix.startswith("python"),
                                                            "measure_delivery": bool(hub.sample)},
                                              url=f"http://127.0.0.1:{hub.server_port}")))
            hub.begin = time.monotonic()
            with subprocess.Popen([binary, "--config", config, "run", "--once"], cwd=root,
                                  env={"TMPDIR": tempfile.gettempdir()}, stdin=subprocess.DEVNULL,
                                  stdout=trace if hub.sample else subprocess.DEVNULL, stderr=subprocess.DEVNULL) as child:
                hub.owner = child.pid
                server = threading.Thread(target=hub.serve_forever, args=(0.02,))
                server.start()
                try:
                    if not exited(child.pid, 60 if hub.sample else 30):
                        row["timed_out"] = True
                        child.kill()
                    _, status, usage = os.wait4(child.pid, 0)
                    wall = time.monotonic() - hub.begin
                    child.returncode = os.waitstatus_to_exitcode(status)
                    row.update(wall_s=wall, user_s=usage.ru_utime, system_s=usage.ru_stime,
                               cpu_cores=(usage.ru_utime + usage.ru_stime) / wall,
                               maxrss_kib=usage.ru_maxrss, in_blocks=usage.ru_inblock,
                               out_blocks=usage.ru_oublock, voluntary=usage.ru_nvcsw,
                               involuntary=usage.ru_nivcsw, exit_code=child.returncode)
                finally:
                    hub.done.set()
                    hub.shutdown()
                    server.join()
            row.update(starts=len(hub.starts), completions=len(hub.completions),
                       events=sum(map(len, hub.events.values())), releases=len(hub.acked))
            if hub.retry:
                assert len(hub.replays) == count
                row.update(replayed=count, retry_receipt_ms=sorted(hub.replays))
            if hub.sample:
                hub.sample.finish(trace, row)
            deadline = time.monotonic() + 3
            while any(Path(f"/proc/{pid}").exists() for pid in hub.children) and time.monotonic() < deadline:
                time.sleep(0.02)
            row["remaining"] = sum(Path(f"/proc/{pid}").exists() for pid in hub.children)
            row["scripts_left"] = len(list(Path(root, "runner-state", "work").glob("*/fixture-pi-*.py")))
        row["verified"] = (row["remaining"] == row["scripts_left"] == 0 and not row["timed_out"] and row["exit_code"] == row["errors"] == 0
                           and (not mix.endswith("-held") or (row["releases"] == count and "snapshot_ms" in row))
                           and row["completions"] == row["starts"] == count
                           and row.get("children", -1) + row.get("deferred_claude", 0) == count)
    except Exception as error:
        row["error"] = type(error).__name__
    harness = resource.getrusage(resource.RUSAGE_SELF)
    wall = time.monotonic() - start
    user = harness.ru_utime - before.ru_utime
    system = harness.ru_stime - before.ru_stime
    row.update(harness_wall_s=wall, harness_user_s=user, harness_system_s=system,
               harness_cpu_cores=(user + system) / wall, harness_maxrss_kib=harness.ru_maxrss,
               harness_in_blocks=harness.ru_inblock - before.ru_inblock,
               harness_out_blocks=harness.ru_oublock - before.ru_oublock,
               harness_voluntary=harness.ru_nvcsw - before.ru_nvcsw,
               harness_involuntary=harness.ru_nivcsw - before.ru_nivcsw)
    print("TURNS_JSON", json.dumps(row), flush=True)
    return row["verified"]


if __name__ == "__main__":
    if (os.getenv("GITHUB_ACTIONS") != "true" or platform.machine() != "x86_64"
            or platform.system() != "Linux" or not __debug__):
        raise SystemExit("Run with assertions on the standard x64 hosted workflow")
    if len(sys.argv) == 3:
        mix, size = sys.argv[1:]
        assert mix in ("mixed", "pi", "pi-held", "python", "python-held", "python-paced", "python-controls",\
                       "python-retry", "python-delayed", "python-buffered") and size in ("1", "10", "30")
        raise SystemExit(0 if measure(int(size), mix) else 1)
    # Matched comparison. Alternate first provider by load and round.
    failed = False
    for index, count in enumerate((1, 10, 30)):
        order = ("mixed", "pi")
        if (int(os.environ["ROUND"]) + index) % 2:
            order = order[::-1]
        for mix in (*order, "python", "pi-held", "python-held"):
            result = subprocess.run([sys.executable, __file__, mix, str(count)])
            failed |= result.returncode != 0
    raise SystemExit(1 if failed else 0)
