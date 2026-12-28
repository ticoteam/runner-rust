"""Render a public source and test crosswalk. No upstream code is executed."""
from collections import Counter, defaultdict
import os
from pathlib import Path
import re
import subprocess
import sys

PIN = "c4cf6bd11319fd042c6d2156ad8bdc991ba35327"
ROOT = Path(__file__).resolve().parents[1]
REF = Path(os.environ["REFERENCE"])

# Each entry is an explicit assertion overlap. A module match alone gives no credit.
LINKS = {}


def relate(module, target, checks, *cases):
    for case in cases:
        key = (module + ".rs", case)
        if key in LINKS:
            raise ValueError("duplicate reference case")
        LINKS[key] = [(target + ".rs", name) for name in checks.split()]


relate("manifest", "src/manifest", "yaml_compatibility",
       "yaml_reads_into_json_with_the_old_names_as_fallbacks",
       "plain_scalars_resolve_as_pyyaml_reads_yaml_1_1")
relate("wire", "src/hub", "retained_contracts",
       "this_runner_reads_every_answer_the_server_recorded_today_and_in_each_kept_release")
relate("wire", "src/hub", "rejects_malformed",
       "an_answer_of_the_wrong_shape_is_a_protocol_error_not_a_guess")
relate("profiles", "tests/runner", "operator_commands_only_use_synthetic_state",
       "add_and_list_write_the_registration")
relate("accounts", "tests/accounts", "account_projection_filters_private_fields_and_invalid_windows",
       "only_the_allowed_fields_travel",
       "another_account_on_the_same_login_drops_the_last_ones_windows")
relate("hosts/codex_models", "tests/accounts", "model_catalogs_are_complete_scoped_and_bounded",
       "a_page_keeps_listed_models_with_their_efforts_and_drops_hidden_ones")
relate("hosts/replay", "tests/providers_replay",
       "claude_answer claude_steer claude_background claude_stop claude_fallback "
       "claude_compaction claude_subagent claude_auth", "every_claude_replay_matches_its_recording")
relate("hosts/replay", "tests/providers_replay", "codex_auth codex_limit",
       "every_codex_replay_matches_its_recording")
for provider in ("claude", "codex"):
    relate("hosts/" + provider, "tests/providers_replay", "legacy_event_snapshots",
           f"every_{provider}_fixture_gives_the_python_hosts_events")
    relate("hosts/" + provider, "tests/providers_replay", "recovery_command_summaries",
           "recovery_shell_events_match_the_shared_api_fixture")
relate("hosts/pi", "tests/providers_replay", "legacy_event_snapshots",
       "every_pi_fixture_gives_the_python_hosts_events_and_its_command_line")
relate("hosts/antigravity", "tests/providers_replay", "legacy_event_snapshots",
       "every_antigravity_fixture_gives_its_events")
relate("hosts/codex", "tests/providers", "codex_recovers_archived_session_then_reuses_live_server",
       "an_archived_thread_is_unarchived_and_resumed")
relate("upload_pace", "src/delivery/pace", "limits_latency_load_idle_and_urgent_deadlines",
       "one_turn_with_fast_uploads_keeps_the_50_ms_window_and_load_widens_it_within_bounds",
       "the_load_signal_counts_streaming_turns_and_smooths_latency_and_shrinks_back",
       "only_turns_with_rows_waiting_or_uploaded_within_a_second_count_toward_the_load",
       "ac3_the_first_visible_text_goes_at_once_under_any_load",
       "ac4_a_control_event_goes_at_once_and_takes_the_deltas_before_it",
       "ac5_waiting_deltas_go_at_the_maximum_age_or_the_byte_limit_or_a_full_upload",
       "only_later_text_and_usage_may_wait")
retry = "unavailable_then_lost_reply_retry_after_one_second_with_matching_content"
relate("upload_pace", "tests/delivery", retry,
       "a_failed_upload_is_tried_again_a_second_later_even_for_a_control_event")
relate("upload_pace/streamed", "tests/delivery", retry,
       "ac6_ac7_failed_and_lost_answer_uploads_store_every_event_once_in_order_as_the_old_runner_does")
relate("upload_pace/streamed", "tests/delivery", "body_budget_and_413_split_keep_order",
       "large_output_goes_up_in_batches_under_the_hubs_body_limit",
       "a_batch_the_hub_refuses_as_too_large_is_sent_again_in_halves")
relate("events", "tests/delivery_notices", "chunk_boundaries_utf8_multiline_and_reconnect",
       "a_turn_hears_work_for_its_own_bot_and_anything_that_asks_for_everything",
       "a_resumed_stream_reads_nothing_again_and_a_new_release_reads_everything_within_the_spread")
relate("events", "tests/delivery_notices", "channels_special_hints_unknown_kind_and_reset",
       "kinds_map_to_the_python_channels", "voice_inputs_wake_only_the_named_attempt_and_call",
       "every_channel_has_its_own_bit_and_a_catch_up_pass_leaves_keys_out")
relate("events", "tests/delivery_notices", "reconnect_caps_jitter_and_restarts_after_stability",
       "a_restarting_server_is_tried_every_few_seconds_for_a_while_then_on_the_backoff",
       "reconnects_wait_between_half_and_all_of_their_delay",
       "a_drop_after_a_stable_stream_restarts_the_backoff_and_a_quick_one_does_not",
       "a_stream_cut_soon_after_ready_backs_off_and_only_a_full_lifetime_reconnects_at_once")
relate("watchers", "tests/services", "watcher_contract_and_limits",
       "declarations_read_like_the_python_reader",
       "events_are_checked_capped_and_the_rest_is_the_log",
       "an_incident_flag_reaches_the_server_only_when_it_is_true")
relate("watchers", "tests/services", "reports_commit_only_the_accepted_cursor",
       "a_run_reports_events_without_secrets_and_a_refused_report_rolls_the_state_back")
relate("searches", "tests/services", "searches_require_pressure_ownership_and_same_generation",
       "only_a_search_over_every_agents_folders_counts",
       "a_turns_search_is_ended_on_the_second_look_and_the_runners_own_is_left")
relate("company_skills", "tests/services", "skill_cache_verification_receipt_and_staging",
       "a_bundle_that_does_not_match_its_sha_is_refused", "unsafe_paths_and_bundles_are_refused",
       "prepare_fetches_verifies_caches_stages_and_reports")
relate("inbox_rewrites", "tests/services", "rewrite_refuses_invalid_results_and_stops_at_budget",
       "rejects_invalid_subscriptions_models_and_cli_failures_fail_closed",
       "drain_protocol_drains_at_least_six_and_enforces_hard_cap_and_budget")
relate("files_publish", "tests/integrations", "files_date_first_recheck_changed_content_and_retained_retry_state",
       "what_the_hub_holds_is_dated_in_one_request_without_bytes_and_only_the_rest_uploads")
relate("job_repo", "tests/jobs_worktrees", "revision_checkout_is_shallow_detached_and_local",
       "a_checkout_is_one_commit_with_no_remote_no_other_branch_and_no_token")
relate("jobs", "tests/jobs", "receipt_survives_restart_and_replays_until_matching_ack",
       "an_end_is_kept_until_the_hub_has_it_and_its_command_never_runs_twice")
relate("jobs", "tests/jobs", "restart_hold_reassignment_and_stop_are_per_job",
       "a_planned_restart_waits_for_a_job_that_may_not_run_twice_and_starts_no_other")
relate("jobs", "tests/jobs", "missed_lease_and_cancelled_future_never_repeat_command",
       "a_job_whose_hub_is_silent_stops_and_keeps_its_folder",
       "a_command_cut_off_is_reported_and_runs_again_only_as_a_new_assignment")
relate("jobs", "tests/jobs", "simulated_docker_gate_pressure_and_limits",
       "a_short_disk_ends_one_job_the_one_that_took_more_than_it_asked_for_first",
       "plain_job_v2_probes_v1_fallback_and_compose_cleanup_residue_gate")
relate("jobs", "tests/jobs", "archive_round_trip_tail_and_literal_arguments",
       "a_job_runs_in_its_folder_with_a_bare_environment_and_reports_its_log_files_and_end",
       "the_log_keeps_the_end_of_what_was_printed")
relate("sidejobs", "tests/jobs", "importer_hints_recovery_and_crash_reports",
       "importers_are_asked_every_minute_until_the_hub_pushes_them_then_on_its_word_and_every_five_minutes",
       "a_crashing_job_backs_off_and_one_that_ran_a_while_starts_over")

# The comparison boundaries (especially the differences in retry ownership,
# mixed-batch input and lease handling) are described in docs/pressure.md.
relate("wire", "tests/pressure", "current_contract_values_survive_decoding",
       "the_recorded_answers_carry_what_the_runner_acts_on")
relate("wire", "tests/pressure", "optional_capabilities_and_strict_required_fields",
       "heartbeat_model_exit_is_optional")
relate("events", "tests/pressure", "initial_and_resumed_stream_send_the_platform_and_one_media_type",
       "the_stream_names_this_computers_kind_so_docker_is_never_held_on_the_transitional_release")
relate("client", "tests/pressure", "permanent_renewal_refusal_keeps_detail_and_extra_fields",
       "a_4xx_is_not_retried_and_its_error_is_parsed",
       "a_refusal_keeps_what_the_server_put_beside_code_and_detail")
negotiation = "heartbeat_halves_then_negotiates_and_retries_only_the_unanswered_claim"
relate("client", "tests/pressure", negotiation,
       "a_5xx_then_success_retries_with_the_same_idempotency_key")
relate("runner", "tests/pressure", negotiation,
       "a_heartbeat_too_large_for_the_hub_goes_again_with_half_its_instructions",
       "a_new_runner_checks_in_with_a_server_from_before_isolation_reports_and_still_claims_work",
       "start_places_are_opt_in_and_a_server_rollback_drops_only_that_protocol",
       "a_claim_whose_answer_was_lost_is_sent_again_with_its_key")
relate("runner", "tests/delivery", "body_budget_and_413_split_keep_order",
       "an_events_batch_stops_before_the_row_that_would_pass_the_limit_but_always_takes_one")
relate("runner", "tests/pressure", "repeated_size_rejections_clear_mail_last_and_stop_retrying",
       "a_too_large_heartbeat_sheds_instructions_then_mail_then_gives_up")
relate("runner", "src/admission", "human_slot_pause_and_resize",
       "routine_cap_keeps_human_slot_and_starts_person_turn")
relate("runner", "tests/pressure", "replay_keeps_the_accepted_prefix_and_the_legacy_body_after_reply_loss",
       "draining_replays_a_lost_claim_and_hands_back_the_recovered_lease")
relate("lease", "tests/pressure", "renewal_loss_while_queued_fences_pending_output_across_restart",
       "a_definite_refusal_ends_the_renewals_and_marks_the_lease_lost")
relate("lease", "tests/runner", "stop_lease_loss_steer_and_failed_process",
       "a_stop_with_a_reason_stops_the_turn_with_that_reason_and_does_not_lose_the_lease")
relate("drive", "tests/runner", "stop_lease_loss_steer_and_failed_process",
       "a_renewal_answered_with_a_quarantine_stop_ends_the_turn_with_that_reason_not_as_lost")
relate("state", "tests/delivery_compat", "shared_sqlite_pending_suffix_then_completion_with_repeated_restart",
       "recovery_after_upgrade_skips_finished_history")
mixed_rows = "a_hundred_row_ack_survives_a_refused_suffix_and_reopen"
relate("state", "tests/pressure", mixed_rows,
       "the_outbox_numbers_acks_and_finishes_like_the_python_store",
       "a_batch_numbers_its_rows_on_from_the_last_seq_in_arrival_order")
relate("drive", "tests/pressure", mixed_rows, "a_drained_batch_keeps_its_arrival_order_across_kinds")
relate("drive", "tests/runner", "codex_only_acknowledges_recorded_or_carried_inputs",
       "a_follow_up_a_stop_drops_before_codex_records_it_is_not_counted_delivered",
       "a_follow_up_codex_dropped_as_its_turn_ended_is_carried_into_the_next_turn")
relate("drive", "tests/runner", "stop_lease_loss_steer_and_failed_process",
       "a_follow_up_codex_records_is_acknowledged_once")
relate("upload_pace/streamed", "tests/pressure", "a_slow_first_post_counts_toward_the_next_deltas_age",
       "ac5_a_delta_written_during_a_slow_upload_waits_at_most_the_maximum_age_from_its_write")
relate("upload_pace/streamed", "tests/pressure", "idle_publishers_dont_widen_the_window_and_recent_uploads_expire",
       "idle_turns_do_not_widen_the_window_and_a_turn_counts_out_a_second_after_its_last_upload")


def git(root, *args):
    return subprocess.check_output(["git", "-C", root, *args], text=True, stderr=subprocess.DEVNULL)


def tracked(root, *dirs):
    for path in git(root, "ls-tree", "-r", "--name-only", "HEAD", "--", *dirs).splitlines():
        if path.endswith(".rs"):
            if not re.fullmatch(r"[a-zA-Z0-9_./-]+", path) or not (root / path).is_file():
                raise SystemExit("Expected a complete sparse checkout of Rust sources")
            yield path


# Mask comments and literals so embedded programs don't add phantom tests. Keep
# line numbers, adjacent attributes and tests disabled by target-specific cfg.
LITERAL = re.compile(
    r'//[^\n]*|/\*.*?\*/|(?:b|c)?r(?P<hash>\#*)".*?"(?P=hash)'
    r'|"(?:[^"\\]|\\.)*"|' + r"'(?:[^'\\\n]|\\.)'", re.S)
ATTR = re.compile(r"(?:#\s*\[[^\]]*\]\s*)+")
TEST = re.compile(r"#\s*\[\s*(?:tokio\s*::\s*)?test\s*(?:\(|\])")
FUNCTION = re.compile(r"(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?fn\s+(\$?\w+)\s*\(")
REPLAY = re.compile(r"(?m)^\s*replay!\(\s*(\w+)\s*,")


def declarations(file, relative):
    source = LITERAL.sub(lambda m: " " + "\n" * m[0].count("\n"), file.read_text())
    for attr in ATTR.finditer(source):
        if not TEST.search(attr[0]):
            continue
        fn = FUNCTION.match(source, attr.end())
        line = source.count("\n", 0, attr.end()) + 1
        if not fn or fn[1].startswith("$"):
            if relative == "tests/providers_replay.rs" and fn and fn[1] == "$test":
                for invocation in REPLAY.finditer(source):
                    yield invocation[1], source.count("\n", 0, invocation.start(1)) + 1, False
            else:
                yield None, line, False
            continue
        yield fn[1], line, bool(re.search(r"#\s*\[\s*ignore\b", attr[0]))


def results():
    """Accept only pretty libtest records within known Cargo target boundaries."""
    seen = defaultdict(list)
    if len(sys.argv) == 1 or not Path(sys.argv[1]).is_file():
        return seen
    target = None
    with open(sys.argv[1], errors="replace") as stream:
        for line in stream:
            line = line.strip()
            if line.startswith("Running "):
                match = re.match(r"Running (?:unittests )?([\w./-]+\.rs) \(", line)
                target = match[1] if match else None
            if line.startswith("test result:"):
                target = None
            case = re.fullmatch(r"test ([\w:]+) \.\.\. (ok|FAILED|ignored)(?:, .*)?", line)
            if target and case:
                seen[target, case[1].split("::")[-1]].append(case[2])
    return seen


def target_id(path, name):
    return ("src/lib.rs" if path.startswith("src/") and path != "src/main.rs" else path, name)


def inventory(root, *dirs):
    files = {}
    unresolved = []
    for path in tracked(root, *dirs):
        label = path.removeprefix("runner-rs/src/")
        files[label] = []
        for name, line, ignored in declarations(root / path, label):
            if name:
                files[label].append((name, line, ignored))
            else:
                unresolved.append(f"{label} L{line}")
    return files, unresolved


def main():
    if git(REF, "rev-parse", "HEAD").strip() != PIN:
        raise SystemExit("Wrong reference revision")
    revision = git(ROOT, "rev-parse", "HEAD").strip()
    upstream, pending = inventory(REF, "runner-rs/src")
    local, pending_here = inventory(ROOT, "src", "tests", "examples")
    ref_counts = Counter((p, name) for p, rows in upstream.items() for name, _, _ in rows)
    count = Counter(target_id(p, name) for p, rows in local.items() for name, _, _ in rows)
    seen = results()
    checks = {}
    for path, rows in local.items():
        for name, line, _ in rows:
            key = target_id(path, name)
            status = seen[key][0] if count[key] == 1 and len(seen[key]) == 1 else "unknown"
            checks[path, name] = (line, status)

    valid = {k: v for k, v in LINKS.items() if ref_counts[k] == 1 and all(t in checks for t in v)}
    omitted = len(upstream["mail_retire.rs"])
    total = ref_counts.total()
    print("# Runner source and test inventory\n")
    print(f"Tico `{PIN}` · runner-rust `{revision}`\n")
    print(f"{len(upstream)} reference Rust files and {total} named declarations. "
          f"{len(valid)} mapped in part, {omitted} omitted for fresh installs, "
          f"{total - len(valid) - omitted} unverified.\n")
    print("Mappings indicate a shared assertion only. Results are for individual rewrite checks. "
          "No reference tests ran here. A passing check establishes neither a full match nor parity. "
          "See [scope and gaps](https://github.com/ticoteam/runner-rust/blob/"
          f"{revision}/docs/coverage.md).\n")
    if pending or pending_here or len(valid) != len(LINKS):
        print("## Review required\n")
        for item in pending + pending_here:
            print(f"- Unresolved test attribute at `{item}`")
        for path, name in sorted(LINKS.keys() - valid.keys()):
            print(f"- Missing or ambiguous mapping for `{path}` / `{name}`")
        print()
    print("## Reference by file\n")
    for path, rows in upstream.items():
        url = f"https://github.com/ticoteam/tico/blob/{PIN}/runner-rs/src/{path}"
        print(f"### [`{path}`]({url})\n")
        if not rows:
            print("Unverified. No named test declaration here.\n")
            continue
        print("| Reference declaration | Relationship | Rewrite test and observed result |")
        print("| --- | --- | --- |")
        for name, line, ignored in rows:
            matches = valid.get((path, name), [])
            state = "mapped in part" if matches else "unverified"
            if path == "mail_retire.rs":
                state = "omitted"
            label = " (ignored)" if ignored else ""
            notes = "<br>".join(f"`{p}::{test}` {checks[p, test][1]}" for p, test in matches)
            print(f"| [`{name}`]({url}#L{line}){label} | {state} | {notes or '—'} |")
        print()
    print("## Rewrite checks including those without a reference mapping\n")
    print("| Source | Check | Result |\n| --- | --- | --- |")
    for (path, name), (line, status) in checks.items():
        url = f"https://github.com/ticoteam/runner-rust/blob/{revision}/{path}#L{line}"
        print(f"| [`{path}`]({url}) | `{name}` | {status} |")


if __name__ == "__main__":
    main()
