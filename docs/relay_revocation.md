# Heartbeat revocation during a synthetic turn

The [lease lifetime tests](relay_lifecycle.md) cover shutdown. Here the turn stays alive. The pinned [model exit](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/model_exit.rs#L172-L190) stops active calls during proxy teardown. This experiment sets a stronger development policy for heartbeat changes. Revoking a previously enabled permission must cancel work that depended on it, even if the next heartbeat restores permission before a task runs again. This rule does not establish how the pinned runner handles the same heartbeat sequence.

## Test schedules

Each case in [relay_revocation.rs](../tests/relay_revocation.rs) starts with both exits enabled and two allowed bots. A temporary loopback hub announces each request after reading its JSON. The test holds the response until it has changed permissions through `Integrations::heartbeat`. Two consecutive updates occur without yielding. Each test has a five-second deadline and uses no sleeps.

| Case | Required observations |
| --- | --- |
| `model_revocation_cancels_pending_grant_before_dispatch` | First wait for the hub to drop a pending grant, then repeat with a valid reply offered immediately after restoration. Both requests return 502 without a model call. A fresh grant on the same lease permits a simulated call. |
| `browser_revocation_preserves_prior_tabs_and_unaffected_grants` | Removing the writer cancels its pending open at the hub. The reader's concurrent grant succeeds. A global browser disable and restore also rejects a late page. Both rejected opens return 502. Each bot retains exactly its expected tab. |
| `model_revocation_interrupts_only_the_model_stream` | Read the first event of a model stream and a gateway stream on the same lease. Revoke and restore model permission. The next model read fails and the hub drops its pending event. The gateway receives its final event. |

These cases use fixture pages and synthetic messages only. They do not cover real providers, tunnel transports, the time taken to stop a blocked socket write, bytes already buffered before revocation or commands queued behind a browser action. Browser coverage concerns opening a tab. It does not establish rollback of local field edits or clicks before navigation. The model schedule uses the Claude route. Separate [lease tests](relay_lifecycle.md) cover Codex teardown.

## Work record

One delegated contributor began on 2026-12-28 at 15:15 UTC. Tests and notes reached review at 15:18 UTC. The existing [browser test](../tests/browser.rs) kept the exit disabled until the grant returned, so it could miss a stale result accepted after restoration. The new schedules separate active cancellation from rejection of a late reply. Hosted verification is pending for all three cases. The coordinator tracks compile results, retries and run links. No local build, test, lint or formatting ran. Model time, token and cache accounting, and cost are unknown.

## Hosted result at 88d0a14

The cases above passed on [Ubuntu x64](https://github.com/ticoteam/runner-rust/actions/runs/52324777455) and [Ubuntu and macOS ARM](https://github.com/ticoteam/runner-rust/actions/runs/52324777575) on 2026-12-28. Platform-specific checks apply only on their configured hosts.
