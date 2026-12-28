# Managed screen fixture

The Linux experiment can offer `screen_v1` to the configured loopback test hub. The offer covers a fixed, read-only test exchange. A general VNC client, a controllable desktop and native display readiness remain unsupported. Keep this capability out of production comparisons.

## Enabling the fixture

In a temporary synthetic configuration, set both `screen` and `integrations.screen_fixture` to the boolean `true`. The local test hub must return `features.screen_v1 = true` from `GET runners/desired`. The regular `screen on` command alone cannot enable streaming. The supervisor uses the existing desired poll, so a missing or failed answer suppresses the offer on that pass.

On Linux, readiness reports an available 1440 × 900 virtual display. On other systems it reports the Linux-only reason and omits the capability. A missing opt-in or feature omits the entire field. Setting the desired feature `screen_displays_v1` adds named turn displays when present. A synthetic turn reserves a number from 121 through 199 with `synthetic_integrations.screen = true` and labels it with `synthetic_integrations.bot`. The main display is reserved separately. Releasing a turn closes its viewers and invalidates its grants.

The final accepted heartbeat must contain the capability before the worker starts. A readiness refusal also removes the offer on retry. The worker queries `GET runners/me/screen/sessions` immediately, then at 10-second intervals or 20 seconds when relay hints are active. Screen-open hints, stream readiness, resets and disconnects wake it. A successful list replaces the previous grants. Omitted or reassigned sessions lose the old stream. Requests have a five-second deadline. A failed list fetch leaves existing viewers until the next successful poll or shutdown.

## Wire boundary

Only the configured test hub can receive a WebSocket upgrade at `runners/me/screen/<id>/ws`. Session rows supply no connection address, authorization or display source. IDs accept up to 160 ASCII letters, digits, underscores and hyphens. Explicit display names must match a currently leased canonical number. Each successful poll admits at most 16 distinct IDs in list order, with one stream per ID. Each stream has a 61-minute limit and accepts WebSocket frames and messages up to 4096 bytes.

The fixture sends the RFB 3.8 banner and uses a fixed handshake with one binary message per step. The peer echoes the version, selects the single offered security type and requests shared access. After initialization it may request the one pixel at the origin. The returned raw pixel always has RGB values 35, 130 and 72. Other binary requests end the exchange. Even an explicit control grant cannot send input in managed mode. The older standalone JSON relay test retains its simulated browser actions. Neither path opens a host display.

## Evidence and gaps

Reference [screen lifecycle and tests](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/screen.rs). Independent implementation work began 2026-12-28 14:56 UTC. The first source and loopback tests were ready by 15:02 UTC. This assignment used one delegated agent and no further agents. Hosted evidence follows below. Agent usage and cost are unknown.

| Check | Scope | Status at handoff |
| --- | --- | --- |
| [Managed supervisor](../tests/screen_offer.rs) | Explicit fixture and desired gates, platform response, initial failed session poll, SSE wake, ten-second fallback, duplicate IDs, inactive displays, binary test pixel, removal, re-open, disable and readiness refusal | Passed |
| [Turn display unit test](../src/integrations/screen.rs) | Named displays, optional details, read-only policy, release and number reuse without stale grants | Passed |
| [Existing direct relay](../tests/integrations.rs) | Separate synthetic control and view policy, display isolation and local lock | Passed |

The pin independently checks the local lock every five seconds and hub support every 300 seconds, retaining support through transient errors. Here both follow supervisor maintenance. The 20-second interval uses relay hint negotiation. The local fixture treats successful lists as authoritative, while the pin opens pending sessions and relies on stream closure. The 20-second path, timeout and capacity limits, reassignment during a poll, repeated failures and resource pressure need dedicated evidence. No cloud defaults, environment overrides in the supervisor, native X server locks, window manager, process recovery, Unix display sockets, input injection, real frame capture, arbitrary RFB streams, TLS, live authentication or real browser compatibility were exercised.

At fff8bce the [hosted x64 suite](https://github.com/ticoteam/runner-rust/actions/runs/52321809416) passed, including these cases. [Linux and macOS ARM](https://github.com/ticoteam/runner-rust/actions/runs/52321809249) passed their platform suites. Linux-only cases do not run on macOS.
