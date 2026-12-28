# Managed synthetic inbox rewrites

Assignment 77 started 2026-12-28 14:35 UTC. Implementation and test handoff at 14:40 UTC. One delegated agent, no nested agents. Build, test, lint and formatting outcomes pending central GitHub-hosted CI. Local activity was limited to reading and editing source. Independent timing, token use and cost are unknown.

The pinned [plan selection](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/backend/inbox_plans.py#L276-L285) requires v1 for all three runtimes and v2 additionally for Codex and Antigravity. The [login poll](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/claude_login.rs#L85-L113) and [drain](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/inbox_rewrites.rs#L213-L283) share the same endpoints across versions.

Enable `integrations.inbox_rewrites` with boolean true in a synthetic temporary runner configuration. The supervisor polls `runner-claude-logins` with an empty live list. Only a boolean true `inbox_rewrites` answer wakes the worker. No other login fields are consumed. A 404, 405 or 422 suppresses this poll for ten minutes.

Each wake drains up to 24 claims serially, checking an 80-second deadline between claims. Extra wakes coalesce into one follow-up pass. A claim with a valid ID gets a completion containing the ID and text or null. Transport failure ends the pass. Update drain pauses new claims. Shutdown rejects wakes and completes a claim that arrives during shutdown with null. The worker counts toward supervisor activity.

## Fixture contract

A claim response may contain the following synthetic job.

```json
{"job":{"id":"example","subscription":{"synthetic":true,"runtime":"claude","kind":"claude_token"},"model":"claude-haiku-5-5","system":"Summarize","source":"[1,2,3]","fixture":"success"}}
```

Claude also accepts `claude_login`. Codex takes `codex_login` and Antigravity takes `antigravity_login` with compatible model prefixes. The optional fixture selects success, tool, permission, overflow, timeout, error, quota or mismatch. Captured replies, executable paths and subscription credentials are refused. A fixed child of the development executable starts in a disposable empty workspace with a cleared environment and private home, config, cache and temporary directories. It counts synthetic inputs and emits a provider-specific response over stdout. The parent bounds the read, rejects malformed or unexpected frames, and only reports a successful result up to 4 KiB. The usual execution timeout is 25 seconds. The timeout fixture shortens it to 250 ms.

## Evidence and gaps

| Test in [tests/inbox.rs](../tests/inbox.rs) | Coverage |
| --- | --- |
| managed_rewrites_cover_both_versions_and_drain_before_exit | Public run loop, both offers, four synthetic kinds, ordinary claims during an active drain, result ordering, refusal, overflow, accelerated timeout, temporary cleanup |
| disabled_inbox_does_not_poll_or_claim | Default gate and omitted offers |
| pending_wakes_coalesce_and_closing_refuses_more_work | Queued wake, serial pass, shutdown during a claim |
| hard_cap_invalid_ids_refused_completion_and_missing_login_route | 24-job limit, invalid claim, completion failure and old-hub cooldown |
| update_pauses_claims_until_a_new_wake | Paused admissions and recovery |

The original [captured reply test](../tests/services.rs#L260) remains a standalone fixture. The managed path never invokes that assignment-based drain. The synthetic CLI uses a private stdin request, a Claude result envelope and restricted subsets of Codex and ACP output. The fixed fixture does not reproduce real CLI flags, protocol negotiation, account binding, live-plan batches, token rotation, quota prose, model discovery or provider sandbox enforcement. Unknown tool and permission frames terminate the exchange without an interactive response. Real providers and subscriptions are outside this experiment. The exact elapsed budget boundary, production timeout duration, abrupt process death, cross-platform cleanup and upstream replay equivalence remain unproved.
