# Idle runner resource check

On a trusted push to the standard GitHub-hosted `ubuntu-24.04` x64 worker, run
`python3 scripts/idle.py` once per numbered `ROUND` after the locked release
build of `tico-runner`. Keep the revision, job and run with the worker and
compiler metadata for that round. Each invocation emits one `IDLE_JSON` line.
Use only verified rounds for medians and ranges. Report missing or failed
rounds separately.

[The harness](../scripts/idle.py) launches the release binary in continuous
`run` mode with capacity one, an empty temporary state directory and only
`TMPDIR` in the child environment. A private loopback hub returns no assignments,
acknowledges heartbeats and answers every claim with a null attempt. It holds
the event stream open with comments that supply no work. No provider runs.
The harness suppresses child output and HTTP logs and discards the directory.

The child must stay alive for ten seconds, fetch assignments, connect to the
stream, send at least one heartbeat and receive at least two empty claim
responses. The hub rejects unexpected routes and counts attempt start requests
in `starts`, which must be zero. After sampling memory, the harness sends
SIGTERM and requires exit code zero within three seconds. A forced kill,
hub error or missing CPU or memory reading fails verification. Failures retain
available measurements and return a nonzero script status.

| Fields | Interpretation |
| --- | --- |
| `first_heartbeat_ms` | Monotonic time from just before launch until the hub reads the first heartbeat request. |
| `wall_s` | Launch through reaping the child, including startup, idle polling and shutdown. |
| `user_s`, `system_s`, `cpu_cores` | Linux `wait4` user and kernel CPU seconds for the runner. Their sum divided by wall seconds gives average logical cores. The Python hub runs in the parent and its CPU is excluded. |
| `idle_rss_kib`, `idle_hwm_kib` | Linux process status `VmRSS` and `VmHWM` just before SIGTERM. These estimate current resident memory and the peak since exec through that sample. |
| `maxrss_kib` | Linux `wait4` peak resident memory through exit. It can include the pre-exec launch image and shutdown. Use the separate idle sample for resident memory at the end of the interval. |
| `in_blocks`, `out_blocks`, `voluntary`, `involuntary` | Kernel filesystem input and output block counts and voluntary and involuntary context switches from the same child. |

This short interval covers the initial heartbeat and several polls as the
[supervisor](../src/supervisor.rs) increases its delay to two seconds. Its
normal heartbeat interval is fifteen seconds. The check leaves recurring
heartbeat costs, long-run memory growth, outages, active turns, real services
and other platforms unmeasured. The protocol alone establishes no passing result.
