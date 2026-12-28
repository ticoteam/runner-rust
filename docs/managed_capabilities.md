# Managed heartbeat offers

[Assignment 93 tests](../tests/managed_capabilities.rs) exercise the public
supervisor with a temporary synthetic configuration and a loopback HTTP hub.
The hub supplies a primary bot and a different burst guest, empty login and
job queues, and server-sent capacity events. No provider, desktop, container
daemon or remote account is needed.

## Reference check

All 41 names, wire positions and refusal ranks in the
[capability ledger](capabilities.md) agree with the pinned
[base list and append order](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/lanes.rs#L37-L181),
[managed lease](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/runner.rs#L874-L885)
and [lease refusal priority](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/lanes.rs#L280-L292).
The test records both orders independently of the implementation. Positions
below are one-based ledger positions. A missing entry leaves no placeholder.

At 88d0a14 the rewrite withheld positions 17, 29, 31 and 32. The [model fixture](model_fixture.md) adds the last three under an explicit local gate. The [notebook fixture](browser_exit.md) adds position 17 independently.
Positions 6–9, 13–15, 30 and 34 are unconditional in the pin. The rewrite
requires explicit local settings to advertise their synthetic counterparts.

## Expected wire evidence

`all_opt_ins_keep_pin_order_through_every_supported_rollback` compares
every posted array, including duplicates, omissions and relative order.
The initial grant adds only position 41 to the next heartbeat. The hub
then returns 422 for the entire list 18 times, accepts the reduced list
and renews the lease. A new check-in must still omit all refused names,
including the lease. The hub continues refusing until the list is empty.
A second intermediate acceptance at post 39 checks the next 18 refusals. The final batch has five refusals on Linux and two elsewhere.

| Host | Initial names | After grant | After 18 refusals | Total heartbeat posts |
| --- | ---: | ---: | ---: | ---: |
| Linux | 40 | 41 | 23 | 45 |
| Other targets | 37 | 38 | 20 | 42 |

`disabling_one_gate_preserves_every_unrelated_offer` starts a new
supervisor for each of 18 changes to the fully enabled fixture. Each case
checks the entire initial array and relevant readiness fields. Local
integration names in the table are under `integrations`. Desired features
come from the loopback hub.

| Positions | Requirements and expected changes |
| --- | --- |
| 6–8, 30, 34 | Turning off `profile_logins` removes all five. Turning off `antigravity_plan` or listing Antigravity in `accounts.disabled` removes only 30 and 34. |
| 9, 38 | A string in place of boolean `claude_login` removes 9. Plan usage at 38 survives. |
| 13–15 | Turning off `inbox_rewrites` removes both inbox versions. Turning off `attempt_grants` removes only 15. |
| 17 | A boolean `browser_exit_fixture` enables the notebook exchange. The browser automation offer at 37 is independent. |
| 29, 31, 32 | Only the boolean `model_exit_fixture` enables the three model offers. Only accepted offers may start a selected fixture. |
| 35, 40 | Linux always offers v1 before refusals. V2 also needs `readiness_compute_jobs` and a simulated bounded work slice without Docker access. Disabling server support removes the compute report and running list too. |
| 36 | Linux, top-level `screen`, `screen_fixture` and desired `screen_v1` must all agree. The fixture simulates display availability. |
| 37 | Only boolean `browser_fixture` enables the simulated browser. Disabling desired `readiness_browser` suppresses the report while leaving the offer intact. |
| 39 | The hub config, primary and distinct burst guest must each set `computer_logins_v1`. One dissent removes both the name and `readiness.computer_profile`. Desired `burst_preparation` enables the guest query. |

This checks advertised support and negotiation only. It does not exercise
real isolation, browser or display availability, credentials, service
delivery after rollback or the ten-minute hold expiry. The synthetic compute
report can describe a passing local reading on other platforms even though
both compute offers remain Linux-only. The existing
[managed tests](../tests/runner.rs) cover default offers and login actions.

## Work record

One delegated contributor, no nested agents. First clock observation
2026-12-28 15:14:21 UTC. Test handoff at 15:17 UTC. Source inspection
completed against c4cf6bd11319fd042c6d2156ad8bdc991ba35327. No local
build, test, lint or formatting ran. Hosted results are pending at handoff.
The expected counts above are predictions. Exact start, first compile,
first turn, model time, waits, cache reads and writes, uncached input,
output and cost are unknown for this contribution.

## Hosted result at 88d0a14

The cases above passed on [Ubuntu x64](https://github.com/ticoteam/runner-rust/actions/runs/52324777455) and [Ubuntu and macOS ARM](https://github.com/ticoteam/runner-rust/actions/runs/52324777575) on 2026-12-28. Platform-specific checks apply only on their configured hosts.
