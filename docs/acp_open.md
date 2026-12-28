# Opening a saved Antigravity conversation

Assignment 181 compares how [the pinned Antigravity host](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/antigravity.rs)
and the synthetic [ACP adapter](../src/providers/acp/open.rs) wait for
`session/load` and `session/resume`, and what they do after a refusal or
no answer.

Hosted verification is pending. Nothing here has been compiled or run. The
limits have no effect in a managed turn until the driver changes below are in.

## Behavior

Each request before the prompt has its own limit, taken from the pin:

| Request | Limit |
| --- | --- |
| `initialize` | 120 s |
| `session/new`, `session/load`, `session/resume` | 90 s |
| `authenticate`, `session/set_config_option` | 60 s |

The limit runs from the request to its answer. Replayed history, requests from
the agent and stray output do not extend it. The prompt keeps its separate
silence limit.

What follows for a saved conversation:

| Outcome of load or resume | The turn may start over | The turn must continue it |
| --- | --- | --- |
| Answered within 90 s | Continues it | Continues it |
| No answer in 90 s | One `session/new` in the same process, given the full prompt | Fails with `Antigravity did not say it resumed the saved conversation`. The process is stopped |
| Refused because of sign-in, or Google cannot be reached | Fails with that cause | Fails with that cause |
| Refused for any other reason, including quota | One `session/new` in the same process, given the full prompt | Fails with `Antigravity could not resume the saved conversation` |

No failed case sends a prompt, and all keep the saved id. Neither runner sends
load or resume twice in one turn. The next turn tries the saved conversation again.

An overdue request is forgotten, so its late answer is ignored. The new id is
still provisional until the model works in it or the prompt succeeds. If the
replacement also gets no answer, the saved id is restored.

Two behaviors changed besides the limits. A load or resume refused for quota,
or for a transport error that is not Google's, used to end the turn. It now
starts a replacement, as in the pin. A sign-in or network failure now names the
refused method.

## Evidence

| New test in [acp_open.rs](../tests/acp_open.rs) | Pinned test |
| --- | --- |
| `a_slow_load_or_resume_still_continues_the_saved_conversation` | `a_resume_slower_than_other_requests_may_be_still_continues_the_conversation` |
| `an_unconfirmed_load_or_resume_is_replaced_once_in_the_same_process` | `any_other_resumed_turn_agy_does_not_confirm_begins_a_new_conversation_after_the_wait` |
| `a_required_conversation_is_never_replaced_and_the_next_turn_tries_it_again` | `a_turn_that_must_continue_its_conversation_stops_rather_than_start_another` |
| `a_refused_conversation_is_replaced_unless_sign_in_or_google_is_the_cause` | `signed_out_ignores_oauth_network_and_dns_errors` (partial: the pin tests the classifier, not a resume) |
| `an_unanswered_replacement_keeps_the_saved_conversation` | `a_replacement_refused_before_any_work_keeps_the_saved_record` (partial: the pin refuses the prompt) |
| `replayed_history_and_agent_requests_do_not_extend_a_load` | No exact pair. Follows the fixed deadline in the pinned `call` |
| `every_setup_request_has_its_own_limit` | No exact pair. Follows `START_WAIT`, `REQUEST_WAIT` and `SESSION_WAIT` |
| `a_stop_or_an_exit_during_setup_ends_the_wait` | No exact pair |
| `managed_fixture_limits_are_short_and_keep_their_order` | No exact pair. Covers the fixture limits below |

These are adapter tests with a paused clock and synthetic frames. They start no
process. The pin runs a fake process with shortened limits. The tests read no
SQLite `INTEGER` column.

Targeted hosted command for a trusted revision on standard GitHub-hosted Ubuntu x64

```sh
cargo test --locked --test acp_open --test acp_boundaries --test acp_interruptions --test acp_selection --test agy_usage --test agy_silence --test agy_sessions --test extra_frames --test mcp_launch --test providers --test providers_replay
```

## Integration

These edits belong to the coordinator and are not made here:

- `Worker::open_session` in [turn.rs](../src/turn.rs) must wait for the next line
  or `acp_open_deadline()`, whichever is first. At the deadline it uses the
  effects of `acp_open_expired()` as the next batch. It must read the deadline
  again for every request.
- The caller stops `open_session` after 30 s. That must not apply when
  `acp_open_deadline()` is set after `begin`, or a slow resume is still cut off
  and a silent one is never replaced.
- [synthetic.rs](../src/synthetic.rs) needs two cases for managed tests. Any case
  starting with `acp-late-` shortens the limits to 10 s for `initialize`, 4 s for
  the session requests and 2 s for the others. `acp-late-silent` never answers
  `session/load` and then accepts `session/new` with another id. `acp-late-slow`
  answers `session/load` after 3 s.

[acp_boundaries.md](acp_boundaries.md) still lists the missing resume limit and
the quota refusal as differences. Both lines need an update after integration.

## Differences and limits

- The pin starts a limit once the request is written. Here it starts when the
  adapter issues the request, just before the driver writes it. A blocked write
  is not covered.
- When `authenticate` is refused or unanswered, the pin still tries the session
  for a computer's own sign-in. This adapter ends the turn.
- A refused `initialize`, `authenticate` or `session/new` ends setup as before.
  The managed error does not name its cause. An overdue one does.
- The pin accepts any result as a confirmed resume. This adapter replaces the
  conversation if the result is not an object or names another session.
- The pin announces a replacement with a `diagnostic` event. This adapter does
  not.
- Managed tests of these waits and live service behavior are not covered.

UTC checkpoints on 2026-12-28: source review began by 19:13:38, adapter edits
finished by 19:15:19, tests written by 19:16:09, this document after that. No
delegated agents. Token use, cost and hosted results are unknown.
