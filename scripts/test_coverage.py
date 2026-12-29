"""Exercise only the inventory parser, with synthetic libtest output."""
from coverage import parse_results, target_id


def main():
    rows = parse_results([
        "test outside ... ok",
        "Running tests/providers_replay.rs (target/debug/deps/replay)",
        "test expected - should panic ... ok",
        "test unexpectedly_survived - should panic ... FAILED",
        "test skipped ... ignored, disabled",
        "test ambiguous - unexpected suffix ... ok",
        "test result: FAILED",
        "test beyond ... ok",
        "Running tests/git_recovery.rs (target/debug/deps/recovery)",
        "test conflict_preservation::preserved ... ok",
        "test left::duplicate ... FAILED",
        "test right::duplicate ... ok",
        "Running other",
        "test stray ... ok",
    ])
    replay = "tests/providers_replay.rs"
    recovery = "tests/git_recovery.rs"
    nested = "tests/git_recovery/conflict_preservation.rs"
    assert target_id(nested, "preserved") == (recovery, "preserved")
    assert target_id("tests/unknown/module.rs", "preserved") != (recovery, "preserved")
    assert rows == {
        (replay, "expected"): ["ok"],
        (replay, "unexpectedly_survived"): ["FAILED"],
        (replay, "skipped"): ["ignored"],
        (recovery, "preserved"): ["ok"],
        (recovery, "duplicate"): ["FAILED", "ok"],
    }
    print("Inventory controls passed.")


if __name__ == "__main__":
    main()
