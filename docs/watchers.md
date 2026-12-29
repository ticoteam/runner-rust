# Watcher workers

The [pinned watcher contract](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/watchers.rs) drives these synthetic cases. The executable runs a private copy of itself in a new temporary directory. A manifest can select one of four exact names with no arguments. It cannot supply executable paths, code, output bytes or environment entries to the child.

| Value of `config.watchers[].run` | Child behavior |
| --- | --- |
| `fixture/scan` | Propose the next integer cursor, log the scan to stdout and write a task event on stderr. |
| `fixture/failure` | Perform a scan and exit with status 3. |
| `fixture/slow` | Perform a scan and sleep for four seconds. A one-second timeout exercises actual termination. |
| `fixture/overflow` | Perform a scan and emit 50 more events, 256 KiB of filler and a trailing sentinel. |

The following assignment works with a synthetic loopback hub and the development command `run --once`.

```json
[
  {
    "bot": "ops",
    "state": "active",
    "config": {
      "runtime": "pi",
      "watchers": [
        {"name": "scan", "run": "fixture/scan", "every": "1m"},
        {"name": "late", "run": "fixture/slow", "every": "1m", "timeout": 1}
      ]
    }
  }
]
```

The supervisor checks current assignments at heartbeat time. It admits new declarations on a 30-second scan schedule and removes absent declarations immediately from future scheduling. Queued and running tasks occupy their bot and watcher name through the report. Three slots cover grant retrieval, child execution and upload. Shutdown can abort outstanding work. A replay fixture supplied under `watcher_results` still follows the synchronous [services](services.md) path and takes precedence over the named child.

Each execution requests `GET runner-watcher-credentials?bot=ops` for the example above. An empty credentials array permits a scan without the marker. A single fixed synthetic entry with kind `env`, name field `env` equal to `WATCHER_KEY` and value `mock-watcher-value` exercises redaction. All other grants are ignored. The worker clears the inherited environment, and the child rejects any hub token. Grant failures end that run before a report.

The two output streams share one temporary file. The first line carries a private numeric cursor proposal. The next 256 KiB are decoded with replacement, redacted and split into at most 50 events and the last 2,000 log characters. The report includes UTC start and finish times, the interval, exit code and timeout flag. Unix timeouts kill the child's process group and wait for the child. Cancelling the run also kills the group. Other platforms use direct child termination. After an accepted `POST runners/watchers`, the runner atomically replaces the previous cursor, including for nonzero exits and completed proposals before a timeout. Refusal leaves the original cursor intact. A replay of the same transition and report content retains its idempotency key even as timestamps change.

## Evidence and limits

| Check | Behavior covered | Outcome at handoff |
| --- | --- | --- |
| `tests/services.rs` • `watcher_contract_and_limits` and `reports_commit_only_the_accepted_cursor` | Declaration parsing, event handling, supplied results, retry and due time | Existing checks, rerun pending |
| `tests/watcher_workers.rs` • `refused_cursor_replays_across_restarts_even_on_nonzero_exit` | Real child, merged streams, grant filtering, redaction, 503 then 200 and restart, stable replay identity, advancement on status 3 | Pending hosted CI |
| `three_workers_allow_claims_and_drain_before_once_exits` | Three simultaneous grant requests and a claim, a queued fourth run, duplicate declarations, timeout with partial output, both output caps and drain | Pending hosted CI |
| `event_lines_include_unicode_and_lone_carriage_returns` | Unicode line separators, carriage returns and CRLF | Pending hosted CI |

The synthetic assignment model substitutes for repository scanning and runner identity lookup. Unknown programs are skipped. Real script permissions, interpreter selection, arbitrary file snapshots, vault files, operator environment inheritance, isolation under a separate user and live grants remain outside this experiment. The numeric cursor uses a separate namespace from the supplied-result fixtures. The 1 MiB state limit applies to each JSON cursor. The fixed overflow case bounds total temporary output, and does not test an unbounded writer. Descendant termination, scheduler cadence under long runs, crash timing between hub acknowledgment and local persistence, repeated error suppression and non-Unix behavior remain unverified.

The watcher subagent first recorded the clock at 2026-12-28 12:15:59 UTC, after reading the pinned source. Exact start is unknown. The code and test handoff was complete by 12:19:59 UTC. One agent worked on this slice without nested agents, local builds or local checks. Coordinator records cover integration and hosted results. Model usage, costs, first compile and first successful execution were unknown at handoff.
