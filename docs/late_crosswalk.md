# Checkout, lifecycle and session assertion review

Each link in the [inventory](coverage.md) identifies an assertion shared with a test in the [pinned runner](https://github.com/ticoteam/tico/tree/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src). A reference case may exercise several decisions. A link covers only the decisions below. Each hosted result belongs to a rewrite test at the revision printed in the inventory.

## Checkout refresh

The [fetch checks](../src/jobs/worktrees/turn/freshness/tests.rs) use temporary Git repositories and one upstream on main. They compare the following behavior with `fetch_fresh.rs` and `gittests.rs`.

* The same task attempt integrates its earlier fetch after a dirty file is restored. A new attempt sees a later revision. The clock test expires same-attempt and chat reuse separately.
* A recent chat fetch stages the remote change in a private ref. The worktree, tracking ref and `FETCH_HEAD` stay unchanged. The next chat sees the change. After a push hint the next chat also sees the update without a foreground fetch. A generation change forces a fetch.
* A failed background fetch or diverged upstream forces the next chat to fetch first. In the divergence case the tracking ref moves, the checked-out revision stays and the private ref disappears.
* A dirty shared checkout gives a warning. A clean one takes the upstream revision while retaining a local addition. A conflicting rebase retains the local version. The fixture does not check the file name in the warning, push refusal or the absence of rebase metadata.

The push check waits for prefetch to finish. It leaves the window before hint handling and a second push during a fetch open. Sibling reads, local pushes counting as fetches, multiple branches, [task-session worktrees](fetch_fresh.md) and eviction with durable restore need separate evidence.

The chat selection check includes a human chat, task, shared source and memory pass. It tests the shared-source flag separately. A private meeting, automated sender and the full path from personal chat selection to Git remain open.

## Git recovery and private workspaces

[Git recovery](../tests/git_recovery.rs) checks the head of a saved work-in-progress branch, restoration after local branch deletion and refusal to overwrite an unrelated history. It also saves a staged version as the parent of the working version, preserves an ignored note separately from generated output and moves an intervening folder aside on restoration. The staged version case uses a closed task. The pin uses an archived bot. These checks leave fresh-disk recovery, competing older remote branches, automatic backup intervals, exact preservation notices and binary leftover files open.

The [personal copy check](../src/isolation.rs) starts at a committed version with no remote, excludes an untracked file, preserves the base edit and deletes the copy on drop. It does not check Git object reachability, hard links, grants, upstream history after attempted publication or cleanup before lane release. [Scratch checks](../tests/isolation.rs) cover removal of page and relationship workspaces on cancellation. Startup deletes marked inactive scratch, sparing an unrelated directory targeted by a nested link on Unix. The pin sweeps registered personal copies with a link at the recorded path. Its registry, multiple simultaneous relationship attempts, exact modes and private page output remain open.

## Maintenance, events and process supervision

| Checks | Shared observations | Limits |
| --- | --- | --- |
| [Fault recorder](../src/faults.rs) and [CLI](../tests/faults.rs) | A relative module and line survive. A dependency is anonymous. Repeats stay quiet after drain. A burst keeps the first five. The first maintenance request posts the location. | The CLI catches a synthetic panic and receives a 404. Hook chaining and recovery after a fatal exit remain open. |
| [Notice decoder](../tests/delivery_notices.rs), [polling](../src/supervisor/polling.rs) and [loopback transport](../tests/idle_transport.rs) | Pushes select no polling channel. An importer hint selects only importers. A work hint wakes claims and a capacity hint wakes heartbeat while assignment reads wait. A dropped live stream delays fallback polling. | The decoder does not test the actual importer wake or the handoff of bot names to Git. The loopback test covers independent reads, leaving exact single-consumption counts open. The grace test uses one fixed sample. Shared outage backoff, live turn input and goal timing, and staggered catch-up remain open. |
| [Bounded reader and diagnostics](../src/turn/process.rs) | CRLF is stripped. A record at the limit fits. Going one byte past it before LF fails this read and the next. A final partial record can be read at EOF. Stderr history retains 200 lines. Drain closes the reader even with a writer still open. | Reduced byte limits, a duplex pipe and fixed stderr labels leave allocation release, signal reporting, byte-for-byte tails, non-ASCII masking and inherited descriptor timing open. |
| [Child pipes](../tests/process_io.rs) | After a crash a separate diagnostic preserves a safe fault line and omits private data. A crash with an inherited writer fails the turn within a deadline and the writer releases its lock. | The crash uses a Codex fixture on Linux for the inherited-writer case. The pin exercises a Claude child and observes its descendant by process ID. Successful Claude responses followed by stdout EOF are a different case. |

## Providers and launch configuration

* [Codex frames](../tests/ordered_frames.rs) and [provider checks](../tests/providers.rs) cover the diff notification opt-out, reasoning effort in collaboration mode, disabled memories and the granular approval policy with user review on resume. They leave command-line flags, the complete turn envelope and policy on start open.
* [Codex interruptions](../tests/runner.rs) show that the next turn resumes warm after a confirmed stop. [Keeper checks](../tests/kept_sessions.rs) reject parking after loss and preserve a newer generation after late revocation. The latter checks use stand-in children. They leave actual process survival across that race, lease token changes and compact-triggered eviction open.
* [Pi frames](../tests/pi_effort.rs) show that a retained interpreter receives a thinking-level change before the next prompt. The [binary checks](../tests/runner.rs) observe a warm second attempt, an unchanged thread and the low, high and max effort choices. They leave token blanking and restart on a changed secret or model open.
* [Antigravity frames](../tests/extra_frames.rs) include the company skills directory on resume when the agent accepts extra directories. Replacement on a skills change requires a separate child test.

The [MCP launch checks](../tests/mcp_launch.rs) use only synthetic grants and loopback routes. The linked cases cover the following assertions.

| Provider | Shared observation | Remaining differences |
| --- | --- | --- |
| Codex | HTTP passes. The reserved name becomes `tico_2`. Bearer and whole-value headers reference variables. A compound header resolves inline. | Missing-variable behavior, table conflicts and duplicate grants remain open. |
| Claude | Strict configuration includes HTTP and SSE. The authorization header retains a placeholder. Remote discovery is disabled, tool search defaults on and cold resume sets blocking MCP startup. | Only the MCP argument is checked for the fixture value. Project servers, all other arguments, explicit overrides and actual startup waits remain open. |
| Pi | A private directory on Unix holds a file with a deferred HTTP server and a placeholder. Tool search is listed without individual MCP tools. Two simultaneous launches read separate files. | The rewrite uses a new directory per launch. The pin reuses one for identical settings. The 0700 check covers the directory only. Linked files, stdio servers, repository configuration and differing grants remain open. |
| Antigravity | Declared HTTP and SSE servers are absent from new, load and resume requests. | The harness filters them even when the agent advertises both. The separate built-in stdio integration remains open. |

## Completion and continuity

[Binary checks](../tests/runner.rs) observe the parent ID from a conversation and from a claimed message. They leave missing parents and crafted references open. The session field appears in negotiated completions and is absent when disabled. A Pi stage note is reported as given after compaction. The pin also tests a held pipeline note with Claude, the injected text and older hubs.

The Pi compact-first fixture shares the completion values `resumed/compacted` and `new/compact_failed` with the successful and failed cases in `execute/tests.rs`. The pinned hosts are Claude for the success case and Codex for both outcomes. The link covers the runner's decision. It leaves those hosts' method order, saved identifiers and diagnostic detail open.

[Binding checks](../tests/continuity.rs) open a side session, resume it, then return to the primary with a side-session notice. They bypass login selection, provider limits and switching among multiple side models. A separate check resumes the recorded source alone. The binary posts the confirmed Claude source identity on a Codex fallback. The pin also verifies continuation across a restart after a limit, capacity failure or interruption. The linked checks exercise handoff and binding separately and leave that restart sequence open.

## Review record

One reviewer worked on 2026-12-28 UTC with no nested agents. Exact start is unknown. Review was underway by 14:06:57. Checkout and panic links came first, followed by session and provider checks by 14:08:49, then process and MCP checks by 14:10:19. Recovery and private copy links were in place by 14:12:37. The reviewer read source only. No local build, tests, formatting, lint or inventory execution. Outcomes await the coordinated hosted run. Model time, wait time, input, output, cache reads, cache writes and cost are unknown.
