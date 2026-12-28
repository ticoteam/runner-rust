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

Reading this configuration checks each supplied directory label against `profiles/<name>` and treats an omitted `share_operator` on a labeled profile as false. Older synthetic files can omit the label and store assignments in `integrations.accounts.bot_profiles`. Loading combines the two assignment maps. An empty value gives no assignment. Conflicting nonempty assignments, unexpected profile fields and unsafe folder labels fail closed. Relative foreign labels are preserved without opening their directories. Reading leaves the file untouched. The next explicit save writes virtual directory labels and a single top-level `bot_profiles` map when assignments were supplied. This keeps the profile keys visible to readers of the [pinned registration format](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/config.rs#L84-L109). Other integration settings survive the atomic write.

The [reference add command](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/profiles.rs#L551-L589) accepts an existing name. Re-adding a profile preserves the default and updates its sharing mode. The virtual runtime flags model the contents of an isolated directory that survives this operation. Account selection ignores those flags while the profile shares the computer login. A synthetic CLI login increments the runtime revision even if its flag was already true. The next account snapshot drops that login's old holds. The CLI reads the file again before each edit, so it can see an intervening change to the default or to an unrelated setting. Both the CLI and queue avoid executing a provider program.

On legacy attempts, a named server profile takes precedence over a local assignment, then the default applies. Attempts with `computer_logins_v1: true` use the computer default. Each attempt supplies its own flag, so a rollback restores the old choices. The synthetic registry still refuses a missing configured default or a dangling nonempty local assignment. The reference can use the operator login in those cases. Server requests for missing profiles fail admission.

When enabled, supervisor maintenance polls `GET runner-logins` on the loopback hub. A reply can contain the following work.

```json
{"logins":[{"id":"demo-1","runtime":"codex","kind":"remove","profile":"work","synthetic_status":"signed_out"}]}
```

The hub receives reports at `runner-logins/<id>/report`. A switch or removal requires a returned `finishing` state before the runner changes its configuration. A cancellation, refusal, missing work item or expired confirmation leaves the old login intact. The runner reads the registration again before saving. Removing one tool leaves any other active tool and its assignments in place. Removing the last tool unlists that profile and clears only its assignments and revision metadata. Shared and default profiles cannot be removed. Only an owned isolated directory can be deleted. See [the folder and reload tests](profile_reload.md).

An omitted kind means `sign_in`. The fixture assumes a successful check unless `synthetic_status` supplies `signed_in`, `signed_out` or `unknown`. Successful sign-ins and switches increase the selected binding's runtime revision, so the next account snapshot discards that login's old holds. An unverified computer logout reports failure and suppresses automatic sign-in until a subsequent login or `use_shared_key`. The latter clears the computer's sign-out and key-off markers. An isolated default cannot use the operator's shared key through the queue.

Codex and Claude support the synthetic switch, subject to Claude's macOS keychain restriction. Antigravity supports the computer login and Connect. Pi has no browser login in the reference manifest and keeps its separate synthetic CLI behavior. For Connect the loopback subscription endpoint receives the constant marker `{"value":"synthetic"}` with key `connect:<id>`. The computer login stays unchanged. No server-supplied code, terminal output, URL or provider material goes into reports. The hub and work are trusted fixtures only.

## Evidence

The following cases are in `tests/profiles.rs`. Run `cargo test --locked --test profiles` on a trusted standard GitHub-hosted workflow. [The original seven passed at cf4c330](https://github.com/ticoteam/runner-rust/actions/runs/52303317163). The registration assertion changed after that run. Historical passes below refer to that revision only. The CLI also has coverage in `tests/commands.rs::profiles_are_virtual_and_only_the_default_can_login` and `tests/runner.rs::operator_commands_only_use_synthetic_state`.

| Test | Behavior | Result |
| --- | --- | --- |
| `virtual_registration_migrates_on_save_and_rejects_ambiguous_metadata` | Directory labels and top-level assignments survive two saves, unrelated settings survive, invalid labels and conflicts fail | Revised, pending hosted run |
| `old_and_new_assignments_survive_restart_handshake_and_rollback` | Both assignment maps merge, empty choices use the default, legacy and negotiated attempts alternate across snapshot reopen | Pending hosted run |
| `cli_readd_keeps_isolated_logins_without_leaking_into_shared_mode` | Repeated add, sharing mode changes, default, account source and list output match the virtual registration | Pending hosted run |
| `cli_relogin_invalidates_only_the_replaced_runtime_after_restart` | Re-add keeps a hold, login resets the selected hold and fences the old lease, the other provider stays held | Pending hosted run |
| `stale_cli_edits_reload_and_failed_relogin_preserves_the_registration` | Stale edits respect the latest default, revision overflow leaves memory and file intact | Pending hosted run |
| `confirmed_remove_retains_other_tools_then_unlists_and_cleans_assignments` | Cancellation before commit, exclusive removal, partial and final removal, assignment cleanup | Passed |
| `refused_or_unverified_actions_do_not_mutate_or_echo_input` | Protected targets, unsupported actions, invalid status and path validation | Passed |
| `sign_out_shared_restore_and_switch_reset_only_the_replaced_login` | Sign-out, shared sign-in, default action, switch, hold isolation, stale lease and stable final retry | Passed |
| `delayed_confirmation_cannot_remove_a_changed_profile` | A transient failure followed by local replacement blocks the stale removal | Passed |
| `connect_retries_with_a_fixed_marker_and_leaves_the_computer_alone` | Stable subscription retry, no input echo, unchanged computer login | Passed |
| `uncertain_logout_suppresses_shared_key_but_uncertain_removal_keeps_profile` | Unknown verdict fails both operations and suppresses automatic key sign-in only for the computer | Passed |

## Boundaries and work record

The queue keeps confirmations and final-report retries in process memory. A successful report suppresses repeated work until its ID leaves the queue. Restart during reporting, a changed request reusing the same ID, concurrent writers between the final read and atomic save, power loss, sustained queue fairness, supervisor scheduling and negotiation need separate evidence. The two-second network budget per maintenance poll and thirty-second retry window are unmeasured. This fixture does not cover native absolute or foreign directory layouts, ownership repair, provider files, terminal handling, browser prompts, code submission, keychain access, actual logout checks, authorization, installation, enrollment or deployment. No reference behavior is proposed for removal.

One delegated contributor reviewed the pin on 2026-12-28. The first clock sample was 13:12:20 UTC during source review. Initial code and tests were ready by 13:16:02 UTC. Additional edits covered the shared network budget and inconclusive logout, with final code handoff at 13:17:15 UTC. The CLI test requiring only one configuration file motivated keeping directory handling virtual. The contributor started no nested agents, local builds, checks, tests or hosted jobs. There were no observed human interventions. The coordinator handles integration and hosted verification. Exact start, total contributor time, first compile and working turn, CI retries and diagnostics, model and waiting time, input and output counts, cache reads and writes, uncached input and cost are unknown at handoff.

Assignment 64 used one delegated contributor on 2026-12-28. First clock sample was 14:05:46 UTC during source review. By 14:09:17 UTC the contributor had changed registration persistence and CLI edits and added the restart, selection, CLI and validation cases above. The earlier duplicate rejection and migration into nested settings disagreed with the pinned add and save behavior. The coordinator changed the state entry points and corresponding command expectations. No nested agents, local checks, builds, tests, hosted jobs or human interventions were observed by this contributor. Exact start, compile and run milestones, hosted outcomes, elapsed model and wait time, token and cache breakdown and cost were unknown at handoff.
