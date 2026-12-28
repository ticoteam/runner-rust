"""Same Linux host, HTTP receiver, start barrier and provider stimulus for each runner."""
from collections import Counter
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from threading import Thread, Event, Lock
from time import monotonic_ns as ns
import hashlib
import json
import math
import os
import platform
import re
import resource
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import traceback

assert __debug__ and os.environ.get("RUNNER_ENVIRONMENT") == "github-hosted"
assert sys.platform == "linux" and platform.machine() == "x86_64"
here = Path(__file__).resolve().parent
peer = here / "pi.py"
lang, size, turn, binary, source, scenario = sys.argv[1:]
assert scenario in ("text", "tools", "lost", "gated")
lose_reply = scenario in ("lost", "gated")
with_tools = scenario != "text"
size = int(size)
assert size in (1, 10, 30)
binary, source = Path(binary).resolve(), Path(source).resolve()
ids = [f"pi{i:02d}" for i in range(size)]
expected = {k: "".join(f"{k}/{i:04d}." for i in range(2000)) for k in ids}
now = lambda: ns() / 1e6


def percentile(values, p=95):
    return round(sorted(values)[math.ceil(len(values)*p/100)-1], 3)


def traffic(h, path, data, seen, raw, key):
    if path == "runners/heartbeat":
        return dict(turns_at_once=size, start_places=True)
    if path == "jobs/claim":
        if h.sent == size:
            return dict(attempt=None)
        aid = ids[h.sent]
        h.sent += 1
        return dict(attempt=dict(id=aid, bot="bench"+aid, lane="main",
            message=dict(id=aid, body=f"pipe-study {aid} port={h.server_port}",
                         conversation_id=aid, from_actor="human:test"),
            config=dict(runtime="pi", harness="pi", model="fixture"),
            conversation=dict(id=aid), start_reserved=True,
            start_reservation_seconds=180, lease_seconds=120))
    prefix, aid, op = path.split("/")
    assert prefix == "attempts" and aid in ids
    if op == "start-place":
        return dict(reserved=True)
    if op == "started":
        assert aid not in h.started
        h.started.add(aid)
        return dict(started=True)
    if op == "renew":
        return dict(lease_seconds=120)
    if op in ("inputs", "goal"):
        return dict(messages=[], stop=False)
    if op == "events":
        assert aid in h.started and aid not in h.completed
        h.uploads += 1
        batch = data["events"]
        assert batch and key == f"events:{aid}:{batch[0]['seq']}:{batch[-1]['seq']}", "range key"
        dropped = h.pending.pop(aid, None)
        if dropped is not None:
            sent, original_key, body, rows = dropped
            # Compare the entire recorded prefix even if later rows were added.
            assert batch[:len(rows)] == rows, "retry changed an earlier event"
            if key == original_key:
                assert body == raw, "same key changed bytes"
                h.identical += 1
            else:
                assert len(batch) > len(rows), "changed range without extending it"
            h.retry_ms.append((seen - sent) / 1e6)
            batch = batch[len(rows):]
        for row in batch:
            h.seq[aid] += 1
            assert row["seq"] == h.seq[aid], "event order"
            h.kinds[row["kind"]] += 1
            if row["kind"] == "delta":
                text = row["payload"]["text"]
                h.parts[aid].append((text, seen))
                h.length[aid] += len(text)
            elif row["kind"] == "tool":
                p = row["payload"]
                h.tools[aid].append((h.length[aid], p.get("name"), p.get("tool"), p.get("phase"), h.uploads, seen))
        # Store the first batch containing a tool, then close without replying.
        if lose_reply and aid not in h.dropped and h.tools[aid]:
            h.dropped.add(aid)
            h.pending[aid] = (seen, key, raw, batch)
            return None
        return dict(ack_seq=h.seq[aid], historical=False)
    assert op == "complete" and aid not in h.completed
    assert aid not in h.pending, "completed before replay"
    assert data["last_seq"] == h.seq[aid] and data["outcome"] == "completed", "turn outcome"
    assert data["text"] == expected[aid], "final text"
    h.completed[aid] = seen
    return dict(accepted=True)


class Server(ThreadingHTTPServer):
    request_queue_size = 256
    daemon_threads = True


class HTTP(BaseHTTPRequestHandler):
    disable_nagle_algorithm = True
    timeout = 120

    def log_message(self, *unused):
        pass

    def reply(self, obj):
        buf = json.dumps(obj, separators=(",", ":")).encode()
        self.send_response(200)
        self.send_header("Content-Length", str(len(buf)))
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(buf)

    def do_GET(self):
        route = self.path.split("?")[0]
        if route.endswith("/me/events"):
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            try:
                while not self.server.end.is_set():
                    self.wfile.write(b": idle\n\n")
                    self.server.end.wait(3)
            except OSError:
                pass
            return
        obj = {}
        if route.endswith("/desired"):
            obj = dict(version="0.5.4", features={})
        elif route.endswith("/assignments"):
            obj = []
        elif route.endswith("/skills"):
            obj = dict(skills=[])
        self.reply(obj)

    def do_POST(self):
        h = self.server
        try:
            raw = self.rfile.read(int(self.headers["Content-Length"]))
            data = json.loads(raw)
            seen = ns()
            if self.path == "/fixture/ready":
                with h.guard:
                    aid = data["aid"]
                    assert aid in ids and aid not in h.pids
                    h.pids[aid] = data["pid"]
                    if len(h.pids) == size:
                        h.ready_at = seen
                        h.ready.set()
                assert h.release.wait(75)
                self.reply(dict(start=h.start, tools=with_tools, gate=scenario=="gated"))
                return
            if self.path == "/fixture/after-drop":
                aid = data["aid"]
                assert scenario == "gated" and aid in ids
                with h.guard:
                    assert aid in h.pids and aid not in h.gated
                    h.gated.add(aid)
                # Do not hold the hub lock while waiting for the first tool request.
                assert h.closed[aid].wait(10), "first tool start blocked behind its end"
                self.reply(dict(dropped=True))
                return
            if self.path == "/fixture/emitted":
                with h.guard:
                    aid = data["aid"]
                    assert aid in h.pids and aid not in h.emitted and len(data["stamps"]) == 2000
                    h.emitted[aid] = data
                self.reply({})
                return
            assert self.path.startswith("/api/v2/")
            path = self.path.split("?")[0].removeprefix("/api/v2/")
            with h.guard:
                h.routes[path.split("/")[-1]] += 1
                reply = traffic(h, path, data, seen, raw, self.headers.get("Idempotency-Key"))
            if reply is None:
                self.close_connection = True
                if scenario == "gated":
                    aid = path.split("/")[1]
                    assert aid in h.dropped
                    self.connection.shutdown(socket.SHUT_WR)
                    h.closed_at[aid] = ns()
                    h.closed[aid].set()
                return
            self.reply(reply)
            if path.endswith("/complete") and len(h.completed) == size:
                h.done.set()
        except Exception as exc:
            if not h.error:
                h.error = type(exc).__name__
                print("Hub error", self.path.split("?")[0], h.error, flush=True)
                traceback.print_tb(exc.__traceback__, limit=4)
            h.ready.set()
            h.done.set()
            self.close_connection = True


@contextmanager
def hub():
    with Server(("127.0.0.1", 0), HTTP) as h:
        h.end, h.ready, h.release, h.done = (Event() for _ in range(4))
        h.guard, h.started = Lock(), set()
        h.seq, h.kinds, h.routes = Counter(), Counter(), Counter()
        h.sent = h.uploads = 0
        h.error, h.pids, h.emitted, h.completed = "", {}, {}, {}
        h.parts = {aid: [] for aid in ids}
        h.length, h.tools = Counter(), {aid: [] for aid in ids}
        h.dropped, h.pending, h.identical, h.retry_ms = set(), {}, 0, []
        h.closed, h.closed_at, h.gated = {aid: Event() for aid in ids}, {}, set()
        thread = Thread(target=h.serve_forever, args=(.02,))
        thread.start()
        try:
            yield h
        finally:
            h.release.set()
            h.end.set()
            h.shutdown()
            thread.join()


def tree(pid):
    parents = {}
    for entry in Path("/proc").glob("[0-9]*/stat"):
        try:
            parents[int(entry.parent.name)] = int(entry.read_text().rsplit(")", 1)[1].split()[1])
        except (OSError, ValueError, IndexError):
            continue
    members = {pid}
    while True:
        more = {child for child, parent in parents.items() if parent in members} - members
        if not more:
            return members
        members |= more


def memory(group):
    by_process = []
    for pid in group:
        readings = Path(f"/proc/{pid}/smaps_rollup").read_text()
        values = {k:int(v) for k,v in re.findall(r"^(Rss|Pss):\s+(\d+) kB$", readings, re.M)}
        by_process.append([values["Rss"],values["Pss"]])
    return dict(count=len(group), rss_kib=sum(x[0] for x in by_process),
                pss_kib=sum(x[1] for x in by_process))


def command(root, url):
    cfg = dict(url=url, capacity=size)
    env = dict(HOME=str(root), PATH="/usr/bin:/bin", TMPDIR="/tmp")
    cwd = root
    if lang == "rust":
        assert peer.read_bytes() == (source/"tests/fixtures/pi_rpc.py").read_bytes()
        cfg.update(synthetic=True, integrations=dict(python_pi_fixture=True))
        cmd = [binary, "--config", root/"runner.json", "run", "--once"]
    elif lang == "blood":
        cfg.update(runner_id="test", token="synthetic", fixture_supervised=True,
                   turns_at_once=size, idle_exit_ms=400)
        (root/".synthetic").touch()
        shutil.copyfile(peer, root/"fake-provider")
        (root/"fake-provider").chmod(0o700)
        cmd = [binary, "run"]
    else:
        assert lang == "rattle"
        cfg.update(runner_id="overlap", token="synthetic", projects_dir="bots", start_places=True)
        (root/"fake").mkdir()
        shutil.copyfile(peer, root/"fake/pi.py")
        cmd = [sys.executable, "supervisor.py", "--root", root, "--binary", binary, "run"]
        cwd = source
    (root/"runner.json").write_text(json.dumps(cfg))
    return cmd, cwd, env


def check(h):
    assert h.sent == len(h.started) == len(h.completed) == len(h.emitted) == size
    assert not h.pending and len(h.dropped) == len(h.retry_ms) == (size if lose_reply else 0)
    assert h.gated == set(h.closed_at) == (set(ids) if scenario=="gated" else set())
    paired = first_paired = 0
    start_ms, end_ms, later_ms, gap_ms = [], [], [], []
    control_ms = []
    emitted, scheduled, lateness, first, first_due, last, tails = [], [], [], [], [], [], []
    for aid in ids:
        received = h.parts[aid]
        assert "".join(x for x,_ in received) == expected[aid], "delta stream mismatch"
        sends = h.emitted[aid]["stamps"]
        # Assign each original fragment the first instant its entire text arrived.
        width = len(expected[aid])//2000
        controls = h.emitted[aid]["controls"]
        expected_tools = [(i*width, f"read_{i}", f"read_{i}", "tool_execution_"+phase)
                          for i in (400,800,1200,1600) for phase in ("start","end")] if with_tools else []
        assert len(controls) == len(h.tools[aid]) == len(expected_tools), "tool count"
        for sent, observed, want in zip(controls, h.tools[aid], expected_tools, strict=True):
            assert observed[:-2] == want, ("tool boundary", aid, observed[:-2], want)
            assert observed[-1] >= sent
            control_ms.append((observed[-1]-sent)/1e6)
        if with_tools:
            batches = [t[-2] for t in h.tools[aid]]
            paired += sum(a == b for a,b in zip(batches[::2],batches[1::2],strict=True))
            first_paired += batches[0] == batches[1]
            start_ms.append(control_ms[-8])
            end_ms.append(control_ms[-7])
            later_ms.extend(control_ms[-6:])
            gap_ms.append((controls[1]-controls[0])/1e6)
            if scenario=="gated":
                assert batches[0] < batches[1]
                assert h.tools[aid][0][-1] <= h.closed_at[aid] <= controls[1]
        times = []
        offset = 0
        for text, at in received:
            offset += len(text)
            times.extend([at]*(offset//width - len(times)))
        assert len(times)==len(sends)==2000
        for i,(sent,got) in enumerate(zip(sends,times)):
            due = h.start + 10_000_000*i
            assert got >= sent >= due
            emitted.append((got-sent)/1e6)
            scheduled.append((got-due)/1e6)
            lateness.append((sent-due)/1e6)
        first.append((times[0]-sends[0])/1e6)
        first_due.append((times[0]-h.start)/1e6)
        last.append((times[-1]-sends[-1])/1e6)
        tails.append((h.completed[aid]-sends[-1])/1e6)
    return dict(verified=True, scenario=scenario, fragments=len(emitted), event_types=dict(h.kinds),
                tool_frames=len(control_ms), tool_p95_ms=percentile(control_ms) if control_ms else None,
                shared_pairs=paired, shared_first_pairs=first_paired,
                start_p95_ms=percentile(start_ms) if with_tools else None,
                end_p95_ms=percentile(end_ms) if with_tools else None,
                end_max_ms=round(max(end_ms),3) if with_tools else None,
                later_tools_p95_ms=percentile(later_ms) if with_tools else None,
                first_pair_emission_gap_p95_ms=percentile(gap_ms) if with_tools else None,
                lost_acks=len(h.dropped), identical_replays=h.identical,
                extended_replays=len(h.dropped)-h.identical,
                retry_p95_ms=percentile(h.retry_ms) if h.retry_ms else None,
                uploads=h.uploads, requests=dict(h.routes), first_p95_ms=percentile(first),
                first_due_p95_ms=percentile(first_due), final_delta_p95_ms=percentile(last),
                tail_to_complete_p95_ms=percentile(tails), due_p95_ms=percentile(scheduled),
                emit_lateness_p95_ms=percentile(lateness), delivery_p50_ms=percentile(emitted,50),
                delivery_p95_ms=percentile(emitted), delivery_p99_ms=percentile(emitted,99),
                delivery_max_ms=round(max(emitted),3))


def trial(root,h):
    cmd,cwd,env=command(root,f"http://127.0.0.1:{h.server_port}")
    result=dict(language=lang,turns=size,order=int(turn),job=os.environ["GITHUB_RUN_ID"],
                revision=revision,
                peer_sha256=hashlib.sha256(peer.read_bytes()).hexdigest(),binary_bytes=binary.stat().st_size,
                cpu_model=next(x.split(":")[1].strip() for x in Path("/proc/cpuinfo").read_text().splitlines()
                               if x.startswith("model name")))
    begin = ns()
    cpu = time_cpu()
    p = subprocess.Popen(cmd,cwd=cwd,env=env,stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL,
                         stderr=subprocess.DEVNULL,start_new_session=True)
    try:
        while not h.ready.wait(.05):
            assert p.poll() is None and ns()-begin<60e9, "barrier timeout or early exit"
        assert not h.error and len(h.started)==size
        providers = set(h.pids.values())
        scan = ns()
        group = tree(p.pid)
        assert len(providers) == size and providers < group
        result.update(ready_ms=(h.ready_at-begin)/1e6, runner=memory(group-providers),
                      peers=memory(providers), driver=memory({os.getpid()}))
        assert group==tree(p.pid)
        result["scan_ms"]=(ns()-scan)/1e6
        h.start = ns() + 250_000_000
        h.release.set()
        assert h.done.wait(95) and not h.error, "completion timeout or hub error"
        finish=max(h.completed.values())
        if lang=="rattle":
            p.terminate()
        assert p.wait(timeout=20)==0, "runner exit"
        end=ns()
        assert not h.error
        stats=resource.getrusage(resource.RUSAGE_CHILDREN)
        result.update(driver_cpu_s=time_cpu()-cpu,
                      tree_cpu_s=stats.ru_utime+stats.ru_stime-base_cpu,
                      tree_max_process_rss_kib=stats.ru_maxrss,
                      peer_cpu_before_end_s=sum(x["cpu_s"] for x in h.emitted.values()),
                      from_release_s=(finish-h.start)/1e9,wall_s=(end-begin)/1e9)
        result.update(check(h))
        return result
    except BaseException:
        print("Failure",lang,size,scenario,"exit",p.poll(),"sent",h.sent,"started",len(h.started),
              "peers",len(h.pids),"emitted",len(h.emitted),"completed",len(h.completed),
              "routes",dict(h.routes),"kinds",dict(h.kinds),flush=True)
        if p.poll() is None:
            os.killpg(p.pid,signal.SIGKILL)
            p.wait()
        raise


def time_cpu():
    r=resource.getrusage(resource.RUSAGE_SELF)
    return r.ru_utime+r.ru_stime


# Use each runner's existing disposable workspace convention.
prefix = {"blood": "blood-runner-", "rattle": "runner-rattle-", "rust": "pi-runner-"}[lang]
with tempfile.TemporaryDirectory(prefix=prefix, dir="/tmp") as path, hub() as server:
    # Obtain the build identity before taking per-trial child usage.
    revision=subprocess.check_output(["git","rev-parse","HEAD"],cwd=source,text=True).strip()
    stats=resource.getrusage(resource.RUSAGE_CHILDREN)
    base_cpu=stats.ru_utime+stats.ru_stime
    row=trial(Path(path),server)
    print("MATCHED_PI",json.dumps(row,sort_keys=True),flush=True)
