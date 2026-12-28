# Browser fixtures

This development experiment uses the existing turn relay and a loopback hub. A turn with `synthetic_integrations.browser` set to true can POST a JSON object with a top-level `verb` to `/browser`. Navigation sends only host, default HTTP or HTTPS port, and fixture bot ID to the hub's synthetic tunnel route. The requested site is never contacted. The browser keeps no profile or files. Closing a session clears all pages and reference mappings.

## Session model

Each turn owns a bounded collection of tabs. Each tab has independent history. A single async lock orders reads, navigation and input, including the wait for a new hub page. This avoids an older grant replacing a more recent action and makes independent turns possible. A slow grant can delay every command on its turn. The browser checks heartbeat policy before work and after waiting for a grant. Close remains available after revocation.

For example, a synthetic hub can answer an open with

```json
{"page":{"title":"Index","elements":[
  {"role":"heading","level":1,"label":"Index"},
  {"role":"textbox","label":"Search","rect":[0,0,120,25]},
  {"role":"link","label":"Details","href":"https://details.invalid/","target":"_blank"}
]}}
```

A read returns both numbered outline text and structured elements. Use the structured reference for stale-reference detection. Short forms such as `e2`, `E2` and `2` intentionally resolve against the latest read. A navigation or tab change clears the mapping. Clicking the link adopts a new tab. The fixture commands `tabs`, `switch` with a numeric `tab`, `close_tab`, and `open` with `new_tab` allow explicit control. Opening with `keep` reuses the current page on a matching origin. One session admits 16 pages including history, with up to 500 elements per page. Screen input retains its separate display and control checks.

## Evidence

The reference is [the public browser implementation at c4cf6bd113](https://github.com/ticoteam/tico/tree/c4cf6bd113/runner-rs/src/browser). The independent Rust fixtures have these checks in [tests/browser.rs](../tests/browser.rs). All six were written and left unrun locally. Hosted results belong to the coordinated verification record.

| Reference behavior or test | Synthetic regression | Remaining gap |
| --- | --- | --- |
| Outline ordering, truncation, empty page and protected values in `outline.rs` | `outline_limits_visibility_and_reference_lifetimes` and the history test | Data is already in reading order. No DOM walk, visibility calculation, isolated world, live frame or stored-state audit. |
| `verbs.rs` page adoption, back, open, close and host session loss | `popup_adoption_history_tab_focus_and_reopen` | Explicit fixture links drive navigation. No asynchronous popup discovery, lazy load, actual profile reuse or idle shutdown. |
| Ref, key and geometry cases, text length, click and scroll | `focus_keys_scrolling_and_hit_testing` and the outline test | Rectangles are supplied by fixtures. Key effects cover focus, selection and basic editing. No cursor geometry, actual platform shortcuts or CDP input. |
| Safe names, newest completed download, screenshot and upload | `synthetic_file_and_image_payloads_stay_in_memory` | Upload retains only a display name. Downloads use fixture order and skip pending entries immediately. Image data is a supplied marker with a JPEG prefix. Protected fields disable images. No capture, masking, disk timing or browser file transfer. |
| Open policy, malformed grants, close after revocation | `grant_validation_revocation_and_failed_navigation` | Only HTTP(S) default ports under `.invalid` qualify. No actual tunnel, proxy, DNS, account or tool-specific site list. |
| Grant outstanding at policy change | `revoked_while_waiting_for_a_grant` | Exercises the specific heartbeat ordering. Other interleavings, including screen control loss and lease teardown during input, are unproved. |

The existing `browser_fixture_references_and_view_only_screen` regression covers the structured read and direct synthetic fill. The fixture fill only replaces a normal textbox. No credential selection, login, copy, clipboard, live display, launch, browser worker reservation, command polling or report protocol is implemented. Failures use the relay's generic unavailable response. The 30,000-byte text budget and 50,000-character input limit have fixture coverage. The reference limit comparison against backend constants is outstanding. The relay's 1 MB request and hub's 16 MiB response ceilings preclude reaching the reference 25 MB upload and 50 MB download boundaries. The 5 MB encoded image ceiling remains untested.

## Work record

One browser contributor started 2026-12-28 12:21:13 UTC. Rust implementation and test handoff occurred by 12:26:18 UTC. This was independent fixture work within the coordinated team. A shared page for screen control required retaining legacy structured refs alongside the text outline. No live browser or external helper ran. First compile, runtime milestones, diagnostics, costs, waits, model time and token categories including cache reads and writes are unknown for this workstream.
Documentation finished 2026-12-28 12:26:56 UTC. The contributor did not run local verification or start any child agents.
