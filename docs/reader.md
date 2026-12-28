# Active claim visibility

The pinned [release reader](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner_support/release_update.py) calls `in_flight(directory)` to count attempts in the `claimed` and `running` phases. The test passes it the rewrite's temporary `runner-state` directory. It also checks the individual IDs and phases through a separate read-only SQLite connection.

The Verify workflow runs `pinned_in_flight_tracks_claims_loss_and_restart` in [tests/active_reader.rs](../tests/active_reader.rs). On a trusted standard GitHub-hosted Ubuntu 24.04 worker with the same pinned checkout in `REFERENCE`, select it with `cargo test --locked --test active_reader`. The [test harness](../tests/active_reader.py) checks the source against the pinned Git blob ID and compiles only the top-level function definition extracted from its syntax tree. Missing or changed source fails the test. The updater module is never imported. The only runner under test is the development binary using synthetic providers and a loopback HTTP server.

| Scenario | Required observations |
| --- | --- |
| Two claims | An empty run reads zero. Two paused start reservations read two. The count stays at two as the first lane starts and requests completion. Once the hub accepts that completion, the second lane alone keeps the count at one until its own completion is accepted. Both rows finish as `synced`. |
| Lease loss | A hanging turn stays visible during renewal. A stale lease response leaves one `historical` row and a count of zero, including after restart. |
| Process death | The runner is killed with a real upload pending. The count stays at one after death, during replay of the same upload, and while the hub holds the interrupted completion. Acceptance leaves zero active rows. |
| Failed completion | Two HTTP 502 responses leave the turn visible during the in-process retry and after exit. A second process sends the same completion body and the row becomes `synced` only after the hub accepts it. |

Each scenario has its own directory. Restarted processes use the same directory as their predecessor. UTC log lines show the reader's count and synthetic phases at the response barriers. The harness also samples the reader while waiting for active requests. These checks cover observable boundaries and samples. They cannot rule out every shorter race or prove that a process replacement is safe. No installer, service manager or live update runs. Use the workflow result for the tested revision to determine pass or failure.

## Hosted diagnosis on 2026-12-28

On [the measurement commit](https://github.com/ticoteam/runner-rust/actions/runs/52290616891) the isolated reader failed on the very first idle observation on macOS. The new database had been opened and closed without a turn. The [controlled probe](https://github.com/ticoteam/runner-rust/actions/runs/52291703241) held the reader and schema constant, varied the sidecars and checked both path forms. SQLite versions below are the Python readers' versions.

| Condition | macOS arm64 3.43.2 | Linux aarch64 3.45.1 |
| --- | --- | --- |
| Empty WAL database with writer and both sidecars | 0 | 0 |
| Empty checkpointed WAL main file without sidecars | Open failed on both paths | 0 |
| Empty rollback database after close | 0 | 0 |
| Fresh runner after exit | 0 | 0 |

Both paths gave the same result in each case. The runner now leaves fresh macOS databases in the default rollback mode. Existing databases are not converted on macOS. Use a new disposable fixture. Linux retains WAL. The supervisor keeps a database connection open across worker lifetimes. Previously, per-turn connections could race while the last writer closed. A temporary sidecar with zero links is already retired. A file with multiple links is still rejected. The controlled macOS probe establishes a failure with missing sidecars. It does not directly observe the link count at the earlier Linux failures.
