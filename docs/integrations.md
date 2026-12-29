# Optional synthetic integrations

This layer exercises loopback HTTP contracts and local state transitions. It never acquires real credentials, connects to advertised model, browser or MCP sites, or opens the machine's display. The only upstream is the synthetic hub. Real browser, voice, screen, isolation and provider interoperability remain unproved.

The [post-freeze browser tests](browser.md) add history, focus, outlines, input actions, stale references and permission revocation. The table below describes the original checkpoint.

## Activation

An assignment can opt in through its config. Empty config starts no listener.

```json
{
  "synthetic_integrations": {
    "bot": "ops",
    "gateway": true,
    "model": "claude",
    "generation": 1,
    "browser": true,
    "screen": true,
    "tools": ["calendar"],
    "voice": "call-1"
  }
}
```

The supervisor must also enable the screen. The child sees a temporary loopback address in `SYNTHETIC_RELAY_URL` and an opaque per-turn value in `SYNTHETIC_RELAY_TOKEN`. Use a fake CLI that posts JSON with this value as bearer authorization. Requests are limited to 1 MB, with eight concurrent dispatches. Dropping the lease stops the listener, disables later requests on an existing connection, frees the display and unregisters the call. The [relay lifetime checks](relay_lifecycle.md) cover cancelling streams and grants when a lease ends. Processes retained between turns require explicit handling to refresh their synthetic environment.

| Reference area | Exercised contract | Test in `tests/integrations.rs` | Remaining difference |
| --- | --- | --- | --- |
| `gateway_relay.rs` | POST `/chat/completions` only, stream response and content type, reject missing authorization and redirects | `relay_allowlist_streaming_redirect_denial_and_revocation` | Synthetic upstream identity. No company key, account isolation or live gateway |
| `model_exit.rs` | One tunnel grant per Claude messages/count or Codex responses/compact request. Preserve beta query. Honor heartbeat shutdown. | The relay test exercises Claude and rejects Codex for this lease. `synthetic_child_reaches_codex_only_while_the_lease_is_live` runs a fake CLI with a Codex grant. | Fixture POST under the tunnel id replaces WebSocket negotiation and plan redemption. |
| `tool_relay.rs`, `mcp.rs` | Explicit tool list, loopback POST under `/tools/<id>`, redirect denial, unique server labels, per-entry placeholder and transport validation | Relay and `voice_dedup_interrupt_screen_policy_and_mcp_placeholders` | No real proxy credential replacement, kept-process token rotation, Basic/query rewriting, provider-specific transport probe or live MCP server. The [MCP launch tests](mcp_launch.md) cover provider configuration and one synthetic HTTP route. |
| `browser_exit.rs`, `browser/verbs.rs`, `browser/outline.rs` | POST `/browser` with open/read/fill/click. The hub supplies synthetic page elements for a .invalid host. Only ordinary HTTP/HTTPS ports are modeled. Stale element ids and password fields are rejected. | `browser_fixture_references_and_view_only_screen` | No Chrome, DOM, CDP, browser profile, DNS, real site, CONNECT proxy or exit traffic. No direct fallback. |
| `screen.rs` | Screen policy, unique virtual display reservations, sessions from `runners/me/screen/sessions`, view by default. Explicit boolean control and matching display required for an input. | Browser fixture and policy tests | JSON screen state and synthetic actions only. No Xvfb, VNC, actual pixels or desktop input. Periodic backstop behavior needs separate verification. |
| `events.rs`, `execute/stream.rs`, `execute/voice.rs` | Voice notices wake a registered attempt/call and trigger the next waiting input request. POST `attempts/<id>/inputs?voice=busy` reads `call_voice`. Transcript helper deduplicates notes and handles interruption, close and overlapping final text. | Relay and voice tests | [Resident voice turns](voice_turns.md) test warm-up, replacement and shutdown. No audio or live speech timing. |
| `files_publish.rs`, `bot_files.rs` | Publish synthetic reports/artifacts or configured subfolders inside a child checkout. File digests and modified times go to `files/dates` in groups of 500. The remaining uploads use deterministic keys and raw bytes. Reject hard links, symlinks, scripts, unsafe names and files over 25 MiB. Recheck changed content. Retry state survives a restart. Report terminal failures as not synced. | `files_date_first_recheck_changed_content_and_retained_retry_state` | Deliberately narrower extension allowlist. [Git dates and retries](publish_dates.md) add managed checkout history and restart delivery. User switching, hostile filesystem changes and side-job publication remain open. |
| Other external helpers | No live dependencies | No claim | [Template refresh](catalog.md) uses disposable repositories. Actual sign-in flows, browser wrapper flags, meeting services, native screen supervisors and remote tool reachability require separate adapters or evidence. |

The integration tests start axum on an ephemeral loopback port and check the HTTP bodies, statuses and downstream suppression of invalid requests. The helper-only tests exercise voice transcript and MCP planning outside a provider process. A passing test does not establish parity for that entire source module.

## Work record

This was an extension of the delivery agent's work, beginning at approximately 11:22 UTC on 2026-12-28. It used the pinned public source, synthetic data and source edits only. First implementation and tests reached review around 11:30 UTC. Run results, revision and later fixes are tracked centrally. No independent compile, benchmark or verification ran locally. Agent usage, model time and cost were unavailable. Separating the turn lease from the integration manager made teardown testable. Sharing the same hub request builder also kept request destinations consistent with the rest of the runner.
