# Instruction limits, checkout facts and trust

Assignment 143 covers the remaining heartbeat behavior in the pinned [readiness.rs](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/readiness.rs) and its caller in [runner.rs](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/runner.rs). The code is in [host_readiness.rs](../src/host_readiness.rs) and its [checkout](../src/host_readiness/checkout.rs) and [instructions](../src/host_readiness/instructions.rs) children. See also [assignment-aware rows](readiness_rows.md) and [host fields](host_readiness.md).

The supervisor now calls the file and checkout reporter. Hosted verification is pending.

## What was missing

[Services](services.md) already limits instruction text supplied in assignment fixtures to 100 agent entries and 20 mail entries, with 600,000 bytes for each map. It compares content hashes and does not read checkouts. Agent text did not account for the size of the rest of the heartbeat. Commit and upstream values came only from fixtures, and no trust field existed.

## Decisions

- **Agent files.** At most 100 changed files go in one heartbeat. They get the room left below 1,800,000 bytes after every other field, including mail. A file that does not fit is skipped and smaller ones may still go. The caller learns that more is waiting.
- **Mail.** The whole map is composed each time, up to 20 entries and 600,000 encoded bytes. Bots left out are returned to the caller once per owner.
- **Encoded size.** Both budgets count JSON escaping, the quoted name, a colon and a comma. Files over 100,000 bytes on disk are skipped. Invalid UTF-8 is replaced.
- **Versions.** A file version is its modification time and length. It becomes current only when the accepted heartbeat contained that bot. A file removed after acceptance is sent once as empty text.
- **File choice.** `AGENTS.md` wins over `AGENT.md`. A linked file reports empty text and its target is not read. Linked checkout folders are ignored.
- **Fixture text.** An assignment with an `instructions` key, including null, stays with Services. Its entries share the same limits and are placed first. The pinned runner has a single source in assignment order.
- **Commit and upstream.** One Git process per distinct base, limited to five seconds, supplies `repository_revision` and `published`. As in the reference, `published` means that the branch has a resolvable upstream. It does not prove that the commit was pushed. An explicit fixture revision or publication value stands. This step never changes readiness, presence or problems.
- **Trust.** `readiness.trust` is `cloud_machine` only when `integrations.synthetic_machine.trust_group` is true, the hub offers `readiness_trust` and the runner is not isolated. An unanswered feature request keeps the last answer. An answer without the feature withdraws it.

Two differences from the reference are intentional. The reference fetches a missing checkout before reporting and then sends empty text for one that is still absent. Bases here are created on first use, so an absent base is unknown until one version has been accepted. Otherwise a restart could erase good instructions on the hub. A failed read is also left for a later heartbeat, where the reference sends empty text.

## Case mapping

Run `cargo test --locked --test readiness_parity` on a trusted GitHub-hosted revision. All outcomes are pending.

| New test | Pinned test | Checks |
| --- | --- | --- |
| `cold_start_spreads_files_and_clears_a_removed_one_once` | `a_cold_runner_sends_its_instructions_over_several_heartbeats_the_hub_can_take` | 150 files as 100, 50 and none, stable mail, one clearing entry |
| `deltas_use_the_room_left_by_the_body_and_mail_keeps_its_own_limits` | `instructions_stop_at_the_byte_budget_and_mail_at_the_hubs_limits` | Room for 24, 3 and no files, 11 large and 20 small mail entries, omissions named once |
| `rows_name_the_commit_and_whether_the_branch_has_an_upstream` | `a_row_says_the_commit_its_checkout_is_on_and_whether_its_branch_has_an_upstream` | Empty, local, tracking and detached repositories, plus a deleted upstream, a folder without Git and fixture values |
| `trust_needs_a_group_machine_and_a_server_that_accepts_it` | `only_a_cloud_machine_says_trust_and_only_to_a_server_that_takes_it` | Machine, isolation and server combinations, a failed feature request and rollback |
| `escaped_bytes_count_and_oversized_files_do_not_block_others` | No direct pinned test | Escaped newlines, invalid UTF-8 and the file limit |
| `only_accepted_versions_become_current` | No direct pinned test | Partial acceptance, failed posts and a same-length edit |
| `fixture_text_and_checkout_files_share_the_entry_limit` | No direct pinned test | Shared entry limit and oversized fixture text |
| `absent_bases_are_unknown_until_seen_and_other_hosts_are_ignored` | No direct pinned test | Late creation, old file name, removal, guests and other hosts |
| `linked_files_and_folders_never_supply_text` | No direct pinned test | Unix links to an outside file and folder |

## Integration

[The supervisor](../src/supervisor.rs) composes this report after the other fields, schedules remaining deltas, and acknowledges only files in the final accepted request. The loopback test file_instruction_retry_only_acknowledges_the_accepted_half requires four files before a 413, two on retry, then two distinct files with mail retained throughout.

## Limits

- These tests call the library directly. The posted heartbeat, shutdown during a scan and the existing 413 halving with real files are untested.
- An edit that preserves both length and modification time is missed, as in the reference. Accepted versions are kept in memory. After a restart, files are sent again and a base deleted while the runner was down is not cleared.
- Base folders are found from `config.repo`. Shared bot branches, configured repository paths and the `bot-` and `emp-` folder names are not modeled. Burst guests are not observed here.
- Distinct bases are inspected in sequence. Several stalled Git processes could delay a heartbeat by five seconds each. The timeout has no test.
- The machine marker, its owner and mode checks and actual user isolation are not read. Trust comes only from the synthetic fixture.
- Fixture text that never fits below the body limit keeps waiting. No production removal is proposed.

## Timing

One contributor, no child agents. Work started at 2026-12-28 17:27 UTC. Source, tests and this page were handed off at 17:32 UTC. First compile, test results, model time, token use and cost are unknown to this contributor.
