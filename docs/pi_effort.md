# Pi reasoning effort on a retained process

## Reference and decisions

At 13:43 UTC on 2026-12-28 we reviewed the pinned host's
[launch arguments](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/pi.rs#L747-L776),
[process identity](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/pi.rs#L1408-L1437)
and [turn start](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/pi.rs#L1821-L1867).
The host excludes effort from process identity. It starts Pi with
`--thinking`, using `high` for high, `max` for max or xhigh, and `low`
otherwise, including medium. It trims whitespace and ignores case.

A changed level on a connected process produces one
`{"type":"set_thinking_level","level":"max"}` command for a change to max.
The next write is the identified prompt or compaction. The host immediately
remembers the requested level. It does not wait for a reply. Its
[response handler](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/pi.rs#L1277-L1314)
logs an unmatched failure and continues. The synthetic adapter ignores that
diagnostic to avoid recording provider text. A rejected identified prompt
still fails its turn. A successful turn establishes no proof that Pi accepted
the requested level.

At 13:45 UTC we separated the primary Pi binding from the requested effort.
The retained adapter receives both effort fields before any maintenance
compaction. A replacement child starts with the requested level in argv.
Reacquiring the same binding after a restart does not by itself count as a
warm process.

## Stored bindings

The old planner hashed the raw effort string, including an empty string for
the default. New primary Pi bindings reserve a null in that position.
Within the existing reservation transaction the planner prefers a current
binding, then the exact old spelling, then a unique match among the old
empty, low, medium, high, xhigh, max, minimal, none and off spellings.
Moving the binding and its prompt digests together preserves the nonce,
thread, cursor and disposition. An outstanding owner blocks the move.
Epoch and fence handling precede this lookup. Other providers retain their
prior keys.

An ambiguous old history with no exact match starts fresh. An explicit
continuation can still select another old binding by its exact thread and
matching scope. A missing required thread fails closed. Hashes cannot
recover arbitrary custom spellings, so an old custom value may need the
original spelling to locate it. The migration never merges two histories.

## Evidence and limits

At 13:47 UTC the following synthetic checks were prepared for the central
GitHub-hosted workflow. They passed at 5b2db91 in [verification](https://github.com/ticoteam/runner-rust/actions/runs/52308483032) along with the Linux Python check in `tests/runner.rs`.
No local builds or tests ran. The targeted command on a trusted hosted
revision is `cargo test --locked --test pi_effort`.

| Case in tests/pi_effort.rs | Observable behavior |
| --- | --- |
| `changes_precede_the_next_prompt_without_waiting_for_an_ack` | ID-less update, negative and late responses, equivalent levels, identified prompt refusal |
| `compaction_consumes_one_change_and_a_restart_uses_launch_arguments` | Update before compact, no duplicate on the prompt, same session ID on restart |
| `one_primary_binding_across_efforts_preserves_ownership_and_fences` | Stable reservation key, exclusive owner, profile, model, subscription, source, fixture and fence boundaries |
| `a_single_old_slot_and_its_prompt_state_move_together` | Default, known and custom effort migration with stored prompt state |
| `conflicting_old_slots_never_replace_an_explicit_continuation` | Ambiguous recovery and exact thread checks |
| `a_source_continuation_remains_bound_to_its_recorded_effort` | Restores the original job's effort and rejects a changed descriptor |

The pinned [primary and side session lookup](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/execute/turn.rs#L483-L514)
and [Pi restart test](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/hosts/pi.rs#L3202-L3252)
cover more than this change. Here primary model changes still select a
separate binding. The reference restarts Pi on the same primary session.
Side sessions remain effort-specific here to preserve exact source
continuations and do not retain processes. A task fallback changing effort
can therefore get a different session. The synthetic adapter tests do not
establish full environment fingerprinting, live provider behavior or
credential rotation. One delegated agent handled the adapter, bindings,
tests and this record. The coordinating agent handled runner and fixture
wiring. Separate token and cost measurements are unknown.
