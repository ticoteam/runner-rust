# Synthetic profiles and the login queue

This extends [account admission](accounts.md) and [stored account state](account_state.md). The reference is [profiles.rs](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/profiles.rs) and [login.rs](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/login.rs) at the comparison pin. The new module uses a virtual directory label, boolean login status and a per-login revision. It never opens a provider home or starts a sign-in program.

## Fixture

In a private temporary directory, a synthetic configuration can combine the older registration fields with the loopback integration.

```json
{
  "synthetic": true,
  "url": "http://127.0.0.1:11001",
  "profiles": {
    "work": {"dir": "profiles/work", "runtimes": {"codex": true, "claude": true}}
  },
  "bot_profiles": {"demo": "work"},
  "integrations": {
    "profile_logins": true,
    "accounts": {"sources": {"codex": {"shared": true}}}
  }
}
```

Reading this configuration checks each supplied directory label against `profiles/<name>` and treats an omitted `share_operator` on a labeled profile as false. The next explicit save stores the assignment under `integrations.accounts.bot_profiles` and drops the redundant directory label. The profile CLI derives the same label for display. Conflicting assignments, unexpected profile fields and other directory layouts fail closed. Existing registrations stay untouched during a read. The CLI's virtual-profile contract is exercised by `tests/commands.rs::profiles_are_virtual_and_only_the_default_can_login`.

When enabled, supervisor maintenance polls `GET runner-logins` on the loopback hub. A reply can contain the following work.

```json
{"logins":[{"id":"demo-1","runtime":"codex","kind":"remove","profile":"work","synthetic_status":"signed_out"}]}
```

The hub receives reports at `runner-logins/<id>/report`. A switch or removal requires a returned `finishing` state before the runner changes its configuration. A cancellation, refusal, missing work item or expired confirmation leaves the old login intact. The runner reads the registration again before saving. Removing one tool leaves any other active tool and its assignments in place. Removing the last tool unlists that profile and clears only its assignments and revision metadata. Shared and default profiles cannot be removed. There is no directory deletion.

An omitted kind means `sign_in`. The fixture assumes a successful check unless `synthetic_status` supplies `signed_in`, `signed_out` or `unknown`. Successful sign-ins and switches increase the selected binding's runtime revision, so the next account snapshot discards that login's old holds. An unverified computer logout reports failure and suppresses automatic sign-in until a subsequent login or `use_shared_key`. The latter clears the computer's sign-out and key-off markers. An isolated default cannot use the operator's shared key through the queue.

Codex and Claude support the synthetic switch, subject to Claude's macOS keychain restriction. Antigravity supports the computer login and Connect. Pi has no browser login in the reference manifest and keeps its separate synthetic CLI behavior. For Connect the loopback subscription endpoint receives the constant marker `{"value":"synthetic"}` with key `connect:<id>`. The computer login stays unchanged. No server-supplied code, terminal output, URL or provider material goes into reports. The hub and work are trusted fixtures only.

## Evidence

The following cases are in `tests/profiles.rs`. Run `cargo test --locked --test profiles` on a trusted standard GitHub-hosted workflow. [All seven passed at cf4c330](https://github.com/ticoteam/runner-rust/actions/runs/52303317163).

| Test | Behavior | Result |
| --- | --- | --- |
| `virtual_registration_migrates_on_save_and_rejects_ambiguous_metadata` | Old assignments select the right profile, save normalizes metadata, unrelated settings survive, invalid directory labels and conflicts fail | Passed |
| `confirmed_remove_retains_other_tools_then_unlists_and_cleans_assignments` | Cancellation before commit, exclusive removal, partial and final removal, assignment cleanup | Passed |
| `refused_or_unverified_actions_do_not_mutate_or_echo_input` | Protected targets, unsupported actions, invalid status and path validation | Passed |
| `sign_out_shared_restore_and_switch_reset_only_the_replaced_login` | Sign-out, shared sign-in, default action, switch, hold isolation, stale lease and stable final retry | Passed |
| `delayed_confirmation_cannot_remove_a_changed_profile` | A transient failure followed by local replacement blocks the stale removal | Passed |
| `connect_retries_with_a_fixed_marker_and_leaves_the_computer_alone` | Stable subscription retry, no input echo, unchanged computer login | Passed |
| `uncertain_logout_suppresses_shared_key_but_uncertain_removal_keeps_profile` | Unknown verdict fails both operations and suppresses automatic key sign-in only for the computer | Passed |

## Boundaries and work record

The queue keeps confirmations and final-report retries in process memory. A successful report suppresses repeated work until its ID leaves the queue. Restart during reporting, a changed request reusing the same ID, concurrent writers between the final read and atomic save, power loss, sustained queue fairness, supervisor scheduling and negotiation need separate evidence. The two-second network budget per maintenance poll and thirty-second retry window are unmeasured. This fixture does not cover native absolute or foreign directory layouts, ownership repair, provider files, terminal handling, browser prompts, code submission, keychain access, actual logout checks, authorization, installation, enrollment or deployment. No reference behavior is proposed for removal.

One delegated contributor reviewed the pin on 2026-12-28. The first clock sample was 13:12:20 UTC during source review. Initial code and tests were ready by 13:16:02 UTC. Additional edits covered the shared network budget and inconclusive logout, with final code handoff at 13:17:15 UTC. The CLI test requiring only one configuration file motivated keeping directory handling virtual. The contributor started no nested agents, local builds, checks, tests or hosted jobs. There were no observed human interventions. The coordinator handles integration and hosted verification. Exact start, total contributor time, first compile and working turn, CI retries and diagnostics, model and waiting time, input and output counts, cache reads and writes, uncached input and cost are unknown at handoff.
