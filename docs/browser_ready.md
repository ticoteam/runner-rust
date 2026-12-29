# Managed browser fixture

Assignment 90 covers the public [browser host](https://github.com/ticoteam/tico/tree/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/browser), [capability selection](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/lanes.rs) and the [readiness gate](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/fallback.rs). This adds a managed command path to the earlier [turn fixture](browser.md). The two paths share page, input, navigation and outline logic. They have separate lifetimes and never share a session.

## Running the experiment

Use a temporary synthetic configuration and loopback hub. Set `integrations.browser_fixture` to the Boolean `true` to opt in. All other values mean unavailable. The browser capability can be offered even to a hub that omits `features.readiness_browser`. Only that feature enables the heartbeat's `readiness.browser` object. There, `chrome` reports fixture availability, `version` is `synthetic-1` or null and `open` counts the current windows. These facts describe the simulation.

After a heartbeat accepts `browser_v1`, the worker asks for `GET /api/v2/runner-browser-commands?wait=25`. A synthetic response can contain

```json
{"commands":[
  {"id":"one","profile":"sample","verb":"open","sites":["browser.invalid"],"args":{"url":"https://browser.invalid/"}},
  {"id":"two","profile":"sample","verb":"read"},
  {"id":"three","profile":"sample","verb":"click","args":{"ref":"e2"}},
  {"id":"four","profile":"sample","verb":"read"}
]}
```

Each report goes to `POST /api/v2/runner-browser-commands/{id}/report` with key `browser-report-{id}` and `signed_in` set to null. The last read shows the Pinned checkbox checked. The two accepted URL labels are the index above and `https://browser.invalid/details`. Opens require the exact site in the command's site list. No address is resolved or fetched. The only text samples are `demo` and `sample`. Keys are limited to Tab, Shift+Tab, Enter, Escape, Space, Backspace and Ctrl+A. The screenshot is a fixed marker with a JPEG prefix.

A single task owns at most eight windows in order of last use. Each has one tab with up to 16 history entries. Idle windows expire after 15 minutes. Up to eight reports can be outstanding across different profiles. A queue holds 32 pending commands plus the unread part of one bounded hub response. A profile waits for its preceding report, including up to two transient retries. Expiry includes queue time and reserves 250 ms for reporting from a maximum 30-second budget. An immediate empty poll pauses five seconds. A missing route pauses five minutes. Other poll failures back off from one to 60 seconds.

## Evidence and limits

The tests below were submitted for coordinated hosted verification. Local builds and verification were skipped. No pass is inferred.

| Public behavior | Synthetic regression | Remaining gap |
| --- | --- | --- |
| Capability, unavailable health, independent readiness rejection, positional capability rejection and stop | [managed_browser_offer_commands_and_revocation](../tests/browser_ready.rs) drives the supervisor, heartbeat and events on loopback | Polling waits for an accepted offer. The reference can start independently. No executable detection, version probing or display check. |
| Account order, independent progress, timeout and sanitized reports | The same loopback test retries a failed report with its original key, rejects a value and invalid identifiers, and verifies ordered checkbox changes | Invalid command IDs are skipped using the shared 160-byte path contract. The reference permits up to 200 bytes. No durable report recovery, duplicate-command suppression or exhaustive retry timing coverage. |
| Concurrent reservations, idle and shutdown | `bounded_windows_refresh_expire_and_discard_old_state` in [window.rs](../src/integrations/browser/managed/window.rs) checks two evictions, idle refresh, exact expiry and close. The loopback test revokes an accepted offer. | A single owner serializes transitions. Cancellation drops all volatile state. No process launch, graceful profile flush, crash restart or reservation races. |
| Read, typing, keys, coordinate input, navigation, screenshots and stale references | `fixed_input_and_navigation_refresh_references` in the same module | In-memory pages and fixed events only. No DOM, CDP, native input, file transfers, live capture, saved profiles or proxy. |
| Profile and site policy | `names_sites_and_fixed_page_checks` and both command tests | No login operations, clipboard, credential handling, arbitrary URLs or script execution. Top-level values, fill and copy are refused. Full masking and account safety remain unproved. |

## Work record

One contributor, no child agents. The coordinator owns supervisor wiring, offers, hub transport and hosted verification. Work started around 2026-12-28 15:05 UTC. The implementation and test handoff was by 15:11:24 UTC and documentation by 15:12:06 UTC. The exact start, first compile, test outcome, model time, waits, cache reads and writes, uncached input, output and cost are unknown here. A first design coupled capability to server readiness. Reading the pinned capability and fallback paths led to separating them before integration.

## Hosted result at 88d0a14

The cases above passed on [Ubuntu x64](https://github.com/ticoteam/runner-rust/actions/runs/52324777455) and [Ubuntu and macOS ARM](https://github.com/ticoteam/runner-rust/actions/runs/52324777575) on 2026-12-28. Platform-specific checks apply only on their configured hosts.
