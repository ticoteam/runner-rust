# Feature changes while a provider is working

The [pinned follower](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/follow.rs#L1031-L1056) replaces feature flags on a successful desired response. A transient error leaves the last good values in effect. The [turn driver](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/turn.rs#L2188-L2227) consults support again while building the result.

The local driver formerly reused the admission snapshot for source continuation. It now checks at the time of the handoff, the provider outcome and the completion. An accepted thread reservation remains a fact even if the hub rolls back later. A change after the journal is sealed cannot alter a retry.

[Three process checks](../tests/live_features.rs) use a real synthetic Codex child that exhausts its quota followed by a synthetic Antigravity child that sends partial output. That child waits on a marker in the temporary workspace. After the delta arrives the hub sends a performance event and waits for the runner to request desired state and post its next heartbeat. Only then is the child released to return a typed quota failure with a 30-second reset.

| At launch | While answering | Initial source receipts | Expected completion fields |
| --- | --- | ---: | --- |
| Enabled | Disabled | 2 | None of the three |
| Disabled | Enabled | 0 | All three |
| Enabled | HTTP 503 | 2 | All three |

The checks cover `source_continuation`, `limit_resets_at` and `failure`. The first completion stays pending while a second change reverses the effective flags. The hub returns 503 and compares both request bodies byte for byte and their idempotency keys. Only the second request is accepted. The test does not simulate a process crash, an accepted response lost in transit or capacity exhaustion after tool use. Hosted results are recorded in the [development log](development.md).
