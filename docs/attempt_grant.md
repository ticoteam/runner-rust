# Attempt grants in the loopback runner

Assignment 82 covers synthetic admission for `attempt_credentials_v1`. One
contributor began work on 2026-12-28 at 14:48 UTC and handed off code and tests
at 14:53 UTC. No nested agents. Compiler timing, test outcomes, token usage
and cost are unknown at handoff. Validation is pending on the coordinated
GitHub-hosted workflow. No builds or tests ran locally for this assignment.

## Scope and wire differences

The [pinned payer check](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/env.rs)
compares the credential with the first agent subscription and the configured
runtime. [Turn admission](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/turn.rs)
keeps a paid turn on that provider. The development runner offers the
capability only with `integrations.attempt_grants` set to `true`. Its loopback
hub sends a closed marker in the claim. For example, the following fields
select an existing synthetic Claude subscription.

```json
{
  "config": {"runtime": "claude", "model": "fixture"},
  "attempt_credential_required": true,
  "subscriptions": [
    {"source": "agent", "id": "plan", "runtime": "claude", "kind": "claude_token", "revision": 2}
  ],
  "attempt_credential": {
    "synthetic": true, "id": "plan", "runtime": "claude", "kind": "claude_token", "revision": 2
  }
}
```

The fixture registry must already have an active entry for `plan` under
`integrations.accounts.subscriptions` with runtime `claude` and revision 2.
Ordinary account capacity and availability checks apply. The development
contract requires one subscription, a positive revision and a fixture ID
of 1–80 ASCII letters, digits, underscores or hyphens. A supplied harness
must equal the runtime. Supported kinds are `claude_token` and `claude_login`
for Claude, `codex_login` for Codex and `antigravity_login` for Antigravity.
The registry checks ID, runtime and revision. The kind is checked against
the claim and runtime only.

The marker and subscription reject extra fields, including delivery values,
shell instructions, files, environment names and activation flags. A malformed
paid claim loses both objects and retains the requirement, preventing a
computer login from taking over. Account selection receives only routing
metadata and the subscription ID, runtime and revision. No grant is sent to
a child. Paid attempts skip warm host reuse and alternate providers. The
account reservation ends with its lease. Thread continuity remains subject
to the existing session rules.

## Evidence to collect

The [pinned start tests](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/tests.rs#L1877)
distinguish a returned payer from a burst drain. Both replies are HTTP
conflicts at `/started`.

| Development test | Expected observation | Result at handoff |
| --- | --- | --- |
| [Marker tests](../src/turn/grant.rs) | Check supported kinds, projection, ordinary subscriptions, rejection of unsolicited fields and mismatched bindings | Passed |
| [Paid admission](../tests/attempt_grant.rs) | A matched Claude turn replies. A rate limit stops the turn despite the configured Codex fallback | Passed |
| [Refused grants](../tests/attempt_grant.rs) | Missing, mismatched, malformed, stale or disabled grants cause zero starts and one interrupted completion | Passed |
| [Payer return](../tests/attempt_grant.rs) | `payer_wait` causes one start request, zero events and zero completions even after reopening the journal | Passed |
| [Burst drain](../tests/attempt_grant.rs) | `burst_draining` ends claiming and yields one interrupted completion | Passed |

Coverage is limited to fake providers. Only Claude is exercised end to end
here. API key billing, Pi payers, production credential delivery, per-attempt
credential files and cleanup, refresh, external login helpers, and routed
model exits remain outside this fixture. Simultaneous paid turns, revocation
after admission, and a crash during the refusal itself remain unproved.

At 8d5be66 [x64 verification](https://github.com/ticoteam/runner-rust/actions/runs/52319948773) and [both ARM jobs](https://github.com/ticoteam/runner-rust/actions/runs/52319948832) passed.
