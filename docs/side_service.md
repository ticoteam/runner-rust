# Synthetic side services

The reference for this work is [Tico c4cf6bd113](https://github.com/ticoteam/tico/tree/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner_support).
The comparison covers the Rust side-job supervisor, the Python meeting service
and common importer, and the Close transcript service. It uses disposable
fixtures at the provider boundary. All HTTP traffic goes to the runner's
existing loopback hub under `/api/v2/`.

## Running a scenario

Use this example as the `integrations` value of a temporary synthetic
configuration. Give the hub a `GET runners/importers` response of
`{"importers":[{"source":"granola"}]}`, a `POST meetings/import` response
of `{"changed":true}` and an empty JSON object for each status POST.
An empty assignment or HTTP 403 still allows Close to run.

```json
{
  "side_now": "2026-10-10T12:00:00Z",
  "close": true,
  "side_commands": {
    "granola": {
      "stdout": {
        "scopes": [{
          "id": "demo",
          "records": [{
            "external_id": "note1",
            "revision": "v1",
            "owner_email": "author@example.test",
            "started_at": "2026-10-10T11:00:00Z",
            "notes": "Discussed an example"
          }]
        }]
      }
    },
    "close": {
      "stdout": {
        "call": [{
          "id": "late",
          "date_created": "2026-10-10T11:30:00Z",
          "status": "completed"
        }],
        "meeting": []
      }
    }
  }
}
```

This example reports one Granola import and one pending call. The presence
of the `side_commands` object selects `SideJobs::tick_hub`'s service flow.
Omit that object to use [completed-window fixtures](side_compat.md). The
two inputs describe different stages of a pass and cannot be combined.
The optional RFC 3339 `side_now` pins the provider clock. The runner's
elapsed seconds drive assignment polls and retries independently.

Each source supplies a JSON value in `stdout`. The existing command
factory emits that value through its fixed printf fixture. A nonzero
`exit` selects the fixed failure fixture. The factory limits arguments to
96,000 bytes, so use small synthetic examples only. There is no shell,
executable or endpoint field. Keep all fixture data disposable and public.
An absent source simulates missing credentials. A top-level `http_status`
in the output simulates a failing provider. Error reports use fixed messages.

* Meeting scopes contain normalized records. Zoom accepts VTT text.
  Granola and Google Meet accept transcript arrays with `speaker`, `text`,
  `start_ms` and `end_ms`. Set `pending` on an unfinished record.
  Per-source output may include `private` and `backfill_days`.
* Close expects both `call` and `meeting` arrays. Completed rows may
  include `recording_transcript` or `transcripts`, respectively, containing
  utterances timed in seconds. Supply resolved `owner_email`, `lead_name`
  and `contact_name` fields directly. For queued rows absent from the
  listing, provide `details` keyed first by kind and then by ID. The
  value can be an activity or an object like `{"http_status":404}`.
* The hub handles roster misses through the `not_found` refusal code
  and `GET config` with an `owner_email`. Granola skips unmatched authors.
  Other sources can retry once under the company owner. A successful
  import reply must carry a boolean `changed`. Close resubmits revisions
  in the overlap window and relies on that flag for its changed count.

## Evidence and gaps

The hosted test target is `cargo test --locked --test side_service`.
Each test uses a temporary SQLite database, loopback Axum hub and fixed
fake commands. Outcomes were pending at handoff. See the coordinated
run record for subsequent results.

| Reference behavior | Test in `tests/side_service.rs` | Remaining work |
| --- | --- | --- |
| `sidejobs.rs` and `test_service_runs_only_available_importers_and_ignores_retired_old_server_assignments` | `assignment_relay_retry_and_revoke` checks filtering, hint, failed poll, 403, failed status POST and independent 60/120 second retries | Verify stream negotiation, process death during upload and a full supervisor run |
| Google Meet mapping, Zoom VTT, Granola privacy and revision tests in `test_importers.py` | The assignment test checks turn merging. `accepted_revisions_survive_failure_and_restart` checks fallback, privacy, unmatched Granola authors, skipped deleted counts, failed windows, revision reuse after reopening and a pending hold | Raw pagination, URL rules, download redirects, signed assertions, opt-in visibility, full context and media fields, backfill boundaries and live credential flows remain outside these tests |
| `test_late_transcript_is_retried_and_revisions_are_idempotent` and the deleted-activity queue test in `test_close_calls.py` | `close_rechecks_late_revised_and_deleted_activities` checks delayed, unchanged and changed turns, expiry, retry deferral, removal, fallback and multiple transcript indexes | Provider paging, lookup calls, Close backfill, repeated day-boundary rows, malformed payloads, large queues, lost replies and true server deduplication remain unproved |

The service keeps the existing child lifecycle and runs the synthetic
passes in the supervisor's maintenance task. This shares one assignment
poll and avoids another process reading the same fixtures. It also means
slow hub calls can delay maintenance. Independent Python worker scheduling,
the helper's separate assignment refresh, hot reload, full error text,
credential discovery, real-provider interoperability and platform-specific
behavior have no parity claim. The service records each accepted revision
and commits complete windows independently. It has no atomic transaction
spanning an HTTP acknowledgement and SQLite. Replaying that interval
requires an idempotent hub. The existing completed-window API remains
available to exercise shared state without running commands.

## Work record

One delegated Rust agent started at 2026-12-28 12:27:31 UTC. The supervisor
API and initial regression tests were handed off by 12:32:59 UTC. The
initial work ended at 12:33:55 UTC. The agent inspected the pinned
sources read-only and wrote independent Rust
logic. The existing fake command factory and loopback client allowed tests
to exercise real processes and HTTP without provider access. A second
set of assignment and state APIs would have duplicated the existing
supervisor and SQLite projection. No local build, formatting or test run
was performed. First compile, working turn, CI waits, retry costs, model
time, cache reads, cache writes, uncached input, output and monetary cost
were unknown at handoff. Cumulative agent time belongs in the coordinated
record.
