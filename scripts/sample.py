"""One fresh Linux wait4 measurement per command, including waited descendants."""
import json
import os
import platform
import re
import subprocess
import sys
import tempfile
import time
from contextlib import ExitStack


def sample(phase, command, *, stdin=None, capture=False, control=False):
    if os.getenv("GITHUB_ACTIONS") != "true" or platform.machine() != "x86_64":
        raise SystemExit("Use the standard hosted x64 jobs")
    record = dict(phase=phase, round=int(os.getenv("ROUND", 0)),
                  run=os.environ["GITHUB_RUN_ID"], revision=os.getenv("SOURCE_SHA", os.environ["GITHUB_SHA"]),
                  job=os.environ["GITHUB_JOB"], exit_code=127)
    with ExitStack() as stack:
        output = stack.enter_context(tempfile.TemporaryFile()) if capture else None
        source = None
        if stdin is not None:
            source = stack.enter_context(tempfile.TemporaryFile())
            source.write(stdin.encode())
            source.seek(0)
        begin = time.monotonic_ns()
        try:
            with subprocess.Popen(command, stdin=source, stdout=output,
                                  stderr=subprocess.DEVNULL if capture else None) as process:
                _, status, usage = os.wait4(process.pid, 0)
                elapsed = (time.monotonic_ns() - begin) / 1e9
                process.returncode = os.waitstatus_to_exitcode(status)
                record.update(wall_s=elapsed, user_s=usage.ru_utime, system_s=usage.ru_stime,
                              cpu_cores=(usage.ru_utime + usage.ru_stime) / elapsed,
                              maxrss_kib=usage.ru_maxrss, in_blocks=usage.ru_inblock,
                              out_blocks=usage.ru_oublock, voluntary=usage.ru_nvcsw,
                              involuntary=usage.ru_nivcsw, exit_code=process.returncode)
        finally:
            print("CONTROL_JSON" if control else "RESOURCE_JSON", json.dumps(record),
                  file=sys.stderr, flush=True)
        if control:
            if not (record["exit_code"] == 7 and record["maxrss_kib"] > 0
                    and record["wall_s"] > 0 and record["cpu_cores"] > 0):
                raise RuntimeError("resource accounting negative control failed")
        elif record["exit_code"]:
            if output is not None:
                output.seek(0)
                for line in output.read().decode(errors="replace").splitlines():
                    if re.fullmatch(r"test [a-zA-Z0-9_:]+ \.\.\. FAILED",line):
                        print("FAILED_TEST",phase,line,flush=True)
                    elif match := re.search(r"panicked at ((?:src|tests)/[a-zA-Z0-9_/]+\.rs:\d+:\d+)",line):
                        print("FAILED_LOCATION",phase,match[1],flush=True)
                    elif "linked state file" in line or "database is locked" in line:
                        print("FAILED_REASON",phase,"state links" if "linked state file" in line else "database lock",flush=True)
                    elif re.fullmatch(r"Error: managed restore (?:fixture|create|write|restore|prepare) "
                                      r"at tests/managed_restore\.rs:[0-9]+", line):
                        print("FAILED_OPERATION", phase, line, flush=True)
                    elif match := re.fullmatch(
                        r"(?:Error: | +(?:[0-9]+: )?)(deadline has elapsed|pinned reader integration failed|"
                        r"upload lease lost|another runner owns this state|resource busy|"
                        r"action never read the current link|heartbeat never took the action|fixture checkout remains)", line
                    ):
                        print("FAILED_REASON", phase, match[1], flush=True)
                    elif line.startswith("workspace/tasks/done/app/node_modules blocked=") and '"in_use"' in line:
                        print("FAILED_OPERATION", phase, "node_modules cleanup in_use", flush=True)
            raise subprocess.CalledProcessError(record["exit_code"], phase)
        if output is not None:
            output.seek(0)
            return output.read().decode()


if __name__ == "__main__":
    if sys.argv[1:] == ["--self-check"]:
        sample("exit_control", [sys.executable, "-c", "raise SystemExit(7)"], control=True)
    else:
        try:
            sample(sys.argv[1], sys.argv[2:])
        except subprocess.CalledProcessError as error:
            raise SystemExit(error.returncode if error.returncode > 0 else 128 - error.returncode)
