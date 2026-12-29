# Browser commands on synthetic pages

Assignment 116 extends the [turn relay](browser.md) and [managed fixture](browser_ready.md). Both use the same in-memory session and page actions. The earlier seven-key list, page-local downloads and managed file restrictions described in those checkpoint notes have changed. The comparison uses the pinned [browser verbs](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/browser/verbs.rs), [host reports](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/browser/host.rs) and [hub limits](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/backend/browser_commands.py).

## Exercise the managed path

With the managed fixture enabled on a temporary loopback hub, queue these commands for one synthetic profile.

```json
{"commands":[
  {"id":"one","profile":"sample","verb":"open","sites":["browser.invalid"],"args":{"url":"https://browser.invalid/"}},
  {"id":"two","profile":"sample","verb":"read"},
  {"id":"three","profile":"sample","verb":"upload","args":{"ref":"E4","name":"../.note.txt","data":"c2FtcGxl"}},
  {"id":"four","profile":"sample","verb":"read"},
  {"id":"five","profile":"sample","verb":"click","args":{"ref":"e3"}},
  {"id":"six","profile":"sample","verb":"download"}
]}
```

The second read shows the basename `note.txt` on the Import control. Only the two base64 encodings of `sample` and `demo` are accepted as managed uploads. The page keeps the sanitized name alone. The Details page supplies a separate fixed download. The hub should receive six bytes spelling `sample` at `POST /api/v2/runner-browser-commands/six/file?name=Sample+note.txt` with key `browser-file-six`, followed by a report with key `browser-report-six`. A failed file request produces `upload_failed`. A report retry repeats only the report. The hub client restricts destinations to its existing loopback origin and disables redirects.

Managed `type` and `input_type` also accept an empty sample. The former clears a field and the latter leaves it untouched. Both browser paths accept named keys, single characters and combinations of Alt, Control, Meta and Shift with aliases. The turn relay exposes the normalized `key_event` on a key action that stays on the page. Managed reports omit it. Top-level account values, login filling and copying remain unavailable in managed commands. No browser, display, external host or disk-backed download is involved.

## Evidence

All entries below are partial simulations submitted for hosted verification. The tests are in [browser tests](../src/integrations/browser/tests.rs) and [managed tests](../src/integrations/browser/managed/tests.rs). Run `cargo test --lib integrations::browser` and the existing `browser` and `browser_ready` integration targets on trusted GitHub-hosted workers.

| Pinned behavior | Regression and scope | Remaining gap |
| --- | --- | --- |
| `browser_limits_match_the_hub` | `browser_limits_measure_encoded_images_decoded_files_and_unicode` checks 5,000,000 encoded image bytes and 50,000 Unicode characters at and above the limits. It checks the 25,000,000 and 50,000,000 byte constants and exercises decoded length and padding with a small limit. | Source comparison used the pinned backend constants. No automatic backend drift check, live image quality fallback, 120-second browser waits or CDP timeout. The relay request and hub response bounds preclude exercising the full file limits over HTTP. The fixture also bounds cumulative field length. |
| `refs_keys_and_names_are_read_the_way_a_bot_writes_them` | `references_keys_names_and_click_targets` exercises aliases, key metadata, text suppression, Unicode, plus signs, positive refs, read-only controls, basename cleanup, an overlapping target and a zero-size fallback. `managed_keys_upload_and_stale_refs` checks managed actions and errors. | Fixtures model rectangles, focus and basic editing. No arbitrary content quads, real event dispatch, caret position, browser shortcuts or platform behavior. The relay retains generation-qualified structured refs. |
| `the_newest_finished_download_is_found_and_a_running_one_waited_for` | `downloads_follow_the_session` checks pending-only state, hidden entries and retained results across navigation. `transfer_precedes_report_and_stays_out_of_retries` exercises a loopback acceptance, report retry and transfer refusal. | Fixture order represents arrival time. A pending marker immediately yields the last completed result if available. No filesystem timestamps, 20-second wait, real upload lifetime, transfer retry or crash recovery. |

## Work record

One contributor with no child agents. The first recorded UTC checkpoint was 2026-12-28 16:10:22. Source and test handoff was at approximately 16:15:31 UTC and documentation was complete by 16:16:02 UTC. Review of the host report path led to adding a raw loopback transfer before the JSON report. No local build, test, lint or formatting ran. First compile, hosted outcomes, diagnostics, waits, model time, cost and token categories including cache reads and writes are unknown here.
