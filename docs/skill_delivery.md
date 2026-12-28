# Company skills and local command discovery

This update supersedes the fresh session directories described in [the earlier service inventory](services.md). It follows the pinned contracts in [company_skills.rs](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/company_skills.rs), [goals.rs](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/goals.rs) and [readiness.rs](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/readiness.rs). All files are synthetic data in private temporary state. No staged file is executed.

## Decisions

The turn starts a speculative listing and bundle read while selecting a checkout. A result at least 15 seconds old, or an unsuccessful listing, requires a fresh request. Time spent reading counts against the 30 second staging budget. An unsupported route leaves the last menu intact. A successful empty listing clears it. The first 100 unique valid names can qualify. Each bundle has at most 100 files and 90,000 content characters, with at most 200 characters per path. A missing or invalid bundle affects only that skill.

A process-local gate for each cache path lets concurrent readers share a successful download. Each waiter verifies the cached content again. The session name combines a safe bot identity with a digest of the sorted name and hash pairs. The runner compares the expected directory entries and bytes before reusing the folder. A changed file, unexpected entry or link triggers a fresh tree assembled beside the old one. Publication and pruning run together on a blocking worker. Reuse updates the session directory time on Unix. Staging prunes other sessions older than two days.

Claude receives the session directory in its additional directories. Antigravity gets the same directory and its skill index. Codex and Pi receive the nested skill root. Staging starts an attempt-specific receipt task. The turn can obtain start admission while the receipt travels, then waits for that task before sending the prompt. A failed receipt leaves the staged skills available.

For synthetic Claude rows, a nonempty command list indicates command support. Readiness keeps existing names first, then reads local skills and commands from the fixture checkout, then merges the saved company menu. It returns at most 30 commands. The parser inspects the first 8 KiB for plain frontmatter, including folded descriptions, invocation visibility and argument hints. Nested command discovery stops after one subdirectory level. Menu entries expose names, help and argument hints only.

## Evidence

All checks below were written for the coordinator's GitHub-hosted verification. Their outcomes were pending at handoff.

| Pinned behavior | Independent check |
| --- | --- |
| Canonical Unicode and escaped JSON, unsafe and repeated paths, missing entry point and bundle limits | `tests/skill_delivery.rs` · `canonical_utf8_and_whole_bundle_limits` |
| Same directory after reordering, unchanged files and parent time, repaired cache and edited files, links, Unix permissions, changed sets, distinct owners, pruning and provider settings | `concurrent_requests_share_verified_bytes_and_repair_in_place` |
| Early listing failure, path clashes, wrong digest, missing bundle, receipt identity, delayed and refused receipt, unsupported route and menu clearing | `failures_are_isolated_and_receipt_waits_for_its_own_attempt` |
| Skill metadata, folded help, hidden and invalid entries, command collisions, linked files, argument and command limits | `readiness_discovers_local_commands_before_company_skills` |
| Stale speculative read and a stalled task with time already spent | `src/services/skills.rs` · `stale_speculation_is_discarded_and_stalled_reads_have_one_deadline` |
| Existing independent check for reverified cache and omitted bundle | `tests/services.rs` · `skill_cache_verification_receipt_and_staging` |

## Remaining evidence

The tests cover synthetic callers. They do not establish isolation under a second operating system user, cross-process publication safety, concurrent filesystem changes during a read, recovery after interruption between two directory renames, or rollback of a blocking task already running at timeout. Session repair can briefly leave the name absent. The fixture hub limits path segments to 160 bytes, including attempt IDs. The parser does not memoize file metadata. Dynamic harness command capability probes, full loaded provider behavior, Windows directory time refresh and actual receipt overlap with a slow provider still need separate evidence. No removal from the comparison scope is proposed.

## Work record

On 2026-12-28 UTC one delegated agent began around 13:29, inspected the pinned assertions and local provider interfaces, handed off integration signatures around 13:30 and completed test source by 13:35. During review, the directory comparison changed to avoid a trailing slash when inspecting a skill root link. No nested agents, local builds, tests, formatting or benchmarks ran. First compile, CI wait, model time, cache usage, token totals and cost were unknown at handoff.
