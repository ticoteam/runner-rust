# Synthetic account state after the freeze

The original [account checkpoint](accounts.md) describes the memory-only registry. The engine now uses `Accounts::open` with a temporary, validated synthetic configuration. `Accounts::new` remains an in-memory view for isolated fixtures and dry-run diagnostics. A diagnostic check therefore describes configured sign-ins and cannot report a running engine's transient capacity or persisted holds.

## Evidence and design

The following references are under [runner-rs/src at c4cf6bd113](https://github.com/ticoteam/tico/tree/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src).

* `accounts.rs` lines 143–250 guard delayed reads against intervening sign-outs and compare kind and email when deciding whether to clear windows and models. A plan alone establishes no identity. The synthetic implementation fingerprints only the projected kind and example.test email. A change clears usage, holds and discovery data and fences observations from other leases. The reporting lease can continue with its new identity. Displayed account details and model catalogs remain process-local.
* `profiles.rs` lines 624–776 and `fallback.rs` lines 211–299 describe usage windows, login binding and quota resets. This experiment extends local accounting across process restarts. The reference also uses server capabilities and in-memory caches. The local snapshot is an independent experiment and has no upstream file-format compatibility.
* `model_subscriptions.rs` lines 16–22 and functions `sweep`, `finish` and `let_go` motivate cleanup after exits and late refreshes. This experiment uses empty locked reservation files. A process exit releases the OS lock. The next registry access removes abandoned reservations under a separate writer lock. A refreshed revision gets a new identifier, so an older reservation cannot occupy or release its capacity.

The state directory is scoped by temporary config name and loopback hub URL. Each change uses a locked read-modify-write with atomic snapshot replacement. The snapshot includes bounded windows, hold deadlines, five saturating token counters, login identifiers, fingerprints, configuration and revision metadata. The state writer never receives the raw event stream or provider account response. Text deltas bypass it. Disabled or removed logins disappear when a new engine reconciles the saved configuration. Changed bindings and sign-out reset the affected login. Older registries stop admitting turns when a changed layout has been opened, including after a change back to the old layout.

## Hosted verification inventory

All cases below are in `tests/account_state.rs`. Run with `cargo test --locked --test account_state` on a trusted standard GitHub-hosted ubuntu-24.04 workflow. The existing six cases in `tests/accounts.rs` exercise the in-memory view. Hosted outcomes and revision links belong to the coordinated comparison log. No test was run locally or counted as a pass at handoff.

| Case | Required observation |
| --- | --- |
| reservation_revision_and_hold_survive_worker_exit | A second process sees a live capacity limit and usage, replaces the revision, then exits without running a destructor. Reopen reclaims its slot and retains new counters, a capacity hold and subsequent revocation. The old lease cannot change them. |
| shared_windows_private_logins_and_bot_rejections_are_independent | After restart the shared login holds until its five-hour reset, an isolated profile stays ready and a bot rejection expires independently. |
| identity_change_fences_late_usage_and_does_not_persist_discovery | Initial identity discovery preserves a plan-only reading. A kind switch on the same email invalidates old leases, windows and catalogs. The snapshot contains no email, model name or discarded status field. |
| signout_relogin_config_cleanup_and_corruption_fail_closed | Dry-run reads create no files. Sign-out, re-login and profile removal discard stale state while preserving unrelated holds. Malformed snapshots block admission and remain untouched. |

## Limits and timing

The test child deliberately leaks a lease and then exits normally. Abrupt termination during a write, network filesystems, power loss and cross-machine coordination remain unverified. Local file locks and synchronous whole-snapshot writes add overhead that needs hosted measurement. The test assumes a private temporary directory and trusted synthetic configurations. It does not establish resistance to concurrent filesystem tampering. Removed profiles must be observed in a configuration opening to distinguish deletion and recreation with identical settings. Identity changes require a supplied discovery observation. The engine does not probe live providers, transfer credentials, contact a usage service, cancel running workers after revocation or deduplicate repeated token events. There is no claim of complete usage provenance, billing or upstream parity.

One additional account agent worked from approximately 12:08 to 12:14 UTC on 2026-12-28, overlapping the coordinator. No nested agents, local builds, tests, lint, installations or live provider calls. First compile, hosted outcomes, model and wait time, cache reads and writes, uncached tokens, output tokens and cost were unknown at handoff. No third-party code or data was copied.
