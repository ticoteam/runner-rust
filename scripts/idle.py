"""One no-work interval against a private loopback hub on a hosted Linux worker."""
import json
import os
import platform
import select
import signal
import subprocess
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path


class Hub(ThreadingHTTPServer):
    daemon_threads = False

    def handle_error(self, request, client_address):
        self.record["errors"] += 1


class Idle(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    timeout = 3

    def log_message(self, *args):
        pass

    def reply(self, body):
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        if self.path.split("?")[0] == "/api/v2/runners/desired":
            self.server.record["desired"] += 1
            return self.reply(b'{"version":"0.5.4","features":{}}')
        if self.path == "/api/v2/config":
            self.server.record["configs"] = self.server.record.get("configs", 0) + 1
            return self.reply(b'{"computer_logins_v1":false}')
        if self.path == "/api/v2/runners/assignments":
            self.server.record["assignments"] += 1
            return self.reply(b"[]")
        if self.path.split("?")[0] == "/api/v2/runners/me/events":
            self.server.record["streams"] += 1
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Connection", "close")
            self.end_headers()
            # Keep the listener connected through the client's ten-second read timeout.
            self.wfile.write(b": idle\n\n")
            if not self.server.done.wait(5):
                self.wfile.write(b": idle\n\n")
                self.server.done.wait()
            return
        self.server.record["errors"] += 1
        self.send_error(404)

    def do_POST(self):
        self.rfile.read(int(self.headers["Content-Length"]))
        row = self.server.record
        if self.path == "/api/v2/runners/heartbeat":
            if not row["heartbeats"]:
                row["first_heartbeat_ms"] = (time.monotonic() - self.server.begin) * 1000
            row["heartbeats"] += 1
            return self.reply(b"{}")
        if self.path == "/api/v2/jobs/claim":
            self.reply(b'{"attempt":null}')
            row["claims"] += 1
            return
        if self.path.startswith("/api/v2/attempts/") and self.path.endswith("/started"):
            row["starts"] += 1
        row["errors"] += 1
        self.send_error(404)


def exited(pid, timeout):
    # A pidfd becomes readable at exit without reaping the runner before wait4.
    fd = os.pidfd_open(pid)
    try:
        return bool(select.select([fd], [], [], timeout)[0])
    finally:
        os.close(fd)


def observe(hub, root):
    row = hub.record
    config = Path(root, "runner.json")
    config.write_text(json.dumps(dict(synthetic=True, capacity=1,
                                      url=f"http://127.0.0.1:{hub.server_port}")))
    binary = Path("target/release/tico-runner").resolve()
    hub.begin = time.monotonic()
    with subprocess.Popen([binary, "--config", config, "run"], cwd=root,
                          env={"TMPDIR": tempfile.gettempdir()}, stdin=subprocess.DEVNULL,
                          stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL) as child:
        try:
            if not exited(child.pid, 10):
                status = Path(f"/proc/{child.pid}/status").read_text()
                for line in status.splitlines():
                    if line.startswith("VmRSS:"):
                        row["idle_rss_kib"] = int(line.split()[1])
                    elif line.startswith("VmHWM:"):
                        row["idle_hwm_kib"] = int(line.split()[1])
                os.kill(child.pid, signal.SIGTERM)
                row["term_sent"] = True
                if not exited(child.pid, 3):
                    row["timed_out"] = True
                    os.kill(child.pid, signal.SIGKILL)
        except Exception:
            os.kill(child.pid, signal.SIGKILL)
            raise
        finally:
            _, status, usage = os.wait4(child.pid, 0)
            wall = time.monotonic() - hub.begin
            child.returncode = os.waitstatus_to_exitcode(status)
            row.update(wall_s=wall, user_s=usage.ru_utime, system_s=usage.ru_stime,
                       cpu_cores=(usage.ru_utime + usage.ru_stime) / wall,
                       maxrss_kib=usage.ru_maxrss, in_blocks=usage.ru_inblock,
                       out_blocks=usage.ru_oublock, voluntary=usage.ru_nvcsw,
                       involuntary=usage.ru_nivcsw, exit_code=child.returncode)


def main():
    if (os.getenv("GITHUB_ACTIONS") != "true" or platform.system() != "Linux"
            or platform.machine() != "x86_64"):
        raise SystemExit("Use the hosted Linux x64 measurement workflow")
    row = dict(round=int(os.environ["ROUND"]), revision=os.environ["GITHUB_SHA"],
               run=os.environ["GITHUB_RUN_ID"], job=os.environ["GITHUB_JOB"],
               heartbeats=0, first_heartbeat_ms=None, starts=0, claims=0,
               assignments=0, desired=0, streams=0, errors=0, term_sent=False, timed_out=False,
               idle_rss_kib=None, idle_hwm_kib=None, exit_code=None, verified=False)
    try:
        with tempfile.TemporaryDirectory() as root, Hub(("127.0.0.1", 0), Idle) as hub:
            hub.record = row
            hub.done = threading.Event()
            thread = threading.Thread(target=hub.serve_forever, args=(0.05,))
            thread.start()
            try:
                observe(hub, root)
            finally:
                hub.done.set()
                hub.shutdown()
                thread.join()
        row["verified"] = (
            row["term_sent"] and not row["timed_out"] and row["exit_code"] == 0
            and row["heartbeats"] >= 1 and row["claims"] >= 2 and row["starts"] == 0
            and row["assignments"] >= 1 and row["streams"] >= 1 and row["errors"] == 0
            and row["maxrss_kib"] > 0 and row["cpu_cores"] > 0
            and (row["idle_rss_kib"] or 0) > 0 and (row["idle_hwm_kib"] or 0) > 0
        )
    except Exception as error:
        row["error"] = type(error).__name__
    print("IDLE_JSON", json.dumps(row), flush=True)
    return 0 if row["verified"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
