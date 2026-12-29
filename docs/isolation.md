# Synthetic turn directories

The comparison uses the pinned [turn user lifetime](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/turn_users.rs), [workspace selection](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/sessions.rs), [provider launch and fallback](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/turn.rs) and [host isolation](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/isolation.rs). This experiment runs trusted fake providers under a single OS account. The paths below all live inside one disposable synthetic store. No user, group, capability or access-control change takes place.

## Directory lifetime

The turn owns one `AttemptSpace` across provider changes. The worker clears the environment, applies synthetic relay values, and takes its working directory, home and temporary directory from the launch plan.

| Claim | Working directory and cleanup |
| --- | --- |
| Ordinary | A selected checkout takes precedence. Without one, the existing private session directory is also the working directory. The session nonce still identifies the home. |
| Opt-in bot workspace | Set `integrations.bot_workspaces` to true in the fixture configuration. With no checkout, providers for one bot share a directory keyed by the hash of its normalized ID. Different session homes remain separate. The directory identity participates in session binding on Unix. The Python Pi fixture keeps its standalone session layout. |
| Make page or `entity:` lane | Bypass repository placement. Use a new scratch directory for all hops, including a page origin marker for Make page. |
| Personal claim | A truthy `personal` flag selects a fresh local clone of committed files from the main fixture checkout, with its remote removed. Exclude task attachments, dirty files and untracked files. If there is no repository, start with an empty private workspace. Make page and relationship scratch take precedence. |
| Synthetic Gateway | A relay with Gateway enabled selects a private home per attempt, shared by its Gateway hops. Set all four XDG home paths and disable the Python user site. Other provider hops receive their own ordinary home even within the same attempt. |

The disposable workspace is both `HUB_WORKSPACE` and `TICO_PROJECTS_DIR`. The turn skips publication, catalog completion and warm worker retention for disposable workspaces. Dropping the attempt releases its temporary tree, including the Gateway home. At startup the supervisor removes marked, unlocked trees from its dedicated scratch parent. A missing marker, a held lease or an unrelated directory keeps the tree. Ordinary session homes and bot workspaces live until the outer fixture is discarded.

## Evidence

These cases passed on [x64](https://github.com/ticoteam/runner-rust/actions/runs/52307955519) and [both ARM platforms](https://github.com/ticoteam/runner-rust/actions/runs/52307955539) at cb616bd. None ran locally.

| Regression | Observation required |
| --- | --- |
| `tests/isolation.rs` · `opt_in_bot_workspace_survives_hops_but_homes_follow_sessions` | Bot separation, workspace persistence, session home reuse, checkout precedence and minimal standalone environment |
| `legacy_personal_values_do_not_expose_the_bot_workspace` | Legacy personal claims of each JSON type and corresponding empty controls |
| `gateway_home_is_private_for_the_attempt_and_absent_from_subscription_hops` | Seven explicit environment entries, private Unix mode, independent concurrent attempts, fallback reuse, ordinary subscription home and cleanup |
| `cancelled_page_and_relationship_leave_no_workspace` | Page marker, scratch precedence, both workspace variables through fallback and cleanup when a future is cancelled |
| `startup_reclaims_only_marked_inactive_scratch` | Live lock, stale tree, unrelated folder, repeated startup and preservation of a linked target on Unix |
| `invalid_identifiers_and_links_cannot_redirect_fixture_setup` | Unix refusal of traversal and linked home or scratch paths |
| `src/isolation.rs` · `personal_copy_is_remote_free_and_starts_at_the_committed_tree` | A sealed fixture repository, committed tree visibility, no remote, independent edits and disposal |

## Remaining gaps

The extended [checkout test](../tests/checkout_turn.rs) also checks the child’s two workspace variables, working directory labels, absence of warm reuse and cleanup for a personal claim, page request and relationship lane. The synthetic personal copy has a fresh path each time. Stable room paths, retained personal hosts, the cached clone source, multi-repository grants and provider-specific login homes remain open. Startup recovery models a marked leftover. A crash before marker creation or partial deletion after losing the marker can leave a directory until fixture disposal. Path checks reject existing redirects but do not prove safety under concurrent replacement. Tests do not exercise hostile processes, ownership handoff, separate UIDs, credential movement, capability dropping, process sweeps, lease quarantine, Linux namespaces or other OS sandbox behavior.

## Work record

One delegated contributor reviewed the pin on 2026-12-28. First clock sample was 13:37:51 UTC. Initial implementation and tests were ready at 13:42:30 UTC. Review through 13:44:37 UTC added the disposable workspace environment variables and legacy personal claims. Inspection of the personal checkout caller changed the initial empty-workspace plan to preserve committed repository visibility. The coordinator owns launcher wiring and verification. No nested agents, local builds, tests, hosted dispatches or human interventions by this contributor. Exact start, first compile, first successful turn, CI waits and retries, model time, uncached input, cache reads and writes, output and cost are unknown at handoff.
