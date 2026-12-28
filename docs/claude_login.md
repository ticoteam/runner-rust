# Synthetic plan revision relay

Assignment 84 covers the [pinned Claude login poll, refresh settlement and plan usage requests](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/claude_login.rs). One delegated agent worked from approximately 14:52 to 14:57 UTC on 2026-12-28, with no nested agents. This interval covers source inspection, implementation and test authoring. Compilation, lint, formatting and test outcomes await the coordinator's standard GitHub-hosted CI run. Separate model time, token categories and cost are unknown.

## Contract

Enable `integrations.claude_login` with boolean true in a temporary synthetic configuration. The existing account registry supplies active Claude and Codex subscriptions. A loopback job cannot create an account, select a computer login, launch a program or provide credentials. All identifiers and catalog data must be synthetic. Subscription and request labels allow 1 to 80 ASCII letters, digits, underscores or hyphens.

Each requested pass sends the held subscriptions and their local revisions in pages of up to 50 to `runner-claude-logins`. An empty registry sends one empty list. The first response can wake the [inbox](inbox.md). Each page can change revisions for its own live plans. Later page errors preserve changes already applied and allow the first page's jobs to finish. A first-page 404, 405 or 422 suspends new polls for ten minutes. An illustrative response for three configured plans follows.

```json
{
  "inbox_rewrites": true,
  "tokens": [{"synthetic": true, "subscription": "p", "revision": 2}],
  "refreshes": [{"synthetic": true, "provider": "claude", "subscription": "q", "revision": 1, "lease": "demo-1", "fixture": "rotated"}],
  "usage": [{"synthetic": true, "provider": "codex", "subscription": "x", "id": "read-1", "fixture": "recorded", "models": true}]
}
```

The wire key `tokens` accepts revision markers only. Unknown job or marker fields, including `value` and `token`, invalidate the entire row. Each job list considers only its first four rows. Completed IDs are remembered across both lists for 30 minutes in the current process. The relay reports refreshes before reading usage.

A refresh requires the matching active plan, provider and current revision. The closed fixtures `rotated`, `signed_out`, `unchanged` and `failed` produce succeeded, rejected, failed and failed. The only journal data are plan identifiers, a local identity and revision stamp, a lease label and a verdict. Each record starts in the prepared state. Atomic replacement saves the verdict. An interruption leaving only a prepared record yields a failure. Pending records are retried in job order before new work, including during flush-only passes. Repeats use the same lease and idempotency key. Terminal refusals end delivery. An answer during recovery requests a fresh poll.

Only a successful result acknowledged with `stored` true and a newer numeric revision advances admission. Identity and generation checks fence late replies. A refused success advertises revision zero on the next live poll without lowering the local admission revision. Capacity reservations survive a revision change. Earlier leases lose permission to publish observations.

Usage reads the active plan's normalized synthetic windows with `fixture` set to `recorded`. It requires a weekly reset within the next eight days. An optional five-hour window and one model week use the same bounds. Claude reports the fixed model label Synthetic when a model window exists. The `scoped_model` flag requests the additional model field. The `models` flag requests an existing in-memory catalog. An empty Claude catalog is omitted. Codex display names require `display_names` true. The `limited` fixture accepts an optional unsigned `retry_after` in seconds. The `failed` fixture and missing weekly data report failure. Usage reports never change account status and have no durable retry queue.

## Evidence and limits

The [integration target](../tests/claude_login.rs) uses a disposable local hub. Results were pending at handoff.

| Test | Assertions |
| --- | --- |
| journal_survives_restart_and_only_ack_advances_revision | Empty first page, Unix journal permissions, temporary errors, account reopen, identical retries, forced poll, revision admission and cleanup |
| refused_rotation_requests_resync_without_downgrading_admission | Negative acknowledgement and terminal refusal, stale report, newer server revision |
| live_pages_apply_immediately_and_first_page_jobs_survive_later_errors | 50 Claude plans plus one Codex plan, partial failure, first-page wake and jobs, later-page revisions |
| usage_projects_local_windows_and_catalogs_with_request_gates | Both providers, optional catalog fields and scoped window, rate limit, terminal refusal, four-job cap and duplicate suppression |
| old_hub_cools_down_and_untrusted_fields_never_enter_the_journal | Simulated ten-minute delay, invalid IDs, missing markers, extra fields, unknown subscription and cap |
| interrupted_rotation_and_failed_fixtures_preserve_order_on_recovery | Simulated prepared disk image, ordered rejection and unchanged outcomes, ignored approval of a failed rotation |
| usage_failures_are_remembered_but_expire_after_thirty_minutes | Retryable usage failure, missing window, duplicate suppression and simulated expiry |

The synthetic contract omits live authentication, credential files, revocation, immediate per-turn secret replacement, account matching by email and provider processes. No provider network, grant IDs, reset-credit accounting, raw usage parsing, executable-specific catalog cache, live model refresh or provider timeout behavior is exercised. The registry groups all held Claude and Codex plans by runtime. It does not distinguish the reference's different credential types. Stored observations represent a single model week. Real process death, power loss, multiple simultaneous supervisors, incompatible journal recovery and full reference replay remain unproved. A record for an unknown or replaced account is skipped and retained. The supervisor and capability gates are coordinated separately.

At fff8bce the [hosted x64 suite](https://github.com/ticoteam/runner-rust/actions/runs/52321809416) passed, including these cases. [Linux and macOS ARM](https://github.com/ticoteam/runner-rust/actions/runs/52321809249) passed their platform suites. Linux-only cases do not run on macOS.
