# Who gets a checkout next

Turns can compete for a repository's main checkout, and new tasks each need
a checkout written for them. This covers the order in which that happens.
The reference is `runner-rs/src/sessions.rs` at
`c4cf6bd11319fd042c6d2156ad8bdc991ba35327`. The Rust code is
[turn.rs](../src/jobs/worktrees/turn.rs), with the line in
[priority.rs](../src/jobs/worktrees/turn/priority.rs) and the copy permit and
time limit in [copying.rs](../src/jobs/worktrees/turn/copying.rs).

## Tests

| Rewrite test | Pinned test |
| --- | --- |
| `people_take_the_checkout_before_a_routine_already_waiting` (unit, `turn/priority.rs`) | `a_persons_turn_gets_the_checkout_before_a_routine_waiting_for_it` |
| `a_person_who_arrives_later_runs_in_the_checkout_before_a_waiting_routine` (`tests/checkout_priority.rs`) | `a_persons_turn_gets_the_checkout_before_a_routine_waiting_for_it` |
| `a_stopped_person_leaves_the_line_to_the_routine` (unit, `turn/priority.rs`) | None. The pin does this when its wait guard is dropped, without a test of its own. |
| `new_task_checkouts_are_written_one_at_a_time_across_repositories` (unit, `turn/copying/tests.rs`) | `cold_checkout_serializes_to_one_and_hands_back_on_timeout`, the parts on order, the missing upstream and the stopped turn |
| `an_expired_checkout_is_removed_and_its_turn_never_uses_the_base` (unit, `turn/copying/tests.rs`) | `cold_checkout_serializes_to_one_and_hands_back_on_timeout`, the part on running out of time |
| `a_task_whose_checkout_expires_ends_unstarted_without_its_fallback` (`tests/checkout_priority.rs`) | `cold_checkout_serializes_to_one_and_hands_back_on_timeout`. It also covers the unstarted, single completion in `execute/tests.rs::cold_checkout_serializes_to_one_and_hands_back_on_timeout_unstarted`, including its diagnostic. |

The tests in `tests/checkout_priority.rs` run the real executable against a
loopback hub. The others call the placement code directly. All of them use
temporary folders and seeded local repositories. To stop Git partway through
a checkout, a test puts a named pipe at `.git/info/attributes`, which Git
reads while it writes files. The pinned test uses a slow filter instead, but
this rewrite refuses changed repository configuration.

## Decisions

- People go first, then all other turns, each in order of arrival. A person
  is a sender whose `from_actor` starts with `human:`, as in the pin.
- Checking the line and taking the file lock is one step. The pin takes the
  lock, looks again and may give it back. The result is the same.
- A turn leaves the line when it gets the lock, stops or fails. A turn that
  is waiting for some other lock does not hold up the line.
- One permit per engine covers new task checkouts in all repositories. A
  turn waiting for it holds no repository lock, and one waiting for a
  repository gives the permit back.
- A task whose repository has no upstream writes no copy and skips the
  permit, as in the pin. Memory passes make a private clone and use it.
- A new checkout has 60 seconds, as in the pin. The synthetic claim field
  `checkout_timeout_ms` can shorten that, like the existing `session_cap`.
- On timeout the runner stops the Git process group and marks the session `needs_recovery`. While holding the placement locks it checks both Git pointers, the initializing lock and branch tip. A draft, a tracked path, an unexpected lock or a moved tip leaves the checkout and registration in place. A later turn refuses to reuse them.
- If only the Git pointer is present, the runner parks that directory and its registration in a fresh `interrupted-checkout-*` directory under the fixture workspace. This frees the active path and keeps any writes through open handles recoverable. Git no longer lists the parked registration. Only an unchanged new branch with no active worktree can be removed. An existing private branch survives.
- Parking has two rename steps. Failure between them may split the copy and registration. Recovery then requires inspecting both locations. Parked metadata consumes disk until the disposable workspace is discarded. No automatic reclamation is claimed.

## Limitations

- The order holds within one engine. Another process and maintenance jobs
  use only the file lock and can take it between two tries.
- The line is per repository, while the pin's is per bot. Here one lock
  covers both the main checkout and task setup, so a new task still waits
  for a chat that is using the main checkout. In the pin it does not.
- Turns try again every 25 to 250 ms, so a handover can take that long.
- A steady flow of people can hold back routines indefinitely, as in the pin.
- The pin retries other worktree problems for 120 seconds for turns not from
  a person, then may use the main checkout. This rewrite ends the turn with
  an error, so the pinned rule about time spent in line has no counterpart.
- Restoring a parked session and cloning for a memory pass use the permit
  but not the 60 second limit. Git's own limit still applies.
- The `session_open` job does not use the permit. It gets
  the time limit.
- A stop during a copy takes effect once the copy ends or expires.
- The pin copies 20,700 files. These tests use one file and a held pipe, so
  they say nothing about speed on a large repository.
- The tests need Unix named pipes. Windows is not covered.

## Integration

Both the initial and recovery paths in session opening use the bounded copy. The managed test also checks one CheckoutTimeout diagnostic with the pinned reason before completion.

## Work record

Assignment 157, one contributor, no nested agents. First clock reading
2026-12-28 18:03:57 UTC. The code and tests were written by 18:10:17 UTC,
with small corrections and this page after that. No local build, test, lint
or formatting ran. Token usage, model time and cost are unknown.

## Expiry during Git registration

The case `timeout_after_git_registration_preserves_a_preexisting_private_branch` maps to [gittests.rs 5564](https://github.com/ticoteam/tico/blob/c4cf6bd11319fd042c6d2156ad8bdc991ba35327/runner-rs/src/gittests.rs#L5564).
It uses the ordinary session queue, a disposable repository, real Git and the existing two-second fixture deadline. A FIFO at the repository-local attributes file blocks checkout. The test requires the forward and reverse registration, branch and Git creation lock to be present during the stall. It then checks that cleanup and retry succeed for a fresh branch and for a previously registered session whose directory was removed after a private commit. A neighboring draft must survive verbatim.

The reference uses a slow filter and can use an existing session branch without a prior local session record. This runner requires the matching record, a tip descended from the recorded checkout and no leftover registration. New branches are reserved with Git's must-not-exist update and removed with an expected tip. Other processes editing a branch between cleanup checks remain a limitation. The default deadline stays at 60 seconds.
