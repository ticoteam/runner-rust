"""A separate elapsed full-process workload. No paced text or simulated time."""
import json
import os
from pathlib import Path
import platform
import subprocess
import tempfile
import threading
import time

from idle import Hub, Idle, exited


def rss(pid):
    for line in Path(f"/proc/{pid}/status").read_text().splitlines():
        if line.startswith("VmRSS:"):
            return int(line.split()[1])
    raise RuntimeError("process exited before admission")


class Turns(Hub):
    request_queue_size = 128

    def __init__(self, count, row):
        self.count = count
        self.record = row
        self.guard = threading.Lock()
        self.done = threading.Event()
        self.all_ready = threading.Barrier(count, action=self.snapshot, timeout=8)
        self.starts = set()
        self.completions = set()
        self.events = {}
        self.owner = None
        super().__init__(("127.0.0.1", 0), Handler)

    def snapshot(self):
        # Every fake provider has opened its pipes. None has received its
        # first prompt yet. Only read the runner and its own direct children.
        children = set()
        for thread in Path(f"/proc/{self.owner}/task").iterdir():
            try:
                children.update((thread / "children").read_text().split())
            except FileNotFoundError:
                pass
        sizes = [rss(pid) for pid in children]
        self.record.update(children=len(children), child_rss_sum_kib=sum(sizes),
                           runner_rss_kib=rss(self.owner))
        self.record["admitted_ms"] = self.ms()

    def ms(self):
        return (time.monotonic() - self.begin) * 1000

    def exchange(self, path, body):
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
                return {"attempt": {
                    "id": key, "bot": f"demo{i}", "lane": "main",
                    "conversation": {"id": key}, "lease_seconds": 60,
                    "config": {"runtime": runtime, "model": "fixture"},
                    "message": {"id": key, "from_actor": "human:test", "body": "reply"},
                    "start_reservation_seconds": 30,
                }}
            _, prefix, version, group, key, op = path.split("/")
            assert (prefix, version, group) == ("api", "v2", "attempts")
            rows = self.events[key]
            assert key not in self.completions
            if op == "start-place":
                return {"reserved": True}
            if op == "started":
                assert body["thread_id"] and key not in self.starts
                self.starts.add(key)
            elif op == "inputs":
                return {"messages": []}
            elif op == "renew":
                return {"lease_seconds": 60}
            elif op == "events":
                assert key in self.starts
                for event in body["events"]:
                    assert event["seq"] == len(rows) + 1
                    rows.append(event)
                return {"ack_seq": len(rows)}
            elif op == "complete":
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
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.reply(json.dumps(self.server.exchange(self.path, body)).encode())


def measure(count):
    row = dict(turns=count, round=int(os.environ["ROUND"]), revision=os.environ["GITHUB_SHA"],
               run=os.environ["GITHUB_RUN_ID"], errors=0, assignments=0, desired=0,
               streams=0, verified=False, exit_code=None, timed_out=False)
    binary = Path("target/release/tico-runner").resolve()
    try:
        with tempfile.TemporaryDirectory() as root, Turns(count, row) as hub:
            config = Path(root, "runner.json")
            config.write_text(json.dumps(dict(synthetic=True, capacity=count,
                                              url=f"http://127.0.0.1:{hub.server_port}")))
            hub.begin = time.monotonic()
            with subprocess.Popen([binary, "--config", config, "run", "--once"], cwd=root,
                                  env={"TMPDIR": tempfile.gettempdir()}, stdin=subprocess.DEVNULL,
                                  stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL) as child:
                hub.owner = child.pid
                server = threading.Thread(target=hub.serve_forever, args=(0.02,))
                server.start()
                try:
                    if not exited(child.pid, 30):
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
                       events=sum(map(len, hub.events.values())))
        row["verified"] = (not row["timed_out"] and row["exit_code"] == row["errors"] == 0
                           and row["completions"] == row["starts"] == row.get("children") == count)
    except Exception as error:
        row["error"] = type(error).__name__
    print("TURNS_JSON", json.dumps(row), flush=True)
    return row["verified"]


if __name__ == "__main__":
    if (os.getenv("GITHUB_ACTIONS") != "true" or platform.machine() != "x86_64"
            or platform.system() != "Linux" or not __debug__):
        raise SystemExit("Run with assertions on the standard x64 hosted workflow")
    raise SystemExit(0 if all([measure(size) for size in (1, 10, 30)]) else 1)
