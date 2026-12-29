# Synthetic runner wire audit

One delegated audit began at 2026-12-28 12:42:26 UTC and handed off the
implementation at 12:48:18 UTC. No additional agents participated in this
audit. Compile time, CI wait, model time, usage and cost are unknown here.
No build, test, formatter or lint ran locally. Both tests passed in [hosted verification at 22178f9](https://github.com/ticoteam/runner-rust/actions/runs/52298830677).

The comparison uses [Tico c4cf6bd113](https://github.com/ticoteam/tico/tree/c4cf6bd11319fd042c6d2156ad8bdc991ba35327)
and the public contracts under `contracts/runner` and
`contracts/runner/releases/0.6.458`. The tests read the definitions directly
from the pinned `REFERENCE` checkout used by Verify. Each contract gets a
separate private temporary directory, loopback hub and development runner.
The hub records synthetic request and answer pairs for validation after the
runner exits. This exercises the shipped HTTP client and child providers.

## Test crosswalk

Both tests live in `tests/wire_audit.rs`. The checks below describe their assertions.

| Public model and reference behavior | Check in `synthetic_turns_match_pinned_server_models` |
| --- | --- |
| Heartbeat and HeartbeatAnswer, runner-rs supervisor and lanes | Validate nested readiness, including a configured computer key source. The old hub refuses compute fields if sent. Require an accepted heartbeat before claiming. |
| Claim and ClaimAnswer, runner-rs wire | Negotiate start places, ask for next-run tasks, return full attempts and idle answers, and withhold work on a busy lane. |
| StartPlace and Started, execute/start.rs | Require a reservation before each reported start and a nonempty thread ID, including fresh Codex and Antigravity. Check Claude and Pi too. Reject a reported start on failed checkout. |
| EventBatch and EventsAnswer, execute/stream.rs | Check contiguous sequence numbers, batch keys and allowed event kinds. The synthetic `limits-then-ok` case sends a five-hour Codex usage sample. Check that local account state retains it and that it stays out of uploaded events. |
| Empty and RenewAnswer, runner-rs wire | A hung synthetic Codex turn renews a short lease with an empty body and receives a stop instruction. Require an interrupted result. |
| Completion and CompleteAnswer, execute/turn.rs | Compare final sequence to received events. Check a warm resume with timings, successful replies, a post-start crash and an unstarted checkout hand-back with zero events. |

`server_contract_rejects_malformed_frames` checks that the validator detects
unsupported runtime metadata, oversized busy lists, missing or null thread
IDs, provider-only event kinds, zero event sequence, nonempty renewal,
undeclared completion error, invalid session kind and oversized reply text.
The reply boundary uses multibyte characters to distinguish characters from
bytes.

## Findings and limits

Source review found that fresh provider starts could send a null thread ID
and failed checkout could send an empty start. The reference explains why
ordinary failures before starting must be handed back as interrupted.
The hub rejects a top-level completion `error`, a session kind of `kept`,
runtime-local `key_source` and `limited_until`, and an uploaded event of
kind `rate_limits`. The public requests schema caps busy bots at 32, busy
lanes at 256, undelivered IDs at 100 and reply text at 200,000 characters.
Production changes and their verification are tracked centrally.

The validator implements the schema vocabulary needed for these exchanges.
It does not run Python model validators, backend persistence, authorization
or real lease clocks. Open payloads remain opaque. The synthetic hub checks
one lane and successful upload receipts. It gives no evidence about
concurrent saturation, duplicate delivery after lost responses, historical
uploads or replay after restart. The oversized-list controls test the
schema checker only. The old heartbeat refusal simulates version negotiation
and does not prove the full set of capability gates. Without `REFERENCE`
outside CI, both tests skip their contract loops. CI treats a missing
reference as an error.

Two initial source lookups used nonexistent checkout and Antigravity file
names. Targeted reads located `jobs/worktrees/turn.rs` and
`providers/acp.rs`. No reference files were changed or copied.
