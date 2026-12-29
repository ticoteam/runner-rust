# Shared side-job state

[The pinned Python state API](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner_support/state.py)
and [the Rust omitted-file tracker](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/state.rs)
use four tables in the synthetic state directory's `runner.sqlite`.
`jobs::SideState::open` uses the runner's shared connection setup. Both writers see
committed changes directly. No conversion, copy or deletion of unrelated state is required.

| Reference | Rust behavior | Evidence in `tests/side_compat.rs` |
| --- | --- | --- |
| `import_cursor` | Read or replace text by source, including opaque values. | `opaque_cursors_and_independent_pending_keys_round_trip` |
| `import_phase` | Read a revision by source and external ID. An empty phase means read. Updating the phase retains the meeting ID unless a new ID is provided. | Both the opaque cursor test and `shared_side_results_survive_restart_and_external_updates` |
| `close_pending` | `check_close` keeps the original creation time. `pending_close` looks up one activity. `close_pending(limit)` orders all kinds by last check. `remove_close` deletes one key idempotently. | Both tests above |
| `unreported` | Compare a complete per-bot path and stamp list to `left_out_reported`. Return new or changed paths in input order, forgetting missing paths. | `shared_side_results_survive_restart_and_external_updates` |
| Importer service and Close | Only running, assigned synthetic services can commit windows. A failed window rolls back its writes. | `stopped_or_failed_windows_do_not_stamp_progress` and the restart test |

The restart test reads just the initialization SQL from the pinned reference when
`REFERENCE` is supplied by CI. A second SQLite connection seeds and inspects the
same database and changes a cursor and a file stamp between hosts. Without that
checkout the test uses the shared initializer, which leaves independent schema
verification open. See the coordinated run record for outcomes. All three tests
were awaiting CI when written.

## Fixture contract and limits

`SideJobs::new(root)` accepts the existing private temporary state directory.
`tick` consumes optional `side_results` from the synthetic integration settings.
Each element represents a completed window or file snapshot. Results stay local.
For example, this input advances one scope and retains a call for a later check.

```json
{
  "importers": [{"source": "zoom"}],
  "close": true,
  "side_results": [
    {"kind": "meetings", "source": "zoom", "scope": "team",
     "cursor": "2026-10-02T00:00:00Z",
     "records": [{"external_id": "m1", "revision": "r1"}]},
    {"kind": "close", "resource_type": "call",
     "records": [{"external_id": "c1", "status": "pending", "created": "2026-10-01T12:00:00Z"}]},
    {"kind": "left_out", "bot": "demo", "files": [["sample.txt", "v1"]]}
  ]
}
```

Meeting windows remember changed nonempty revisions under
`meetings:{source}:{scope}`. Close windows use `close-transcripts:{call|meeting}`.
A pending record accepts an optional `checked` time. A finished record clears its
pending row and records the finished phase. A gone record only clears its row.
Close results include the oldest 100 pending entries. An optional window cursor
must be RFC 3339 and only advances. The raw state API accepts any text cursor.
Each window commits as a unit, unlike the helper's separate per-record commits.

Synthetic results stand in for provider responses. Live import, credentials, upload
acceptance, lookback and retry scheduling, pending expiry, actual file discovery
and notification delivery are outside these tests. The tests simulate a clean
reopen and sequential peer updates. Concurrent writers, power loss, mixed-version
processes and platform behavior require separate evidence.
