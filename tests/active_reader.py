"""HTTP response barriers around the real runner, driven from active_reader.rs."""
import ast
import contextlib
import hashlib
import json
import os
import signal
import sqlite3
import subprocess
import sys
import time
from datetime import datetime, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from queue import Empty, Queue
from threading import Thread


def load_reader(path):
    # Git blob at c4cf6bd11319fd042c6d2156ad8bdc991ba35327. Never import the module.
    source = path.read_bytes()
    blob = b"blob %d\0" % len(source) + source
    if hashlib.sha1(blob).hexdigest() != "34a0b5bae54d9739aff03004c2f473c038af8958":
        raise ValueError("unexpected release_update.py revision")
    reader, = (node for node in ast.parse(source).body
               if isinstance(node, ast.FunctionDef) and node.name == "in_flight")
    scope = {"contextlib": contextlib, "Path": Path}
    exec(compile(ast.Module(body=[reader], type_ignores=[]), "<pinned-reader>", "exec"), scope)
    return scope["in_flight"]


in_flight = load_reader(Path(sys.argv[1]))
directory = Path("runner-state")


def probe(label, folder):
    db = folder / "runner.sqlite"
    files = {suffix or "main": Path(str(db) + suffix).is_file()
             for suffix in ("", "-wal", "-shm")}
    result = {}
    for name, path in [("relative", folder), ("resolved", folder.resolve())]:
        try:
            result[name] = in_flight(path)
        except RuntimeError:
            result[name] = "open failed"
    print("READER_PROBE", label, sqlite3.sqlite_version, files, result, flush=True)
    return result


def compare_journals():
    for mode in ("wal", "delete"):
        folder = Path("control-" + mode)
        folder.mkdir()
        with contextlib.closing(sqlite3.connect(folder / "runner.sqlite")) as c:
            actual, = c.execute("PRAGMA journal_mode=" + mode).fetchone()
            assert actual.lower() == mode
            c.execute("CREATE TABLE attempts(phase TEXT)")
            c.commit()
            probe(mode + "-open", folder)
        probe(mode + "-closed", folder)
        # A cleanly closed database from another SQLite build may have no
        # sidecars. Copy only the empty synthetic main file after checkpoint.
        if mode == "wal":
            isolated = Path("checkpoint-only")
            isolated.mkdir()
            with contextlib.closing(sqlite3.connect(folder / "runner.sqlite")) as c:
                busy, count, copied = c.execute("PRAGMA wal_checkpoint(TRUNCATE)").fetchone()
                assert busy == 0 and count == copied
            (isolated / "runner.sqlite").write_bytes((folder / "runner.sqlite").read_bytes())
            probe("wal-checkpoint-only", isolated)


def check(count, **phases):
    observed = in_flight(directory)
    with contextlib.closing(sqlite3.connect("file:runner-state/runner.sqlite?mode=ro", uri=True)) as db:
        rows = dict(db.execute("SELECT id, phase FROM attempts"))
    print(datetime.now(timezone.utc).isoformat(), "in_flight", observed, rows, flush=True)
    assert observed == count and rows == phases, (observed, rows, count, phases)


class Hub(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def reply(self, data, status=200):
        body = json.dumps(data).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        self.reply([])

    def do_POST(self):
        data = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        path = self.path.removeprefix("/api/v2/")
        if path == "runners/heartbeat":
            return self.reply({"start_places": True})
        if path == "jobs/claim":
            try:
                name = self.server.claims.get_nowait()
            except Empty:
                return self.reply({"attempt": None})
            return self.reply({"attempt": {
                "id": name, "bot": "ops", "lane": name,
                "start_reservation_seconds": 180, "conversation": {"id": name},
                "message": {"id": name, "body": "reply", "from_actor": "human:fixture"},
                "config": {"runtime": "codex", "model": "synthetic",
                           "synthetic_case": "hang" if name in ("lost", "crash") else "ok"},
                "lease_seconds": 4 if name == "lost" else 60,
            }})
        if path.endswith("/inputs"):
            return self.reply({"messages": []})
        if path.endswith("/events") and not self.server.pause_upload:
            return self.reply({"ack_seq": data["events"][-1]["seq"]})

        # Each suspended request has its own response queue. Other lanes can run.
        answer = Queue()
        self.server.requests.put((path, data, answer))
        response = answer.get(timeout=10)
        if response is not None:
            self.reply(*response)


@contextlib.contextmanager
def runner(*claims, pause_upload=False, expected_exit=0):
    with ThreadingHTTPServer(("127.0.0.1", 0), Hub) as hub:
        hub.pause_upload = pause_upload
        hub.claims = Queue()
        hub.requests = Queue()
        for name in claims:
            hub.claims.put(name)
        config = Path("runner.json").resolve()
        config.write_text(json.dumps({"synthetic": True, "capacity": 2,
                                      "url": f"http://127.0.0.1:{hub.server_port}"}))
        server = Thread(target=hub.serve_forever, args=(0.01,), daemon=True)
        server.start()
        child = subprocess.Popen(
            [sys.argv[2], "--config", config, "run", "--once"], stdin=subprocess.DEVNULL,
            env={"TMPDIR": os.environ["TMPDIR"], "TZ": "UTC"},
        )
        try:
            yield hub, child
            code = child.wait(timeout=12)
            assert code == expected_exit, (code, expected_exit)
            assert hub.requests.empty() and hub.claims.empty()
        finally:
            if child.poll() is None:
                child.kill()
                child.wait()
            hub.shutdown()
            server.join()


def wait(hub, path, *, active=True, seconds=9):
    # Sample between barriers too. The first claim may still be in transit.
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if active:
            assert in_flight(directory) > 0, f"false idle before {path}"
        try:
            actual, body, answer = hub.requests.get(timeout=0.005)
        except Empty:
            continue
        assert actual == "attempts/" + path, (actual, path)
        return body, answer
    raise TimeoutError(path)


def start(hub, name):
    _, place = wait(hub, name + "/start-place", active=False)
    check(1, **{name: "claimed"})
    place.put(({"reserved": True},))
    _, started = wait(hub, name + "/started")
    check(1, **{name: "running"})
    started.put(({"started": True},))


def concurrent():
    with runner():
        pass
    assert probe("empty-runner", directory) == {"relative": 0, "resolved": 0}
    check(0)
    with runner("one", "two") as (hub, _):
        # The two reservations may arrive in either order.
        places = {}
        for _ in range(2):
            path, _, answer = hub.requests.get(timeout=9)
            places[path] = answer
        check(2, one="claimed", two="claimed")
        places["attempts/one/start-place"].put(({"reserved": True},))
        _, started = wait(hub, "one/started")
        check(2, one="running", two="claimed")
        started.put(({"started": True},))
        body, done = wait(hub, "one/complete")
        assert body["outcome"] == "completed"
        check(2, one="running", two="claimed")
        done.put(({"accepted": True},))
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline:
            observed = in_flight(directory)
            if observed == 1:
                break
            assert observed == 2, "false idle during concurrent completion"
            time.sleep(0.005)
        check(1, one="synced", two="claimed")
        places["attempts/two/start-place"].put(({"reserved": True},))
        _, started = wait(hub, "two/started")
        check(1, one="synced", two="running")
        started.put(({"started": True},))
        body, done = wait(hub, "two/complete")
        assert body["outcome"] == "completed"
        check(1, one="synced", two="running")
        done.put(({"accepted": True},))
    check(0, one="synced", two="synced")


def lost():
    with runner("lost") as (hub, _):
        start(hub, "lost")
        _, renew = wait(hub, "lost/renew")
        check(1, lost="running")
        renew.put(({"error": {"code": "stale_lease"}}, 409))
        body, done = wait(hub, "lost/complete", seconds=16)
        assert body["outcome"] == "interrupted" and body["text"] == ""
        check(1, lost="running")
        done.put(({"error": {"code": "stale_lease"}}, 409))
    check(0, lost="historical")
    with runner(pause_upload=True):
        pass
    check(0, lost="historical")


def crash():
    with runner("crash", pause_upload=True, expected_exit=-signal.SIGKILL) as (hub, child):
        start(hub, "crash")
        events, upload = wait(hub, "crash/events")
        check(1, crash="running")
        child.kill()
        child.wait(timeout=5)
        upload.put(None)
    check(1, crash="running")
    with runner(pause_upload=True) as (hub, _):
        replay, upload = wait(hub, "crash/events")
        assert replay == events
        check(1, crash="running")
        # Additional committed rows behind the interrupted upload can now drain.
        hub.pause_upload = False
        upload.put(({"ack_seq": replay["events"][-1]["seq"]},))
        body, done = wait(hub, "crash/complete")
        assert body["outcome"] == "interrupted"
        check(1, crash="running")
        done.put(({"accepted": True},))
    check(0, crash="synced")


def retry():
    with runner("retry", expected_exit=1) as (hub, _):
        start(hub, "retry")
        body, done = wait(hub, "retry/complete")
        assert body["outcome"] == "completed"
        check(1, retry="running")
        done.put(({"error": {"code": "answer_lost"}}, 502))
        again, done = wait(hub, "retry/complete")
        assert again == body
        check(1, retry="running")
        done.put(({"error": {"code": "answer_lost"}}, 502))
    check(1, retry="running")
    with runner() as (hub, _):
        replay, done = wait(hub, "retry/complete")
        assert replay == body
        check(1, retry="running")
        done.put(({"accepted": True},))
    check(0, retry="synced")


compare_journals()
for scenario in (concurrent, lost, crash, retry):
    Path(scenario.__name__).mkdir()
    os.chdir(scenario.__name__)
    scenario()
    os.chdir("..")
