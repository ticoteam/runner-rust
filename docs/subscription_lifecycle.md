# Synthetic subscription lifecycle

This development fixture follows the public runner at [c4cf6bd113](https://github.com/ticoteam/tico/tree/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src). It extends the [account registry](accounts.md) and uses the existing loopback test hub. A fixture first lists each subscription under `integrations.accounts.subscriptions` with a unique ID, runtime, revision, active flag and optional capacity.

## Claim and release

The functional runner calls `Accounts::activate` once for the selected hop. A direct grant supplies its revision. An automatic candidate can omit it and waits until that runtime is selected. For example, the following claim makes Codex automatic.

```json
{"id":"turn-1","subscriptions":[{"id":"a","runtime":"codex","activate":true}]}
```

The hub receives `GET credential-runtime?subscription_runtime=codex`. A successful response can request a simulated rotation.

```json
{"subscription_activated":true,"subscriptions":[{"id":"a","runtime":"codex","revision":5,"synthetic_refresh":true}]}
```

The runner requires a unique matching runtime, the expected ID, the local revision and any revision pinned by the claim. It rejects unexpected grant fields. Activation errors make this hop unavailable. A failed activation cannot silently substitute a local login for this hop. The synchronous `choose` helper remains a local admission primitive for direct registry tests and does no hub exchange.

Dropping the lease releases capacity, including on early return. For a simulated Codex rotation, `finish` releases capacity before POSTing the attempt, subscription, revision and `synthetic_refresh` flag to `runner-model-subscription-refresh`. The idempotency key binds the attempt and subscription. A stored, higher revision fences old writers and preserves usage for the same login. A refusal discards the proposal. An explicit local replacement through `Accounts::refresh` creates a fresh identity and clears old usage. The runner keeps the latest transiently failed proposal per subscription in memory for retry.

## Usage and reporting

The lease supplies provenance, so a provider event cannot choose the subscription or attempt to charge. The registry retains usage counters, quota enforcement and the latest status per login. It also keeps a separate copy of the last subscription window for the selected profile's runtime. This lets a heartbeat report the reading while keeping the operator's admission limits independent. A newer local reading supersedes that window. The projection expires with the window or on replacement of its subscription. The existing `subscription_report` method is local diagnostics. The wire format uses runtime and profile windows, with provenance and model fields subject to heartbeat negotiation.

With a private profile or configured subscription, the status worker can request `runner-subscription-refreshes`. It processes the first item and posts a bounded result to `runner-subscription-refreshes/{id}/report`. A private Codex profile returns `weekly`. A Claude subscription returns `plan`. The worker uses the most recent simulated seven-day observation and accepts a future reset within eight days. A missing eligible observation yields `unavailable` and invalid measurements yield `failed`. A failed report retains its exact payload and request key until retry, except for terminal 404, 409 and 422 responses. A poll with `ask=false` flushes retries without fetching work.

## Evidence

All rows below refer to `tests/subscription_lifecycle.rs`. All six passed on [x64 at 22178f9](https://github.com/ticoteam/runner-rust/actions/runs/52298830677). Reproduce on a trusted GitHub-hosted workflow with `cargo test --locked --test subscription_lifecycle`.

| Public reference behavior | Synthetic test | Coverage boundary |
| --- | --- | --- |
| `model_subscriptions.rs` automatic candidate, per-runtime start and release | `activate_only_the_selected_hop_and_release_on_drop` | Fetch order, admission, capacity and drop |
| `model_subscriptions.rs` removal and rollback before start | `refuse_rollback_removed_mismatched_stale_or_non_metadata_grants` | Invalid endpoint inputs, ambiguous grants and stale revisions |
| `model_subscriptions.rs` retained refresh and send-back | `rotation_retries_the_same_proposal_without_holding_capacity` | Retry, exact key, lease release, preserved counters and stale observer |
| `model_subscriptions.rs` server refusal | `refusal_or_replacement_discards_a_pending_rotation` | Refusal, revocation and cancellation of pending retry |
| `profiles.rs` weekly source and attempt reporting | `subscription_windows_survive_reopen_without_charging_the_operator` | Attribution, isolation, expiry, replacement and snapshot recovery |
| `subscription_refresh.rs` weekly window, plan week and report polling | `weekly_reports_retry_exactly_and_never_read_the_default_login` | Both response shapes, rejection threshold, missing target, invalid reset, stable retry and conflict |

## Limits and work record

This slice models inert grant rotation and observed usage. It does not handle real authorization, provider probes, provider home files, shell inheritance, file cleanup or masking, kept-home transfer, cross-machine renewal or real sign-in changes. No provider process or account is needed for these tests. Revision changes fence observations. Stopping a running provider immediately on revocation and compatibility of conversation bindings across plan changes remain unproved here. Retry queues are process-local and can be lost on restart. A persistent send failure on the first pending proposal can delay subsequent retries. A live multi-host durability claim would require separate evidence.

One delegated contributor started at 2026-12-28 12:38:54 UTC, handed off code and tests by 12:44:28 UTC and finished documentation at 12:45:05 UTC. Elapsed contributor time was 371 seconds. No further agents, local builds, suites or CI jobs were started by this contributor. No human interventions were observed. First compile, working turn, verification outcome, model time, wait time, aggregate inputs, cache reads, cache writes, uncached inputs, outputs and actual cost are unknown for this slice. The diagnostic and retry record belongs to the coordinated run. A design adjustment during source review moved reporting into the existing profile and runtime windows after the pinned protocol showed how those fields were negotiated.
