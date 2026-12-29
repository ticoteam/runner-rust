# Managed login and inbox integration

Assignment 87 extends the [synthetic plan relay](claude_login.md) through the supervisor. One returning delegated agent authored the [managed test target](../tests/managed_login.rs) at approximately 14:58–14:59 UTC on 2026-12-28. No nested agents. Hosted evidence follows below. Separate usage, model time and cost are unknown.

The loopback hub offers a synthetic refresh and an inbox wake in one response. The temporary configuration enables profile login polling and inbox rewrites. It starts with a signed-out Claude computer login and one active Claude subscription at revision 1. The hub releases a turn requiring revision 2 only after receiving the refresh result. Each test runs the development executable once with a cleared environment and opens the registry again after exit.

| Test | Expected evidence |
| --- | --- |
| shared_poll_rotates_before_admission_and_wakes_inbox_once | Boolean opt-in places `claude_login_v1` between `model_connect_v1` and `turns_at_once_v1`. One empty live poll produces one successful rotation, one completed synthetic rewrite and one completed turn. Reopening the registry shows revision 2 and no outstanding reservation. The configuration stays unchanged. |
| inbox_alone_ignores_rotations_without_boolean_opt_in | A string flag leaves the capability off. The inbox completes its rewrite from the same poll shape. The plan stays at revision 1 and the hub receives no refresh or turn result. |

The test observes a single maintenance pass. Long-lived polling, rollback negotiation, account edits during a refresh, update drain and concurrent turn rotation require separate evidence. The [relay tests](../tests/claude_login.rs) cover retry, simulated interruption, paging, usage and revision conflicts directly. No real provider, browser, installation or credential enters this workload.

At fff8bce the [hosted x64 suite](https://github.com/ticoteam/runner-rust/actions/runs/52321809416) passed, including these cases. [Linux and macOS ARM](https://github.com/ticoteam/runner-rust/actions/runs/52321809249) passed their platform suites. Linux-only cases do not run on macOS.
