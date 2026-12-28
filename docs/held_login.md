# Held login selection

The synthetic hub owns the hold. The runner displays an optional UTC deadline and skips the primary while the hold is present. A candidate still needs continuity clearance and must go through the normal start gate. A disabled fallback produces one limit error. An unavailable harness produces the two diagnostics and limit error in the pinned held_fallback_unstarted.json fixture. A hub refusing the start retains its interrupted disposition so that a retry does not misreport a quota failure.

In tests/runner.rs, a_held_primary_never_starts_and_unavailable_fallback_matches_the_shared_fixture exercises the wire events, disabled fallback and successful secondary. repeated_start_wait_does_not_requeue_a_held_login_for_quota exercises repeated start refusal. These cases use disposable children and loopback transport. They do not prove every possible chain ordering or real account availability.
