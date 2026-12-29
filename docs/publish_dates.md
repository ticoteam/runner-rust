# Dating reports and retaining unsent files

This slice compares the [pinned publication contract](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/files_publish.rs) with the [Rust publisher](../src/integrations/files.rs). It uses a loopback hub, disposable repositories and synthetic files. The checks [passed on x64](https://github.com/ticoteam/runner-rust/actions/runs/52305323257).

## Decisions

* The turn supplies its locked checkout to the publisher after a successful provider result. Only this checkout can run Git. The publisher subtracts the changed paths relative to HEAD from the tracked files. For each remaining candidate, a literal path lookup obtains the last touching commit's committer time. Untracked files, dirty content, unavailable history and ordinary directory scans use the file's modification time. A publication error leaves the provider outcome intact.
* Explicit publish folders take priority over a regular local manifest and then the defaults of reports and artifacts. A page task or a checkout marked with `.tico-make-page-attempt` skips automatic publication. Candidates prioritize previously unseen paths, newest first within each group. The scan considers up to 2,000 unseen paths plus a 200-path allowance and descends six levels below each configured folder.
* The publisher asks the hub to date up to 500 digests at a time. An unsupported endpoint leaves the remaining digests eligible for upload. A positive date travels as seconds in JSON and with three decimal places in the upload query. A missing date travels as null and the query omits it. A known digest needs no file bytes. Each turn queues up to 40 other files. The summary includes excess candidates as pending, though these require another scan.
* An atomic per-bot ledger stores the original attempt, checkout relative to the temporary state root, relative file name, digest, date and failure count. It contains no file bodies. A drain processes at most 20 entries. Before every upload it checks the path, file policy and digest again. A disappeared, excluded or changed file releases its hold. The next scan can date and submit new content. Network failures, HTTP 429 and 5xx retain the original request through 20 total attempts. A terminal failure is saved before a best-effort empty upload signals failed synchronization.
* A queued entry holds its checkout against worktree removal. An unreadable ledger conservatively holds all trees. The earlier synthetic ledger can lack a date or a checkout. A matching undated publication receives one date check. An earlier pending record requires a fresh scan to identify its checkout. It holds copies with matching paths and digests, and copies that cannot be safely inspected. Missing paths and unrelated readable content are free to go.

## Evidence to run

On a trusted revision in GitHub Actions on a standard GitHub-hosted Ubuntu 24.04 x64 worker, run `cargo test --locked --test publish_dates` and `cargo test --locked --test integrations files_date_first`. The workflow includes these two targets.

| [Test](../tests/publish_dates.rs) | Observable checks |
| --- | --- |
| `completed_turn_dates_clean_dirty_and_new_files_and_survives_scan_errors` | A child runner handles two Codex turns in a managed checkout. An invalid folder preserves completion. The next turn's clean literal path has the source commit time, separate dirty and new files use fixed disk times, and the hub receives bytes only for unknown files. |
| `restart_retries_the_original_request_and_holds_the_registered_tree` | HTTP 429, an attempted removal, reopening the publisher and a changed disk timestamp preserve identical fields, bytes and key. A corrupt ledger also blocks removal. A successful retry permits removal once the ledger is readable. |
| `changed_during_dating_or_before_retry_never_sends_unmatched_bytes` | The hub changes a file during dating. A second edit follows a 503. Neither stale version is delivered under the wrong key. A 404 on dates still allows uploads. |
| `twentieth_retryable_failure_reports_once_and_releases_the_folder` | Exactly 20 attempts, one terminal marker, persistent failure and no remaining hold. |
| `manifest_page_exclusion_date_batches_and_bounded_replay` | Marker exclusion, manifest selection, 501 paths in two date requests, 460 known paths, two drains and one deferred candidate. |
| `undated_legacy_digest_is_confirmed_once_and_zero_time_is_absent` | Existing digest without a date, date confirmation without bytes and omission of zero time from the upload query. |
| `legacy_retry_holds_only_matching_bytes_until_rebound_by_a_scan` | A legacy retry holds a matching copy, permits unrelated cleanup and resolves on a scan. |
| Existing [integration test](../tests/integrations.rs) | Name, type and link exclusions, permanent refusal and restart with a changed digest. |

## Remaining differences

Automatic publication remains opt-in in the synthetic turn configuration. The allowlist remains narrower than the reference. Secret grant lists, owner switching, push-aware commit attribution, side-job publication, per-reason refusal logs and migration of upstream SQLite rows are outside this slice. The ledger keeps one settled version per bot and path. A turn drains that bot's queue. A separate retry pass visits bot ledgers by oldest outstanding entry, without enforcing global per-file ordering. The shared publisher serializes its own drains. Concurrent independent processes, hostile changes between filesystem calls, abrupt termination at each write boundary, linked-checkout Git dates and exact retry scheduling still need evidence. A failed terminal notice has no separate retry record.

Work began 2026-12-28 13:19 UTC. Source, tests and documentation were prepared by 13:26 UTC. A review narrowed the original hold on legacy retries to matching or uncertain copies. One delegated contributor handled this slice with no nested delegation. The coordinator owns checkout, cleanup, turn and supervisor wiring and all CI. No local build, tests, lint or formatter ran for this work. First compile, first successful turn, CI duration, model time, token and cache breakdown, cumulative agent hours and cost remain unknown for this slice.
