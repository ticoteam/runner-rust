# Provider, service and cleanup assertion review

The generated [test inventory](coverage.md) links individual Rust checks to the [pinned reference](https://github.com/ticoteam/tico/tree/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src). Each link added in this review identifies a shared assertion. Multiple rows may describe one scenario. The limits below apply even when the hosted check passes.

## Provider exchanges

| Synthetic checks | Shared behavior | What remains open |
| --- | --- | --- |
| [Codex frames](../tests/ordered_frames.rs) | The adapter sends skill roots before opening the thread, continues after refusal, carries effort on resume and retries resume after unarchiving the same thread. | The pinned refusal leads to thread creation. The adapter resumes a saved thread. The check leaves replacement and removal of roots, fork effort and the default effort open. |
| [Claude frames](../tests/ordered_frames.rs) | A warm turn ignores an earlier result before its own echo. The steer carries user text with priority `next`. An interrupt request leads to one interrupted completion. | No running subagent moves to the background here. The adapter ends on the matching control response. The pinned process also emits a result. Grace periods, signals and later child reuse remain open. |
| [Antigravity exchanges](../tests/extra_frames.rs) | A bare resume leads to model and effort selection before the prompt. The next turn skips reconfiguration. An empty model response without options fails before a prompt. Older agents receive no steer. A stop sends `session/cancel` and reports interruption. | The failed exchange uses load instead of resume. Absence of a write leaves caller error handling open. The checks exercise adapter state and leave process death and reuse after interruption open. |
| [Antigravity notices](../tests/extra_frames.rs) | A standalone quota notice followed by a newline becomes a usage limit with a relative reset. The same text embedded in prose survives in the reply. | The synthetic notice names a weekly window. Other warning formats, the length cutoff and provider log handling remain open. |
| [Pi frames](../tests/extra_frames.rs) | An unused steer returns in a prompt. Stop clears the queue before abort, suppresses new steers and ignores a stale acknowledgement after the next turn starts. Assistant text before a tool call drops out of the final answer. | No child or outstanding asynchronous caller participates. Queue timeouts, explicit refusal to the caller and separate tool execution events remain open. |
| [Pi accounting and gateway errors](../tests/extra_frames.rs) | Manual compaction sends `compact` and ends on the matching completion. The pinned usage vector yields one request with six uncached input, four cached and two output tokens. HTTP 429 for cap or credit exhaustion is a usage limit. HTTP 401 with an unknown key is a permission failure. | The arithmetic link covers only the usage assertion in the combined models and keys test. The adapter receives a nested error object. Exact error text, other codes, launch configuration, persisted compaction and context size remain open. |

## Loopback services

| Synthetic checks | Shared behavior | What remains open |
| --- | --- | --- |
| [Relay lifetime](../tests/relay_lifecycle.rs) | A stalled partial gateway header loses the connection. A neighbor's tool call succeeds with a full turn. A truncated tool stream produces a read error. | The pinned tool tests hold partial requests on a shared listener and cut an upstream response. Here separate listeners handle completed requests and lease drop cuts the stream. Split header success, blocked writes, exact timeouts and shared capacity remain open. |
| [Model streams](../tests/relay_lifecycle.rs) and [Claude routing](../tests/integrations.rs) | Codex inference and compact POSTs reach a first event. An inference response can finish after another turn ends. Claude accepts a messages request with `?beta=true`. | Only the allowed paths overlap. Query rejection, endpoint authority, header substitution, tunnel framing, refusal tracking and actual provider credentials remain outside these checks. |
| [Company skills](../tests/skill_delivery.rs) | The canonical digest matches the Unicode and escaping vector. Missing entry points, repeated paths, excessive content and mismatched bytes are rejected. Verified bundles share a staged folder per bot and skill set. The checks cover modes on Unix, the Antigravity index, untouched file times, repair and preservation of a link target. | The pinned writer refuses an existing folder with a linked directory. The rewrite repairs a linked file. Independent users, simultaneous filesystem changes and recovery during publication remain open. |
| [Receipts and menus](../tests/skill_delivery.rs) | Receipts list only staged names and hashes. Empty and unsupported listings stage nothing and add no receipt. Built-ins precede local skills and nested commands, duplicate names disappear, and descriptions and hints survive parsing. | The synthetic hub refuses the receipt. Exact request order and successful acknowledgement remain open. Folded descriptions and hidden entries come from company bundles here. |

## Prompt and session state

[Prompt checks](../tests/prompt_parity.rs) cover the following decisions directly on synthetic attempts.

* Ten page entries fit while the eleventh drops out. Meeting transcripts and page bodies stay out. An assistant sees a page label, personal and company learning for its owner, a supplied finance line and both variable names for a proxied tool. The combined twenty-source size bound, exact pointer syntax, full learned schema and empty finance header remain open.
* Resumed history includes an external automation post and omits same-session and restricted messages. A changed stage arrives while the pipeline stays held. Changed task and repository text returns. A shortened turn retains its own run header. Exact prompt snapshots, replacement sessions and independent invalidation when only one field changes remain open.
* Both note lists can be given, held or retracted. Commands and goal controls report no lists. Restoring after compaction changes held notes to given. High or unknown context usage keeps full text. These assertions observe the plan. Provider injection, exact compaction thresholds, completion delivery and the body of a goal control require separate comparisons.

## Disk cleanup

[Cleanup checks](../tests/disk_cleanup.rs) use temporary files and [synthetic readings](disk_cleanup.md). They establish decisions for the supplied facts only.

| Decision | Shared assertion | Remaining limits |
| --- | --- | --- |
| Timing and temp files | The low mark follows 15% with a floor, ceiling and quarter-cap. Daily checks and 30-minute emergency checks are independent. A six-hour entry survives daily cleanup and goes under pressure. Old scratch content and eligible home caches go. A protected runner prefix survives. | The six-hour entry is a plain directory. The two-hour clone, all protected prefixes and ordering by size remain open. |
| Task folders | A finished cache can go. Human ownership, abandoned cleanup, unlisted folders, open or newly busy tasks and tracked files protect caches. A requested cleanup can be expedited. | Git publication, tracking and late activity come from fixture fields. Actual lock acquisition, subtask lanes, worktree command fields and refusal retries remain open. |
| Departed bots | Old legacy data can go. Reassignment, unknown inventory, newly held files and bare repositories protect data. A published nested checkout can go while an unverified one stays. Generated folders clear in groups of ten then two. | The bare and published examples occupy different folders. Branches, stashes, ignored files, oldest-first selection and process inspection remain open. |
| File handling and reports | External links preserve their target. Loose key files and browser data survive. Matching package checksums allow removal while changed bytes block it. Reports include class, recovered bytes, low state, time and distinct devices. | The fixtures use Cargo-style checksum lists. Wheel records, link replacement during removal, physical allocation and the four-volume limit remain open. |
| Maintenance | Only a managed base gets a worktree prune request. A dedicated builder gets a one-hour filter and 60-second timeout. Recovered space spares an idle session. Continued pressure can remove an open session idle for a day while one second less keeps it. | No Git or Docker command runs in these checks. The session comparison covers the age boundary only. Owner priority, closed-first ordering and actual recovered space remain open. |

## Review record

One delegated reviewer inspected source on 2026-12-28 UTC. Review was underway by 13:41:16. Provider and service links were in place by 13:43:24 and the final mapping decisions by 13:45:06. The review used no local build, test or inventory run. Check the coordinated hosted artifact for unresolved mappings and rewrite outcomes. Exact start, model time, usage breakdown, cost and hosted results were unknown at handoff.
