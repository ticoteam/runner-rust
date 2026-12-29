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
    names = checks.split()
    if not names or len(set(names)) != len(names):
        raise ValueError("expected distinct rewrite checks")
    for case in cases:
        key = (module + ".rs", case)
        if key in LINKS:
            raise ValueError(f"duplicate reference case {module}.{case}")
        LINKS[key] = [(target + ".rs", name) for name in names]


def supplement(module, target, check, *cases):
    """Add a second source of evidence to previously reviewed cases."""
    item = (target + ".rs", check)
    for case in cases:
        targets = LINKS[module + ".rs", case]
        if item in targets:
            raise ValueError("duplicate rewrite check")
        targets.append(item)


relate("manifest", "src/manifest", "yaml_compatibility",
       "yaml_reads_into_json_with_the_old_names_as_fallbacks",
       "plain_scalars_resolve_as_pyyaml_reads_yaml_1_1")
relate("cli_compat", "tests/manifests", "strict_rules_fuzzy_probes_and_fallback_selection",
       "ranges_are_one_version_or_comparators_that_all_hold",
       "minimum_and_broken_name_the_problem_with_an_installed_release",
       "an_install_past_a_broken_newest_takes_the_newest_plain_release_below_it")
relate("readiness", "tests/manifests", "drift_accepts_only_migrated_gemini_picks",
       "a_bot_yaml_from_before_antigravity_had_its_own_runtime_is_no_drift_but_other_changes_are")
relate("harness_tools", "tests/manifests", "schema_defaults_and_negative_corpus",
       "a_host_without_a_rust_adapter_is_refused")
relate("harness_tools", "tests/manifests", "shipped_contracts_and_static_script_digest "
       "catalog_rejects_colliding_claims_and_bad_names schema_defaults_and_negative_corpus",
       "shipped_manifests_parse_and_claim_once")
relate("harness_tools", "tests/manifests", "login_paths_and_destinations_are_constrained",
       "a_login_moves_only_files_inside_its_home_and_seeds_only_those")
relate("harness_tools", "tests/manifests", "strict_rules_fuzzy_probes_and_fallback_selection",
       "versions_compare_by_numbers")
relate("harness_tools", "tests/manifests", "shipped_contracts_and_static_script_digest",
       "only_antigravity_is_installed_read_only")
relate("harness_tools", "tests/manifests", "discovery_and_idle_reports_do_not_run_the_fixture",
       "tools_bin_goes_last_on_path_once", "tools_bin_goes_first_on_path_once_on_a_machine_tico_owns",
       "a_refused_login_reads_failed_on_the_harness_row_and_rejected_only_on_the_runtime",
       "an_installed_release_below_the_minimum_or_known_broken_is_reported",
       "a_daily_update_skips_a_known_broken_release_and_says_why")
relate("wire", "src/hub", "retained_contracts",
       "this_runner_reads_every_answer_the_server_recorded_today_and_in_each_kept_release")
relate("wire", "src/hub", "rejects_malformed",
       "an_answer_of_the_wrong_shape_is_a_protocol_error_not_a_guess")
# CLI assertions cover synthetic responses and the resulting config only.
relate("commands", "tests/commands", "adoption_requires_scope_merges_selectors_and_fences_each_assignment",
       "adopt_needs_a_scope_and_skips_bots_already_here")
doctor = "doctor_and_status_inspect_without_preparing_a_checkout"
relate("commands", "tests/commands", doctor,
       "doctor_reports_the_summarized_keys_and_a_bot_that_is_not_ready")
relate("runner", "tests/commands", doctor,
       "archived_bots_are_not_readiness_candidates_and_a_capacity_refusal_is_recognised")
relate("flight", "tests/commands", "flight_combines_rotations_timing_marks_and_bounded_windows",
       "summary_lists_turn_phases_and_slow_calls_in_the_window")
relate("gitcred", "tests/commands", "gh_name_selects_a_fixture_repository_without_executing_gh",
       "gh_finds_the_repository_the_way_the_python_shim_does")
relate("profiles", "tests/commands", "profiles_are_virtual_and_only_the_default_can_login",
       "add_and_list_write_the_registration")
relate("profiles", "tests/accounts", "legacy_and_computer_selection_are_distinct",
       "computer_login_selection_waits_for_the_server_handshake_and_survives_rollback",
       "selection_follows_the_registration")
relate("fallback", "tests/accounts", "shared_quota_is_isolated_from_private_and_other_providers",
       "a_profile_on_the_operators_logins_shares_its_quota_and_an_isolated_profile_keeps_its_own",
       "a_login_out_of_quota_is_ready_again_at_the_providers_reset_or_once_it_works_or_signs_out")
relate("signin", "tests/accounts", "sources_have_precedence_and_rejections_expire_per_bot",
       "a_refused_bot_key_stops_only_that_bot_on_a_bot_keyed_runtime",
       "a_bot_key_refusal_clears_when_that_bots_grants_change_or_after_the_recheck")
relate("accounts", "tests/accounts", "account_projection_filters_private_fields_and_invalid_windows",
       "only_the_allowed_fields_travel",
       "another_account_on_the_same_login_drops_the_last_ones_windows")
relate("hosts/codex_models", "tests/accounts", "model_catalogs_are_complete_scoped_and_bounded",
       "a_page_keeps_listed_models_with_their_efforts_and_drops_hidden_ones")
relate("hosts/claude/listed", "tests/accounts", "model_catalogs_are_complete_scoped_and_bounded",
       "the_initialize_answer_lists_each_model_once_by_its_real_id",
       "an_alias_off_the_overflow_list_makes_its_model_current")
relate("hosts/antigravity", "tests/accounts", "model_catalogs_are_complete_scoped_and_bounded",
       "agy_models_lists_one_row_per_model_with_its_levels_in_order")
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
relate("hosts/codex_limits", "tests/providers", "codex_incremental_meter_and_partial_window_updates",
       "a_partial_snapshot_keeps_each_field_it_leaves_out")
relate("hosts/claude", "tests/continuity", "fresh_and_forked_turns_leave_the_original_binding_alone",
       "a_thread_started_forked_reads_the_old_session_and_keeps_its_own_id")
relate("hosts/claude", "tests/providers", "claude_warm_echo_fences_prior_output_and_forks_only_once",
       "what_a_kept_claude_says_before_it_echoes_the_messages_own_id_is_not_the_turns",
       "a_stop_asks_claude_to_interrupt_and_the_turn_ends_on_its_answer")
relate("hosts/antigravity", "tests/providers", "acp_chooses_legacy_model_and_never_guesses_user_consent",
       "a_message_mid_turn_steers_agy_with_another_prompt")
relate("hosts/pi", "tests/providers", "pi_reprompts_queued_work_and_clears_before_abort",
       "a_message_for_a_running_turn_is_a_steer_and_one_pi_had_not_used_runs_on_in_the_same_turn",
       "a_stop_clears_pis_queue_before_its_abort_so_no_queued_steer_starts_a_turn")
relate("hosts/pi", "tests/providers", "pi_gateway_partial_answer_is_not_retried_as_a_blank_failure",
       "a_gateway_stream_that_breaks_keeps_its_partial_reply_and_says_so")
relate("hosts/failure", "tests/providers", "errors_distinguish_capacity_outages_and_quota",
       "a_413_is_no_usage_limit_on_any_runtime")
relate("fallback", "tests/providers", "errors_distinguish_capacity_outages_and_quota",
       "a_login_out_of_quota_with_no_reset_is_skipped_for_the_next_fallback_row_until_the_window_passes")
relate("fallback", "tests/providers", "fallback_budget_keeps_public_context_and_distinct_ready_routes",
       "the_default_keeps_an_explicit_fallback_honours_off_and_skips_the_primary",
       "the_gateway_row_runs_only_with_the_turn_relay_and_last",
       "a_fallback_replays_the_newest_messages_that_fit_oldest_first_with_its_own_replies")
relate("fallback", "tests/continuity", "native_threads_preserve_audience_and_limit_replay_to_visible_history",
       "a_first_turn_pack_is_the_conversations_own_and_leaves_out_what_its_readers_may_not_read")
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
relate("readiness", "tests/services", "readiness_per_bot_instructions_and_drift",
       "a_bot_a_subscription_signs_in_reads_signed_in_and_one_without_it_still_reads_missing")
relate("readiness", "tests/services", "publish_only_acknowledged_deltas_and_keep_mail_snapshot",
       "a_cold_runner_sends_its_instructions_over_several_heartbeats_the_hub_can_take")
relate("instructions", "tests/services", "readiness_per_bot_instructions_and_drift",
       "the_section_is_added_once_and_replaced_in_place")
prompts = "prompts_filter_and_replay_goals_once_per_revision"
relate("goals", "tests/services", prompts,
       "waiting_lines_and_objectives_read_as_python_does",
       "claude_goal_records_become_goal_events")
relate("prompt", "tests/services", prompts,
       "a_message_from_goals_tells_the_owner_to_propose_a_card",
       "the_servers_word_on_which_own_messages_this_session_wrote_decides",
       "a_session_is_not_told_what_some_reader_of_its_thread_may_not_read",
       "notes_come_on_entering_a_pipeline_or_stage_once_a_session_and_never_touch_the_cached_prefix",
       "the_run_header_is_this_turns_own_and_a_resumed_thread_keeps_its_cached_prefix")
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
       "names_types_links_and_sizes_are_refused_with_reasons",
       "uploads_send_the_bytes_under_the_outbox_key_and_a_refused_one_is_reported_not_synced",
       "what_the_hub_holds_is_dated_in_one_request_without_bytes_and_only_the_rest_uploads")
relate("screen", "tests/integrations", "voice_dedup_interrupt_screen_policy_and_mcp_placeholders",
       "the_lock_is_off_unless_turned_on_and_the_environment_wins",
       "a_cloud_machine_has_its_screen_on_unless_its_owner_chose_otherwise")
relate("screen", "tests/integrations", "browser_fixture_references_and_view_only_screen",
       "only_an_explicit_control_session_reaches_the_input_endpoint",
       "concurrent_turns_receive_distinct_displays_and_clean_up_on_drop")
relate("mcp", "tests/integrations", "voice_dedup_interrupt_screen_policy_and_mcp_placeholders",
       "servers_for_a_run_need_their_granted_variable_and_each_harness_takes_its_transports")
relay = "relay_allowlist_streaming_redirect_denial_and_revocation"
relate("gateway_relay", "tests/integrations", relay,
       "a_turn_reaches_the_gateway_with_the_key_it_never_holds",
       "another_token_or_path_gets_nothing_sent")
relate("tool_relay", "tests/integrations", relay,
       "a_stand_in_carries_only_the_lending_attempts_token_and_nothing_after")
relate("job_repo", "tests/jobs_worktrees", "revision_checkout_is_shallow_detached_and_local",
       "a_checkout_is_one_commit_with_no_remote_no_other_branch_and_no_token")
relate("repositories", "tests/jobs_worktrees", "naming_and_confined_paths",
       "folders_and_addresses_follow_the_shared_naming")
relate("worktrees", "tests/jobs_worktrees", "naming_and_confined_paths",
       "worktree_paths_stay_inside_the_workspace_and_outside_repos")
relate("jobs", "tests/jobs", "receipt_survives_restart_and_replays_until_matching_ack",
       "an_end_is_kept_until_the_hub_has_it_and_its_command_never_runs_twice")
relate("jobs", "tests/jobs", "restart_hold_reassignment_and_stop_are_per_job",
       "a_planned_restart_waits_for_a_job_that_may_not_run_twice_and_starts_no_other")
relate("jobs", "tests/jobs", "missed_lease_and_cancelled_future_never_repeat_command",
       "a_job_whose_hub_is_silent_stops_and_keeps_its_folder",
       "a_command_cut_off_is_reported_and_runs_again_only_as_a_new_assignment")
relate("jobs", "tests/jobs", "simulated_docker_gate_pressure_and_limits",
       "a_job_ends_at_what_it_asked_for_and_before_the_disk_is_full",
       "a_docker_job_cut_off_from_its_hub_leaves_no_container_and_one_runs_at_a_time",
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
relate("runner", "tests/runner", "drain_replays_an_unanswered_claim_before_exit",
       "draining_replays_a_lost_claim_and_hands_back_the_recovered_lease")
relate("execute/tests", "tests/runner", "burst_cutoff_yields_only_a_resumable_primary_turn",
       "drain_caps_a_midturn_worker_and_keeps_its_session_for_the_queued_continuation",
       "drain_cap_holds_a_stateless_chat_for_review_since_it_keeps_no_session")
relate("execute/tests", "tests/runner", "waiting_for_a_place_yields_the_only_local_slot",
       "start_place_wait_releases_capacity_and_needs_an_atomic_grant")
relate("lease", "tests/pressure", "renewal_loss_while_queued_fences_pending_output_across_restart",
       "a_definite_refusal_ends_the_renewals_and_marks_the_lease_lost")
relate("lease", "tests/runner", "stop_lease_loss_steer_and_failed_process",
       "a_stop_with_a_reason_stops_the_turn_with_that_reason_and_does_not_lose_the_lease")
relate("drive", "tests/runner", "stop_lease_loss_steer_and_failed_process",
       "a_renewal_answered_with_a_quarantine_stop_ends_the_turn_with_that_reason_not_as_lost")
relate("state", "tests/delivery_compat", "shared_sqlite_pending_suffix_then_completion_with_repeated_restart",
       "recovery_after_upgrade_skips_finished_history")
# The shared fixture distinguishes saved, interrupted and synced attempts.
# Its database is static, so it cannot establish behavior under a concurrent finish.
relate("state", "tests/shared", "pinned_shared_schema_recovers_past_stale_completion_only_once",
       "recovery_keeps_a_result_saved_after_the_listing")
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

# Continuity checks open and settle plans directly. Launch, hub reporting and
# provider recovery are separate questions even for an identical session key.
clears = "clears_fence_late_completion_and_do_not_erase_another_task"
sides = "side_models_resume_separately_and_a_clear_drops_them_together"
relate("state", "tests/continuity", f"{clears} {sides}",
       "a_session_clear_and_computer_fence_drop_only_affected_threads")
relate("continuity", "tests/continuity", "transcript_refusal_invalidates_a_thread_without_moving_its_cursor",
       "a_session_reports_its_kind_and_why")
relate("execute/tests", "tests/continuity", f"{clears} {sides}",
       "a_session_on_a_returning_computer_discards_old_primary_and_fallback_threads")
relate("execute/tests", "tests/continuity", "fresh_and_forked_turns_leave_the_original_binding_alone",
       "a_fresh_release_job_in_the_bots_room_starts_a_new_session_and_leaves_the_rooms_own",
       "a_release_job_forks_the_bots_latest_session_and_leaves_the_rooms_own")
relate("execute/tests", "tests/continuity", "native_threads_preserve_audience_and_limit_replay_to_visible_history",
       "native_thread_turns_key_on_their_root_and_never_cross_audience_classes")
relate("execute/tests", "tests/continuity", "stateless_tasks_keep_only_their_own_sessions",
       "a_stateless_chat_is_told_apart_by_its_task_not_its_session_key")
relate("execute/tests", "tests/continuity", sides,
       "a_task_model_fallback_runs_aside_and_the_next_turn_resumes_the_primary_session")
relate("execute/tests", "tests/continuity", "source_resumes_only_the_recorded_job_account_and_epoch",
       "a_fallback_continuation_with_a_changed_login_or_epoch_never_starts_fresh")
relate("execute/tests", "tests/continuity", "fallback_requires_a_limit_before_any_observed_action",
       "a_turn_whose_tool_ran_before_its_quota_ran_out_never_falls_back")
relate("execute/tests", "tests/continuity", "only_acknowledged_threads_survive_restart_and_lease_loss "
       "a_crash_before_saving_completion_does_not_advance_the_cursor",
       "a_session_whose_last_turn_was_cut_off_resumes_and_is_told_to_check_what_it_did")


relate("state", "tests/retention", "sync_removes_three_old_runs_at_a_time_and_restart_reclaims_space",
       "finished_runs_are_forgotten_a_few_at_a_time_and_their_space_goes_back_at_the_next_start")
LINKS[("jobs.rs", "an_end_is_kept_until_the_hub_has_it_and_its_command_never_runs_twice")].append(
    ("tests/runner.rs", "compute_outage_then_process_kill_reuses_end_without_second_start"))


relate("flight", "src/state/flight/writer", "rollover_and_recovery_keep_the_latest_five_generations",
       "a_failed_rotation_drops_the_record", "the_file_rotates_and_keeps_five")
relate("flight", "tests/flight", "clocks_are_scoped_to_a_claim_and_to_a_directory",
       "a_turns_timings_carry_its_marks_and_facts_until_it_ends")
relate("flight", "tests/flight", "slow_calls_and_export_reveal_only_their_own_fields",
       "a_scrub_git_call_records_its_verb_and_folder_never_its_arguments")
relate("lanes", "src/supervisor/heartbeat", "indexed_refusals_keep_the_other_features_until_reprobe",
       "only_a_refusal_of_the_capabilities_themselves_drops_one")
relate("lanes", "src/supervisor/heartbeat", "profile_account_and_source_fields_follow_the_last_answer",
       "an_older_server_loses_only_the_field_it_refuses")
for current, original in [
    ("instant_load_and_interval_reports", "high_level_snapshot_needs_no_cpu_baseline_and_names_no_processes"),
    ("snapshot_opt_in_and_capability", "snapshots_require_diagnostics_and_server_support"),
    ("swap_by_platform", "raw_mac_swap_does_not_enter_diagnostic_fields"),
    ("executable_groups_and_ranking", "process_names_are_base_names_and_never_arguments"),
    ("linux_counters_and_pressure", "proc_stat_cpu_and_meminfo_parse"),
    ("mac_counters_and_pages", "mac_ps_and_vm_stat_parse"),
]:
    relate("perf", "tests/perf", current, original)


# Direct placement checks supplement the runner-level claim and lease tests.
lanes = "explicit_lanes_session_roots_and_maintenance"
relate("lanes", "tests/placement", lanes, "task_turns_get_their_own_lane")
relate("sessions", "tests/placement", lanes,
       "a_subtask_turn_in_its_parents_lane_keeps_the_subtask_busy",
       "lanes_and_reads_follow_the_python_runner")
relate("execute/tests", "tests/placement", "the_reserved_place_accepts_people_and_their_carriers",
       "routine_cap_keeps_human_slot_and_starts_person_turn_at_the_start_gate")
relate("execute/tests", "tests/placement", "independent_pressure_thresholds_survive_missing_samples",
       "linux_psi_at_10_holds_start_below_85_mem_and_clears_below_5")
relate("execute/tests", "tests/placement", "start_grant_ages_releases_and_reports_real_allocation",
       "a_kept_start_place_is_not_asked_for_again_until_it_is_given_back_or_old")
wait_reason = "pressure_releases_a_grant_and_negotiates_older_wait_reasons"
relate("execute/tests", "tests/placement", wait_reason,
       "an_older_server_can_still_park_a_local_memory_wait")
relate("execute/tests", "tests/placement", wait_reason + " independent_pressure_thresholds_survive_missing_samples",
       "memory_pressure_parks_a_granted_start_until_memory_recovers")
for module, original, current in [
    ("runner", "start_places_are_opt_in_and_a_server_rollback_drops_only_that_protocol",
     "rollback_drops_only_places_after_one_legacy_poll"),
    ("runner", "draining_replays_a_lost_claim_and_hands_back_the_recovered_lease",
     "drain_replay_discards_a_grant_and_never_creates_a_new_lease"),
    ("runner", "a_claim_whose_answer_was_lost_is_sent_again_with_its_key",
     "drain_replay_discards_a_grant_and_never_creates_a_new_lease"),
    ("lease", "a_stop_with_a_reason_stops_the_turn_with_that_reason_and_does_not_lose_the_lease",
     "a_reasoned_stop_survives_a_transient_renewal_failure"),
    ("lease", "a_definite_refusal_ends_the_renewals_and_marks_the_lease_lost",
     "a_parked_grant_stops_on_definitive_lease_loss"),
]:
    LINKS[(module + ".rs", original)].append(("tests/placement.rs", current))

# The harness fixture advances a synthetic clock and reports versions.
relate("harness_tools", "tests/harnesses",
       "assignments_protect_required_tools_and_removal_waits_for_inventory_and_idle",
       "task_models_require_their_runtime_until_cleared_even_when_switched_off",
       "gateway_turns_prepare_their_harness_without_installing_other_company_providers")
managed = "owned_fallback_and_npm_recovery_do_not_replace_a_personal_copy"
relate("harness_tools", "tests/harnesses", managed,
       "a_path_only_harness_on_a_machine_tico_owns_gets_a_managed_copy_only_if_wanted",
       "the_managed_copy_takes_over_between_turns_and_is_then_kept_current",
       "a_persons_machine_or_docker_box_leaves_a_path_install_alone")
LINKS[("harness_tools.rs", "a_daily_update_skips_a_known_broken_release_and_says_why")].append(
    ("tests/harnesses.rs", managed))
relate("harness_tools", "tests/harnesses",
       "malformed_probe_keeps_external_fallback_and_install_retries_are_bounded",
       "a_failed_install_keeps_the_path_copy_working_and_backs_off",
       "a_failed_install_is_tried_again_in_a_minute_then_backs_off_to_half_an_hour")
relate("harness_tools", "tests/harnesses",
       "daily_switch_waits_until_cold_or_two_days_but_never_switches_while_busy",
       "a_daily_claude_code_update_waits_until_no_session_has_had_a_turn_for_an_hour",
       "a_daily_update_that_never_finds_cold_sessions_goes_in_after_48_hours_when_no_turn_runs")
relate("harness_tools", "tests/harnesses",
       "pin_cancels_daily_update_and_an_owner_update_moves_the_pin",
       "a_pin_set_while_a_daily_update_waits_drops_that_update",
       "an_owners_update_does_not_wait_for_cold_sessions")
relate("harness_tools", "tests/harnesses",
       "pin_cancels_daily_update_and_an_owner_update_moves_the_pin "
       "refused_actions_and_a_failed_update_leave_the_existing_version_intact",
       "state_round_trips_like_python_and_pin_unpin")


# These checks use local Git history and simulated registration records.
relate("placement", "src/jobs/worktrees/turn",
       "generation_refresh_keeps_changes_and_retries_only_unreachable_sources",
       "a_returning_bots_old_clone_is_brought_up_once_and_a_diverged_one_is_kept")
relate("worktrees", "src/jobs/worktrees/turn",
       "worktree_holds_registration_and_checks_branch_on_every_turn",
       "a_turn_on_the_removed_task_or_on_a_subtask_of_it_holds_its_removal")
checkout = "provider_uses_selected_directory_and_rejects_a_bad_registration_before_launch"
LINKS[("worktrees.rs", "worktree_paths_stay_inside_the_workspace_and_outside_repos")].append(
    ("tests/checkout_turn.rs", checkout))
# Invalid registration and checkout timeout share only the interrupted,
# unstarted outcome with a fallback configured. See docs/crosswalk.md.
relate("execute/tests", "tests/checkout_turn", checkout,
       "cold_checkout_serializes_to_one_and_hands_back_on_timeout_unstarted")
restore = "resume_after_push_and_after_removal_with_no_duplicate_commits"
relate("worktrees", "tests/git_recovery", restore,
       "a_closed_tree_with_an_open_pull_request_saves_its_unpushed_commits_to_wip")
relate("worktrees", "tests/git_recovery",
       restore + " independent_history_blocks_cleanup_until_a_merge_contains_both_tips",
       "restore_and_recovery_choose_the_newest_saved_history")
relate("worktrees", "tests/git_recovery", "only_untouched_conflicts_are_aborted",
       "a_mid_merge_tree_with_untouched_conflicts_is_saved_and_removed",
       "a_conflict_resolved_by_hand_keeps_the_merge_and_the_worktree",
       "a_release_tree_mid_merge_is_kept_and_never_aborted",
       "a_line_ending_only_edit_to_a_conflicted_file_is_kept")
relate("worktrees", "tests/git_recovery", "resolving_one_path_to_ours_keeps_the_entire_merge",
       "a_resolution_staged_beside_a_conflict_is_kept",
       "a_resolution_taking_our_side_beside_a_conflict_is_kept",
       "a_resolution_of_a_bracketed_name_beside_a_sibling_is_kept")

relate("jobs", "tests/compute_recovery", "legacy_reruns_in_place_without_a_restart_hold",
       "a_second_start_finds_the_folder_as_the_first_left_it")
LINKS[("jobs.rs", "an_end_is_kept_until_the_hub_has_it_and_its_command_never_runs_twice")].append(
    ("tests/compute_recovery.rs", "lost_start_reply_and_lost_end_reply_have_different_recovery"))
LINKS[("jobs.rs", "a_command_cut_off_is_reported_and_runs_again_only_as_a_new_assignment")].extend([
    ("tests/compute_recovery.rs", "killed_worker_loses_its_child_and_replays_the_interrupted_assignment"),
    ("tests/compute_recovery.rs", "restartable_docker_waits_for_clean_simulated_probe_before_recovery"),
])
workers = "three_workers_allow_claims_and_drain_before_once_exits"
relate("watchers", "tests/watcher_workers", workers,
       "a_program_past_its_timeout_is_killed_with_its_children")
LINKS[("watchers.rs", "events_are_checked_capped_and_the_rest_is_the_log")].append(
    ("tests/watcher_workers.rs", workers))
LINKS[("watchers.rs", "a_run_reports_events_without_secrets_and_a_refused_report_rolls_the_state_back")].append(
    ("tests/watcher_workers.rs", "refused_cursor_replays_across_restarts_even_on_nonzero_exit"))

# Activation and rotation compare metadata and revision outcomes only.
relate("model_subscriptions", "tests/subscription_lifecycle",
       "activate_only_the_selected_hop_and_release_on_drop "
       "refuse_rollback_removed_mismatched_stale_or_non_metadata_grants",
       "automatic_candidates_fetch_only_at_the_hop_and_removed_values_never_start")
relate("model_subscriptions", "tests/subscription_lifecycle",
       "rotation_retries_the_same_proposal_without_holding_capacity "
       "refusal_or_replacement_discards_a_pending_rotation",
       "a_refresh_the_server_refused_is_never_the_next_turns_login_and_an_unsent_one_is")
relate("subscription_refresh", "tests/subscription_lifecycle",
       "weekly_reports_retry_exactly_and_never_read_the_default_login",
       "weekly_window_is_read_and_checked", "plan_week_reads_the_seven_day_window_of_a_turn")
relate("profiles", "tests/subscription_lifecycle",
       "subscription_windows_survive_reopen_without_charging_the_operator",
       "a_window_names_whose_login_it_is_only_as_the_turn_or_the_read_did")
identity = "identity_change_fences_late_usage_and_does_not_persist_discovery"
relate("accounts", "tests/account_state", identity,
       "a_usage_read_that_started_before_a_sign_in_keeps_nothing")
LINKS[("accounts.rs", "another_account_on_the_same_login_drops_the_last_ones_windows")].append(
    ("tests/account_state.rs", identity))
relate("profiles", "tests/account_state", identity,
       "turns_keep_the_weekly_and_five_hour_windows_and_the_plan")
relate("profiles", "tests/account_state", "shared_windows_private_logins_and_bot_rejections_are_independent",
       "a_spent_window_gives_the_limits_reset")


# See docs/iteration_crosswalk.md for the particular shared assertions.
relate("execute/voice", "src/turn/voice",
       "only_keeper_primes_and_header_precedes_the_last_instruction",
       "a_call_primer_takes_the_run_header_before_its_warm_up_line")
relate("execute/tests", "tests/voice_turns",
       "resident_codex_and_claude_replace_questions_and_close_mid_reply",
       "voice_restarts_for_context_and_a_stalled_interrupt_and_meters_the_whole_call",
       "codex_voice_streams_interrupts_and_resumes_the_call")

fields = "server_selects_compatible_fields_independently"
relate("execute/tests", "tests/meter",
       "malformed_counts_are_bounded_and_empty_hops_vanish repeated_codex_progress_counts_only_new_usage",
       "meter_reports_uncached_input")
relate("execute/tests", "tests/meter", fields + " fallback_retains_each_used_provider_and_summarizes_the_last",
       "meter_reports_cache_writes_apart_from_input")
relate("execute/tests", "tests/meter", fields + " hourly_split_requires_every_positive_write_to_report_it",
       "meter_reports_one_hour_cache_writes_only_to_a_server_that_takes_them")
relate("execute/tests", "tests/meter", "request_limit_preserves_order_and_keeps_counting_later_increments",
       "meter_lists_each_request_up_to_the_cap")
relate("execute/tests", "tests/meter", fields,
       "a_segments_usage_carries_the_requests_and_marks_only_a_server_takes")
relate("execute/tests", "tests/meter", "sign_in_requires_a_matching_marker_and_key_sources_override_it",
       "replies_lose_local_links_and_billing_reads_the_sign_in")

setup = "registered_setup_retries_explicitly_and_reuses_the_checkout"
refusal = "worktree_grants_and_refusals_precede_local_state"
for module, original, current in [
    ("commands", "doctor_reports_the_summarized_keys_and_a_bot_that_is_not_ready",
     "diagnostics_retry_transient_inventory_without_starting_a_runner"),
    ("client", "a_5xx_then_success_retries_with_the_same_idempotency_key", setup),
    ("client", "a_refusal_keeps_what_the_server_put_beside_code_and_detail", refusal),
    ("client", "a_4xx_is_not_retried_and_its_error_is_parsed", refusal),
    ("worktrees", "worktree_paths_stay_inside_the_workspace_and_outside_repos", refusal),
]:
    LINKS[(module + ".rs", original)].append(("tests/cli_parity.rs", current))
relate("gittests", "tests/cli_parity", setup,
       "a_turns_worktree_add_checks_out_sets_up_and_then_finds_it_ready",
       "a_failed_setup_is_kept_until_worktree_setup_runs_it_again")
relate("gittests", "tests/cli_parity", "registered_attach_checks_existing_local_proof_before_reporting_ready",
       "an_attached_worktree_is_registered_and_certified_ready")
relate("gittests", "tests/cli_parity", refusal + " offline_registration_is_repeatable_and_attach_checks_the_branch",
       "worktree_refusals_keep_the_servers_words_and_say_what_is_missing")
relate("gittests", "tests/worktree_lifecycle", "release_requires_publication_even_after_backup_and_a_stale_fetch",
       "a_copy_is_not_published_work", "a_released_tree_with_a_commit_nowhere_upstream_is_kept")
relate("gittests", "tests/worktree_lifecycle", "published_patch_after_a_rebase_allows_release",
       "a_released_tree_on_the_pre_rebase_copy_of_a_merged_commit_is_freed")
relate("gittests", "tests/worktree_lifecycle", "interrupted_release_can_be_cancelled_without_losing_new_edits",
       "a_finished_checkout_on_its_bots_own_computer_still_keeps_ignored_files")
LINKS[("worktrees.rs", "restore_and_recovery_choose_the_newest_saved_history")].append(
    ("tests/worktree_lifecycle.rs", "missing_checkout_recovery_spares_other_registrations_and_restores_the_local_tip"))

relate("follow", "tests/follow", "release_order_handles_numeric_preview_segments_and_unknown_builds",
       "versions_sort_as_release_update_does")
relate("follow", "tests/follow", "desired_poll_negotiates_reporting_preserves_blips_and_forgets_old_servers",
       "the_release_report_says_whether_this_runner_started_through_the_old_runner_package")
relate("follow", "tests/follow", "pinned_status_matrix_covers_retry_and_claim_decisions",
       "deferral_statuses_obey_the_due_and_claim_rules")
relate("follow", "tests/follow", "old_and_modern_claim_windows_timeout_only_when_configured",
       "old_servers_keep_the_update_claim_window",
       "unfinished_drains_release_claims_on_the_short_schedule_and_reset_after_a_new_release",
       "a_checkout_without_a_drain_timeout_keeps_claims_closed_until_its_turns_finish")
relate("follow", "tests/follow", "repeated_launch_refusals_escalate_and_quiet_a_busy_loop",
       "every_native_prelaunch_failure_defers_and_releases_claims")
repair = "synthetic_liveness_and_repair_evidence_are_target_specific"
relate("follow", "tests/follow", repair,
       "a_repaired_launcher_retries_a_start_failure_once_then_obeys_the_retry_delay",
       "a_cleared_git_lock_retries_immediately_without_waiting_six_hours")
relate("follow", "tests/follow", repair + " failed_rollback_and_interrupted_updates_obey_retry_boundaries",
       "a_live_updater_holds_even_with_stale_status_or_a_new_target_and_a_dead_one_can_retry",
       "a_refused_update_is_tried_again_once_the_checkout_is_clean_and_on_every_start",
       "a_failed_update_waits_and_a_due_one_starts_once_idle")

relate("keeper", "tests/kept_sessions", "only_current_parked_attempts_can_be_ended",
       "only_the_session_an_ended_turn_left_working_is_named_and_ended",
       "release_if_never_evicts_a_newer_session_for_the_same_thread")
relate("keeper", "tests/kept_sessions", "expiry_applies_without_a_heartbeat_and_pin_renewal_is_bounded",
       "an_unused_session_goes_after_two_minutes_and_is_never_taken_after",
       "background_work_pins_a_session_until_it_ends_or_four_hours_pass")
relate("keeper", "tests/kept_sessions", "prune_dead_children_before_evicting_the_oldest_valid_child",
       "the_oldest_goes_past_the_limit_and_every_one_when_the_runner_stops")
relate("hosts/codex", "tests/kept_sessions", "late_completions_clear_the_pin_and_resume_preserves_the_partial_line",
       "a_kept_app_server_whose_commands_ended_goes_idle_after_its_turn")
LINKS[("keeper.rs", "only_the_session_an_ended_turn_left_working_is_named_and_ended")].append(
    ("tests/runner.rs", "heartbeat_reports_background_work_and_confirms_end_on_the_next_exchange"))
relate("hosts/antigravity", "tests/kept_sessions", "only_current_parked_attempts_can_be_ended",
       "a_command_left_after_its_turn_ends_with_its_process_when_that_turn_is_to_end")

relate("execute/tests", "tests/subscription_lifecycle",
       "rotation_retries_the_same_proposal_without_holding_capacity",
       "a_login_refreshed_in_a_kept_app_server_goes_back_to_the_hub")
LINKS[("model_subscriptions.rs", "a_refresh_the_server_refused_is_never_the_next_turns_login_and_an_unsent_one_is")].extend([
    ("tests/subscription_lifecycle.rs", "reopen_keeps_only_acknowledged_rotations"),
    ("tests/subscription_lifecycle.rs", "late_acknowledgement_cannot_replace_a_newer_proposal"),
])

judgments = "claude_carries_prompt_and_scopes_judgments_to_the_main_turn"
LINKS[("goals.rs", "waiting_lines_and_objectives_read_as_python_does")].extend([
    ("tests/native_goals.rs", "objective_suffix_fits_by_character_count"),
    ("tests/native_goals.rs", "codex_distinguishes_waiting_limits_and_clear"),
    ("tests/native_goals.rs", judgments),
])
LINKS[("goals.rs", "claude_goal_records_become_goal_events")].append(("tests/native_goals.rs", judgments))
relate("hosts/claude", "tests/native_goals", judgments,
       "start_goal_turn_delivers_task_prompt_behind_goal_without_pipe_race",
       "transcript_goal_records_are_each_seen_once_across_polls")
# Policy refusal occurs on goal/set here and on turn/start in the reference.
relate("execute/tests", "tests/native_goals", "refused_task_set_keeps_the_prompt_but_never_retries_policy_failure",
       "a_codex_managed_requirement_refusing_a_task_goal_turn_is_not_sent_again_as_a_plain_turn")

registration = "virtual_registration_migrates_on_save_and_rejects_ambiguous_metadata"
for original in ("computer_login_selection_waits_for_the_server_handshake_and_survives_rollback",
                 "add_and_list_write_the_registration"):
    LINKS[("profiles.rs", original)].append(("tests/profiles.rs", registration))
remove = "confirmed_remove_retains_other_tools_then_unlists_and_cleans_assignments"
refused = "refused_or_unverified_actions_do_not_mutate_or_echo_input"
relate("profiles", "tests/profiles", f"{remove} {refused}",
       "a_removed_profile_leaves_runner_json_and_its_folder_but_not_the_default_or_a_foreign_folder")
relate("login_tests", "tests/profiles",
       f"{remove} {refused} uncertain_logout_suppresses_shared_key_but_uncertain_removal_keeps_profile",
       "remove_waits_for_tico_runs_alone_on_the_subscription_and_keeps_a_login_it_cannot_check")
relate("login_tests", "tests/profiles",
       f"{refused} sign_out_shared_restore_and_switch_reset_only_the_replaced_login",
       "sign_out_and_switch_account_on_the_computers_own_codex_login")
relate("login_tests", "tests/profiles", "connect_retries_with_a_fixed_marker_and_leaves_the_computer_alone",
       "an_antigravity_connect_signs_in_on_the_side_and_counts_only_what_agy_accepts",
       "connect_captures_the_result_and_leaves_the_computers_own_login")


relate("product_files", "tests/catalog", "bootstrap_filters_assignments_and_prefers_existing_history",
       "only_a_templated_bot_or_a_built_in_slug_is_sent_to_the_catalog")
relate("device_id", "tests/host_readiness", "synthetic_identity_uses_salted_uuid_bytes_and_stays_with_its_owner",
       "device_id_is_stable_salted_and_distinguishes_devices")
relate("device_id", "tests/host_readiness", "no_host_fallback_for_absent_placeholder_or_container_ids",
       "device_id_is_unknown_for_missing_uninitialized_or_placeholder_ids")
relate("device_id", "tests/host_readiness", "only_the_quoted_platform_uuid_is_used_from_synthetic_ioreg",
       "device_id_uses_only_the_platform_uuid_from_ioreg")
relate("session_sizes", "tests/host_readiness", "allocated_space_counts_links_once_per_bot_across_real_worktrees",
       "each_bots_session_worktrees_are_counted_with_their_size",
       "a_hard_linked_file_counts_once_and_is_not_left_out")
relate("session_sizes", "tests/host_readiness", "counts_only_nonempty_bots_with_server_compatible_names",
       "a_folder_named_for_no_bot_the_server_takes_is_left_out")
relate("session_sizes", "tests/host_readiness", "missing_sessions_or_symlinked_workspace_reports_no_bots",
       "no_sessions_folder_reports_no_bots")
relate("session_sizes", "src/host_readiness", "pending_and_failed_scans_preserve_the_last_complete_report",
       "a_scan_that_cannot_read_a_folder_keeps_the_last_whole_measurement")
relate("files_publish", "tests/publish_dates", "restart_retries_the_original_request_and_holds_the_registered_tree",
       "an_outbox_that_cannot_be_read_counts_as_a_file_still_waiting")
relate("files_publish", "tests/publish_dates", "manifest_page_exclusion_date_batches_and_bounded_replay",
       "make_page_does_not_publish_shared_reports_with_runner_credentials")
relate("files_publish", "tests/publish_dates",
       "completed_turn_dates_clean_dirty_and_new_files_and_survives_scan_errors undated_legacy_digest_is_confirmed_once_and_zero_time_is_absent",
       "content_time_is_the_last_commit_else_the_files_own_and_old_publishes_go_once_more_with_it")
LINKS[("files_publish.rs", "what_the_hub_holds_is_dated_in_one_request_without_bytes_and_only_the_rest_uploads")].append(
    ("tests/publish_dates.rs", "manifest_page_exclusion_date_batches_and_bounded_replay"))
LINKS[("files_publish.rs", "uploads_send_the_bytes_under_the_outbox_key_and_a_refused_one_is_reported_not_synced")].append(
    ("tests/publish_dates.rs", "twentieth_retryable_failure_reports_once_and_releases_the_folder"))


# Reviewed in docs/current_crosswalk.md. A provider adapter can check a frame
# or a turn outcome without establishing the lifetime of the pinned child.
codex_frames = "codex_refused_skill_roots_then_archived_resume_review_stop_and_compact"
relate("hosts/codex", "tests/ordered_frames", codex_frames,
       "the_app_server_gets_the_turns_skill_root_once_and_a_refusal_still_runs_the_turn",
       "a_thread_is_started_resumed_and_forked_at_the_turns_effort")
LINKS[("hosts/codex.rs", "an_archived_thread_is_unarchived_and_resumed")].append(
    ("tests/ordered_frames.rs", codex_frames))
claude_frames = "claude_warm_turn_accepts_only_its_echo_and_its_interrupt_response"
relate("hosts/claude", "tests/ordered_frames", claude_frames,
       "a_steer_waits_for_the_running_command_and_moves_a_running_subagent_to_the_background")
for original in (
    "what_a_kept_claude_says_before_it_echoes_the_messages_own_id_is_not_the_turns",
    "a_stop_asks_claude_to_interrupt_and_the_turn_ends_on_its_answer",
):
    LINKS[("hosts/claude.rs", original)].append(("tests/ordered_frames.rs", claude_frames))

acp = "acp_resume_recovers_model_and_effort_before_prompt"
relate("hosts/antigravity", "tests/extra_frames", acp,
       "a_conversation_resumed_without_its_options_still_runs_on_the_bots_model_and_effort",
       "a_stopped_turn_is_cancelled_in_agy_and_its_process_kept")
relate("hosts/antigravity", "tests/extra_frames", "acp_unconfirmed_resume_never_guesses_and_load_history_is_ignored",
       "a_model_agy_takes_without_naming_its_options_does_not_run_on_a_guessed_effort")
relate("hosts/antigravity", "tests/extra_frames", "acp_old_agent_does_not_steer_and_questions_never_authorize_tools",
       "an_agy_older_than_1_5_is_never_steered")
relate("hosts/antigravity", "tests/extra_frames", "acp_quota_notice_preserves_reset_and_quoted_warning_is_plain_text",
       "only_agys_own_quota_notices_are_read_as_one",
       "agys_quota_notice_as_reply_text_fails_the_turn_on_its_usage_limit")

pi_stop = "pi_queued_work_runs_once_and_old_interrupt_cannot_abort_a_warm_turn"
relate("hosts/pi", "tests/extra_frames", pi_stop,
       "a_stop_whose_turn_settles_before_pi_answers_never_aborts_the_next_turn",
       "a_message_for_a_turn_being_stopped_is_refused_so_the_runner_carries_it")
for original in (
    "a_message_for_a_running_turn_is_a_steer_and_one_pi_had_not_used_runs_on_in_the_same_turn",
    "a_stop_clears_pis_queue_before_its_abort_so_no_queued_steer_starts_a_turn",
):
    LINKS[("hosts/pi.rs", original)].append(("tests/extra_frames.rs", pi_stop))
relate("hosts/pi", "tests/extra_frames", "pi_manual_compaction_ignores_automatic_completion_and_prices_one_request",
       "compact_is_pis_compact_and_ends_at_its_compaction_end",
       "models_efforts_usage_and_keys_follow_the_python_host")
relate("hosts/pi", "tests/extra_frames", "pi_final_text_stops_at_tool_boundary_and_extension_dialogs_are_cancelled",
       "a_tool_call_discards_pi_s_pre_tool_text")
relate("hosts/pi", "tests/extra_frames", "pi_gateway_classification_needs_a_matching_http_status_and_error_code",
       "a_tico_model_runs_on_the_gateway_and_its_cap_reads_as_gateway_cap_reached",
       "a_company_out_of_credit_reads_plainly_and_is_a_limit_so_the_bot_falls_back",
       "every_gateway_code_reads_plainly_and_keeps_its_classification")

relate("gateway_relay", "tests/relay_lifecycle", "stalled_headers_and_request_and_response_bodies_time_out",
       "a_head_split_across_reads_is_found_and_a_stalled_one_times_out")
relate("tool_relay", "tests/relay_lifecycle", "stream_slots_are_per_turn_and_return_on_completion_or_disconnect",
       "more_open_calls_than_one_turn_may_have_leave_room_for_another")
streams = "lease_drop_cuts_open_streams_without_disturbing_a_neighbor"
relate("tool_relay", "tests/relay_lifecycle", streams,
       "an_answer_cut_short_is_an_error_to_the_caller_not_a_short_answer")
relate("model_exit/tests", "tests/relay_lifecycle", streams,
       "model_exit_swaps_headers_and_streams_only_completed_responses",
       "codex_exit_tracks_inference_and_compaction_but_refuses_all_other_requests")
relate("model_exit/tests", "tests/integrations", relay,
       "claude_message_targets_allow_only_the_exact_beta_query")

canonical = "canonical_utf8_and_whole_bundle_limits"
repair_skills = "concurrent_requests_share_verified_bytes_and_repair_in_place"
receipts = "failures_are_isolated_and_receipt_waits_for_its_own_attempt"
relate("company_skills", "tests/skill_delivery", canonical, "the_sha_matches_the_servers_canonical_json")
relate("company_skills", "tests/skill_delivery", repair_skills,
       "a_link_in_the_way_is_never_written_through")
relate("company_skills", "tests/skill_delivery", f"{repair_skills} {receipts}",
       "staging_lays_out_claude_skills_in_one_folder_per_bot_and_skill_set")
relate("company_skills", "tests/skill_delivery", receipts,
       "any_failure_runs_the_turn_without_company_skills")
for original, check in [
    ("unsafe_paths_and_bundles_are_refused", canonical),
    ("a_bundle_that_does_not_match_its_sha_is_refused", receipts),
    ("prepare_fetches_verifies_caches_stages_and_reports", repair_skills),
    ("prepare_fetches_verifies_caches_stages_and_reports", receipts),
]:
    LINKS[("company_skills.rs", original)].append(("tests/skill_delivery.rs", check))
relate("goals", "tests/skill_delivery", "readiness_discovers_local_commands_before_company_skills",
       "repository_skills_and_commands_follow_the_builtins")

shorter = "accepted_context_shortens_only_unchanged_sections"
restored = "restoring_after_compaction_updates_receipts_and_forces_a_full_next_turn"
history = "warm_history_carries_only_eligible_messages_since_the_cursor"
relate("prompt", "tests/prompt_parity", "task_sources_and_personal_data_are_scoped",
       "task_context_is_bounded_metadata_for_twenty_sources",
       "the_assistant_gets_only_a_one_line_page_pointer",
       "a_proxied_tool_is_one_prompt_line_naming_its_variables",
       "a_turn_carries_the_finance_lines_it_is_handed_as_standing_lines",
       "a_chat_turn_carries_what_its_bot_learned_and_the_company_layer_only_in_the_owners_chat")
relate("prompt", "tests/prompt_parity", history,
       "a_resumed_thread_sees_what_was_posted_in_its_name_outside_its_turns")
relate("prompt", "tests/prompt_parity", shorter,
       "a_resumed_thread_that_holds_its_standing_lines_and_task_gets_one_line_for_each",
       "a_change_to_the_standing_lines_agent_md_or_the_task_sends_that_part_again")
relate("prompt", "tests/prompt_parity", f"{shorter} {restored} only_an_accepted_goal_revision_can_be_held",
       "a_turn_reports_each_notes_list_as_given_held_or_retracted")
for original, check in [
    ("the_servers_word_on_which_own_messages_this_session_wrote_decides", history),
    ("a_session_is_not_told_what_some_reader_of_its_thread_may_not_read", history),
    ("notes_come_on_entering_a_pipeline_or_stage_once_a_session_and_never_touch_the_cached_prefix", shorter),
    ("the_run_header_is_this_turns_own_and_a_resumed_thread_keeps_its_cached_prefix", shorter),
]:
    LINKS[("prompt.rs", original)].append(("tests/prompt_parity.rs", check))
relate("execute/tests", "tests/prompt_parity", restored,
       "a_compaction_that_gives_back_the_notes_a_turn_held_reports_them_as_given")
relate("execute/tests", "tests/prompt_parity", "uncertain_usage_or_compaction_keeps_full_prompts",
       "a_session_near_its_compact_at_or_of_unknown_size_gets_the_whole_prompt")

# These fixtures check retention, removal, and requests using supplied facts
# for processes, publication, locks, mounts and free space.
daily = "daily_respects_allowlist_and_newest_descendant_then_low_shortens_cutoff"
rates = "rates_are_independent_and_empty_sweeps_preserve_readiness"
task_caches = "task_links_require_consensus_and_clean_checkout_and_retry_only_requested_links"
returned = "newly_held_reassigned_and_unverified_repositories_survive"
unknown = "unknown_process_inventory_and_unknown_assignments_fail_closed"
protected = "keep_mount_credentials_links_and_in_use_are_bounded_and_redacted"
maintenance = "maintenance_is_managed_bounded_and_stops_before_idle_sessions_at_headroom"
relate("disk_clean", "tests/disk_cleanup", rates,
       "low_mark_is_fifteen_percent_or_ten_gb_capped",
       "the_daily_sweep_fires_once_a_day_between_the_low_mark_and_35_percent")
relate("disk_clean", "tests/disk_cleanup", daily,
       "the_daily_sweep_takes_old_temp_entries_and_home_caches_alone",
       "an_old_scratch_clone_in_the_temp_folder_goes_at_the_low_mark_and_in_the_daily_sweep",
       "old_runner_temp_names_are_kept",
       "low_sweep_reclaims_six_hour_scratch_clone_while_daily_keeps_it_and_two_hour_stays_in_both")
relate("disk_clean", "tests/disk_cleanup", f"{daily} {returned} {unknown}",
       "home_caches_on_the_allowlist_go_when_unheld_and_stay_when_held",
       "orphaned_bot_data_is_removed_only_when_unassigned_old_unheld_and_safe")
relate("disk_clean", "tests/disk_cleanup", task_caches,
       "a_person_owned_or_kept_tree_keeps_its_whole_folder",
       "a_folder_the_server_lists_nothing_for_or_only_a_removed_link_on_an_open_task_is_left",
       "finished_task_caches_go_and_open_tasks_and_running_turns_folders_stay",
       "an_ignored_cache_in_a_clean_pushed_checkout_goes_and_one_git_tracks_stays",
       "a_turn_that_starts_after_the_folder_was_locked_stops_its_removal",
       "a_low_disk_retries_only_finished_worktrees_the_server_asked_to_clean")
relate("disk_clean", "tests/disk_cleanup", returned,
       "a_bare_repository_in_a_departed_bots_folder_outlives_the_checkouts_beside_it",
       "orphan_data_reclaims_clean_nested_git_and_keeps_dirty_stashed_or_ignored")
relate("disk_clean", "tests/disk_cleanup", protected,
       "a_loose_token_or_key_file_in_the_temp_folder_outside_a_clone_stays",
       "a_browser_profile_keeps_an_old_temp_entry",
       "the_report_names_each_volume_once_and_never_more_than_the_server_takes")
relate("disk_clean", "tests/disk_cleanup", f"{rates} {protected}",
       "the_report_names_each_class_and_whether_the_disk_is_still_low")
relate("disk_clean", "tests/disk_cleanup", "links_into_and_out_of_the_fixture_are_never_followed",
       "symlinks_out_of_the_workspace_are_never_followed_or_removed")
relate("disk_clean", "tests/disk_cleanup", "checksum_exceptions_need_matching_bytes_and_never_cover_browser_data",
       "cache_reclaims_checksum_verified_package_files_and_protects_signins")
relate("disk_clean", "tests/disk_cleanup", "generated_caches_resume_in_batches_after_assignment_loss_or_wake",
       "departed_generated_folders_go_oldest_first_in_bounded_passes")
relate("disk_clean", "tests/disk_cleanup", maintenance,
       "git_maintenance_only_prunes_and_only_in_tico_base_clones",
       "docker_build_cache_prune_command_is_bounded_and_only_prunes_stale_build_cache")
relate("disk_clean", "tests/disk_cleanup", f"{maintenance} {protected}",
       "low_disk_docker_prunes_1h_only_on_dedicated_builder")
idle_sessions = "builder_timeout_falls_through_to_idle_session_cleanup"
relate("disk_clean", "tests/disk_cleanup", f"{maintenance} {idle_sessions}",
       "a_disk_still_low_takes_idle_session_worktrees_and_says_so_in_the_report")
relate("sessions", "tests/disk_cleanup", idle_sessions,
       "a_low_disk_retries_finished_sessions_before_open_sessions_idle_a_day")


relate("idle_load", "src/supervisor/idle", "bounded_names_and_mixed_units",
       "names_are_base_names_without_odd_characters", "a_process_that_only_just_started_is_not_busy",
       "docker_rows_give_name_cpu_and_used_memory_in_mb")
relate("idle_load", "src/supervisor/idle", "tracks_all_busy_names_before_limiting_the_report",
       "at_most_fifty_findings_and_the_highest_cpu_first", "a_name_must_be_busy_in_two_samples_in_a_row")
relate("idle_load", "tests/idle_transport", "hourly_even_when_empty_or_refused",
       "busy_is_at_or_above_either_threshold", "ps_output_keeps_the_busiest_reading_per_name_and_skips_turns",
       "the_post_names_the_sample_time_and_each_finding")
relate("runner", "src/supervisor/polling", "grace_ends_at_the_fallback_deadline_and_replay_is_independent",
       "idle_claims_back_off_to_two_seconds")

# See docs/late_crosswalk.md for the limits of these assertion overlaps.
freshness = "src/jobs/worktrees/turn/freshness/tests"
expiry = "reuse_expires_from_fetch_start_and_only_for_eligible_turns"
prefetch = "recent_chat_stages_only_the_private_ref_and_next_chat_promotes_it"
relate("fetch_fresh", freshness, f"{expiry} same_attempt_applies_its_fetch_after_dirty_files_are_cleared",
       "a_turn_fetches_each_repository_once_and_every_turn_fetches_its_own")
relate("fetch_fresh", freshness, f"{expiry} {prefetch}",
       "a_chat_turn_starts_on_the_runners_recent_fetch_and_fetches_behind_it")
relate("fetch_fresh", freshness, prefetch,
       "a_push_the_hub_tells_of_makes_the_next_chat_turn_fetch_first_and_is_fetched_at_once")
relate("fetch_fresh", freshness, "failed_prefetch_and_rewritten_history_force_a_foreground_fetch",
       "a_rewritten_upstream_or_a_failed_background_fetch_makes_the_next_chat_turn_fetch_first")
relate("gittests", freshness, "shared_turn_rebases_clean_changes_and_aborts_conflicts",
       "a_shared_checkout_never_forces_and_says_which_files_conflict")
relate("sessions", freshness, expiry,
       "only_a_persons_chat_in_the_bots_own_checkout_starts_on_the_runners_recent_fetch")
relate("gittests", "tests/git_recovery", restore,
       "an_unpushed_commit_is_copied_to_its_wip_branch_and_copied_again_only_once_it_moves",
       "a_checkout_rebuilt_on_a_fresh_disk_starts_from_its_wip_copy_not_the_older_task_branch")
relate("gittests", "tests/git_recovery", "independent_history_blocks_cleanup_until_a_merge_contains_both_tips",
       "a_copy_never_replaces_other_work_on_its_wip_branch")
relate("gittests", "tests/git_recovery", "staged_and_unstaged_versions_survive_reopening_and_restore",
       "an_archived_bots_checkout_saves_a_files_staged_and_unstaged_edits_both")
relate("gittests", "tests/git_recovery", "ignored_notes_and_intervening_folders_stay_local_and_separate",
       "a_left_behind_checkout_with_ignored_files_is_saved_and_removed",
       "a_reopened_task_gets_its_checkout_back_and_keeps_a_leftover_folders_files_beside_it")
relate("execute/tests", "src/isolation", "personal_copy_is_remote_free_and_starts_at_the_committed_tree",
       "a_personal_turn_is_granted_its_own_copy_alone_and_the_copy_goes_while_its_lane_is_held",
       "a_chats_copy_comes_from_the_bots_chat_source_with_nothing_of_the_last_turn_or_what_no_branch_reaches",
       "a_personal_turn_works_in_a_copy_and_leaves_the_shared_checkout_and_remote_as_they_were")
relate("execute/tests", "tests/isolation", "cancelled_page_and_relationship_leave_no_workspace",
       "relationship_turns_take_distinct_lanes_sessions_and_scratch",
       "make_page_placement_discards_outputs_and_never_grants_the_shared_checkout")
relate("sessions", "tests/isolation", "startup_reclaims_only_marked_inactive_scratch",
       "a_runners_sweep_removes_only_the_copies_it_recorded_and_never_follows_a_link")

relate("panics", "src/faults", "relative_modules_only_and_a_single_anonymous_site "
       "overflow_does_not_silence_the_next_batch_or_extend_the_hour",
       "keeps_only_a_location_in_this_crate_once_an_hour_and_at_most_five")
relate("runner", "tests/faults", "cli_reports_first_and_survives_an_old_hub",
       "a_panic_since_the_last_pass_is_the_first_thing_a_pass_sends")
relate("runner", "tests/idle_transport", "ready_slows_empty_claims_and_hints_wake_only_the_requested_reads",
       "a_channel_is_taken_once_per_ask_and_each_channel_keeps_its_own_interval")
LINKS[("events.rs", "kinds_map_to_the_python_channels")].append(
    ("tests/idle_transport.rs", "ready_slows_empty_claims_and_hints_wake_only_the_requested_reads"))
relate("events", "tests/delivery_notices", "channels_special_hints_unknown_kind_and_reset",
       "a_push_is_handed_to_the_checkout_fetch_and_reads_nothing_again",
       "an_importers_hint_wakes_the_side_jobs_and_asks_for_nothing_else")
relate("events", "src/supervisor/polling", "grace_ends_at_the_fallback_deadline_and_replay_is_independent",
       "down_grace_and_shared_hub_backoff_smooth_outages")

relate("lines", "src/turn/process", "record_limit_counts_bytes_and_never_resynchronizes "
       "cancelled_read_keeps_the_frame_and_its_budget",
       "lines_read_as_tokio_reads_them_and_one_past_the_limit_fails")
relate("run_diagnostics", "src/turn/process", "stderr_retains_only_whole_labels_and_forgets_old_lines",
       "tail_is_bounded_and_a_kill_is_not_guessed_to_be_oom")
relate("run_diagnostics", "src/turn/process", "stderr_resets_at_reuse_and_bounds_drain_with_a_writer_open",
       "drain_closes_a_pipe_inherited_by_a_live_child")
relate("run_diagnostics", "tests/process_io", "lost_stdout_and_stderr_flood_do_not_block_the_next_claim",
       "stderr_is_drained_and_scrubbed_without_a_provider_stream")
relate("hosts/claude", "tests/process_io", "inherited_writers_end_on_crash_drop_and_parked_shutdown",
       "a_claude_that_dies_with_its_output_held_open_ends_the_turn_and_its_job_is_stopped")

relate("hosts/codex", "tests/ordered_frames", codex_frames,
       "no_thread_keeps_a_codex_memory_outside_the_repository",
       "threads_and_turns_ask_only_mcp_elicitations")
codex_turn = "a_turn_carries_the_threads_folder_model_and_mode_and_asks_for_reasoning_summaries"
relate("hosts/codex", "tests/providers", "codex_recovers_archived_session_then_reuses_live_server",
       codex_turn)
LINKS[("hosts/codex.rs", codex_turn)].append(("tests/ordered_frames.rs", codex_frames))
relate("hosts/codex", "tests/runner", "a_codex_interrupt_needs_a_terminal_frame_before_warm_reuse",
       "an_interrupted_turn_keeps_its_app_server_for_the_threads_next_turn")
relate("hosts/codex", "tests/kept_sessions", "refused_handoffs_leave_the_parked_generation_intact",
       "an_app_server_given_a_compact_or_whose_lease_was_lost_is_not_kept")
relate("hosts/codex", "tests/kept_sessions", "only_current_parked_attempts_can_be_ended",
       "a_lease_lost_after_the_handoff_never_stops_the_next_attempts_process")
pi_thinking = "a_turn_started_differently_restarts_pi_on_the_same_session_and_a_new_effort_is_set_in_place"
relate("hosts/pi", "tests/pi_effort", "changes_precede_the_next_prompt_without_waiting_for_an_ack",
       pi_thinking)
LINKS[("hosts/pi.rs", pi_thinking)].append(
    ("tests/runner.rs", "retained_interpreter_changes_pi_thinking_before_the_next_prompt"))
LINKS[("hosts/pi.rs", "models_efforts_usage_and_keys_follow_the_python_host")].append(
    ("tests/runner.rs", "retained_interpreter_changes_pi_thinking_before_the_next_prompt"))
relate("hosts/pi", "tests/runner", "independent_pi_rpc_receives_real_arguments_and_reuses_its_isolated_child",
       "a_threads_turns_share_one_pi_that_waits_in_the_pool_between_attempts_with_its_token_blanked")
relate("hosts/antigravity", "tests/extra_frames", acp,
       "a_turn_gets_its_company_skills_and_a_new_process_only_when_they_change")

codex_mcp = "codex_thread_config_reaches_only_the_granted_relay"
claude_mcp = "claude_argv_preserves_placeholders_and_obeys_managed_policy"
pi_mcp = "pi_agent_files_are_private_per_launch_and_cleaned_on_drop"
relate("mcp", "tests/mcp_launch", codex_mcp, "codex_reads_env_headers_itself_and_resolves_the_rest")
relate("mcp", "tests/mcp_launch", f"{codex_mcp} {claude_mcp}",
       "granted_servers_never_share_a_name_nor_take_ticos_own")
transports = "servers_for_a_run_need_their_granted_variable_and_each_harness_takes_its_transports"
for check in (codex_mcp, claude_mcp, pi_mcp, "acp_agent_capabilities_cannot_override_the_harness"):
    LINKS[("mcp.rs", transports)].append(("tests/mcp_launch.rs", check))
relate("hosts/claude", "tests/mcp_launch", claude_mcp,
       "a_turn_gets_only_tico_declared_and_project_mcp_servers",
       "no_secret_value_is_on_the_claude_command_line",
       "claude_searches_its_tools_unless_the_turn_says_otherwise",
       "a_cold_resume_waits_for_its_mcp_servers_unless_the_turn_says_otherwise")
relate("hosts/pi", "tests/mcp_launch", pi_mcp,
       "a_pi_turn_gets_the_hub_and_the_declared_and_repository_servers_deferred_behind_tool_search",
       "the_runners_own_agent_dir_is_written_private_and_never_through_a_planted_link",
       "two_turns_of_one_bot_with_different_servers_each_read_their_own_mcp_json")

relate("execute/tests", "tests/runner", "threaded_replies_and_provider_usage_survive_completion",
       "a_reply_to_a_sub_thread_message_goes_under_that_message",
       "a_completions_parent_is_only_ever_echoed_from_the_claim")
pi_notes = "automatic_pi_compaction_restores_notes_and_invalidates_the_next_short_prompt"
relate("execute/tests", "tests/runner", pi_notes,
       "a_turn_tells_tico_which_notes_lists_its_prompt_gave")
LINKS[("execute/tests.rs", "a_compaction_that_gives_back_the_notes_a_turn_held_reports_them_as_given")].append(
    ("tests/runner.rs", pi_notes))
relate("execute/tests", "tests/runner", f"{pi_notes} idle_old_server_claim_replay_and_session_fencing",
       "the_result_carries_the_session_only_for_a_server_that_takes_it")
# The shared observation is the session kind and reason in the completion.
# Each provider uses its own command sequence.
relate("execute/tests", "tests/claude_transcript",
       "a_kept_claude_compacts_once_before_the_requested_message",
       "compact_first_compacts_the_resumed_session_and_then_runs_the_turn")
relate("execute/tests", "tests/claude_transcript",
       "a_managed_claude_resumed_elsewhere_is_replaced",
       "a_kept_claude_takes_the_conversations_next_turn_as_its_next_message")
relate("execute/tests", "tests/runner", "pi_retains_a_small_context_despite_obsolete_rotation_limits",
       "a_session_resumes_however_large_its_turns_were",
       "a_pi_turn_that_says_when_it_compacts_gets_short_lines_while_its_session_has_room")
relate("execute/tests", "tests/runner", "oversized_prompt_recovery_compacts_once_or_replaces_the_provider",
       "compact_first_compacts_the_resumed_pi_session_and_then_runs_the_turn_on_it")
relate("execute/tests", "tests/source_binding",
       "required_compaction_does_not_touch_or_replace_the_wrong_thread",
       "a_codex_capacity_continuation_never_compacts_a_thread_it_does_not_continue")
relate("execute/tests", "tests/source_binding",
       "codex_waits_for_saved_compaction_and_replaces_only_a_failed_session",
       "compact_first_compacts_a_codex_thread_before_its_turn_and_a_failed_compaction_starts_a_new_session")
relate("execute/tests", "tests/continuity", sides,
       "a_tasks_next_limit_fallback_on_the_same_model_resumes_its_side_session",
       "a_fallback_hop_leaves_the_primarys_saved_session_for_its_next_turn")
source_handoff = "quota_capacity_or_computer_stopped_fallback_survives_a_runner_restart_in_its_own_session"
relate("execute/tests", "tests/runner", "negotiated_source_identity_precedes_work_and_retries_without_a_second_prompt",
       source_handoff)
LINKS[("execute/tests.rs", source_handoff)].append(
    ("tests/continuity.rs", "source_resumes_only_the_recorded_job_account_and_epoch"))


LINKS[("profiles.rs", "add_and_list_write_the_registration")].append(
    ("tests/profiles.rs", "cli_readd_keeps_isolated_logins_without_leaking_into_shared_mode"))
LINKS[("profiles.rs", "computer_login_selection_waits_for_the_server_handshake_and_survives_rollback")].append(
    ("tests/profiles.rs", "old_and_new_assignments_survive_restart_handshake_and_rollback"))
relate("execute/tests", "tests/runner",
       "capacity_after_action_retries_without_input_then_requires_the_original_thread",
       "a_codex_capacity_continuation_resumes_the_thread_that_ran_tools",
       "a_codex_capacity_continuation_never_replaces_a_missing_or_refused_thread",
       "a_cleared_capacity_continuation_never_resurrects_its_session")
relate("drive", "tests/runner", "overload_can_clear_fall_back_or_end_without_server_support",
       "a_model_at_capacity_is_a_limit_before_the_bot_acts_and_a_continuation_after")


relate("drive", "tests/runner", "a_held_inputs_request_cannot_block_the_first_provider_delta",
       "a_slow_inputs_read_does_not_hold_back_the_first_text")
relate("drive", "tests/buffered_finish", "refused_renewal_keeps_the_answer_without_more_goal_or_input_reads",
       "an_answer_that_finished_while_the_computer_slept_is_handed_in_completed_after_the_renewal_is_refused")
relate("drive", "tests/buffered_finish", "refused_inputs_stop_polling_and_renewal_while_output_drains",
       "an_inputs_refusal_heard_before_the_renewer_still_reads_out_the_finished_answer")
relate("drive", "tests/buffered_finish", "partial_output_alone_expires_and_reports_the_loss",
       "a_lost_lease_on_a_model_still_working_ends_the_turn_after_a_short_read")


LINKS[("lanes.rs", "an_older_server_loses_only_the_field_it_refuses")].extend([
    ("tests/runner.rs", "heartbeat_retries_only_the_rejected_capabilities_and_capacity"),
    ("src/supervisor/heartbeat.rs", "backup_stamp_and_capability_holds_expire_independently"),
])


# See docs/capability_crosswalk.md for the exact observations and limits.
masked_frames = "frames_are_kept_both_ways_with_secrets_masked_in_every_form"
relate("capture", "src/turn/capture", "fallback_shares_one_sanitized_timeline", masked_frames)
supplement("capture", "tests/capture", "capture_is_optional_ordered_and_best_effort_across_fallback",
           masked_frames)
relate("capture", "src/turn/capture", "oversized_row_allows_the_ending_and_marker_reserve_is_bounded",
       "a_frame_past_the_cap_is_skipped_and_later_ones_still_fit")

relate("gittests", "tests/parking", "cap_skips_active_tasks_and_preserves_both_versions_and_the_user_stash",
       "the_session_worktree_cap_evicts_the_oldest_idle_checkout_and_restores_its_work")
relate("gittests", "tests/parking", "moved_session_needs_age_assignment_and_open_file_evidence",
       "a_moved_agents_idle_worktrees_go_and_come_back_with_their_work")
relate("gittests", "tests/parking", "low_space_blocks_only_creation_and_empty_directories_do_not_count",
       "opening_or_closing_a_session_keeps_an_unowned_eviction_directory",
       "empty_folders_a_stopped_runner_left_do_not_count_toward_the_session_worktree_cap",
       "no_session_worktree_is_made_under_5_gb_free_but_one_already_made_is_used")
relate("gittests", "tests/parking", "replacement_is_never_overwritten_and_recovery_does_not_replay",
       "a_failed_session_restore_keeps_its_backup_without_replaying_it")
relate("gittests", "tests/parking", "pruning_keeps_local_commits_edits_detached_heads_and_ignored_drafts",
       "a_low_disk_takes_an_open_tasks_idle_worktree_only_when_nothing_in_it_is_unsaved")
relate("gittests", "src/jobs/worktrees/session",
       "interrupted_parking_preserves_live_edits_or_restores_a_missing_tree",
       "an_interrupted_eviction_keeps_the_original_or_restores_from_its_durable_backup")
relate("gittests", "src/jobs/worktrees/session",
       "task_lane_holds_its_checkout_and_rejects_mismatched_identity",
       "an_idle_worktree_stays_when_a_turn_claims_its_task_while_git_is_busy")

native_root = "native_thread_turns_key_on_their_root_and_never_cross_audience_classes"
task_keys = "exact_keys_win_and_shared_public_does_not_inherit_bot"
relate("execute/tests", "tests/legacy_binding", task_keys,
       "session_keys_follow_clients_sessions",
       "a_private_tasks_turns_on_session_bot_never_share_the_bots_shared_thread")
supplement("execute/tests", "tests/legacy_binding", task_keys, native_root)
supplement("execute/tests", "tests/legacy_binding",
           "native_root_adopts_cursor_and_warnings_once_without_editing_shared_rows", native_root,
           "a_session_whose_last_turn_was_cut_off_resumes_and_is_told_to_check_what_it_did")
epoch_reset = "matching_epoch_resumes_but_clear_closes_every_runtime_even_on_lease_loss"
computer_move = "older_key_cannot_cross_a_computer_fence_and_exact_key_must_match_it"
relate("execute/tests", "tests/legacy_binding", epoch_reset,
       "a_chat_clear_resets_its_root_session_and_its_sub_threads_and_not_the_bots_shared_thread")
for evidence in (epoch_reset, computer_move):
    supplement("state", "tests/legacy_binding", evidence,
               "a_session_clear_and_computer_fence_drop_only_affected_threads")
supplement("execute/tests", "tests/legacy_binding", computer_move,
           "a_session_on_a_returning_computer_discards_old_primary_and_fallback_threads")
supplement("execute/tests", "tests/legacy_binding",
           "counterless_claim_keeps_shared_epoch_and_moved_epoch_rejects_exact_resume",
           "a_cleared_capacity_continuation_never_resurrects_its_session")

first_release = "a_release_run_in_a_conversation_with_no_session_keeps_its_thread_for_the_next_turn"
relate("execute/tests", "tests/first_session", "first_release_keeps_the_confirmed_thread_and_prompt_state",
       first_release)
supplement("execute/tests", "tests/managed_fork",
           "first_release_is_saved_and_an_exact_continuation_takes_precedence", first_release)
supplement("execute/tests", "tests/managed_fork",
           "fresh_and_forked_claims_carry_input_without_replacing_the_parent",
           "a_fresh_release_job_in_the_bots_room_starts_a_new_session_and_leaves_the_rooms_own",
           "a_release_job_forks_the_bots_latest_session_and_leaves_the_rooms_own")
supplement("execute/tests", "tests/first_session",
           "a_release_leaves_an_adoptable_legacy_thread_for_the_next_model", native_root,
           "a_release_job_forks_the_bots_latest_session_and_leaves_the_rooms_own")
supplement("execute/tests", "tests/first_session", "stateless_chats_never_acquire_a_release_binding",
           "a_stateless_chat_is_told_apart_by_its_task_not_its_session_key")
lost_continuation = "a_continuation_whose_thread_is_gone_is_held_for_review_without_running"
relate("execute/tests", "tests/runner",
       "capacity_after_action_retries_without_input_then_requires_the_original_thread", lost_continuation)
supplement("execute/tests", "tests/first_session",
           "continuation_takes_priority_and_never_starts_a_missing_thread", lost_continuation)
supplement("execute/tests", "tests/managed_fork",
           "busy_fallback_reopens_only_for_its_job_while_primary_is_limited", source_handoff,
           "a_codex_capacity_continuation_resumes_the_thread_that_ran_tools")
supplement("execute/tests", "tests/first_session",
           "side_sessions_and_source_continuations_ignore_release_flags", source_handoff)
relate("execute/tests", "tests/plan_switch", "only_the_thread_moves_between_admitted_plans "
       "managed_claude_resumes_across_plans_but_never_on_the_operator_login",
       "a_move_to_another_claude_plan_resumes_the_same_session_there")

borrowed = "borrowed_ticket_wakes_idle_claim_and_never_replaces_a_primary"
relate("readiness", "tests/burst_preparation", borrowed, "burst_preparation_reaches_the_heartbeat")
relate("runner", "tests/burst_preparation", borrowed, "burst_preparation_heartbeat_wakes_claim")
supplement("runner", "src/supervisor/burst", "only_string_tickets_wake_claims",
           "burst_preparation_heartbeat_wakes_claim")
burst_ready = "burst_turns_start_only_on_a_checkout_with_nothing_unpushed"
relate("execute/tests", "src/jobs/burst", "unpublished_heads_backup_refs_and_changed_origins_do_not_qualify",
       burst_ready)
supplement("execute/tests", "tests/burst_preparation", borrowed, burst_ready)

managed_inbox = "managed_rewrites_cover_both_versions_and_drain_before_exit"
inbox_pending = "pending_wakes_coalesce_and_closing_refuses_more_work"
inbox_drain = "drain_protocol_drains_at_least_six_and_enforces_hard_cap_and_budget"
supplement("inbox_rewrites", "tests/inbox", managed_inbox, inbox_drain,
           "rejects_invalid_subscriptions_models_and_cli_failures_fail_closed")
supplement("inbox_rewrites", "tests/inbox",
           "hard_cap_invalid_ids_refused_completion_and_missing_login_route", inbox_drain)
relate("inbox_rewrites", "tests/inbox", inbox_pending,
       "wake_while_busy_finishing_triggers_fresh_serial_drain_without_concurrency",
       "claude_logins_poll_triggers_non_blocking_only_on_boolean_true")
relate("inbox_rewrites", "tests/inbox", managed_inbox,
       "claude_token_isolates_env_passes_source_on_stdin_and_cleans_up",
       "claude_login_binds_credentials_file_and_cleans_up_turn_home",
       "codex_app_server_isolates_locks_down_agency_and_cleans_up",
       "codex_fails_closed_on_bad_subs_agency_mismatch_oversize_and_timeout",
       "antigravity_acp_isolates_selects_model_and_cleans_up_legacy_and_unified",
       "antigravity_fails_closed_on_bad_models_permissions_tools_quota_and_timeout")
relate("runner", "tests/inbox", f"{managed_inbox} {inbox_pending}",
       "running_inbox_rewrite_blocks_graceful_exit_and_stops_claiming_new_jobs")

# Presence and order are distinct from negotiating the removal of a named offer.
wire_order = "heartbeat_offers_follow_managed_features_in_wire_order"
computer_offer = "computer_login_needs_server_and_every_live_assignment"
relate("lanes", "tests/runner", f"{wire_order} {computer_offer}",
       "newest_first_lists_every_capability_the_runner_sends")
relate("lanes", "tests/runner", wire_order,
       "an_older_server_can_drop_make_page_without_losing_ordinary_work",
       "the_runner_offers_to_fork_a_session_and_an_older_server_drops_only_that",
       "the_runner_offers_a_fresh_session_and_an_older_server_drops_only_that",
       "a_new_runner_checks_in_with_every_supported_server_and_keeps_what_it_knows")
supplement("lanes", "tests/wire_audit", "synthetic_turns_match_pinned_server_models",
           "a_new_runner_checks_in_with_every_supported_server_and_keeps_what_it_knows")
supplement("runner", "tests/runner", computer_offer,
           "archived_bots_are_not_readiness_candidates_and_a_capacity_refusal_is_recognised")
relate("execute/tests", "tests/runner", "allocation_is_reported_at_the_provider_boundary",
       "lazy_claude_spawn_failure_after_start_acknowledgement_runs_the_fallback")

relate("execute/tests", "tests/cut_steer", "unread_follow_up_survives_either_cut_without_ack",
       "a_follow_up_codex_never_read_is_reported_undelivered_however_its_turn_is_cut_off")
relate("execute/tests", "tests/cut_steer", "late_record_during_either_cut_acks_once_without_resteering",
       "a_follow_up_codex_records_as_its_turn_is_cut_off_is_acknowledged_not_sent_again")

# See docs/assertions_new.md for the observed outcomes and fixture boundaries.
relate("env", "tests/attempt_grant",
       "missing_mismatched_stale_or_disabled_grants_never_start paid_admission_runs_only_the_bound_provider",
       "attempt_credential_requires_the_claims_payer")
supplement("env", "src/turn/grant", "only_subscription_identity_reaches_the_account_selector",
           "attempt_credential_requires_the_claims_payer")
relate("execute/tests", "tests/attempt_grant", "payer_wait_retires_the_claim_even_across_restart",
       "a_paid_turn_returned_at_started_posts_no_completion")
relate("execute/tests", "tests/attempt_grant", "burst_refusal_yields_the_unstarted_turn_and_closes_claims",
       "burst_start_fence_yields_before_the_runner_hears_the_drain")
lazy_spawn = "spawn_failure_after_admission_preserves_the_grant_for_pi"
supplement("execute/tests", "tests/runner", lazy_spawn,
           "lazy_claude_spawn_failure_after_start_acknowledgement_runs_the_fallback")
relate("execute/tests", "tests/runner", lazy_spawn,
       "a_claude_turn_granted_at_its_claim_asks_for_no_start_place_before_started")
warm_call = "only_a_completed_primer_survives_and_close_retires_the_call"
supplement("execute/tests", "tests/voice_resume", warm_call,
           "codex_voice_streams_interrupts_and_resumes_the_call")
supplement("execute/voice", "tests/voice_resume", warm_call,
           "a_call_primer_takes_the_run_header_before_its_warm_up_line")
supplement("execute/tests", "tests/voice_resume", "missing_rollout_requires_a_new_hub_primer",
           "voice_restarts_for_context_and_a_stalled_interrupt_and_meters_the_whole_call")
plan_homes = "managed_connect_and_turn_use_separate_plan_homes"
for check in (plan_homes, "invalid_checks_never_publish_or_release_a_plan"):
    supplement("login_tests", "tests/antigravity_plan", check,
               "an_antigravity_connect_signs_in_on_the_side_and_counts_only_what_agy_accepts")
relate("model_subscriptions", "tests/antigravity_plan", plan_homes,
       "an_antigravity_plan_gets_a_private_home_per_turn_with_the_bots_conversations_and_nothing_else",
       "antigravity_turn_home_stages_unified_and_legacy_slots_and_cleans_up")

login_pages = "live_pages_apply_immediately_and_first_page_jobs_survive_later_errors"
login_journal = "journal_survives_restart_and_only_ack_advances_revision"
login_rotation = "a_refresh_rewrites_the_turns_at_once_and_their_revision_only_when_the_server_answers"
login_limit = "fifty_claude_plans_and_a_chatgpt_plan_fit_the_servers_limit"
relate("claude_login", "tests/claude_login", login_pages, login_limit,
       "a_first_answers_token_is_kept_when_a_later_poll_fails")
supplement("claude_login", "tests/claude_login", login_journal, login_limit)
relate("claude_login", "tests/claude_login", login_journal, "a_kept_refresh_is_whole_and_private")
relate("claude_login", "tests/claude_login",
       f"{login_journal} refused_rotation_requests_resync_without_downgrading_admission", login_rotation)
relate("claude_login", "tests/claude_login", "interrupted_rotation_and_failed_fixtures_preserve_order_on_recovery",
       "a_refresh_counts_only_when_both_tokens_rotated",
       "a_workspace_left_by_a_crash_is_kept_and_sent_never_lost")
relate("claude_login", "tests/claude_login", "usage_projects_local_windows_and_catalogs_with_request_gates",
       "usage_reads_the_week_the_five_hours_and_each_models_week",
       "a_claude_plans_models_are_asked_of_claude_code_with_the_plans_token",
       "a_plan_usage_read_lists_the_plans_codex_models_after_the_catalog_refresh")
shared_poll = "shared_poll_rotates_before_admission_and_wakes_inbox_once"
supplement("claude_login", "tests/managed_login", shared_poll, login_rotation, login_limit)
for check in (shared_poll, "inbox_alone_ignores_rotations_without_boolean_opt_in"):
    supplement("inbox_rewrites", "tests/managed_login", check,
               "claude_logins_poll_triggers_non_blocking_only_on_boolean_true")

plain_probe = "plain_requires_both_slice_and_docker_exclusion"
for check in (plain_probe, "managed_offer_needs_the_hub_signal_and_local_proof",
              "managed_docker_offer_and_memory_gate_reach_job_start"):
    supplement("jobs", "tests/compute_offer", check,
               "plain_job_v2_probes_v1_fallback_and_compose_cleanup_residue_gate")
relate("turn_limits", "tests/compute_offer", f"{plain_probe} lost_scope_fails_before_output_and_replays_the_failure",
       "v2_job_verifies_parent_slice_and_fails_closed")
supplement("lanes", "tests/compute_offer", "unknown_list_retries_without_v2_and_keeps_v1",
           "a_new_runner_checks_in_with_every_supported_server_and_keeps_what_it_knows")
for check in ("startup_completion_survives_two_unavailable_responses",
              "heartbeat_retries_deferred_completion_while_another_turn_is_active"):
    supplement("state", "tests/settlement_recovery", check,
               "the_outbox_numbers_acks_and_finishes_like_the_python_store",
               "recovery_keeps_a_result_saved_after_the_listing")

relate("screen", "tests/screen_offer", "managed_screen_requires_consent_and_closes_on_disable",
       "the_capability_is_offered_only_when_on_and_usable",
       "poll_interval_uses_backstop_only_while_stream_is_live_and_recent")
leased_display = "turn_displays_are_leased_named_and_view_only"
relate("screen", "src/integrations/screen", leased_display,
       "turn_display_flag_and_session_display_parsing_behave_safely",
       "readiness_includes_active_turn_displays_only_when_hub_supports_them")
supplement("screen", "src/integrations/screen", leased_display,
           "concurrent_turns_receive_distinct_displays_and_clean_up_on_drop")
supplement("disk_clean", "tests/disk_cleanup", "published_checkout_keeps_equal_length_late_edit_after_mtime_restore",
           "orphan_data_reclaims_clean_nested_git_and_keeps_dirty_stashed_or_ignored")
relate("worktrees", "src/jobs/worktrees/late", "clean_eligible_checkout_and_registration_are_removed",
       "a_merged_tree_holding_only_files_the_checks_write_is_removed")
relate("worktrees", "src/jobs/worktrees/late", "closed_task_keeps_equal_length_late_edit_with_restored_mtime",
       "an_unstaged_edit_to_a_path_the_merge_changed_is_kept")
supplement("gittests", "src/jobs/worktrees/late", "release_keeps_late_edit_hidden_from_git_status",
           "a_low_disk_takes_an_open_tasks_idle_worktree_only_when_nothing_in_it_is_unsaved")

# In-memory transcript snapshots and adapter events. No file discovery or
# subprocess lifecycle is implied by these spend and token assertions.
claude_meter = "tests/claude_reset"
cold_compact = "saved_checkpoint_recovers_a_cold_compaction_then_expires"
relate("hosts/claude", claude_meter, "warm_reset_prices_only_the_next_reliable_interval",
       "a_new_session_records_what_it_reports")
relate("hosts/claude", claude_meter, cold_compact,
       "a_resumed_session_records_only_what_this_turn_spent")
relate("hosts/claude", claude_meter, "fork_uses_the_parent_once_then_resumes_its_own_session",
       "a_fork_records_only_what_it_spent_past_its_source")
relate("hosts/claude", claude_meter,
       "cold_resume_and_fork_have_no_assumed_starting_balance "
       "corrupt_or_inconsistent_checkpoint_never_falls_back_to_old_spend "
       "model_rollbacks_cannot_be_hidden_by_other_growth",
       "an_unknown_start_leaves_the_cost_to_the_server_never_the_session_total")
relate("hosts/claude", claude_meter,
       f"{cold_compact} compact_recovers_zero_usage_from_model_growth_across_a_warm_turn",
       "a_compaction_counts_its_summary_from_the_session_count")
relate("hosts/claude", claude_meter,
       "newest_checkpoint_wins_across_large_rows_and_unrelated_mentions "
       "absent_checkpoint_means_zero_only_for_a_complete_transcript",
       "the_last_cost_state_is_read_back_across_chunks")
relate("hosts/claude", claude_meter, "empty_result_settles_only_new_requests_and_a_reset_taints_the_turn",
       "a_step_a_steer_cut_short_keeps_the_tokens_its_stream_reported",
       "each_model_request_is_counted_once_with_its_final_output")
relate("hosts/claude", claude_meter, "interrupted_request_invalidates_only_the_unknown_cache_split",
       "a_request_no_result_followed_keeps_its_tokens_and_leaves_the_cost_unknown",
       "a_resumed_turns_unsettled_cache_writes_leave_the_one_hour_split_unreported",
       "one_hour_cache_writes_are_reported_from_the_results_split")

# Pi re-prompts unused input. The managed test crosses a turn boundary.
# A duplicate receipt after reuse does not exercise a first reply racing reuse.
pi_queued = "a_message_for_a_running_turn_is_a_steer_and_one_pi_had_not_used_runs_on_in_the_same_turn"
supplement("hosts/pi", "tests/pi_settlement", "only_the_last_queue_snapshot_runs_in_order_with_all_nonempty_values",
           pi_queued)
supplement("hosts/pi", "tests/runner", "pi_acknowledges_only_a_consumed_input_or_an_accepted_second_prompt",
           pi_queued)
pi_abort = "steer_failure_during_stop_does_not_swallow_the_abort"
relate("hosts/pi", "tests/pi_settlement", pi_abort,
       "an_interrupted_turn_is_aborted_and_its_pi_stays_up")
supplement("hosts/pi", "tests/pi_settlement", pi_abort,
           "a_stop_clears_pis_queue_before_its_abort_so_no_queued_steer_starts_a_turn")

batch_carry = "a_refused_steer_carries_the_remainder_of_the_batch_in_delivery_order"
relate("drive", "tests/runner", batch_carry,
       "an_input_carried_once_is_never_steered_into_a_later_turn")
supplement("drive", "tests/runner", batch_carry,
           "a_follow_up_codex_dropped_as_its_turn_ended_is_carried_into_the_next_turn",
           "a_follow_up_codex_records_is_acknowledged_once")
supplement("drive", "tests/cut_steer", "unread_follow_up_survives_either_cut_without_ack",
           "a_follow_up_a_stop_drops_before_codex_records_it_is_not_counted_delivered")
supplement("drive", "tests/cut_steer", "late_record_during_either_cut_acks_once_without_resteering",
           "a_follow_up_codex_records_is_acknowledged_once")
supplement("execute/tests", "tests/cut_steer", "late_read_survives_an_absent_ack_route_and_a_retried_ack",
           "a_follow_up_codex_records_as_its_turn_is_cut_off_is_acknowledged_not_sent_again")
# Startup recovers an interrupted attempt and skips synced results. Including
# unread IDs after abrupt death extends the pin's live interruption behavior.
supplement("state", "tests/input_recovery", "restart_carries_accepted_unread_input_exactly_once",
           "recovery_keeps_a_result_saved_after_the_listing")

for check in ("wheel_cache_rechecks_bytes_after_planning_even_if_size_and_mtime_match",
              "wheel_cache_requires_the_exact_member_and_never_exempts_browser_or_key_files",
              "wheel_cache_hashes_raw_bytes_and_requires_bounded_metadata"):
    supplement("disk_clean", "tests/disk_cleanup", check,
               "cache_reclaims_checksum_verified_package_files_and_protects_signins")
installed = "temp_checkouts_and_standalone_virtual_envs_with_installed_packages_go"
relate("disk_clean", "tests/disk_cleanup", "temporary_packages_require_membership_in_the_nearest_installation",
       installed,
       "package_shaped_directories_do_not_exempt_auth_json",
       "an_auth_file_missing_from_the_wheel_record_keeps_the_environment",
       "a_copied_profile_inside_node_modules_keeps_the_checkout")
supplement("disk_clean", "tests/disk_cleanup", "temporary_wheel_membership_cannot_override_a_bad_digest_or_late_edit",
           installed)


relate("drive", "tests/runner", "managed_completion_excludes_progress_and_obsolete_tool_preambles",
       "a_progress_line_is_shown_but_never_becomes_the_turns_reply",
       "a_tool_call_discards_the_candidate_and_only_the_latest_text_can_be_the_reply")
relate("drive", "tests/turn_poll", "live_stream_scopes_work_coalesces_a_burst_and_retries_a_failed_read",
       "an_idle_turn_with_the_stream_up_asks_once_then_only_on_a_notice_for_its_own_bot",
       "a_burst_of_notices_for_the_bot_costs_at_most_one_ask_a_second",
       "an_ask_the_hub_failed_is_asked_again_at_the_next_step")
relate("drive", "src/turn/inputs", "notices_coalesce_but_failures_and_disconnects_retry_next_step",
       "an_idle_turn_with_the_stream_down_asks_every_second_as_before",
       "a_missed_notice_is_caught_by_the_recovery_check")

acp_selection = "tests/acp_selection"
acp_recover = "recovery_requires_provider_evidence_for_both_choices_and_stops_on_drift"
acp_unconfirmed = "a_resumed_conversation_whose_effort_agy_does_not_confirm_is_never_prompted"
acp_refused = "a_refused_model_on_a_conversation_resumed_without_options_ends_its_process"
relate("hosts/antigravity", acp_selection, acp_recover, acp_unconfirmed)
relate("hosts/antigravity", acp_selection,
       "refused_selection_preserves_failure_details_and_reopens_on_the_saved_id", acp_refused)
supplement("hosts/antigravity", acp_selection, acp_recover,
           "a_model_agy_takes_without_naming_its_options_does_not_run_on_a_guessed_effort")
supplement("hosts/antigravity", acp_selection,
           "managed_selection_failure_retires_the_worker_and_preserves_the_binding",
           acp_refused, acp_unconfirmed)
for selection_case in ("an_untyped_resume_cannot_skip_discovery_and_legacy_model_can_confirm_both",
                       "a_bare_model_change_is_usable_only_when_the_resume_listed_its_choices"):
    supplement("hosts/antigravity", acp_selection, selection_case,
               "a_conversation_resumed_without_its_options_still_runs_on_the_bots_model_and_effort")

kept_tests = "src/jobs/worktrees/kept/tests"
relate("worktrees", kept_tests, "only_ascii_timestamp_directories_count",
       "a_kept_folder_named_with_non_ascii_digits_is_skipped_without_a_panic")
relate("worktrees", kept_tests, "long_names_keep_distinct_paths_and_the_note_fits",
       "two_long_checkout_names_that_share_their_start_never_share_kept_folders")
relate("worktrees", kept_tests, "literal_hash_lookalike_cannot_claim_an_encoded_folder",
       "a_short_checkout_named_like_a_long_ones_kept_name_never_shares_its_kept_folders")
relate("worktrees", kept_tests, "health_delimiters_and_unicode_are_encoded",
       "a_kept_name_never_holds_the_separator_health_reads_the_note_by")
relate("worktrees", "tests/kept_names", "rebuildable_ancestor_blocks_restore_before_any_move",
       "a_checkout_inside_a_rebuildable_folder_is_not_moved_aside")


window_cases = "tests/codex_windows"
model_limit = "model_exhaustion_and_incomplete_readings_leave_login_windows_intact"
relate("hosts/codex", window_cases, model_limit,
       "a_per_model_codex_limit_does_not_hold_the_plan",
       "a_partial_codex_update_keeps_the_other_windows_figure")
relate("hosts/codex_limits", window_cases, model_limit,
       "a_model_snapshot_leaves_the_plans_as_it_was")
relate("hosts/codex", "src/providers/codex/windows",
       "parked_pipe_merges_updates_without_marking_them_delivered",
       "a_reading_that_came_while_parked_is_delivered_when_it_repeats")
relate("hosts/codex", window_cases,
       "first_notification_after_turn_start_replays_even_a_dropped_reading_once",
       "each_turn_gets_the_plans_windows_again_after_a_consumer_dropped_them")
supplement("hosts/codex_limits", window_cases,
           "omitted_positions_survive_and_explicit_nulls_clear_the_snapshot",
           "a_partial_snapshot_keeps_each_field_it_leaves_out")
relate("hosts/codex_limits", window_cases,
       "only_changes_to_projected_windows_count_as_new_readings",
       "a_window_with_no_length_takes_its_positions")

relate("disk_clean", "src/disk_cleanup/folders", "strongest_retention_reason_wins_in_any_row_order",
       "folder_states_rank_running_over_kept_over_open_over_closed")
relate("disk_clean", "tests/disk_cleanup",
       "active_parent_subtask_reviewer_and_main_lane_protect_their_folders",
       "a_subtask_turn_running_in_its_parents_lane_keeps_the_subtasks_folder")
relate("disk_clean", "tests/disk_cleanup", "cli_lock_on_a_sibling_blocks_removal_until_released",
       "a_hub_cli_step_on_any_link_in_the_folder_keeps_it")


relate("drive", "tests/runner", "a_held_input_returning_after_the_reply_and_stop_is_carried_once",
       "an_input_read_while_the_turn_ends_is_kept_and_starts_nothing_after_a_stop")


settings_checks = "tests/claude_settings"
claude_settings = "resumed_turn_combines_style_memory_and_summaries_with_environment_window"
relate("hosts/claude", settings_checks,
       f"stateless_turn_disables_memory_and_omits_default_style {claude_settings} memory_and_style_are_independent_on_fork",
       "the_output_style_goes_in_the_one_settings_flag_beside_auto_memory_and_default_adds_none")
relate("hosts/claude", settings_checks, claude_settings,
       "auto_memory_is_on_in_the_repository_and_claude_compacts_at_the_turns_compact_at")
relate("hosts/claude", settings_checks, "compact_at_only_overrides_the_environment_for_positive_counts",
       "claude_gets_the_compact_at_it_is_given_and_none_when_it_is_given_none")
relate("hosts/claude", "tests/mcp_launch", "claude_argv_preserves_placeholders_and_obeys_managed_policy",
       "a_turn_starts_claude_with_its_compact_at")
relate("hosts/claude", "tests/claude_progress",
       "progress_precedes_the_early_call_and_never_becomes_the_answer progress_is_scoped_to_adjacent_blocks_on_supported_models",
       "on_claude_5_1_and_later_the_thinking_before_a_tool_call_shows_as_a_progress_line",
       "a_call_reported_early_still_follows_the_line_that_introduces_it")
relate("hosts/claude", "tests/claude_progress",
       "streamed_call_can_gain_a_label_once_and_never_reopen",
       "a_call_is_reported_as_the_model_starts_writing_it_and_once_more_only_with_what_its_input_adds")
relate("hosts/claude", "tests/claude_progress",
       "thinking_signals_are_empty_and_new_blocks_restart_the_interval",
       "a_thinking_model_says_it_thinks_at_most_every_few_seconds_and_never_what")


pressure_checks = "tests/pressure_recheck"
wait_ack = "acknowledged_fallback_keeps_its_slot_and_waits_locally"
stop_ack = "stop_during_acknowledged_cold_start_prevents_a_spawn"
allocated = "allocated_primary_and_fallback_retry_without_a_memory_wait"
relate("execute/tests", pressure_checks, f"{wait_ack} {stop_ack}",
       "acknowledged_unallocated_fallback_waits_only_on_local_memory",
       "lazy_claude_checks_memory_after_waiting_for_cold_start_until_it_really_spawns")
relate("execute/tests", pressure_checks,
       f"{allocated} allocated_primary_and_fallback_keep_their_permit_through_completion",
       "execute_holds_its_claim_when_memory_rises_after_primary_harness_start",
       "execute_holds_its_claim_when_memory_rises_after_fallback_harness_start")
relate("execute/tests", pressure_checks,
       f"{allocated} pressure_during_grant_releases_the_slot_and_honors_stop",
       "fallback_start_waits_again_when_pressure_arrives_after_its_grant")

publication_cases = "src/jobs/worktrees/memory/publication/tests"
relate("gittests", publication_cases, "dirty_memory_retries_a_rejected_push_without_stashing",
       "a_dirty_checkout_still_catches_up_pushes_its_memory_commit_and_keeps_its_edit")
relate("gittests", publication_cases, "dirty_catch_up_keeps_an_ignored_file_newly_tracked_by_main",
       "a_dirty_catch_up_never_overwrites_an_ignored_local_file_the_upstream_now_tracks")
relate("gittests", publication_cases, "dirty_catch_up_names_staged_paths_and_keeps_both_versions",
       "a_catch_up_held_by_staged_changes_names_them_and_merges_nothing")


managed_cap = "only_a_saved_primary_can_yield_while_inputs_are_unanswered"
supplement("execute/tests", "tests/drain_pending", managed_cap,
           "drain_caps_a_midturn_worker_and_keeps_its_session_for_the_queued_continuation",
           "drain_cap_holds_a_stateless_chat_for_review_since_it_keeps_no_session")
relate("execute/tests", "tests/drain_pending", managed_cap,
       "drain_cap_holds_a_fallback_turn_for_review_since_its_side_session_is_never_kept",
       "drain_cap_holds_a_run_beside_the_saved_session_for_review_since_its_thread_is_not_kept")
relate("drain", "src/drain", "update_override_covers_both_session_types_and_leaves_stop_independent",
       "a_computers_own_limit_covers_every_running_turn",
       "a_container_stop_has_its_own_five_minutes_whatever_drain_timeout_says")
relate("drain", "src/drain", "independent_stop_survives_update_failure_and_refused_starts",
       "a_container_stop_keeps_its_deadline_whatever_an_update_does",
       "start_boundary_and_deadline_survive_repeat_drain_and_update_failure",
       "an_update_stops_a_running_turn_after_five_minutes_and_one_it_cannot_resume_after_twenty")
relate("drain", "src/drain", "stale_shorter_and_duplicate_grants_do_not_move_the_deadline",
       "burst_deadline_survives_a_lost_stale_or_shorter_reply")


pi_compact = "tests/pi_compaction"
relate("hosts/pi", pi_compact, "gateway_fallback_uses_its_own_limits_and_reserve_bounds",
       "compact_at_is_the_windows_room_for_pi_within_its_floor_and_default")
relate("hosts/pi", pi_compact, "gateway_settings_and_catalog_share_the_selected_window",
       "a_gateway_turn_compacts_at_compact_at_and_keeps_its_retry_and_shell_settings",
       "a_gateway_model_takes_images_only_where_the_server_says_it_reads_them")
relate("hosts/pi", pi_compact, "openrouter_defers_to_pi_even_with_gateway_metadata",
       "an_openrouter_turn_keeps_pis_compaction_until_its_model_has_a_known_window")
relate("hosts/pi", pi_compact, "an_empty_or_failed_automatic_result_does_not_mark_the_thread",
       "a_compaction_with_a_result_marks_the_turn_and_one_that_failed_or_aborted_does_not")
relate("hosts/pi", pi_compact, "automatic_compaction_is_reported_once_after_the_turn_ends",
       "a_turn_that_compacts_the_session_is_recorded_for_its_thread_once")
supplement("hosts/pi", pi_compact, "manual_estimates_and_compaction_notices_are_consumed_independently",
           "compact_is_pis_compact_and_ends_at_its_compaction_end")

browser_verbs = "src/integrations/browser/tests"
relate("browser/verbs", browser_verbs, "browser_limits_measure_encoded_images_decoded_files_and_unicode",
       "browser_limits_match_the_hub")
relate("browser/verbs", browser_verbs, "references_keys_names_and_click_targets",
       "refs_keys_and_names_are_read_the_way_a_bot_writes_them")
relate("browser/verbs", browser_verbs, "downloads_follow_the_session",
       "the_newest_finished_download_is_found_and_a_running_one_waited_for")

model_link = "managed_model_fixture_requires_selection_and_stops_on_removal"
relate("model_exit/tests", "tests/model_fixture", model_link,
       "only_allowed_provider_response_headers_are_forwarded",
       "model_exit_rechecks_wire_authority_path_method_and_framing_at_the_exit")
supplement("model_exit/tests", "tests/model_fixture", model_link,
           "model_exit_swaps_headers_and_streams_only_completed_responses",
           "codex_exit_tracks_inference_and_compaction_but_refuses_all_other_requests",
           "claude_message_targets_allow_only_the_exact_beta_query")
relate("model_exit/tests", "src/integrations/model_exit/wire",
       "model_requests_require_a_single_identity_and_explicit_bounded_length",
       "request_with_content_encoding_is_rejected_before_forwarding",
       "model_exit_caps_the_body_at_32_mib_including_on_the_wire")


relate("browser_exit", "tests/model_fixture",
       "managed_browser_selection_reads_only_fixed_pages_and_cancels_pending_reads",
       "an_open_names_a_tunnel_and_a_one_use_ticket")

retired = "src/jobs/worktrees/retired/tests"
relate("worktrees", retired, "published_history_advances_a_compatible_local_branch "
       "separate_local_work_blocks_registration_until_a_snapshot_joins_it",
       "retired_recovery_fetches_published_history_and_rejects_separate_local_work")
relate("worktrees", retired, "missing_source_ignores_a_stale_fetch_and_local_tip_on_replay "
       "fallback_must_be_new_and_match_the_record",
       "retired_recovery_missing_origin_branch_uses_a_new_default_branch")
relate("worktrees", retired, "rewritten_or_incomplete_reports_leave_the_branch_absent",
       "retired_recovery_refuses_origin_history_without_the_published_head",
       "retired_recovery_checks_the_computer_head_when_the_push_report_is_older")
relate("drive", "tests/goal_drain",
       "repeated_updates_yield_the_same_active_goal_until_the_continuation_finishes",
       "drain_keeps_a_native_goal_active_for_its_continuation")
agy_turn = "tests/agy_usage"
relate("hosts/antigravity", agy_turn, "newest_prompt_decides_in_both_orders_and_usage_is_per_turn",
       "usage_counts_read_as_python_int_reads_them_in_an_answer_and_across_steers")
relate("hosts/antigravity", agy_turn, "mask_complete_question_and_diagnostics_before_character_limits",
       "a_question_is_redacted_whole_before_it_is_shortened")
relate("hosts/antigravity", agy_turn, "only_an_optional_missing_session_may_be_replaced",
       "a_turn_that_must_continue_its_conversation_stops_rather_than_start_another",
       "a_conversation_agy_did_not_resume_is_replaced_and_the_turn_runs_once")
relate("hosts/antigravity", "tests/acp_selection",
       "managed_selection_failure_retires_the_worker_and_preserves_the_binding",
       "a_conversation_agy_did_not_resume_is_given_everything_when_there_is_more",
       "a_replacement_refused_before_any_work_keeps_the_saved_record")
relate("hosts/antigravity", agy_turn, "resume_never_replaces_auth_or_google_transport_failures",
       "signed_out_ignores_oauth_network_and_dns_errors")
relate("hosts/antigravity", agy_turn, "newest_rpc_error_waits_for_earlier_answers_and_exposes_only_safe_details",
       "a_quota_error_sent_as_json_keeps_its_reset")
relate("hosts/antigravity", agy_turn, "work_or_success_commits_a_replacement_even_if_the_prior_id_was_lost",
       "a_new_threads_conversation_is_kept_only_once_the_model_worked_or_the_turn_succeeded")

relate("drive", "src/turn/observations",
       "reply_clock_and_listed_requests_follow_provider_evidence",
       "first_text_is_the_replys_own_words_and_model_calls_are_the_listed_requests")
supplement("drive", "tests/flight", "the_hub_feature_and_the_local_writer_are_independent",
           "first_text_is_the_replys_own_words_and_model_calls_are_the_listed_requests")

supplement("execute/tests","tests/cut_steer",
           "unanswered_second_poll_preserves_the_accepted_steer_across_update",
           "a_follow_up_codex_never_read_is_reported_undelivered_however_its_turn_is_cut_off",
           "a_follow_up_codex_records_as_its_turn_is_cut_off_is_acknowledged_not_sent_again")

codex_frames = "src/providers/codex/frames"
relate("hosts/codex", codex_frames, "server_request_ids_never_consume_the_clients_pending_response",
       "each_server_request_gets_a_deliberate_answer",
       "a_server_request_is_answered_on_its_own_id")
relate("hosts/codex", codex_frames, "only_an_unwritable_turn_returns_a_refused_steer_to_the_queue",
       "a_steer_into_a_turn_that_just_ended_is_refused_not_failed")
relate("hosts/codex", codex_frames, "thread_options_and_turn_mode_are_consistent_on_start_resume_and_fork",
       "a_thread_gets_the_bots_verbosity_and_none_on_default")
relate("hosts/codex", codex_frames, "only_the_first_valid_parent_turn_announces_the_thread",
       "a_thread_is_confirmed_by_its_first_turn_not_by_thread_start")
relate("hosts/codex", codex_frames, "explicit_skill_inputs_are_counted_once_per_item_and_only_by_name",
       "only_a_skill_input_item_counts_as_a_skill_use")
relate("hosts/codex", codex_frames, "staged_company_directory_goes_only_to_the_root_request",
       "company_skills_are_a_root_of_the_runners_own_never_codex_home")
relate("hosts/codex", codex_frames, "warm_root_changes_and_removal_precede_the_next_input",
       "a_turns_own_company_skills_folder_keeps_the_app_server_and_is_given_to_it")

claude_tasks = "tests/claude_background"
relate("hosts/claude", "tests/runner", "claude_reads_a_hub_follow_up_before_background_completion",
       "a_follow_up_is_answered_while_background_work_runs")
relate("hosts/claude", claude_tasks, "either_the_snapshot_or_the_result_can_complete_an_answer",
       "the_turn_ends_when_its_background_work_does")
relate("hosts/claude", claude_tasks, "a_resume_notice_cannot_answer_the_prompt_or_charge_the_turn",
       "a_resumed_sessions_empty_result_before_the_prompt_is_not_the_answer")
relate("hosts/claude", claude_tasks, "a_steer_moves_only_open_main_agents_and_notifications_end_them_once",
       "a_subagent_a_steer_moved_runs_on_until_it_ends_and_keeps_its_failure")
relate("hosts/claude", claude_tasks, "only_a_provider_notice_blocks_steers_and_model_work_reopens_input",
       "a_steer_after_a_limit_notice_waits_for_the_next_turn")

sidecar = "src/follow/races"
relate("follow", sidecar, "late_checks_preserve_launch_and_reinstate_a_lost_restart",
       "a_docker_restart_seen_by_a_stale_check_still_holds_claims",
       "a_check_that_ends_after_the_update_started_leaves_it_running")
relate("follow", sidecar, "a_timeout_cannot_cancel_a_newer_drain_or_launch",
       "a_drain_timeout_never_clears_a_newer_pending_update")
relate("follow", sidecar, "main_check_delays_idle_launch_and_docker_skips_busy_timeout",
       "a_release_update_waits_for_a_check_of_main_to_end_before_it_starts")
relate("follow", sidecar, "only_the_named_outcome_ends_a_hold_across_restart",
       "a_docker_runner_holds_work_until_the_updater_reports_how_an_unsettled_update_ended")
relate("follow", sidecar, "failed_save_retries_and_bad_or_unremovable_holds_stay_closed",
       "a_docker_hold_that_cannot_be_saved_or_read_still_holds")
relate("follow", sidecar, "no_hold_keeps_claims_open_on_unavailable_or_failed_sidecar",
       "a_docker_runner_whose_updater_does_not_answer_keeps_claiming")

departed_sessions = "src/jobs/worktrees/session/departed/tests"
relate("sessions", departed_sessions, "fresh_answers_and_live_holds_protect_sessions_across_batches "
       "managed_departure_uses_only_the_normal_assignment_poll",
       "low_disk_and_wake_evict_departed_bot_worktrees_in_batches")
relate("disk_clean", "tests/disk_cleanup",
       "departed_checkout_rechecks_assignment_open_path_and_git_lock_before_removal",
       "a_departed_bot_that_returns_or_starts_a_git_step_during_the_check_keeps_its_checkout")
relate("execute/tests","tests/drain_start",
       "restart_returns_pending_places_but_waits_for_the_start_decision",
       "planned_drain_resolves_the_in_flight_start_before_deciding_to_hand_back",
       "drain_execute_returns_workers_waiting_for_initial_or_renewed_start_places")

prompt_facts = "tests/prompt_facts"
relate("prompt", prompt_facts, "current_sender_and_message_identify_work_even_when_rules_are_held",
       "a_persons_ask_is_filed_for_them_from_their_message_and_a_bots_is_not")
relate("prompt", prompt_facts, "page_references_preserve_attribution_and_quote_only_pointer_fields",
       "every_goals_message_from_a_person_gets_the_card_hint_and_a_bots_does_not",
       "the_page_a_message_names_is_quoted_as_data_never_as_instructions",
       "a_turn_from_the_ask_panel_names_the_page_it_was_asked_from")
relate("prompt", prompt_facts, "current_updates_and_spoken_instructions_survive_a_short_prompt",
       "only_a_turn_from_the_updates_chat_carries_the_updates_it_was_handed",
       "this_turns_own_lines_are_never_taken_for_standing_ones")
relate("prompt", prompt_facts, "checkpoints_follow_the_active_task_and_session",
       "resumed_task_models_receive_the_current_checkpoint_without_changing_bot_lane_prompts")
relate("prompt", prompt_facts, "stateless_checkout_keeps_branch_and_sync_facts_without_persistence_advice",
       "a_stateless_bot_is_told_to_keep_no_memory_and_is_pointed_at_neither_memory_nor_state")
relate("prompt", prompt_facts, "page_creation_uses_the_supplied_request_in_scratch_only",
       "make_page_prompt_uses_normal_rights_and_request_scratch",
       "a_make_page_turn_keeps_its_run_header_at_its_tail")
relate("prompt", "src/services/prompts/facts", "editable_material_is_excluded_from_guidance",
       "standing_lines_leave_editable_data_in_the_turn_text",
       "every_turn_is_told_to_act_on_reversible_steps")

memory_cases = "src/jobs/worktrees/memory/tests"
relate("gittests", "src/jobs/worktrees/memory/lane",
       "task_lane_replays_two_commits_retries_a_race_and_keeps_the_run",
       "a_task_lane_commits_its_memory_stamps_its_run_and_lands_beside_the_other_lanes")
relate("gittests", memory_cases, "stateless_session_publishes_task_work_but_never_stages_its_memory",
       "a_stateless_task_lane_commits_no_memory_and_leaves_what_it_wrote_in_memory_as_it_is")
relate("gittests", memory_cases, "staged_session_publishes_only_memory_without_losing_the_index "
       "staged_memory_retry_preserves_the_base_index_and_working_copy",
       "a_memory_commit_takes_only_the_memory_folders_and_leaves_other_staged_changes_staged",
       "a_memory_pass_keeps_a_file_staged_in_one_version_and_edited_in_another")
relate("gittests", memory_cases, "memory_pass_discards_its_commits_and_edits_without_reusing_a_task",
       "a_memory_pass_checkout_drops_its_edits_and_commits_and_leaves_main_alone",
       "a_memory_pass_with_nothing_changed_discards_nothing_and_says_so")
relate("gittests", "src/jobs/worktrees/memory/publication/tests",
       "memory_notes_keep_both_appends_but_state_conflicts_stay_local",
       "memory_notes_both_checkouts_added_to_keep_both_sides_and_push")

for case, checks in {
    "a_check_that_ends_after_the_update_started_leaves_it_running":
        ["delayed_idle_cannot_reopen_an_accepted_launch"],
    "a_docker_restart_seen_by_a_stale_check_still_holds_claims":
        ["late_restart_survives_a_lost_reply_and_policy_restart",
         "queued_terminal_cannot_clear_a_later_restart_on_refusal"],
    "a_drain_timeout_never_clears_a_newer_pending_update":
        ["replacement_has_its_own_drain_and_stale_checks_cannot_restart_it",
         "refusal_preserves_latest_replacement_and_original_cooldown"],
    "a_live_updater_holds_even_with_stale_status_or_a_new_target_and_a_dead_one_can_retry":
        ["failed_post_cannot_erase_a_live_replacement_status",
         "idle_rechecks_saved_holds_before_posting"],
    "unfinished_drains_release_claims_on_the_short_schedule_and_reset_after_a_new_release":
        ["unwritable_deferral_retains_the_retry_deadline_until_repaired"],
}.items():
    for check in checks:
        supplement("follow", "tests/follow_races", check, case)

readiness_cases = "tests/readiness_rows"
relate("readiness", readiness_cases, "worst_used_login_does_not_own_the_computers_windows_or_key",
       "the_own_logins_windows_stay_on_a_computer_whose_worst_row_is_a_named_profile",
       "the_own_logins_key_source_stays_whichever_row_is_shown")
relate("readiness", readiness_cases, "named_default_and_folder_failure_follow_the_negotiated_login",
       "computer_login_named_default_publishes_its_windows_and_folder_problem")
relate("readiness", readiness_cases, "subscription_usage_survives_missing_login_and_coverage_is_per_bot",
       "a_plans_windows_go_up_from_a_computer_not_signed_in_itself")
supplement("readiness", readiness_cases, "subscription_usage_survives_missing_login_and_coverage_is_per_bot",
           "a_bot_a_subscription_signs_in_reads_signed_in_and_one_without_it_still_reads_missing")
relate("readiness", readiness_cases, "pi_grants_and_refusals_are_scoped_to_their_bot",
       "a_bot_key_runtime_is_ready_per_bot_by_its_own_grant",
       "a_refused_bot_key_is_a_problem_for_that_bot_and_not_for_the_others_on_its_runtime")
relate("readiness", readiness_cases, "frozen_probe_uses_latest_account_only_while_ready",
       "a_composed_row_shows_the_account_read_last_not_the_one_the_probe_stored",
       "a_row_that_is_not_ready_shows_no_account")
relate("readiness", readiness_cases, "managed_post_separates_profiles_and_includes_distinct_guest_logins",
       "relationship_worker_is_ready_without_a_checkout")

for source, cases in {
    "src/providers/acp/diagnostics": [
        "listing_a_turns_secrets_builds_no_masker",
        "a_token_inside_tico_github_tokens_is_listed",
        "both_github_token_formats_are_masked_in_gits_words"],
    "src/redaction": ["many_secrets_noted_at_once_are_all_hidden_after_one_build"],
    "src/redaction/patterns": ["a_masker_over_long_secrets_is_a_contiguous_nfa_not_a_dfa"],
    "tests/redaction_cases": [
        "each_shared_encoded_case_is_masked_or_left_out_and_logs_show_the_mark",
        "a_secret_is_masked_in_every_form_and_short_or_common_values_are_not",
        "a_secret_inside_a_nested_string_is_masked_and_a_value_without_one_comes_back_as_it_was",
        "a_typed_code_is_masked_as_a_whole_number_only",
        "browser_values_include_codes_without_changing_their_text_matching",
        "a_short_login_value_is_masked_and_other_short_secrets_are_not",
        "secrets_that_begin_alike_are_each_masked_whole_and_a_near_miss_is_left",
        "whole_secrets_are_found_exactly_as_one_automaton_over_every_byte_finds_them",
        "a_non_ascii_secret_in_utf16_bytes_is_masked_before_decoding",
        "a_utf16_file_whose_first_nul_is_late_is_left_out_in_both_byte_orders",
        "a_50_mb_file_is_scanned_and_rewritten_across_chunk_boundaries"],
}.items():
    for case in cases:
        relate("redact", source, case, case)
supplement("hosts/antigravity", "tests/redaction_cases",
           "acp_masks_an_encoded_marker_before_trimming_the_question",
           "a_question_is_redacted_whole_before_it_is_shortened")
supplement("watchers", "tests/redaction_cases",
           "watcher_masks_before_the_byte_limit_and_event_extraction",
           "a_run_reports_events_without_secrets_and_a_refused_report_rolls_the_state_back")

fragments = "src/turn/fragments"
relate("drive", fragments, "all_metadata_and_controls_separate_adjacent_words",
       "adjacent_text_fragments_are_kept_as_one_row_and_nothing_else_is_joined")
supplement("drive", "tests/runner", "four_concurrent_provider_processes_and_upload_retry",
           "adjacent_text_fragments_are_kept_as_one_row_and_nothing_else_is_joined")
relate("drive", fragments, "join_boundary_counts_bytes_without_splitting_unicode",
       "joined_text_stops_at_its_byte_cap")
relate("drive", "tests/runner", "four_concurrent_provider_processes_and_upload_retry",
       "a_fragment_waits_for_the_fragments_behind_it_but_not_past_other_output")

memory_admission = "tests/memory_admission"
relate("execute/tests", memory_admission, "legacy_renews_through_the_hold_and_recovers_without_a_grant "
       "legacy_missing_reading_allows_a_held_claim_to_start legacy_stop_interrupts_a_held_claim_without_starting",
       "memory_pressure_holds_legacy_starts_and_a_stop_still_wins")
relate("execute/tests", memory_admission, "macos_bypasses_both_linux_holds_before_reacquiring",
       "macos_memory_never_parks_a_turn_even_with_a_previous_hold")
supplement("execute/tests", "src/perf", "admission_uses_native_platform_for_an_unlabelled_fixture",
           "macos_memory_never_parks_a_turn_even_with_a_previous_hold")
supplement("execute/tests", memory_admission, "psi_waits_report_memory_and_clear_below_five",
           "linux_psi_at_10_holds_start_below_85_mem_and_clears_below_5")
for check in ["recovery_replaces_the_original_reservation_after_two_memory_waits",
              "reporting_a_hold_returns_only_the_unallocated_permit"]:
    supplement("execute/tests", memory_admission, check,
               "memory_pressure_parks_a_granted_start_until_memory_recovers")

agy_sessions = "tests/agy_sessions"
relate("hosts/antigravity", agy_sessions,
       "managed_settings_changes_resume_cold_and_broken_steps_require_new_history",
       "a_new_process_resumes_the_conversation_on_any_effort",
       "a_new_model_or_effort_is_never_run_in_a_process_kept_on_another",
       "a_thread_whose_conversation_has_a_broken_thinking_signature_goes_on_in_a_new_one_told_everything",
       "a_broken_signature_agy_logs_before_going_silent_still_lets_the_conversation_go",
       "an_error_the_session_log_records_fails_the_turn_agy_ended_as_an_answer")
relate("hosts/antigravity", agy_sessions, "folder_delivery_requires_an_advertised_capability_on_every_open",
       "an_agy_that_takes_no_folders_is_sent_none")
supplement("hosts/antigravity", "src/providers/acp/steps",
           "only_a_new_final_error_can_invalidate_the_conversation",
           "an_error_the_session_log_records_fails_the_turn_agy_ended_as_an_answer")
supplement("hosts/antigravity", agy_sessions, "a_partial_replacement_retains_history_until_a_successful_turn",
           "a_thread_whose_conversation_has_a_broken_thinking_signature_goes_on_in_a_new_one_told_everything")

relate("worktrees", "src/jobs/worktrees/merge_tree", "accept_only_complete_trees_written_by_git",
       "the_merge_result_tree_is_read_only_when_git_wrote_one")
supplement("worktrees", "src/jobs/worktrees/late", "malformed_replay_keeps_the_open_merge_and_index_bytes",
           "the_merge_result_tree_is_read_only_when_git_wrote_one")
conflicts = "tests/git_recovery/conflict_preservation"
supplement("worktrees", conflicts, "only_safe_unrelated_edits_are_saved_with_the_task_side",
           "a_mid_merge_tree_with_untouched_conflicts_is_saved_and_removed")
relate("worktrees", conflicts, "missing_side_and_recreated_deletion_keep_the_merge",
       "a_modify_delete_conflict_without_markers_is_kept")
relate("worktrees", conflicts, "release_and_overlapping_operations_never_abort",
       "another_operation_beside_a_merge_is_kept")
relate("worktrees", conflicts, "added_deleted_and_literal_sibling_paths_keep_the_merge",
       "a_staged_deletion_paired_with_an_identical_addition_is_kept",
       "a_staged_addition_the_merge_did_not_make_is_kept")
relate("worktrees", conflicts, "manual_partial_and_complete_resolutions_stay_in_place",
       "every_conflict_resolved_and_staged_with_the_merge_open_is_kept")
relate("worktrees", conflicts, "either_side_is_a_resolution_even_when_identical_to_a_parent",
       "a_resolution_taking_main_beside_a_conflict_is_kept")
relate("worktrees", conflicts, "staged_and_hidden_disk_modes_are_preserved",
       "a_staged_mode_change_on_a_path_the_merge_touched_is_kept")
relate("worktrees", conflicts, "invalid_stages_and_lossy_rewrites_stay_in_place",
       "a_conflict_edited_to_replacement_characters_over_invalid_stage_bytes_is_kept",
       "a_conflicted_file_that_is_not_utf8_is_kept")
relate("worktrees", conflicts, "ambiguous_merged_names_keep_the_merge",
       "a_merged_path_name_that_is_not_text_is_kept")
relate("worktrees", conflicts, "only_safe_unrelated_edits_are_saved_with_the_task_side",
       "an_unrelated_unstaged_edit_that_is_not_utf8_is_saved_and_removed")

relate("execute/tests", "tests/runner",
       "a_held_primary_never_starts_and_unavailable_fallback_matches_the_shared_fixture",
       "a_held_logins_fallback_that_fails_before_it_starts_ends_the_turn_unstarted_on_the_hold")
relate("execute/tests", "tests/runner", "repeated_start_wait_does_not_requeue_a_held_login_for_quota",
       "a_held_logins_fallback_whose_start_is_refused_stays_interrupted_so_the_server_skips_it")
relate("execute/tests", "tests/checkout_drain",
       "a_drained_checkout_releases_the_lane_for_a_successor_in_the_same_runner",
       "drain_execute_returns_a_prestart_checkout_wait_and_releases_its_lane",
       "drain_keeps_returning_a_task_claim_canceled_at_its_worktree_git_lock")
relate("execute/tests", "tests/checkout_drain",
       "checkout_wait_renews_the_lease_and_reacquires_a_start_after_the_original_grant_expires",
       "task_worktree_git_wait_releases_start_reservation_past_start_seconds",
       "refresh_checkout_git_wait_releases_start_reservation_past_start_seconds")
preparation_cases = "tests/preparation_races"
relate("execute/tests", preparation_cases,
       "immediate_and_short_preparation_keep_the_claim_grant "
       "blocked_lane_progresses_during_release_then_waits_for_a_fresh_grant",
       "preparation_keeps_a_place_and_only_a_blocked_lane_releases_it",
       "preparation_inside_the_grace_keeps_its_place_and_longer_work_gives_it_back")
relate("execute/tests", preparation_cases,
       "refused_release_finishes_failed_preparation_before_returning",
       "failed_start_place_release_finishes_inflight_preparation_before_returning")
relate("execute/tests", preparation_cases,
       "stop_interrupts_checkout_without_waiting_for_the_release_reply "
       "a_stop_in_the_release_response_prevents_more_preparation",
       "a_stop_ends_a_wait_for_the_checkout_and_begins_no_further_preparation")
relate("execute/tests", preparation_cases, "drain_returns_a_blocked_task_or_a_pending_regrant_once",
       "drain_cancels_the_fresh_start_grant_after_placement_finishes")

relate("execute/tests", preparation_cases, "owner_limit_below_and_above_capacity_gates_the_next_request",
       "the_owners_turn_limit_decides_how_many_starts_this_computer_admits")
relate("hosts/claude", "tests/failed_tools", "pinned_claude_failure_details_follow_the_two_failed_calls",
       "a_failed_bash_keeps_its_command_and_output_tail_scrubbed_and_a_good_one_keeps_nothing")
supplement("hosts/claude", "tests/failed_tools", "only_the_terminal_notification_reports_a_background_failure",
           "a_subagent_a_steer_moved_runs_on_until_it_ends_and_keeps_its_failure")
retry_tests = "tests/codex_retry"
relate("hosts/codex", retry_tests, "first_notice_fixes_the_deadline_and_last_notice_decides_the_failure",
       "a_retry_loop_that_never_recovers_fails_the_turn_ten_minutes_after_its_first_notice",
       "a_subagent_ending_on_a_retrying_turn_does_not_put_its_deadline_off",
       "a_401_codex_kept_retrying_ends_as_a_refused_sign_in",
       "retry_stalled_keeps_turn_running_until_turn_completed")
relate("hosts/codex", retry_tests, "only_model_progress_or_a_terminal_frame_cancels_a_run",
       "model_output_after_a_retry_notice_ends_its_deadline")
relate("hosts/codex", retry_tests, "parent_and_child_progress_are_independent "
       "managed_expiry_interrupts_only_the_stalled_turn_and_persists_a_refusal",
       "a_subagent_turn_that_keeps_retrying_is_ended_too")
relate("hosts/codex", retry_tests, "additional_details_and_structured_limits_apply_to_both_terminal_paths",
       "a_structured_overload_is_capacity_and_a_quota_stays_a_quota",
       "a_rate_limit_is_a_usage_limit_that_holds_the_plan",
       "an_errors_additional_details_are_its_text")
relate("hosts/codex", retry_tests, "only_terminal_refusals_suspend_the_matching_synthetic_login",
       "a_401_on_a_codex_login_of_its_own_is_a_rejected_sign_in",
       "a_401_from_workspace_routing_is_a_refused_sign_in")
supplement("hosts/codex", retry_tests, "managed_expiry_interrupts_only_the_stalled_turn_and_persists_a_refusal",
           "a_401_from_workspace_routing_is_a_refused_sign_in")

relate("execute/tests", "tests/runner",
       "codex_reuses_threads_across_model_changes_but_never_resends_after_admission",
       "a_codex_threads_next_message_goes_on_in_its_kept_app_server_until_it_idles_out",
       "a_codex_turn_with_another_model_starts_its_own_app_server",
       "a_codex_turn_whose_kept_app_server_died_between_turns_resumes_cold_and_sends_its_message_once",
       "a_kept_app_server_that_dies_after_the_turn_started_is_that_turns_crash_and_nothing_is_sent_again")
relate("execute/tests", "tests/runner",
       "codex_reads_the_terminal_frame_before_treating_eof_as_failure",
       "an_app_server_that_exits_right_after_its_turn_completed_finishes_the_turn")

relate("hosts/antigravity", "tests/agy_silence", "only_progress_and_requests_refresh_the_prompt",
       "a_prompt_agy_goes_silent_on_fails_and_its_process_goes")
supplement("hosts/antigravity", "src/providers/acp/watch", "only_the_first_write_excludes_the_admission_wait",
       "a_prompt_agy_goes_silent_on_fails_and_its_process_goes")
supplement("hosts/antigravity", "tests/agy_silence", "managed_silent_worker_fails_once_after_streaming",
       "a_prompt_agy_goes_silent_on_fails_and_its_process_goes")
relate("hosts/antigravity", "tests/agy_silence", "all_open_calls_must_end_before_the_clock_restarts",
       "a_tool_running_longer_than_the_silence_wait_holds_the_prompt_open")
relate("hosts/antigravity", "tests/agy_silence", "child_launch_survives_completion_but_failure_rearms_the_clock",
       "a_child_agent_working_on_after_its_launch_holds_the_prompt_open")
relate("hosts/antigravity", "tests/agy_silence", "child_launch_survives_completion_but_failure_rearms_the_clock",
       "a_child_launch_that_failed_leaves_a_silent_prompt_watched")
relate("hosts/antigravity", "tests/agy_silence", "only_provider_launches_suspend_silence",
       "child_agents_are_agys_own_subagent_and_swarm_launches_only")
supplement("hosts/antigravity", "tests/agy_silence", "quota_and_cancellation_take_precedence",
       "a_broken_signature_agy_logs_before_going_silent_still_lets_the_conversation_go")
relate("hosts/antigravity", "tests/agy_silence", "child_work_ends_on_a_direct_report_or_system_idle_notice",
       "a_child_agy_reports_idle_without_send_message_is_no_longer_at_work")
supplement("hosts/antigravity", "tests/agy_silence", "unproven_or_dead_children_do_not_hold_an_answer",
       "a_child_agy_reports_idle_without_send_message_is_no_longer_at_work")
relate("hosts/antigravity", "tests/agy_silence", "child_work_ends_on_a_direct_report_or_system_idle_notice",
       "a_child_agent_still_at_work_holds_the_turn_until_it_reports")
supplement("hosts/antigravity", "tests/agy_silence", "unproven_or_dead_children_do_not_hold_an_answer",
       "a_child_agent_still_at_work_holds_the_turn_until_it_reports")
relate("hosts/antigravity", "tests/agy_silence", "roster_decides_even_with_board_traffic_or_an_unreadable_inbox",
       "a_swarm_worker_is_at_work_by_the_live_roster_not_by_its_board_notices")
relate("hosts/antigravity", "tests/agy_silence", "roster_decides_even_with_board_traffic_or_an_unreadable_inbox",
       "a_swarm_worker_is_at_work_when_the_roots_inbox_is_full_or_unreadable")
relate("hosts/antigravity", "tests/agy_silence", "command_end_allows_a_reply_then_usage_or_quiet_settles_it",
       "a_command_agy_left_running_holds_the_turn_until_its_reply")
supplement("hosts/antigravity", "tests/agy_silence", "hold_keeps_answer_usage_even_when_the_worker_exits",
       "a_command_agy_left_running_holds_the_turn_until_its_reply")
relate("hosts/antigravity", "tests/agy_silence", "command_end_allows_a_reply_then_usage_or_quiet_settles_it",
       "a_command_ending_with_no_reply_ends_the_turn_after_the_settle_time")
supplement("hosts/antigravity", "tests/agy_silence", "hold_keeps_answer_usage_even_when_the_worker_exits",
       "a_command_ending_with_no_reply_ends_the_turn_after_the_settle_time")
relate("hosts/antigravity", "tests/agy_silence", "only_this_turn_waits_for_the_command_or_schedule",
       "a_schedule_agy_set_holds_the_turn_past_a_commands_quiet_time")
relate("hosts/antigravity", "tests/agy_silence", "only_this_turn_waits_for_the_command_or_schedule",
       "a_command_left_by_an_earlier_turn_does_not_hold_the_next")
relate("hosts/antigravity", "tests/agy_silence", "only_this_turn_waits_for_the_command_or_schedule",
       "a_stop_while_the_turn_waits_on_a_command_ends_it_and_cancels_in_agy")
relate("hosts/antigravity", "tests/agy_silence", "only_this_turn_waits_for_the_command_or_schedule",
       "a_command_that_never_reports_back_ends_the_turn_and_pins_its_process")
relate("gittests", "tests/checkout_repair", "healed_tip_restores_instructions_without_overwriting_ignored_work",
       "a_checkout_that_lost_its_agent_file_fast_forwards_to_github_when_github_has_it_again")
relate("gittests", "tests/checkout_repair", "healed_tip_restores_instructions_without_overwriting_ignored_work",
       "healing_never_overwrites_an_ignored_local_file_that_github_now_tracks")
relate("gittests", "tests/checkout_repair", "replacement_keeps_the_local_commit_index_and_working_files",
       "a_checkout_with_an_unpushed_commit_is_left_alone_and_still_reports_the_problem")
relate("gittests", "tests/checkout_repair", "replacement_keeps_the_local_commit_index_and_working_files",
       "a_checkout_that_cannot_fast_forward_is_cloned_again_and_the_old_copy_kept")
relate("gittests", "tests/checkout_repair", "absent_source_instructions_do_not_move_or_advance_the_base",
       "a_checkout_is_not_replaced_when_githubs_copy_has_no_instructions_either")
relate("gittests", "tests/checkout_repair", "absolute_and_relative_task_links_hold_the_base_until_the_tree_is_gone",
       "a_checkout_with_a_live_task_worktree_is_not_replaced")
relate("gittests", "tests/checkout_repair", "absolute_and_relative_task_links_hold_the_base_until_the_tree_is_gone",
       "a_relative_task_worktree_also_keeps_the_checkout_in_place")
relate("gittests", "tests/checkout_repair", "existing_session_survives_while_a_new_task_gets_no_upstream_before_leftovers",
       "an_existing_task_worktree_survives_a_base_checkout_without_an_upstream")
relate("gittests", "tests/checkout_repair", "existing_session_survives_while_a_new_task_gets_no_upstream_before_leftovers",
       "a_task_without_an_upstream_reports_that_before_a_leftover_path")
relate("gittests", "tests/checkout_repair", "existing_session_survives_while_a_new_task_gets_no_upstream_before_leftovers",
       "an_upstream_the_bot_set_but_never_fetched_is_no_upstream_not_an_unreadable_one")
relate("gittests", "src/jobs/worktrees/turn", "private_placement_recovers_instructions_and_excludes_maintenance",
       "a_checkout_held_by_a_turn_is_not_healed_until_the_turn_lets_go")
relate("hosts/claude", "tests/claude_errors", "update_advice_keeps_the_refusal_and_structured_validation_wins",
       "a_model_the_installed_claude_code_cannot_run_asks_for_an_update")
relate("hosts/claude", "tests/claude_errors", "update_advice_keeps_the_refusal_and_structured_validation_wins",
       "a_turn_refused_for_an_old_claude_code_fails_saying_update_claude_code")
relate("hosts/failure", "tests/claude_errors", "update_advice_keeps_the_refusal_and_structured_validation_wins",
       "an_unsupported_claude_version_is_not_retried")
relate("hosts/claude", "tests/claude_errors", "newer_local_version_points_to_a_proxy_and_wrappers_do_not_count",
       "only_claude_codes_own_version_line_counts")
supplement("hosts/claude", "tests/claude_errors", "newer_local_version_points_to_a_proxy_and_wrappers_do_not_count",
       "a_model_the_installed_claude_code_cannot_run_asks_for_an_update")
relate("hosts/claude", "tests/claude_errors", "early_errors_take_precedence_over_result_then_fall_back_to_subtype",
       "a_zero_turn_error_before_the_prompt_is_still_the_turns_outcome")
relate("hosts/failure", "tests/claude_errors", "early_errors_take_precedence_over_result_then_fall_back_to_subtype",
       "with_no_field_the_words_decide_as_before")
relate("hosts/claude", "tests/claude_errors", "process_exits_publish_only_a_reason_and_a_signed_code",
       "a_crashed_turn_keeps_stderr_out_of_failure_events")
relate("hosts/claude", "tests/claude_errors", "root_and_reaper_failures_never_copy_paths_or_other_lines",
       "claudes_refusal_to_run_as_root_is_the_turns_plain_reason")
relate("hosts/claude", "tests/claude_errors", "root_and_reaper_failures_never_copy_paths_or_other_lines",
       "reaper_disk_quota_error_is_a_local_process_failure")
relate("hosts/claude", "tests/claude_errors", "authentication_marker_is_local_to_the_main_turn_and_yields_to_413",
       "an_authentication_failed_turn_is_a_sign_in_to_renew_not_a_retry")
relate("hosts/failure", "tests/claude_errors", "authentication_marker_is_local_to_the_main_turn_and_yields_to_413",
       "a_failed_sign_in_asks_for_a_new_one_however_it_is_worded")
relate("hosts/claude", "tests/claude_errors", "gateway_cooldown_uses_either_result_or_errors_and_checks_bounds",
       "a_gateway_429_fails_the_turn_as_a_limit_until_its_reset")
relate("hosts/failure", "tests/claude_errors", "gateway_cooldown_uses_either_result_or_errors_and_checks_bounds",
       "a_gateway_cooldown_names_its_reset")
relate("hosts/failure", "tests/claude_errors", "gateway_cooldown_uses_either_result_or_errors_and_checks_bounds",
       "an_empty_result_leaves_the_reset_to_the_error_text")
relate("hosts/failure", "tests/claude_errors", "gateway_cooldown_uses_either_result_or_errors_and_checks_bounds",
       "a_429_finds_its_reset_in_any_wording_and_in_either_text")
relate("hosts/failure", "tests/claude_errors", "only_overload_marks_capacity_and_an_oversize_request_is_final",
       "a_limit_shown_only_as_a_status_is_still_a_limit")
relate("hosts/claude", "tests/claude_errors", "only_overload_marks_capacity_and_an_oversize_request_is_final",
       "a_request_too_large_is_not_retried_or_taken_for_a_limit")
relate("hosts/failure", "tests/claude_errors", "only_overload_marks_capacity_and_an_oversize_request_is_final",
       "provider_credit_refusals_are_recoverable_limits")
supplement("hosts/claude", "src/turn/process", "claude_refusal_survives_split_reads_and_is_forgotten_on_reuse",
       "a_crashed_turn_keeps_stderr_out_of_failure_events")
relate("hosts/claude", "src/turn/process", "claude_refusal_survives_split_reads_and_is_forgotten_on_reuse",
       "a_kept_claudes_stderr_is_scrubbed_of_each_turns_token")

relate("hosts/mod", "tests/tool_summary_parity", "compound_reads_need_every_part_to_read",
       "a_shell_line_reads_only_when_every_run_of_it_reads")
relate("hosts/mod", "tests/tool_summary_parity", "compound_reads_need_every_part_to_read",
       "page_link_hub_paths_are_write_commands")
supplement("hosts/mod", "tests/tool_summary_parity", "shell_syntax_that_can_write_or_run_is_never_a_read",
       "a_shell_line_reads_only_when_every_run_of_it_reads")
supplement("hosts/mod", "tests/tool_summary_parity", "options_that_write_or_run_are_refused",
       "a_shell_line_reads_only_when_every_run_of_it_reads")
relate("hosts/mod", "tests/tool_summary_parity", "both_cli_names_have_the_same_labels",
       "tico_and_its_old_name_hub_read_the_same")
relate("hosts/mod", "tests/tool_summary_parity", "every_catalogued_read_is_a_known_leaf",
       "every_hub_read_path_is_a_leaf_command_path")
relate("hosts/mod", "tests/tool_summary_parity", "summaries_name_a_file_or_program_only",
       "a_tool_summary_names_the_file_or_program_but_never_the_arguments")
relate("hosts/mod", "tests/tool_summary_parity", "compound_commands_name_the_work",
       "a_compound_command_names_the_work_and_never_the_arguments")
relate("hosts/mod", "tests/tool_summary_parity", "setup_is_skipped_without_showing_its_arguments",
       "a_setup_run_before_the_work_is_skipped_and_its_arguments_never_show")
relate("hosts/mod", "tests/tool_summary_parity", "private_words_stay_hidden_behind_shell_syntax",
       "no_line_shows_its_private_words_whatever_it_quotes_redirects_or_tests")
relate("hosts/mod", "tests/tool_summary_parity", "private_words_stay_hidden_behind_shell_syntax",
       "a_shell_comment_is_in_no_run")
relate("hosts/mod", "tests/tool_summary_parity", "private_words_stay_hidden_behind_shell_syntax",
       "a_heredoc_substitution_or_redirection_never_shows_its_arguments")
relate("hosts/mod", "tests/tool_summary_parity", "teamwork_paths_stop_before_the_first_argument",
       "a_hub_summary_stops_at_the_first_word_that_does_not_continue_a_command_path")
supplement("hosts/mod", "tests/tool_summary_parity", "teamwork_paths_stop_before_the_first_argument",
       "page_link_hub_paths_are_write_commands")
relate("hosts/mod", "tests/tool_summary_parity", "heredocs_redirections_and_wrappers_are_read_as_written",
       "a_hub_line_inside_a_heredoc_body_is_text")
relate("prompt", "tests/prompt_parity", "reply_style_is_standing_and_length_follows_each_message",
       "written_replies_are_concise_by_default_and_complete_when_needed")
relate("prompt", "tests/prompt_parity", "only_the_owners_marked_words_give_the_named_assistant_private_scope",
       "only_the_assistant_assists_a_person_and_its_rulebook_routes_the_work")
supplement("prompt", "tests/prompt_parity", "personal_rooms_carry_posts_made_outside_the_session",
       "a_resumed_thread_sees_what_was_posted_in_its_name_outside_its_turns")
supplement("prompt", "tests/prompt_parity", "personal_rooms_carry_posts_made_outside_the_session",
       "the_servers_word_on_which_own_messages_this_session_wrote_decides")
relate("prompt", "tests/prompt_parity", "the_history_heading_names_a_lookup_only_when_messages_may_be_missing",
       "prompts_match_the_golden_snapshots")
supplement("prompt", "tests/prompt_parity", "learned_strategy_and_finance_facts_keep_their_audience",
       "a_chat_turn_carries_what_its_bot_learned_and_the_company_layer_only_in_the_owners_chat")
supplement("prompt", "tests/prompt_parity", "learned_strategy_and_finance_facts_keep_their_audience",
       "a_turn_carries_the_finance_lines_it_is_handed_as_standing_lines")
supplement("prompt", "tests/prompt_parity", "update_and_playbook_facts_belong_to_one_turn",
       "only_a_turn_from_the_updates_chat_carries_the_updates_it_was_handed")
supplement("prompt", "tests/prompt_parity", "update_and_playbook_facts_belong_to_one_turn",
       "this_turns_own_lines_are_never_taken_for_standing_ones")
supplement("prompt", "tests/prompt_parity", "delivery_and_approval_guidance_fits_the_room_and_role",
       "every_turn_is_told_to_act_on_reversible_steps")
supplement("prompt", "tests/prompt_parity", "delivery_and_approval_guidance_fits_the_room_and_role",
       "prompts_match_the_golden_snapshots")
supplement("prompt", "tests/prompt_parity", "onboarding_interviews_before_work_and_replaces_reply_rules",
       "prompts_match_the_golden_snapshots")
relate("prompt", "tests/prompt_parity", "cloud_machine_guidance_is_standing_and_local",
       "cloud_machine_turns_get_standing_environment_guidance_once_per_session")
relate("hosts/pi", "tests/pi_lifetimes", "an_exit_reports_the_failure_pi_already_gave_before_its_status",
       "a_pi_that_exits_fails_its_turn_and_the_next_turn_starts_it_again_on_the_same_session")
supplement("hosts/pi", "tests/pi_lifetimes", "only_a_completed_pi_is_reused_and_a_cold_one_resumes_the_same_session",
       "a_pi_that_exits_fails_its_turn_and_the_next_turn_starts_it_again_on_the_same_session")
relate("hosts/pi", "tests/pi_lifetimes", "only_a_completed_pi_is_reused_and_a_cold_one_resumes_the_same_session",
       "a_kept_pi_is_stopped_once_idle_and_one_whose_turn_failed_is_not_kept")
supplement("hosts/pi", "tests/pi_lifetimes", "only_a_completed_pi_is_reused_and_a_cold_one_resumes_the_same_session",
       "a_threads_turns_share_one_pi_that_waits_in_the_pool_between_attempts_with_its_token_blanked")
supplement("hosts/pi", "tests/pi_lifetimes", "an_idle_pi_serves_another_turn_until_its_deadline_then_exits",
       "a_kept_pi_is_stopped_once_idle_and_one_whose_turn_failed_is_not_kept")
relate("hosts/pi", "tests/pi_lifetimes", "an_unanswered_stop_ends_at_exit_and_its_late_answer_reaches_nobody",
       "a_stop_whose_caller_stops_waiting_on_pis_answer_still_ends_the_turn")
supplement("hosts/pi", "tests/pi_lifetimes", "an_unanswered_stop_ends_at_exit_and_its_late_answer_reaches_nobody",
       "a_stop_whose_turn_settles_before_pi_answers_never_aborts_the_next_turn")
supplement("hosts/pi", "tests/pi_lifetimes", "a_stop_pi_never_answers_still_ends_the_turn_and_frees_its_place",
       "a_stop_whose_caller_stops_waiting_on_pis_answer_still_ends_the_turn")
supplement("readiness", "tests/readiness_parity", "cold_start_spreads_files_and_clears_a_removed_one_once",
       "a_cold_runner_sends_its_instructions_over_several_heartbeats_the_hub_can_take")
relate("readiness", "tests/readiness_parity", "deltas_use_the_room_left_by_the_body_and_mail_keeps_its_own_limits",
       "instructions_stop_at_the_byte_budget_and_mail_at_the_hubs_limits")
relate("readiness", "tests/readiness_parity", "rows_name_the_commit_and_whether_the_branch_has_an_upstream",
       "a_row_says_the_commit_its_checkout_is_on_and_whether_its_branch_has_an_upstream")
relate("readiness", "tests/readiness_parity", "trust_needs_a_group_machine_and_a_server_that_accepts_it",
       "only_a_cloud_machine_says_trust_and_only_to_a_server_that_takes_it")
supplement("readiness", "tests/runner", "file_instruction_retry_only_acknowledges_the_accepted_half",
           "instructions_stop_at_the_byte_budget_and_mail_at_the_hubs_limits")
supplement("prompt", "tests/runner", "the_hub_names_the_assistant_for_a_managed_personal_prompt",
           "only_the_assistant_assists_a_person_and_its_rulebook_routes_the_work")
relate("execute/tests", "tests/runner", "codex_resume_retries_once_and_replaces_only_after_a_confirmed_start",
       "a_refused_resume_is_asked_again_once_and_a_second_refusal_starts_a_new_session",
       "a_thread_missing_on_this_computer_starts_a_new_session_at_once",
       "a_replacement_session_that_never_comes_up_leaves_the_old_one_saved")

relate("hosts/claude", "tests/claude_models", "each_named_model_appears_at_its_first_release",
       "a_computer_reports_the_claude_models_its_claude_code_can_run")
supplement("hosts/claude", "tests/claude_models", "unknown_and_wrapper_versions_hide_no_model",
       "a_computer_reports_the_claude_models_its_claude_code_can_run")
supplement("hosts/claude", "tests/claude_models", "only_the_cli_line_supplies_a_release",
       "only_claude_codes_own_version_line_counts")
relate("readiness", "tests/claude_models", "version_output_is_one_bounded_line_and_a_failed_probe_is_unknown",
       "a_claude_code_slow_to_answer_its_version_still_reports_it")
supplement("hosts/claude/listed", "tests/claude_models", "initialize_rows_use_real_ids_supported_efforts_and_first_names",
       "the_initialize_answer_lists_each_model_once_by_its_real_id")
supplement("hosts/claude/listed", "tests/claude_models", "a_current_alias_clears_the_legacy_mark",
       "an_alias_off_the_overflow_list_makes_its_model_current")
relate("hosts/claude/listed", "tests/claude_models", "empty_and_oversized_lists_are_no_answer",
       "an_answer_without_models_or_past_the_cap_lists_none")
relate("hosts/claude/listed", "tests/claude_models", "only_the_first_matching_reply_with_a_clean_exit_counts",
       "the_request_alone_reads_the_list_and_claude_code_exits")
relate("readiness", "tests/claude_models", "a_login_is_asked_hourly_and_a_failure_keeps_its_last_list",
       "a_signed_in_claude_codes_initialize_answer_is_the_claude_rows_models")
supplement("readiness", "tests/claude_models", "sign_out_forgets_the_list_and_other_states_withhold_it",
       "a_signed_in_claude_codes_initialize_answer_is_the_claude_rows_models")
relate("hosts/claude/listed", "tests/claude_models", "a_managed_computer_is_not_asked",
       "a_computer_that_manages_claude_code_is_not_asked")
relate("readiness", "tests/claude_models", "hubs_receive_only_the_list_fields_they_accept",
       "a_list_with_a_legacy_model_goes_only_to_a_server_that_takes_legacy")
relate("repositories", "tests/mirror_refresh", "one_busy_repository_has_a_bounded_wait_and_does_not_block_another",
       "repository_syncs_do_not_block_other_refreshes_and_same_repository_wait_is_bounded")
relate("repositories", "tests/mirror_refresh", "malformed_configuration_and_old_locks_are_reported_without_replacement",
       "malformed_mirrors_and_old_ref_locks_are_reported_without_replacement")
relate("repositories", "tests/mirror_refresh", "an_unreadable_published_mirror_is_preserved_before_one_rebuild",
       "only_a_git_unreadable_default_format_mirror_is_preserved_before_rebuild")
relate("repositories", "tests/mirror_refresh", "rebuild_refuses_registered_worktrees",
       "mirror_rebuild_refuses_registered_worktrees")
relate("repositories", "tests/mirror_refresh", "rebuild_refuses_absolute_and_relative_object_users",
       "mirror_rebuild_refuses_a_repository_using_its_objects")
relate("repositories", "tests/mirror_refresh", "rebuild_refuses_unpublished_refs_and_a_different_source_tip",
       "mirror_rebuild_refuses_unpublished_refs_and_different_remote_shas")
supplement("hosts/claude", "tests/runner", "claude_catalogue_needs_a_current_login_and_a_compatible_hub",
           "a_computer_reports_the_claude_models_its_claude_code_can_run")
supplement("readiness", "tests/runner", "claude_catalogue_needs_a_current_login_and_a_compatible_hub",
           "a_list_with_a_legacy_model_goes_only_to_a_server_that_takes_legacy")

supplement("disk_clean", "tests/cleanup_protections", "caches_with_ordinary_links_go_and_their_targets_stay",
       "symlinks_out_of_the_workspace_are_never_followed_or_removed")
supplement("disk_clean", "tests/cleanup_protections", "a_cache_or_link_replaced_after_planning_stays",
       "symlinks_out_of_the_workspace_are_never_followed_or_removed")
relate("disk_clean", "tests/cleanup_protections", "runner_state_inside_a_candidate_keeps_it_in_any_case",
       "the_denylist_refuses_every_sign_in_credential_browser_and_runner_folder")
relate("disk_clean", "tests/cleanup_protections", "runner_state_inside_a_candidate_keeps_it_in_any_case",
       "a_relative_keep_path_is_resolved_and_still_protected")
relate("disk_clean", "tests/cleanup_protections", "runner_state_inside_a_candidate_keeps_it_in_any_case",
       "the_runners_state_is_never_a_candidate")
relate("disk_clean", "tests/cleanup_protections", "links_leading_to_private_or_runner_folders_keep_the_cache",
       "a_tree_holding_a_credential_name_or_a_link_into_a_denied_folder_is_never_planned_or_removed")
supplement("disk_clean", "tests/cleanup_protections", "package_files_named_for_tokens_go_and_sign_ins_beside_them_stay",
       "a_tree_holding_a_credential_name_or_a_link_into_a_denied_folder_is_never_planned_or_removed")
relate("disk_clean", "tests/cleanup_protections", "package_files_named_for_tokens_go_and_sign_ins_beside_them_stay",
       "a_packages_own_token_or_pem_file_does_not_keep_its_cache_but_a_sign_in_inside_one_does")
relate("disk_clean", "tests/cleanup_protections", "package_files_named_for_tokens_go_and_sign_ins_beside_them_stay",
       "package_archives_named_for_tokens_go_but_exact_secrets_beside_them_stay")
supplement("disk_clean", "tests/cleanup_protections", "installed_package_folders_named_like_sign_ins_do_not_keep_temp_trees",
       "temp_checkouts_and_standalone_virtual_envs_with_installed_packages_go")
relate("disk_clean", "tests/cleanup_protections", "mount_table_keeps_only_trees_with_a_mount_inside",
       "a_size_keeps_a_tree_under_a_mount_point_of_the_same_volume_or_with_a_folder_it_cannot_read")
supplement("disk_clean", "tests/cleanup_protections", "damaged_unplaced_or_late_mounts_keep_the_tree",
       "a_size_keeps_a_tree_under_a_mount_point_of_the_same_volume_or_with_a_folder_it_cannot_read")
relate("disk_clean", "tests/cleanup_protections", "damaged_unplaced_or_late_mounts_keep_the_tree",
       "nothing_on_another_volume_or_under_a_mount_point_is_planned_or_removed")
supplement("disk_clean", "tests/cleanup_protections", "a_process_in_the_checkout_keeps_its_cache_but_one_in_a_shared_parent_does_not",
       "home_caches_on_the_allowlist_go_when_unheld_and_stay_when_held")
relate("disk_clean", "tests/cleanup_protections", "a_process_in_the_checkout_keeps_its_cache_but_one_in_a_shared_parent_does_not",
       "a_tico_checkout_opened_after_planning_stays")
relate("disk_clean", "tests/cleanup_protections", "published_checkouts_leave_a_mixed_folder_and_what_needs_them_stays",
       "a_checkout_that_stays_keeps_the_published_one_inside_it")
supplement("disk_clean", "tests/cleanup_protections", "published_checkouts_leave_a_mixed_folder_and_what_needs_them_stays",
       "a_bare_repository_in_a_departed_bots_folder_outlives_the_checkouts_beside_it")
supplement("disk_clean", "tests/cleanup_protections", "published_checkouts_leave_a_mixed_folder_and_what_needs_them_stays",
       "orphan_data_reclaims_clean_nested_git_and_keeps_dirty_stashed_or_ignored")
supplement("disk_clean", "tests/cleanup_protections", "tracked_credential_source_does_not_keep_a_published_checkout",
       "orphan_data_reclaims_clean_nested_git_and_keeps_dirty_stashed_or_ignored")
supplement("disk_clean", "tests/cleanup_protections", "a_folder_can_finish_after_an_earlier_pass_took_its_checkout",
       "orphan_data_reclaims_clean_nested_git_and_keeps_dirty_stashed_or_ignored")
supplement("disk_clean", "tests/cleanup_protections", "a_planned_checkout_stays_when_its_bot_returns_or_it_stops_being_one",
       "a_departed_bot_that_returns_or_starts_a_git_step_during_the_check_keeps_its_checkout")
supplement("disk_clean", "src/disk_cleanup/protected", "private_folders_are_refused_from_above_within_and_in_any_case",
       "the_denylist_refuses_every_sign_in_credential_browser_and_runner_folder")
relate("disk_clean", "src/disk_cleanup/safety", "entry_cap_keeps_a_tree_the_scan_could_not_finish",
       "a_walk_past_its_entry_cap_or_with_an_unread_folder_keeps_the_tree")

supplement("events", "tests/voice_hints", "codex_call_polls_through_a_drop_and_backs_off_after_reconnect",
       "voice_inputs_wake_only_the_named_attempt_and_call")
relate("events", "tests/voice_hints", "codex_call_polls_through_a_drop_and_backs_off_after_reconnect claude_call_polls_through_a_drop_and_backs_off_after_reconnect",
       "a_voice_hint_wakes_the_session_before_its_backstop_from_every_server_that_sends_one")
supplement("events", "tests/voice_hints", "an_older_hub_can_name_the_attempt_run_id",
       "a_voice_hint_wakes_the_session_before_its_backstop_from_every_server_that_sends_one")
relate("events", "src/turn/voice/reads", "reads_slow_down_only_while_hints_can_arrive",
       "voice_inputs_back_off_only_while_hints_are_pushed")
supplement("events", "tests/voice_hints", "a_hub_that_refuses_voice_hints_keeps_the_fast_poll",
       "voice_inputs_back_off_only_while_hints_are_pushed")
relate("events", "src/turn/voice/reads", "a_drop_and_a_reconnect_each_cause_one_immediate_read",
       "voice_inputs_poll_after_a_drop_and_fetch_on_reconnect")
supplement("events", "tests/voice_hints", "codex_call_polls_through_a_drop_and_backs_off_after_reconnect",
       "voice_inputs_poll_after_a_drop_and_fetch_on_reconnect")
supplement("events", "tests/voice_hints", "claude_call_polls_through_a_drop_and_backs_off_after_reconnect",
       "voice_inputs_poll_after_a_drop_and_fetch_on_reconnect")
supplement("client", "tests/voice_hints", "one_failed_read_is_repeated_with_its_key_and_a_second_ends_the_call",
       "a_5xx_then_success_retries_with_the_same_idempotency_key")
relate("client", "tests/voice_hints", "one_failed_read_is_repeated_with_its_key_and_a_second_ends_the_call",
       "retries_stop_after_the_budget_and_a_cloudflare_title_is_kept")
relate("fallback", "tests/fallback_parity", "a_refused_named_login_ends_the_chain_unless_a_subscription_covers_it",
       "a_configured_fallback_its_runtime_refused_for_this_bot_is_not_taken")
relate("fallback", "tests/fallback_parity", "a_refused_named_login_ends_the_chain_unless_a_subscription_covers_it",
       "a_configured_fallback_a_delivered_subscription_covers_is_taken_despite_the_refusal")
relate("fallback", "tests/fallback_parity", "an_incomplete_or_unknown_named_route_never_becomes_a_company_route",
       "the_fallback_needs_a_harness_and_a_model")
supplement("fallback", "tests/fallback_parity", "an_incomplete_or_unknown_named_route_never_becomes_a_company_route",
       "the_default_keeps_an_explicit_fallback_honours_off_and_skips_the_primary")
supplement("fallback", "tests/fallback_parity", "named_effort_wins_and_company_routes_keep_the_turns_effort",
       "the_fallback_needs_a_harness_and_a_model")
supplement("fallback", "tests/fallback_parity", "named_effort_wins_and_company_routes_keep_the_turns_effort",
       "the_default_keeps_an_explicit_fallback_honours_off_and_skips_the_primary")
relate("fallback", "tests/fallback_parity", "compaction_window_belongs_to_the_named_route_only",
       "a_named_fallback_compacts_at_its_own_window_and_any_other_hop_at_the_turns")
relate("fallback", "tests/fallback_parity", "a_named_model_on_the_spent_login_yields_to_other_company_providers",
       "a_named_model_on_the_limited_primary_login_does_not_hide_the_next_company_provider")
relate("fallback", "tests/fallback_parity", "company_routes_follow_row_order_and_skip_mismatched_blocked_or_unready_rows",
       "a_company_row_whose_harness_runs_on_another_runtime_is_skipped_for_the_next")
supplement("fallback", "tests/fallback_parity", "company_routes_follow_row_order_and_skip_mismatched_blocked_or_unready_rows",
       "the_default_keeps_an_explicit_fallback_honours_off_and_skips_the_primary")
relate("fallback", "tests/fallback_parity", "pi_needs_its_bot_key_and_the_gateway_needs_only_the_relay",
       "a_key_only_provider_is_skipped_unless_the_turn_carries_its_key")
supplement("fallback", "tests/fallback_parity", "pi_needs_its_bot_key_and_the_gateway_needs_only_the_relay",
       "the_gateway_row_runs_only_with_the_turn_relay_and_last")
relate("fallback", "tests/fallback_parity", "the_gateway_pick_replaces_only_a_company_gateway_model",
       "the_gateway_hop_runs_the_bots_own_pick_when_the_server_sent_one")
relate("fallback", "tests/fallback_parity", "a_pi_primary_can_end_on_the_gateway_and_a_gateway_primary_never_returns_to_pi",
       "a_pi_bot_on_its_own_key_can_end_on_the_gateway_and_a_gateway_bot_never_hops_to_itself")
relate("fallback", "tests/fallback_parity", "a_pi_primary_can_end_on_the_gateway_and_a_gateway_primary_never_returns_to_pi",
       "a_gateway_hop_that_hit_its_cap_is_not_chosen_again_for_the_turn")
supplement("fallback", "tests/fallback_parity", "holds_separate_logins_and_end_at_a_future_reset_window_or_success",
       "a_login_out_of_quota_with_no_reset_is_skipped_for_the_next_fallback_row_until_the_window_passes")
supplement("fallback", "tests/fallback_parity", "holds_separate_logins_and_end_at_a_future_reset_window_or_success",
       "a_login_out_of_quota_is_ready_again_at_the_providers_reset_or_once_it_works_or_signs_out")
relate("fallback", "tests/fallback_parity", "holds_separate_logins_and_end_at_a_future_reset_window_or_success",
       "a_bots_own_key_is_never_kept_as_a_login_another_bot_shares")
supplement("fallback", "tests/fallback_parity", "replay_keeps_the_newest_contiguous_visible_messages_in_order",
       "a_fallback_replays_the_newest_messages_that_fit_oldest_first_with_its_own_replies")
supplement("fallback", "tests/fallback_parity", "replay_keeps_the_newest_contiguous_visible_messages_in_order",
       "a_first_turn_pack_is_the_conversations_own_and_leaves_out_what_its_readers_may_not_read")
relate("fallback", "tests/fallback_parity", "managed_limits_try_each_company_provider_once_in_order",
       "a_hop_that_hits_its_limit_too_moves_on_to_the_next_row_it_has_not_tried")
relate("fallback", "tests/fallback_parity", "managed_limits_try_each_company_provider_once_in_order",
       "a_turn_whose_every_hop_hits_its_limit_tries_each_place_once_and_ends")
relate("gateway_relay", "tests/gateway_parity", "retry_after_tracks_the_latest_answer_without_a_second_dispatch",
       "gateway_retry_after_reaches_the_turn_without_inventing_an_hour")
relate("gateway_relay", "tests/gateway_parity", "limits_and_deadlines_do_not_reset_for_a_fallback",
       "primary_and_fallback_share_one_deadline_inside_the_rotation_grace")
supplement("gateway_relay", "tests/gateway_parity", "request_bytes_pass_unchanged_and_connection_headers_stay_local",
       "a_turn_reaches_the_gateway_with_the_key_it_never_holds")
relate("gateway_relay", "tests/gateway_parity", "request_bytes_pass_unchanged_and_connection_headers_stay_local",
       "a_turn_gets_past_an_edge_that_refuses_any_agent_but_ticos")
supplement("gateway_relay", "tests/gateway_parity", "refused_requests_never_reach_the_hub",
       "another_token_or_path_gets_nothing_sent")
relate("gateway_relay", "tests/gateway_parity", "redirects_and_upstream_failures_are_not_followed_or_repeated",
       "a_redirect_is_neither_followed_nor_handed_on")
supplement("gateway_relay", "tests/gateway_parity", "slow_heads_may_finish_and_stalled_ones_expire",
       "a_head_split_across_reads_is_found_and_a_stalled_one_times_out")
relate("gateway_relay", "tests/gateway_parity", "gateway_and_tool_bodies_share_room_until_upstream_answers",
       "a_body_past_the_shared_budget_is_refused")
relate("gateway_relay", "tests/gateway_parity", "unread_answers_allow_bursts_but_do_not_wait_forever",
       "a_caller_that_reads_an_answer_in_bursts_gets_it_whole")
supplement("gateway_relay", "src/turn/authority", "changing_providers_never_extends_an_attempt",
       "primary_and_fallback_share_one_deadline_inside_the_rotation_grace")

relate("hosts/codex", "tests/codex_diagnostics", "pinned_codex_failure_details_follow_the_two_failed_calls",
       "a_failed_call_keeps_its_command_and_output_tail_scrubbed_and_a_good_one_keeps_nothing")
supplement("hosts/codex", "tests/codex_diagnostics", "only_a_finished_failure_adds_one_diagnostic",
       "a_failed_call_keeps_its_command_and_output_tail_scrubbed_and_a_good_one_keeps_nothing")
supplement("hosts/codex", "tests/codex_diagnostics", "credentials_are_masked_before_character_line_and_byte_bounds",
       "a_failed_call_keeps_its_command_and_output_tail_scrubbed_and_a_good_one_keeps_nothing")
supplement("hosts/codex", "tests/codex_diagnostics", "each_kind_of_call_keeps_its_input_and_its_own_error_text",
       "a_failed_call_keeps_its_command_and_output_tail_scrubbed_and_a_good_one_keeps_nothing")
relate("hosts/codex", "tests/codex_diagnostics", "a_late_failure_is_not_charged_to_the_next_turn",
       "an_earlier_turns_failed_call_is_not_the_next_turns_diagnostic")
relate("hosts/codex", "tests/codex_diagnostics", "a_waiting_turn_does_not_take_over_an_earlier_subagent",
       "a_later_turn_waiting_on_an_earlier_turns_subagent_leaves_its_tool_on_the_earlier_turn")
supplement("hosts/codex", "tests/codex_diagnostics", "managed_codex_uploads_the_failure_but_not_the_successful_call",
       "a_failed_call_keeps_its_command_and_output_tail_scrubbed_and_a_good_one_keeps_nothing")
relate("hosts/claude", "tests/claude_windows", "both_plan_windows_report_their_own_share_reset_and_status",
       "both_usage_windows_carry_their_percentage")
supplement("hosts/claude", "tests/claude_windows", "unreadable_shares_are_unknown_and_unlisted_windows_are_left_out",
       "both_usage_windows_carry_their_percentage")
relate("hosts/claude", "tests/claude_windows", "unreadable_shares_are_unknown_and_unlisted_windows_are_left_out",
       "the_named_window_takes_the_events_own_utilization")
supplement("hosts/claude", "tests/claude_windows", "outer_fields_fill_only_gaps_in_the_named_window",
       "the_named_window_takes_the_events_own_utilization")
relate("hosts/claude", "tests/claude_windows", "a_model_week_is_marked_and_an_unknown_window_stays_unknown",
       "a_models_own_week_carries_its_percentage_and_says_it_is_one_models")
relate("hosts/claude", "tests/claude_windows", "a_model_week_never_replaces_or_holds_the_plan_week",
       "a_model_scoped_week_is_never_the_plans_week")
relate("hosts/claude", "tests/claude_windows", "an_almost_full_window_does_not_extend_the_hold_past_the_spent_one",
       "a_window_just_short_of_full_is_never_read_as_spent")
relate("hosts/claude", "tests/claude_windows", "a_refused_window_holds_the_login_until_its_own_reset",
       "a_refused_turns_event_gives_the_reset")
relate("hosts/claude", "tests/claude_windows", "only_a_refusal_extra_usage_does_not_cover_ends_the_turn",
       "a_rejection_extra_usage_pays_for_is_no_limit")
relate("hosts/claude", "tests/claude_windows", "only_a_refusal_extra_usage_does_not_cover_ends_the_turn",
       "a_limit_paid_by_overage_keeps_the_turn_running")
relate("hosts/claude", "tests/claude_windows", "a_blocked_reply_reports_the_window_without_a_separate_event",
       "a_reply_the_limit_blocked_marks_the_limit_and_its_reset_with_no_rate_limit_event")
relate("hosts/claude", "tests/claude_windows", "only_claudes_own_words_count_as_a_limit_notice",
       "only_claudes_own_notice_is_a_limit")
supplement("hosts/claude", "tests/claude_windows", "only_claudes_own_words_count_as_a_limit_notice",
       "a_steer_after_a_limit_notice_waits_for_the_next_turn")

relate("hosts/antigravity", "tests/acp_interruptions", "the_sign_in_prompt_ends_a_google_account_turn_at_any_stage",
       "a_sign_in_agy_has_not_got_fails_the_turn_as_one")
relate("hosts/antigravity", "tests/acp_interruptions", "ordinary_links_and_other_sign_in_methods_do_not_end_the_turn",
       "a_key_or_google_cloud_turn_keeps_its_method_and_a_sign_in_link_does_not_end_it")
supplement("hosts/antigravity", "tests/acp_interruptions", "refused_requests_name_a_missing_sign_in_but_not_a_network_fault",
       "a_sign_in_agy_has_not_got_fails_the_turn_as_one")
supplement("hosts/antigravity", "tests/acp_interruptions", "refused_requests_name_a_missing_sign_in_but_not_a_network_fault",
       "signed_out_ignores_oauth_network_and_dns_errors")
supplement("hosts/antigravity", "tests/acp_interruptions", "the_last_recorded_step_can_fail_a_normal_end",
       "an_error_the_session_log_records_fails_the_turn_agy_ended_as_an_answer")
relate("hosts/antigravity", "tests/acp_interruptions", "an_account_to_verify_keeps_its_link_in_a_separate_field",
       "a_google_account_to_verify_fails_the_turn_as_a_sign_in_with_its_link")
relate("hosts/antigravity", "src/providers/acp/outcome", "only_a_google_host_is_passed_on_for_verification",
       "a_validation_required_refusal_is_read_with_its_link")
relate("hosts/antigravity", "tests/acp_interruptions", "an_answer_lost_to_a_404_is_continued_once",
       "a_404_after_the_model_answered_is_continued_in_the_same_conversation_and_one_before_fails")
relate("hosts/antigravity", "tests/acp_interruptions", "a_continued_turn_reports_the_usage_of_both_prompts_once",
       "a_continued_turn_counts_both_prompts_tokens_however_it_ends")
relate("hosts/antigravity", "tests/acp_interruptions", "a_requested_stop_is_neither_continued_nor_turned_into_a_failure",
       "a_stop_before_the_continuation_ends_the_turn_without_sending_it")
supplement("hosts/antigravity", "tests/acp_interruptions", "a_requested_stop_is_neither_continued_nor_turned_into_a_failure",
       "a_stopped_turn_is_cancelled_in_agy_and_its_process_kept")
relate("hosts/antigravity", "tests/acp_interruptions", "a_recorded_quota_keeps_the_most_specific_reset",
       "a_quota_failure_keeps_the_reset_agy_named")
supplement("hosts/antigravity", "tests/acp_interruptions", "a_recorded_quota_keeps_the_most_specific_reset",
       "a_quota_error_sent_as_json_keeps_its_reset")
supplement("hosts/antigravity", "tests/acp_interruptions", "a_typed_refusal_yields_only_to_a_specific_other_cause",
       "a_quota_failure_keeps_the_reset_agy_named")
supplement("hosts/antigravity", "tests/acp_interruptions", "a_typed_refusal_yields_only_to_a_specific_other_cause",
       "agys_quota_notice_as_reply_text_fails_the_turn_on_its_usage_limit")
relate("hosts/antigravity", "tests/acp_interruptions", "an_answer_cut_short_is_a_failure_whatever_the_step_says",
       "a_turn_cut_short_fails_and_a_tool_seen_only_in_an_update_still_ran")
relate("hosts/antigravity", "tests/acp_interruptions", "a_refused_prompt_separates_capacity_from_the_logins_quota",
       "antigravity_429_quota_and_auth_refusals_emit_structured_failure_codes")
supplement("hosts/antigravity", "src/providers/acp/outcome", "capacity_words_yield_to_a_quota_or_reset",
       "antigravity_429_quota_and_auth_refusals_emit_structured_failure_codes")
relate("hosts/antigravity", "tests/acp_interruptions", "only_the_clis_own_error_line_classifies_an_exit",
       "a_quota_body_after_agy_exits_keeps_its_reset")
supplement("hosts/antigravity", "tests/acp_interruptions", "only_the_clis_own_error_line_classifies_an_exit",
       "antigravity_429_quota_and_auth_refusals_emit_structured_failure_codes")
supplement("hosts/antigravity", "tests/acp_interruptions", "a_silent_prompt_reports_its_recorded_cause",
       "a_prompt_agy_goes_silent_on_fails_and_its_process_goes")

relate("runner", "tests/heartbeat_rollback", "a_rolled_back_hub_loses_only_model_weeks_until_it_reads_them_again",
       "a_server_rolled_back_loses_only_each_models_own_week")
relate("runner", "tests/heartbeat_rollback", "account_windows_wait_for_support_and_leave_after_a_rollback",
       "accounts_stay_here_until_the_server_takes_them")
relate("runner", "tests/heartbeat_rollback", "a_floor_hub_loses_only_plan_usage_and_the_browser_report",
       "a_new_runner_checks_in_with_a_floor_hub_that_refuses_plan_usage_and_the_browser_report")
relate("readiness_extra", "tests/heartbeat_rollback", "own_login_refusals_hold_usage_and_key_apart",
       "an_older_server_loses_only_the_own_logins_usage_windows")
relate("readiness_extra", "tests/heartbeat_rollback", "own_login_refusals_hold_usage_and_key_apart",
       "an_older_server_loses_only_the_own_logins_key_source")
supplement("runner", "src/supervisor/heartbeat", "a_model_week_refusal_spares_both_plan_weeks_and_waits_for_support",
       "a_server_rolled_back_loses_only_each_models_own_week")
supplement("runner", "src/supervisor/heartbeat", "an_unlocated_refusal_takes_accounts_but_not_a_named_plan_week",
       "accounts_stay_here_until_the_server_takes_them")
supplement("gittests", "tests/backup_parity", "commits_are_copied_once_and_again_after_five_minutes",
       "an_unpushed_commit_is_copied_to_its_wip_branch_and_copied_again_only_once_it_moves")
relate("gittests", "tests/backup_parity", "a_refused_copy_gives_a_reason_and_waits_an_hour_across_a_restart",
       "a_copy_that_cannot_be_pushed_says_why_keeps_the_checkout_and_is_retried_after_an_hour")
supplement("gittests", "tests/backup_parity", "a_copy_replaces_only_its_own_previous_history",
       "a_copy_never_replaces_other_work_on_its_wip_branch")
relate("gittests", "tests/backup_parity", "redirected_origins_receive_no_copy",
       "a_copy_goes_only_to_the_checkouts_own_repository")
supplement("gittests", "tests/backup_parity", "a_fetched_copy_does_not_count_as_publication",
       "a_copy_is_not_published_work")
relate("gittests", "tests/backup_parity", "a_stalled_copy_leaves_inspection_and_removal_available",
       "a_stalled_remote_holds_up_neither_the_checkouts_git_nor_its_removal")
relate("gittests", "tests/backup_parity", "passes_and_reports_continue_beside_one_stalled_copy",
       "a_stalled_copy_holds_back_neither_the_next_pass_nor_its_reports")
relate("gittests", "tests/backup_parity", "one_stalled_repository_does_not_delay_another",
       "a_stalled_copy_holds_back_no_other_checkouts_copy")
relate("gittests", "tests/backup_parity", "a_queued_copy_lands_after_stalled_ones_reach_their_deadline",
       "a_healthy_copy_behind_more_stalled_ones_than_slots_still_lands_within_minutes")
relate("gittests", "tests/backup_parity", "a_copy_remains_after_publication_and_checkout_removal",
       "a_wip_copy_survives_removal_even_once_the_default_branch_holds_its_work")
supplement("gittests", "tests/backup_parity", "a_new_disk_restores_the_copy_ahead_of_the_task_branch",
       "a_checkout_rebuilt_on_a_fresh_disk_starts_from_its_wip_copy_not_the_older_task_branch")
relate("drive", "tests/queued_inputs", "refused_and_waiting_inputs_survive_a_lost_lease_without_another_turn",
       "inputs_a_steer_refused_start_no_new_turn_after_the_lease_is_lost")
relate("drive", "tests/queued_inputs", "stop_records_the_message_pi_queued_and_starts_nothing_for_it",
       "a_stop_on_a_pi_turn_records_the_message_pi_had_queued_and_starts_no_turn_after_it")

relate("profiles", "tests/profile_reload", "a_run_reports_profiles_added_and_removed_without_a_restart",
       "a_profile_added_or_taken_out_is_reported_at_once_not_from_the_minute_cache")
relate("runner", "tests/profile_reload", "a_run_reports_profiles_added_and_removed_without_a_restart",
       "a_profile_made_or_taken_out_while_running_counts_without_a_restart")
supplement("runner", "tests/profile_reload", "reload_takes_profile_edits_and_keeps_the_last_good_read",
       "a_profile_made_or_taken_out_while_running_counts_without_a_restart")
relate("config", "tests/profile_reload", "reload_takes_profile_edits_and_keeps_the_last_good_read",
       "only_the_profile_keys_are_taken_from_a_fresh_read")
supplement("profiles", "tests/profile_reload", "removal_deletes_only_the_runners_folder_and_never_the_default",
       "a_removed_profile_leaves_runner_json_and_its_folder_but_not_the_default_or_a_foreign_folder")
supplement("login_tests", "tests/profile_reload", "queue_removal_keeps_a_folder_until_confirmed_and_its_last_login_leaves",
       "remove_waits_for_tico_runs_alone_on_the_subscription_and_keeps_a_login_it_cannot_check")
relate("profiles", "tests/profile_reload", "sign_out_drops_the_windows_limit_and_account_of_that_login_only",
       "a_signed_out_profile_forgets_its_account")
supplement("login_tests", "tests/profile_reload", "sign_out_drops_the_windows_limit_and_account_of_that_login_only",
       "sign_out_and_switch_account_on_the_computers_own_codex_login")
relate("execute/tests", "tests/page_sessions", "managed_pages_start_alone_and_leave_the_private_chat_resumable",
       "make_page_uses_its_own_provider_session")
supplement("execute/tests", "tests/page_sessions", "managed_page_epochs_cannot_apply_or_undo_a_chat_clear",
       "make_page_uses_its_own_provider_session")
supplement("execute/tests", "tests/page_sessions", "managed_page_epochs_cannot_apply_or_undo_a_chat_clear",
       "a_chat_clear_resets_its_root_session_and_its_sub_threads_and_not_the_bots_shared_thread")
relate("execute/tests", "tests/page_sessions", "managed_bot_and_conversation_threads_follow_their_own_epochs",
       "the_shared_bot_thread_moves_with_the_bots_epoch_and_any_other_with_its_conversations")
supplement("execute/tests", "tests/page_sessions", "managed_older_hub_counters_are_compared_per_conversation",
       "the_shared_bot_thread_moves_with_the_bots_epoch_and_any_other_with_its_conversations")
supplement("execute/tests", "tests/page_sessions", "a_page_cannot_revoke_a_running_chat_or_continue_its_thread",
       "make_page_uses_its_own_provider_session")
supplement("execute/tests", "tests/page_sessions", "a_task_ignores_counters_from_other_rooms_and_a_clear_drops_its_side_thread",
       "the_shared_bot_thread_moves_with_the_bots_epoch_and_any_other_with_its_conversations")
supplement("state", "tests/page_sessions", "a_task_ignores_counters_from_other_rooms_and_a_clear_drops_its_side_thread",
       "a_session_clear_and_computer_fence_drop_only_affected_threads")
relate("sessions", "src/jobs/worktrees/turn/priority", "people_take_the_checkout_before_a_routine_already_waiting",
       "a_persons_turn_gets_the_checkout_before_a_routine_waiting_for_it")
supplement("sessions", "tests/checkout_priority", "a_person_who_arrives_later_runs_in_the_checkout_before_a_waiting_routine",
       "a_persons_turn_gets_the_checkout_before_a_routine_waiting_for_it")
relate("sessions", "src/jobs/worktrees/turn/copying/tests", "new_task_checkouts_are_written_one_at_a_time_across_repositories",
       "cold_checkout_serializes_to_one_and_hands_back_on_timeout")
supplement("sessions", "src/jobs/worktrees/turn/copying/tests", "an_expired_checkout_is_removed_and_its_turn_never_uses_the_base",
       "cold_checkout_serializes_to_one_and_hands_back_on_timeout")
supplement("sessions", "tests/checkout_priority", "a_task_whose_checkout_expires_ends_unstarted_without_its_fallback",
       "cold_checkout_serializes_to_one_and_hands_back_on_timeout")
supplement("execute/tests", "tests/checkout_priority", "a_task_whose_checkout_expires_ends_unstarted_without_its_fallback",
       "cold_checkout_serializes_to_one_and_hands_back_on_timeout_unstarted")

relate("execute/tests", "tests/continuity", "replacement_tells_the_task_about_its_new_session_before_the_final_header",
       "a_new_sessions_notes_go_before_the_run_header_which_ends_the_prompt")
relate("execute/tests", "tests/runner", "launch_failure_only_uses_an_explicit_fallback_even_on_the_same_login",
       "a_turn_whose_harness_never_took_its_prompt_reports_no_notes_given")
relate("execute/tests", "tests/runner", "task_and_limit_side_sessions_hold_only_the_lists_the_child_received",
       "a_resumed_fallback_side_session_is_not_given_unchanged_notes_again")

relate("drive", "tests/runner", "capacity_retries_have_empty_input_and_quota_never_retries",
       "a_codex_turn_on_a_busy_model_goes_on_in_its_thread_without_its_prompt_again")
relate("drive", "tests/runner", "stop_cancels_an_overload_wait_before_a_new_start",
       "a_stop_while_a_busy_codex_turn_waits_for_its_retry_starts_no_turn")

relate("hosts/pi", "tests/pi_requests", "each_assistant_message_is_one_request_and_the_requests_add_up_to_the_totals",
       "each_assistant_message_is_one_priced_request_and_they_add_up_to_the_totals")
supplement("hosts/pi", "tests/pi_requests", "usage_names_and_number_forms_all_count_toward_the_same_request",
       "models_efforts_usage_and_keys_follow_the_python_host")
supplement("hosts/pi", "tests/pi_requests", "a_managed_turn_completes_with_every_request_only_when_the_hub_reads_them",
       "each_assistant_message_is_one_priced_request_and_they_add_up_to_the_totals")
relate("hosts/pi", "src/providers/pi", "a_steer_answered_late_is_delivered_once_and_never_clears_the_next_turn",
       "a_steer_acknowledged_after_a_newer_turn_starts_is_delivered_once_and_clears_nothing")
relate("hosts/pi", "src/providers/pi", "a_steer_that_may_not_be_sent_leaves_no_request_behind",
       "an_ask_whose_check_fails_under_the_lock_is_never_sent")
supplement("hosts/pi", "src/providers/pi", "a_steer_left_unanswered_by_a_stop_cannot_touch_the_next_turn",
       "a_steer_acknowledged_after_a_newer_turn_starts_is_delivered_once_and_clears_nothing")

supplement("hosts/claude", "tests/claude_restore", "a_missing_session_waits_for_exit_then_restarts_once_under_the_same_thread",
       "a_zero_turn_error_before_the_prompt_is_still_the_turns_outcome")
supplement("hosts/claude", "tests/claude_restore", "a_second_missing_answer_and_an_unrelated_early_error_fail_the_turn",
       "a_zero_turn_error_before_the_prompt_is_still_the_turns_outcome")
relate("hosts/claude", "tests/claude_restore", "a_child_stopped_after_its_output_closed_can_still_be_replaced",
       "a_missing_session_answer_from_a_claude_stopped_after_its_output_closed_still_restarts")
relate("hosts/claude", "tests/claude_restore", "a_required_session_fails_at_once_with_the_original_error",
       "a_capacity_continuation_with_a_missing_claude_session_never_restarts")
supplement("hosts/claude", "tests/claude_restore", "a_managed_required_session_is_never_sent_to_a_replacement",
       "a_capacity_continuation_with_a_missing_claude_session_never_restarts")
relate("hosts/claude", "tests/claude_restore", "follow_ups_move_behind_the_full_prompt_and_ahead_of_newer_steers",
       "a_missing_session_restores_with_its_follow_ups_in_order")
supplement("hosts/claude", "tests/claude_restore", "a_managed_turn_restores_history_and_an_acknowledged_follow_up",
       "a_missing_session_restores_with_its_follow_ups_in_order")
relate("execute/tests", "tests/claude_restore", "a_managed_turn_restores_history_and_an_acknowledged_follow_up",
       "a_new_session_in_place_of_a_missing_one_reports_the_notes_its_replacement_prompt_gave")

relate("turn_limits", "tests/turn_limits", "default_limits_leave_room_for_the_runner",
       "a_turn_gets_most_of_the_machine_but_never_all_of_it")
relate("turn_limits", "tests/turn_limits", "overrides_change_one_limit_and_bad_values_disable_all",
       "ops_override_the_limits_and_a_bad_value_says_so")
relate("turn_limits", "tests/turn_limits", "scope_names_contain_only_the_attempt_and_process",
       "the_scope_is_named_for_the_attempt_and_the_harness_pid")
relate("turn_limits", "tests/turn_limits", "a_reused_process_is_owned_by_its_launch_scope",
       "a_reused_process_is_looked_up_by_the_scope_it_was_started_in")
relate("turn_limits", "tests/turn_limits", "the_scope_request_carries_limits_and_the_runner_binding",
       "the_scope_asks_systemd_for_the_limits_bound_to_the_runner")
relate("turn_limits", "tests/turn_limits", "wrapped_arguments_round_trip_and_malformed_ones_are_refused",
       "the_wrapper_runs_the_harness_after_its_own_arguments")
supplement("turn_limits", "tests/turn_limits", "a_required_job_starts_only_inside_a_bounded_work_slice",
       "v2_job_verifies_parent_slice_and_fails_closed")
relate("turn_limits", "tests/turn_limits", "a_memory_kill_is_read_from_live_and_finished_scopes",
       "a_kill_at_the_limit_is_read_from_the_cgroup")
relate("turn_limits", "tests/turn_limits", "only_a_capable_cloud_machine_is_limited",
       "nowhere_but_a_linux_cloud_machine_is_limited")
supplement("turn_limits", "tests/turn_limits", "managed_failure_reports_its_recorded_memory_kill",
       "a_kill_at_the_limit_is_read_from_the_cgroup")
supplement("turn_limits", "tests/turn_limits", "managed_memory_kill_is_not_a_quota_fallback",
       "a_kill_at_the_limit_is_read_from_the_cgroup")

relate("hosts/codex", "tests/codex_park", "a_goal_turn_buffered_before_parking_is_paused_then_interrupted_once",
       "a_goal_turn_started_as_the_app_server_is_parked_is_paused_and_interrupted")
relate("hosts/codex", "tests/codex_park", "a_goal_turn_started_while_kept_is_interrupted_even_when_its_pause_fails",
       "a_goal_turn_codex_starts_while_the_app_server_is_kept_is_paused_and_interrupted")
relate("hosts/codex", "tests/codex_park", "takeover_waits_for_the_goal_pause_and_the_stopped_turn_cannot_end_the_next",
       "the_next_attempt_takes_a_kept_app_server_only_after_its_goal_pause_has_landed")
relate("hosts/codex", "tests/codex_park", "only_commands_with_a_live_terminal_hold_the_kept_process",
       "a_command_in_a_live_background_terminal_still_holds_the_process")
supplement("hosts/codex", "tests/codex_park", "only_commands_with_a_live_terminal_hold_the_kept_process",
       "a_kept_app_server_whose_commands_ended_goes_idle_after_its_turn")
relate("hosts/codex", "tests/codex_park", "commands_of_failed_and_parked_turns_are_checked_after_those_turns_end",
       "a_command_of_a_turn_an_error_ended_does_not_outlive_the_retry")
relate("hosts/codex", "tests/codex_park", "an_earlier_subagent_command_holds_the_process_past_an_interrupted_turn",
       "an_earlier_turns_subagent_tool_still_holds_the_process_after_a_later_turn_is_interrupted")
supplement("hosts/codex", "tests/codex_park", "manual_compact_prevents_reuse_even_after_another_turn",
       "an_app_server_given_a_compact_or_whose_lease_was_lost_is_not_kept")
supplement("hosts/codex", "tests/codex_park", "managed_attempt_reuses_the_process_after_its_parked_goal_turn_is_stopped",
       "the_next_attempt_takes_a_kept_app_server_only_after_its_goal_pause_has_landed")
supplement("hosts/codex", "tests/codex_park", "managed_compact_command_is_followed_by_a_fresh_process",
       "an_app_server_given_a_compact_or_whose_lease_was_lost_is_not_kept")

relate("hosts/antigravity", "tests/acp_boundaries", "a_tool_ends_the_message_before_it_and_only_later_text_is_the_answer",
       "a_tool_boundary_excludes_earlier_chunks_from_the_final_message")
relate("hosts/antigravity", "tests/acp_boundaries", "a_tool_ends_the_message_before_it_and_only_later_text_is_the_answer",
       "the_reply_streams_as_agy_sends_it")
supplement("hosts/antigravity", "tests/acp_boundaries", "a_thought_is_work_but_neither_cuts_nor_joins_the_answer",
       "a_new_threads_conversation_is_kept_only_once_the_model_worked_or_the_turn_succeeded")
supplement("hosts/antigravity", "tests/acp_boundaries", "updates_without_text_prove_work_and_a_quota_notice_does_not",
       "a_replacement_refused_before_any_work_keeps_the_saved_record")
supplement("hosts/antigravity", "tests/acp_boundaries", "updates_without_text_prove_work_and_a_quota_notice_does_not",
       "agys_quota_notice_as_reply_text_fails_the_turn_on_its_usage_limit")
supplement("hosts/antigravity", "tests/acp_boundaries", "a_notice_inside_a_longer_answer_is_part_of_the_answer",
       "agys_quota_notice_as_reply_text_fails_the_turn_on_its_usage_limit")
supplement("hosts/antigravity", "tests/acp_boundaries", "a_turn_cut_short_keeps_its_partial_text_out_of_the_answer",
       "a_turn_cut_short_fails_and_a_tool_seen_only_in_an_update_still_ran")
supplement("hosts/antigravity", "tests/acp_boundaries", "a_tool_seen_only_in_updates_is_reported_once_before_a_refusal",
       "a_turn_cut_short_fails_and_a_tool_seen_only_in_an_update_still_ran")
relate("hosts/antigravity", "tests/acp_boundaries", "a_resumed_conversation_refused_before_work_is_kept_warm_and_cold",
       "a_refusal_before_any_work_keeps_the_saved_conversation")
supplement("hosts/antigravity", "tests/acp_boundaries", "a_replacement_refused_before_work_gives_way_to_the_saved_conversation",
       "a_replacement_refused_before_any_work_keeps_the_saved_record")
supplement("hosts/antigravity", "tests/acp_boundaries", "a_new_conversation_is_continued_only_after_work_or_success",
       "a_new_threads_conversation_is_kept_only_once_the_model_worked_or_the_turn_succeeded")
supplement("hosts/antigravity", "tests/acp_boundaries", "a_stopped_prompt_commits_its_conversation_only_with_a_result",
       "a_stopped_turn_is_cancelled_in_agy_and_its_process_kept")
supplement("hosts/antigravity", "tests/acp_boundaries", "managed_refusals_keep_the_saved_binding_with_and_without_partial_text",
       "a_refusal_before_any_work_keeps_the_saved_conversation")
supplement("hosts/antigravity", "tests/acp_boundaries", "a_managed_first_turn_refused_before_work_saves_no_conversation",
       "a_new_threads_conversation_is_kept_only_once_the_model_worked_or_the_turn_succeeded")
relate("screen", "tests/screen_displays", "an_override_must_be_a_colon_and_up_to_five_digits",
       "the_display_override_is_a_colon_and_a_number")
relate("screen", "tests/screen_displays", "live_locks_and_served_sockets_are_passed_over",
       "a_display_another_x_server_holds_is_passed_over")
relate("screen", "tests/screen_displays", "stale_or_unreadable_claims_leave_a_display_free",
       "a_stale_lock_and_socket_leave_the_display_free")
relate("screen", "tests/screen_displays", "an_override_never_searches_and_names_the_holder",
       "the_override_is_used_exactly_and_says_who_holds_it")
relate("screen", "tests/screen_displays", "a_holder_is_described_only_as_far_as_it_is_known",
       "the_reason_names_the_holder_only_when_it_can")
relate("screen", "tests/screen_displays", "a_full_range_says_so_and_an_override_can_leave_it",
       "every_display_in_use_says_so")
relate("screen", "tests/screen_displays", "a_display_is_ours_only_when_its_lock_names_our_server",
       "a_display_is_ours_only_when_its_lock_names_our_xvfb")
supplement("screen", "tests/screen_displays", "turn_displays_are_on_unless_the_setting_says_off",
       "turn_display_flag_and_session_display_parsing_behave_safely")
supplement("screen", "tests/screen_displays", "managed_offer_follows_the_chosen_display",
       "the_override_is_used_exactly_and_says_who_holds_it")
supplement("screen", "tests/screen_displays", "managed_offer_follows_the_chosen_display",
       "the_capability_is_offered_only_when_on_and_usable")
relate("screen", "src/integrations/screen/displays", "a_silent_server_backs_off_then_names_its_display",
       "an_xvfb_that_does_not_serve_its_own_display_is_never_taken_as_up")
supplement("screen", "src/integrations/screen/displays", "a_display_taken_during_our_start_is_passed_over",
       "an_xvfb_that_does_not_serve_its_own_display_is_never_taken_as_up")
supplement("screen", "src/integrations/screen/displays", "turns_skip_held_numbers_and_share_the_main_display_as_a_last_resort",
       "concurrent_turns_receive_distinct_displays_and_clean_up_on_drop")
relate("screen", "src/integrations/screen/managed_tests", "a_lost_main_server_drops_its_grants_and_comes_back_elsewhere",
       "live_the_screen_takes_the_next_free_display_or_the_override")
supplement("screen", "src/integrations/screen/managed_tests", "turns_skip_held_displays_and_then_share_the_main_one",
       "readiness_includes_active_turn_displays_only_when_hub_supports_them")
supplement("screen", "src/integrations/screen/managed_tests", "turns_skip_held_displays_and_then_share_the_main_one",
       "concurrent_turns_receive_distinct_displays_and_clean_up_on_drop")
relate("repositories", "tests/repair_locks", "sealed_settings_return_without_touching_refs_index_stash_or_worktrees",
       "unreadable_base_format_preserves_unpushed_branches_stash_index_files_and_worktrees")
supplement("repositories", "tests/repair_locks", "unreadable_formats_extensions_and_includes_are_left_byte_for_byte",
       "unreadable_base_format_preserves_unpushed_branches_stash_index_files_and_worktrees")
relate("repositories", "tests/repair_locks", "unreadable_formats_extensions_and_includes_are_left_byte_for_byte",
       "config_staging_keeps_all_extensions_and_refuses_unknown_formats")
relate("repositories", "tests/repair_locks", "unreadable_formats_extensions_and_includes_are_left_byte_for_byte",
       "reftable_base_format_is_preserved_or_repair_is_refused")
supplement("repositories", "tests/repair_locks", "recent_and_old_locks_are_named_and_left_for_a_person",
       "unreadable_base_format_preserves_unpushed_branches_stash_index_files_and_worktrees")
relate("repositories", "src/jobs/repositories/repair/config/tests", "lock_excludes_git_until_one_install_keeps_the_old_text_and_mode",
       "base_config_repair_holds_gits_lock_until_atomic_install")
relate("repositories", "src/jobs/repositories/repair/config/tests", "late_lock_and_completed_edit_both_survive_a_refused_install",
       "base_config_repair_preserves_late_git_locks_and_completed_edits")
relate("repositories", "tests/repair_locks", "adopted_origin_must_match_before_other_settings_are_restored",
       "malformed_adopted_base_config_keeps_the_original_instead_of_a_local_mirror_origin")
relate("repositories", "tests/mirror_races", "relocation_refuses_a_worktree_added_during_the_source_query",
       "mirror_relocation_refuses_a_git_worktree_added_during_the_remote_query")
supplement("repositories", "tests/mirror_races", "relocation_refuses_a_late_worktree_even_if_the_mirror_is_damaged_again",
       "mirror_relocation_refuses_a_git_worktree_added_during_the_remote_query")
supplement("repositories", "src/jobs/repositories/mirror/tests", "a_worktree_registered_just_before_the_move_puts_the_mirror_back",
       "mirror_relocation_refuses_a_git_worktree_added_during_the_remote_query")
supplement("repositories", "tests/mirror_races", "relocation_refuses_an_object_user_added_during_the_source_query",
       "mirror_rebuild_refuses_a_repository_using_its_objects")
supplement("repositories", "tests/mirror_races", "relocation_refuses_refs_and_locks_changed_during_the_source_query",
       "mirror_rebuild_refuses_unpublished_refs_and_different_remote_shas")
supplement("repositories", "tests/mirror_races", "a_quiet_source_query_still_allows_the_rebuild",
       "only_a_git_unreadable_default_format_mirror_is_preserved_before_rebuild")
relate("hosts/mod", "tests/acp_boundaries", "blank_text_opens_no_paragraph_and_an_empty_chunk_keeps_the_next_break",
       "a_new_message_starts_a_paragraph_and_pieces_of_one_message_join_with_nothing")

relate("execute/tests", "src/turn/held/sessions", "only_tools_reservations_and_busy_answers_keep_a_limited_turn",
       "a_tool_the_drive_saw_before_it_failed_keeps_the_turn_from_any_fallback")
relate("execute/tests", "src/turn/held/sessions", "only_tools_reservations_and_busy_answers_keep_a_limited_turn",
       "a_turn_at_capacity_after_it_acted_keeps_its_thread_and_the_next_turn_continues_it")
relate("execute/tests", "src/turn/held/sessions", "only_an_interrupted_primary_treats_a_failed_save_as_fatal",
       "a_completed_turn_is_not_replayed_on_fallback_when_local_session_state_cannot_be_saved")
supplement("execute/tests", "tests/fallback_sessions", "a_tool_before_the_limit_ends_the_turn_and_a_notice_does_not",
       "a_turn_whose_tool_ran_before_its_quota_ran_out_never_falls_back")
relate("execute/tests", "tests/fallback_sessions", "a_tool_before_the_limit_ends_the_turn_and_a_notice_does_not",
       "a_turn_whose_tool_ran_never_takes_the_companys_fallback_either")
supplement("execute/tests", "tests/fallback_sessions", "a_finished_turn_survives_each_failed_session_save_without_a_replay",
       "a_completed_turn_is_not_replayed_on_fallback_when_local_session_state_cannot_be_saved")
supplement("execute/tests", "tests/fallback_sessions", "a_task_keeps_one_side_session_per_fallback_model",
       "a_tasks_next_limit_fallback_on_the_same_model_resumes_its_side_session")
supplement("execute/tests", "tests/fallback_sessions", "a_task_keeps_one_side_session_per_fallback_model",
       "a_fallback_hop_leaves_the_primarys_saved_session_for_its_next_turn")
relate("execute/tests", "tests/fallback_sessions", "a_limit_mid_turn_resumes_the_side_session_a_held_turn_used",
       "a_primary_out_of_quota_mid_turn_resumes_the_tasks_side_session_on_its_fallback")
supplement("execute/tests", "tests/fallback_sessions", "a_limit_mid_turn_resumes_the_side_session_a_held_turn_used",
       "a_fallback_hop_leaves_the_primarys_saved_session_for_its_next_turn")
relate("execute/tests", "tests/fallback_sessions", "compacting_first_replaces_only_the_side_session",
       "a_limit_fallback_told_to_compact_first_begins_a_new_side_session")
relate("execute/tests", "tests/fallback_sessions", "a_lost_cleared_or_chat_side_session_starts_again_as_a_fallback",
       "a_limit_fallback_begins_a_new_side_session_when_its_last_one_cannot_serve")
relate("hosts/claude", "tests/claude_wait", "an_answered_turn_hands_over_its_shell_when_the_wait_ends",
       "an_answered_turn_waiting_only_on_its_shell_ends_and_the_shell_runs_on")
relate("hosts/claude", "tests/claude_wait", "model_work_and_subagents_outlast_the_wait",
       "a_turn_still_working_or_running_a_subagent_waits_as_before")
supplement("hosts/claude", "tests/claude_wait", "a_shell_that_ends_in_time_completes_the_turn_without_a_wait",
       "the_turn_ends_when_its_background_work_does")
relate("hosts/claude", "tests/claude_wait", "a_follow_up_restarts_the_wait_until_expiry_and_is_refused_after_it",
       "a_follow_up_sent_while_the_wait_ends_is_refused_for_the_next_turn_not_lost")
relate("hosts/claude", "tests/claude_wait", "a_stop_or_an_exit_during_the_lookup_hands_over_no_shell",
       "a_turn_cut_short_while_its_wait_looks_for_shells_leaves_nothing_running")
relate("hosts/claude", "tests/claude_wait", "only_a_shell_with_its_own_output_file_is_retained",
       "a_turn_ended_on_its_wait_keeps_its_shell_and_stops_the_rest")
relate("hosts/claude", "tests/claude_wait", "only_a_plain_ci_watch_is_recorded",
       "only_a_bare_ci_watch_is_one")
supplement("hosts/claude", "tests/claude_wait", "a_managed_subagent_outlasts_the_wait_and_reads_a_follow_up",
       "a_follow_up_is_answered_while_background_work_runs")
relate("execute/tests", "tests/session_notes", "each_short_prompt_opens_with_its_own_run_until_context_may_be_gone",
       "a_resumed_claude_turn_is_given_its_standing_lines_again_only_after_they_may_be_gone")
relate("execute/tests", "tests/session_notes", "a_session_without_room_repeats_everything_except_the_rules_it_holds",
       "a_compaction_during_a_turn_gives_back_the_repo_rules_it_left_out_after_each_boundary")
supplement("execute/tests", "tests/session_notes", "a_session_without_room_repeats_everything_except_the_rules_it_holds",
       "a_session_near_its_compact_at_or_of_unknown_size_gets_the_whole_prompt")
relate("execute/tests", "tests/session_notes", "a_failed_turn_never_counts_as_giving_the_rules",
       "a_turn_that_does_not_complete_leaves_its_repo_rules_to_be_given_again")
relate("execute/tests", "tests/session_notes", "a_command_sends_only_its_text_and_gives_nothing_to_the_session",
       "a_command_turn_does_not_count_as_giving_the_session_its_repo_rules")
supplement("execute/tests", "tests/session_notes", "receipts_follow_the_text_each_session_received",
       "a_turn_tells_tico_which_notes_lists_its_prompt_gave")
supplement("execute/tests", "tests/session_notes", "receipts_follow_the_text_each_session_received",
       "a_compaction_that_gives_back_the_notes_a_turn_held_reports_them_as_given")
relate("execute/tests", "tests/session_notes", "a_replacement_gets_the_whole_prompt_with_notes_ahead_of_the_card",
       "a_replacement_prompt_is_a_new_sessions_whole_prompt_whatever_the_thread_was_told")
supplement("execute/tests", "tests/session_notes", "a_replacement_gets_the_whole_prompt_with_notes_ahead_of_the_card",
       "a_new_sessions_notes_go_before_the_run_header_which_ends_the_prompt")
relate("execute/tests", "tests/session_notes", "a_replacement_gets_the_whole_prompt_with_notes_ahead_of_the_card",
       "a_session_the_provider_refuses_on_the_new_plan_is_replaced_and_says_so")
supplement("execute/tests", "tests/session_notes", "a_fallback_session_holds_its_own_notes_and_leaves_the_primarys_rules",
       "a_resumed_fallback_side_session_is_not_given_unchanged_notes_again")
supplement("gittests", "tests/task_lifecycle", "attached_checkout_replays_its_first_proof_and_closing_saves_the_draft",
       "an_attached_worktree_is_registered_and_certified_ready")
relate("gittests", "tests/task_lifecycle", "attached_checkout_replays_its_first_proof_and_closing_saves_the_draft",
       "an_attached_worktree_is_certified_then_saved_to_a_wip_branch_when_its_task_closes")
supplement("gittests", "tests/task_lifecycle", "attach_refuses_incomplete_pending_and_already_owned_checkouts",
       "an_attached_worktree_is_registered_and_certified_ready")
supplement("gittests", "tests/task_lifecycle", "a_task_reopened_after_its_backup_keeps_the_checkout_until_it_closes_again",
       "an_attached_worktree_is_certified_then_saved_to_a_wip_branch_when_its_task_closes")
relate("gittests", "tests/task_lifecycle", "closing_clears_rebuildable_scratch_and_keeps_notes_and_unsaved_checkouts",
       "a_finished_tasks_rebuildable_scratch_goes_and_its_notes_and_unsaved_checkouts_stay")
supplement("gittests", "tests/task_lifecycle", "scratch_waits_for_other_checkouts_and_outside_folders_are_left_alone",
       "a_finished_tasks_rebuildable_scratch_goes_and_its_notes_and_unsaved_checkouts_stay")
relate("gittests", "tests/task_lifecycle", "a_reserved_checkout_reports_each_phase_and_resumes_after_a_lost_report",
       "a_worktree_reserved_for_a_waiting_task_is_checked_out_set_up_and_reported_ready")
supplement("gittests", "tests/task_lifecycle", "a_failed_setup_is_recorded_once_and_waits_for_an_explicit_retry",
       "a_failed_setup_is_kept_until_worktree_setup_runs_it_again")
supplement("gittests", "tests/task_lifecycle", "a_reservation_refuses_low_space_occupied_paths_and_edits_before_setup",
       "a_worktree_reserved_for_a_waiting_task_is_checked_out_set_up_and_reported_ready")
relate("gittests", "tests/task_lifecycle", "only_a_whole_checkout_loses_its_stale_creation_lock",
       "a_stopped_checkout_is_never_handed_to_a_turn_or_removed")
relate("gittests", "tests/task_lifecycle", "only_a_whole_checkout_loses_its_stale_creation_lock",
       "a_whole_checkout_left_locked_initializing_is_unlocked_and_removed_when_finished")
supplement("gittests", "tests/task_lifecycle", "closing_unlocks_a_whole_checkout_and_respects_a_persons_lock",
       "a_whole_checkout_left_locked_initializing_is_unlocked_and_removed_when_finished")
relate("gittests", "tests/task_lifecycle", "a_pipe_in_place_of_the_lock_never_delays_a_session",
       "a_fifo_in_place_of_a_worktrees_lock_file_never_holds_up_its_turn")
supplement("gittests", "tests/restore_checkout", "reopening_moves_a_plain_folder_aside_whole_and_names_it",
       "a_reopened_task_gets_its_checkout_back_and_keeps_a_leftover_folders_files_beside_it")
relate("gittests", "tests/restore_checkout", "a_dead_git_pointer_and_an_unsaved_edit_are_kept_byte_for_byte",
       "a_leftover_folder_with_a_broken_git_file_and_an_edit_is_kept_unchanged_while_the_checkout_comes_back")
relate("gittests", "tests/restore_checkout", "a_blocked_move_leaves_every_file_in_place",
       "a_restore_that_cannot_move_the_leftover_folder_aside_moves_and_deletes_nothing")
relate("gittests", "tests/restore_checkout", "a_link_or_a_file_at_the_path_stays_as_it_is",
       "a_restore_path_that_is_a_symlink_or_a_file_is_left_as_it_is")
relate("gittests", "tests/restore_checkout", "an_unrelated_working_repository_is_never_moved",
       "a_restore_path_holding_a_working_git_checkout_is_never_moved")
relate("gittests", "tests/restore_checkout", "repeating_a_finished_restore_keeps_the_checkout_and_the_same_note",
       "a_restore_retried_after_its_checkout_was_made_keeps_it_and_still_names_the_kept_folder")
relate("gittests", "tests/restore_checkout", "a_retry_after_a_failed_checkout_still_names_the_moved_folder",
       "a_restore_that_failed_after_the_move_names_the_kept_folder_when_a_later_try_succeeds")
relate("gittests", "tests/restore_checkout", "low_disk_cleanup_of_a_finished_task_skips_kept_folders",
       "finished_task_cleanup_leaves_folders_a_restore_kept_untouched")
relate("afterwatch", "tests/afterwatch", "one_masked_report_follows_the_last_command",
       "without_a_restart_the_output_is_sent_scrubbed")
relate("afterwatch", "tests/afterwatch", "a_restart_reports_unfinished_commands_as_interrupted_without_output",
       "after_a_restart_a_turn_that_held_secrets_gets_one_wake_with_its_output_withheld")
relate("afterwatch", "tests/afterwatch", "only_a_signal_after_the_limit_counts_as_stopped_by_it",
       "the_run_limit_ends_a_kept_commands_whole_workload_and_nothing_else")
relate("afterwatch", "tests/afterwatch", "the_next_prompt_names_only_masked_commands_that_still_run",
       "a_restored_legacy_watch_names_no_raw_description_in_the_next_turns_prompt")
relate("hosts/codex", "tests/codex_context", "only_a_retaining_release_takes_instructions_out_of_the_prompt",
       "standing_lines_go_to_codex_as_additional_context_in_entries_it_does_not_cut")
supplement("hosts/codex", "tests/codex_context", "entries_end_at_a_paragraph_then_a_line_then_a_character",
       "standing_lines_go_to_codex_as_additional_context_in_entries_it_does_not_cut")
relate("hosts/codex", "tests/codex_context", "cached_instructions_follow_the_attempt_and_the_running_release",
       "cached_instructions_go_only_to_a_codex_that_takes_them_now")
supplement("hosts/codex", "tests/codex_context", "managed_skills_and_instructions_are_negotiated_separately",
       "the_app_server_gets_the_turns_skill_root_once_and_a_refusal_still_runs_the_turn")
relate("hosts/codex", "tests/codex_context", "a_broken_release_is_refused_before_a_session_opens",
       "a_known_broken_codex_is_refused_when_its_session_opens")
supplement("hosts/codex", "tests/codex_context", "only_a_listed_release_or_an_invalid_list_is_refused",
       "a_known_broken_codex_is_refused_when_its_session_opens")
supplement("hosts/codex", "src/providers/codex/frames", "a_new_skill_folder_and_new_instructions_reach_a_warm_process",
       "a_turns_own_company_skills_folder_keeps_the_app_server_and_is_given_to_it")
relate("execute/tests", "tests/runner", "managed_codex_separates_standing_lines_but_leaves_editable_data_in_the_turn",
       "a_codex_turn_sends_its_standing_lines_as_additional_context")
supplement("prompt", "tests/runner", "managed_codex_separates_standing_lines_but_leaves_editable_data_in_the_turn",
       "standing_lines_leave_editable_data_in_the_turn_text")
supplement("prompt", "tests/session_notes", "a_command_sends_only_its_text_and_gives_nothing_to_the_session",
       "a_turn_reports_each_notes_list_as_given_held_or_retracted")
relate("execute/tests", "tests/claude_restore", "a_managed_turn_restores_history_and_an_acknowledged_follow_up",
       "a_resumed_session_found_missing_restarts_with_a_new_sessions_whole_prompt")
supplement("hosts/claude", "tests/claude_wait", "a_managed_shell_outlives_the_turn_and_reports_once_after_acceptance",
       "an_answered_turn_waiting_only_on_its_shell_ends_and_the_shell_runs_on")

relate("afterwatch", "tests/late_reply", "a_late_reply_is_reported_masked_under_its_attempt",
       "a_late_reply_goes_to_its_attempts_wake_scrubbed_and_says_whether_the_bot_woke")
relate("hosts/antigravity", "tests/late_reply", "a_finished_reply_wakes_once_and_keeps_its_process_for_that_turn",
       "a_reply_agy_gives_after_its_turn_ended_wakes_the_thread_once_and_its_process_waits_for_that_turn")
relate("hosts/antigravity", "tests/late_reply", "an_ask_after_the_turn_waits_for_the_next_turn_to_allow_it_once",
       "a_permission_agy_asks_after_its_turn_ended_waits_for_the_next_turn_which_gives_it")
relate("hosts/antigravity", "tests/late_reply", "a_reply_still_being_spoken_holds_its_process_until_it_goes_quiet",
       "a_late_reply_still_being_spoken_keeps_its_process_past_the_idle_time")
relate("hosts/antigravity", "tests/late_reply", "words_after_an_ask_reach_the_wake_and_then_the_next_reply",
       "what_agy_says_after_asking_reaches_the_thread_in_the_wake_and_the_next_turns_reply")
relate("hosts/antigravity", "tests/late_reply", "when_no_one_wakes_every_ask_is_refused",
       "when_the_hub_wakes_no_one_a_permission_agy_asks_after_its_turn_is_refused")
relate("hosts/antigravity", "tests/late_reply", "a_reply_cut_off_by_the_next_turn_starts_that_reply_instead",
       "a_late_reply_cut_off_by_the_next_turn_starts_that_turns_reply")
relate("hosts/antigravity", "tests/late_reply", "an_untitled_ask_is_still_named",
       "a_permission_agy_asks_with_no_title_is_still_named_in_the_wake")
relate("hosts/antigravity", "tests/late_reply", "speaking_on_does_not_delay_the_wake_for_an_ask",
       "agy_speaking_on_after_it_asked_does_not_hold_back_the_wake")
relate("hosts/antigravity", "tests/late_reply", "words_after_the_wake_are_masked_with_the_earlier_attempts_values",
       "what_agy_says_after_its_wake_reaches_the_next_turn_scrubbed_of_the_earlier_attempts_secrets")
supplement("gittests", "tests/closing_safety", "an_edit_made_during_the_sweep_keeps_the_folder_it_is_in",
       "a_finished_tasks_rebuildable_scratch_goes_and_its_notes_and_unsaved_checkouts_stay")
supplement("gittests", "tests/closing_safety", "a_checkout_holding_the_only_copy_of_a_commit_stays_until_it_is_published",
       "a_released_tree_with_a_commit_nowhere_upstream_is_kept")
supplement("gittests", "tests/closing_safety", "repositories_and_private_files_inside_build_folders_stay",
       "a_finished_tasks_rebuildable_scratch_goes_and_its_notes_and_unsaved_checkouts_stay")
supplement("gittests", "tests/closing_safety", "closing_refuses_before_saving_when_build_output_hides_private_files",
       "a_finished_checkout_on_its_bots_own_computer_still_keeps_ignored_files")
supplement("gittests", "tests/closing_safety", "scratch_with_a_stale_creation_lock_goes_only_when_whole_and_old",
       "a_stopped_checkout_is_never_handed_to_a_turn_or_removed")
supplement("gittests", "tests/closing_safety", "scratch_with_a_stale_creation_lock_goes_only_when_whole_and_old",
       "a_whole_checkout_left_locked_initializing_is_unlocked_and_removed_when_finished")
supplement("gittests", "tests/closing_safety", "links_go_with_their_cache_and_nothing_behind_them_does",
       "a_finished_tasks_rebuildable_scratch_goes_and_its_notes_and_unsaved_checkouts_stay")
supplement("gittests", "tests/closing_safety", "pipes_in_place_of_git_files_never_hold_up_a_closure",
       "a_fifo_in_place_of_a_worktrees_lock_file_never_holds_up_its_turn")
relate("worktrees", "tests/closing_safety", "pipes_in_place_of_git_files_never_hold_up_a_closure",
       "locks_markers_cache_tags_and_conflict_reads_refuse_special_files")
relate("turn_sweep", "tests/turn_sweep", "only_the_turns_own_processes_are_left_over",
       "a_turns_leftovers_go_and_the_harness_its_tool_server_and_other_turns_stay")
relate("turn_sweep", "tests/turn_sweep", "processes_seen_during_the_turn_are_known_after_the_harness_is_reaped",
       "codex_sweeps_and_reports_leftovers_after_reaping_its_app_server")
relate("turn_sweep", "tests/turn_sweep", "a_replacement_harness_is_not_part_of_the_crashed_ones_sweep",
       "a_crashed_codex_server_is_swept_before_its_replacement_starts")
relate("turn_sweep", "tests/turn_sweep", "an_exited_leader_still_identifies_its_session_until_it_is_reaped",
       "a_protected_orphan_is_swept_from_the_session_recorded_at_launch")
relate("turn_sweep", "tests/turn_sweep", "a_mark_alone_identifies_a_job_whose_parents_were_never_seen",
       "a_marked_job_is_swept_after_its_unsampled_shell_exits")
relate("turn_sweep", "tests/turn_sweep", "a_failed_mark_read_keeps_known_jobs_and_marks_the_report_incomplete",
       "a_mark_scan_timeout_preserves_the_job_for_sigkill")
relate("turn_sweep", "tests/turn_sweep", "a_kept_tree_stays_whole_while_the_rest_of_its_group_goes",
       "a_kept_tree_stays_whole")
relate("turn_sweep", "tests/turn_sweep", "a_reused_leader_number_retires_the_group_for_good",
       "a_group_whose_leaders_pid_went_to_another_process_is_left_alone")
relate("turn_sweep", "tests/turn_sweep", "a_reused_process_number_is_neither_stopped_nor_spared",
       "a_reused_pid_is_not_signaled")
relate("turn_sweep", "tests/turn_sweep", "reports_count_and_shorten_commands_and_logs_name_programs",
       "the_report_counts_and_cuts_commands_and_the_log_names_programs_only")
relate("turn_sweep", "tests/turn_sweep", "secrets_are_masked_before_a_command_is_shortened",
       "the_diagnostic_masks_known_and_shaped_secrets_across_the_display_limit")
relate("hosts/claude", "tests/claude_flags", "model_and_effort_follow_the_installed_release",
       "a_bots_model_and_effort_reach_a_claude_code_that_has_the_flag")
relate("hosts/claude", "tests/claude_flags", "model_and_effort_values_are_normalized",
       "flags_follow_the_python_host")
relate("hosts/claude", "tests/claude_flags", "thinking_summaries_need_a_release_with_the_flag",
       "thinking_summaries_are_asked_for_with_the_flag_print_mode_reads")
relate("hosts/claude", "tests/claude_flags", "only_new_and_forked_sessions_are_titled_with_the_bot_name",
       "a_new_session_is_named_so_claude_code_asks_for_no_title")
relate("hosts/claude", "tests/claude_flags", "steering_needs_a_known_release_and_a_refusal_writes_nothing",
       "a_bare_or_wrapped_version_leaves_steering_and_goals_off")
relate("hosts/claude", "tests/claude_flags", "launches_reuse_the_probed_version_without_another_reading",
       "a_turn_starts_with_the_features_the_probe_noted_and_a_new_version_is_read_once")
relate("hosts/claude", "tests/claude_flags", "a_rollback_at_the_same_path_is_read_before_the_next_launch",
       "a_claude_code_rolled_back_at_the_same_path_is_read_again_before_a_turn")
relate("hosts/claude", "tests/claude_flags", "a_slow_version_counts_until_twenty_seconds",
       "a_claude_code_slow_to_answer_its_version_is_still_read")
relate("gittests", "tests/branch_movement", "checkout_follows_its_branch_after_a_rebase_elsewhere",
       "a_branch_rebased_from_another_worktree_catches_the_builders_files_up_to_it")
relate("gittests", "tests/branch_movement", "real_edit_keeps_a_moved_checkout_exactly_as_it_is",
       "a_moved_branch_with_a_real_edit_in_the_builders_tree_is_left_as_it_is")
relate("gittests", "tests/branch_movement", "staged_revert_by_the_builder_is_not_a_moved_branch",
       "a_bots_own_staged_revert_is_not_a_moved_branch")
supplement("gittests", "tests/branch_movement", "release_frees_the_old_copy_of_a_commit_merged_after_a_rebase",
       "a_released_tree_on_the_pre_rebase_copy_of_a_merged_commit_is_freed")
supplement("gittests", "tests/branch_movement", "release_keeps_a_later_commit_the_rebased_branch_lacks",
       "a_released_tree_with_a_commit_nowhere_upstream_is_kept")
relate("gittests", "tests/agent_files", "existing_instruction_files_fold_into_one",
       "a_repository_with_agents_md_beside_agent_md_is_still_brought_over")
relate("gittests", "tests/agent_files", "legacy_repository_moves_in_one_published_commit",
       "an_old_bot_repository_is_brought_to_agents_md_in_one_pushed_commit")
relate("gittests", "tests/agent_files", "retired_status_steps_change_before_and_after_the_move",
       "the_old_templates_state_md_steps_go_in_the_move_and_the_bots_own_lines_stay")
relate("gittests", "tests/agent_files", "template_links_become_one_regular_file",
       "a_template_repository_with_links_to_agent_md_gets_one_agents_md_file")
supplement("gittests", "tests/task_lifecycle", "heartbeat_reports_checkout_phases_across_a_refused_patch",
       "a_worktree_reserved_for_a_waiting_task_is_checked_out_set_up_and_reported_ready")
supplement("hosts/claude", "tests/runner", "managed_claude_sets_launch_flags_from_the_selected_logins_probe",
       "thinking_summaries_are_asked_for_with_the_flag_print_mode_reads")

supplement("hosts/antigravity", "tests/acp_boundaries", "replacement_work_is_durable_before_the_completion_cursor",
       "a_conversation_agy_did_not_resume_is_replaced_and_the_turn_runs_once")

relate("hosts/antigravity", "tests/acp_open", "a_slow_load_or_resume_still_continues_the_saved_conversation",
       "a_resume_slower_than_other_requests_may_be_still_continues_the_conversation")
relate("hosts/antigravity", "tests/acp_open", "an_unconfirmed_load_or_resume_is_replaced_once_in_the_same_process",
       "any_other_resumed_turn_agy_does_not_confirm_begins_a_new_conversation_after_the_wait")
supplement("hosts/antigravity", "tests/acp_open", "a_required_conversation_is_never_replaced_and_the_next_turn_tries_it_again",
       "a_turn_that_must_continue_its_conversation_stops_rather_than_start_another")
supplement("hosts/antigravity", "tests/acp_open", "a_refused_conversation_is_replaced_unless_sign_in_or_google_is_the_cause",
       "signed_out_ignores_oauth_network_and_dns_errors")
supplement("hosts/antigravity", "tests/acp_open", "an_unanswered_replacement_keeps_the_saved_conversation",
       "a_replacement_refused_before_any_work_keeps_the_saved_record")
relate("execute/tests", "tests/instruction_refresh", "failed_instruction_reads_send_full_guidance_until_a_read_succeeds",
       "failed_agent_hashes_disable_shortening_until_rules_are_readable_again")
supplement("execute/tests", "tests/instruction_refresh", "a_managed_session_gets_full_guidance_while_its_instructions_are_missing",
       "failed_agent_hashes_disable_shortening_until_rules_are_readable_again")
relate("execute/tests", "tests/instruction_refresh", "linked_instructions_send_full_guidance_before_and_after_the_target_changes",
       "symlinked_agent_rules_get_full_standing_prompts_after_target_changes")
supplement("execute/tests", "tests/instruction_refresh", "a_managed_session_gets_full_guidance_while_its_instructions_are_a_link",
       "symlinked_agent_rules_get_full_standing_prompts_after_target_changes")
relate("execute/tests", "tests/codex_requirements", "a_refused_thread_is_not_retried_or_replaced",
       "a_codex_managed_requirement_refusing_the_thread_fails_the_turn_with_its_reason")
supplement("execute/tests", "tests/codex_requirements", "a_refused_task_goal_sends_no_plain_turn_and_leaves_no_receipt",
       "a_codex_managed_requirement_refusing_a_task_goal_turn_is_not_sent_again_as_a_plain_turn")
relate("execute/tests", "tests/codex_requirements", "managed_turn_refusal_fails_once_with_its_reason",
       "a_codex_managed_requirement_refusing_the_start_fails_the_turn_once_with_its_reason")
supplement("execute/tests", "tests/codex_requirements", "managed_thread_refusal_fails_unstarted_with_its_reason",
       "a_codex_managed_requirement_refusing_the_thread_fails_the_turn_with_its_reason")
relate("execute/tests", "tests/codex_requirements", "managed_fallback_refusal_keeps_the_primary_limit",
       "a_codex_fallback_its_managed_requirements_refuse_keeps_the_reason_and_the_primarys_limit")
relate("execute/tests", "tests/codex_requirements", "managed_held_fallback_refusal_waits_and_says_why",
       "a_held_logins_codex_fallback_its_managed_requirements_refuse_waits_out_the_hold_and_says_why")
relate("execute/tests", "tests/burst_recovery", "publication_needs_a_clean_checkout_and_an_answer_from_the_source",
       "burst_checkout_requires_a_clean_tree_published_to_base")
supplement("execute/tests", "tests/burst_recovery", "a_turn_starts_only_when_the_checkout_has_nothing_unpublished",
       "burst_turns_start_only_on_a_checkout_with_nothing_unpushed")
relate("execute/tests", "tests/burst_recovery", "restart_checks_a_started_turns_checkout_before_sending_its_result",
       "burst_restart_checks_the_checkout_before_recovering_its_record")
relate("hosts/failure", "tests/codex_requirements",
       "a_refused_setting_is_named_without_its_private_contents an_unrelated_refusal_keeps_its_own_words",
       "a_codex_managed_requirement_fails_once_and_names_the_setting")
supplement("execute/tests", "tests/burst_recovery",
           "burst_claim_checks_the_reserved_base_before_start_and_publishes_before_completion",
           "burst_turns_start_only_on_a_checkout_with_nothing_unpushed")

relate("gittests", "src/jobs/worktrees/turn/copying/tests",
       "timeout_after_git_registration_preserves_a_preexisting_private_branch",
       "a_worktree_add_that_runs_out_of_time_leaves_no_locked_checkout_behind")

supplement("gittests", "tests/managed_restore", "a_reopened_task_reports_its_restored_checkout_and_prepare_finishes_it",
       "a_reopened_task_gets_its_checkout_back_and_keeps_a_leftover_folders_files_beside_it")
supplement("gittests", "tests/managed_restore", "a_refused_restore_report_is_sent_again_without_moving_the_checkout",
       "a_restore_retried_after_its_checkout_was_made_keeps_it_and_still_names_the_kept_folder")
supplement("gittests", "tests/managed_restore", "a_release_keeps_unpublished_work_and_frees_the_checkout_once_pushed",
       "a_released_tree_with_a_commit_nowhere_upstream_is_kept")
supplement("worktrees", "tests/managed_restore", "a_release_never_aborts_a_merge",
       "a_release_tree_mid_merge_is_kept_and_never_aborted")
relate("worktrees", "src/supervisor/checkouts/tests",
       "a_fresh_cleanup_retry_waits_for_idle_and_locks_then_checks_preservation_once",
       "explicit_cleanup_retry_reaches_preservation_once_despite_local_backoff")
supplement("worktrees", "src/supervisor/checkouts/retry", "retry_is_per_link_and_caps_at_six_hours",
           "explicit_cleanup_retry_reaches_preservation_once_despite_local_backoff")
supplement("worktrees", "src/supervisor/checkouts/tests", "a_release_waits_for_turns_on_its_task_and_not_for_a_chat",
       "a_turn_on_the_removed_task_or_on_a_subtask_of_it_holds_its_removal")
relate("worktrees", "src/supervisor/checkouts/tests", "a_release_waits_for_turns_on_its_task_and_not_for_a_chat",
       "a_closed_trees_removal_is_not_held_by_another_turn_of_its_bot")
relate("hosts/claude", "tests/claude_echo", "state_reported_before_each_echo_keeps_the_process",
       "what_claude_says_of_its_state_before_each_echo_keeps_it_for_every_turn")
supplement("hosts/claude", "tests/claude_echo", "a_managed_claude_that_echoes_each_prompt_serves_every_turn",
       "what_claude_says_of_its_state_before_each_echo_keeps_it_for_every_turn")
relate("hosts/claude", "tests/claude_echo", "work_before_the_echo_is_dropped_and_the_process_is_not_kept",
       "what_a_kept_claude_says_before_it_reads_the_message_is_not_the_turns_and_it_goes")
supplement("hosts/claude", "tests/claude_echo", "only_the_main_replay_of_the_written_id_is_an_echo",
       "what_a_kept_claude_says_before_it_echoes_the_messages_own_id_is_not_the_turns")
supplement("hosts/claude", "tests/claude_echo", "a_managed_claude_that_spoke_before_its_echo_is_replaced_after_the_turn",
       "what_a_kept_claude_says_before_it_reads_the_message_is_not_the_turns_and_it_goes")
supplement("hosts/claude", "tests/claude_echo", "a_managed_claude_that_spoke_before_its_echo_is_replaced_after_the_turn",
       "what_a_kept_claude_says_before_it_echoes_the_messages_own_id_is_not_the_turns")
relate("hosts/claude", "tests/claude_echo", "a_first_turn_echoed_without_its_id_completes_but_is_not_kept",
       "a_claude_that_echoes_a_message_without_its_id_is_not_kept")
supplement("hosts/claude", "tests/claude_echo", "a_managed_claude_that_echoes_without_the_id_is_replaced_after_the_turn",
       "a_claude_that_echoes_a_message_without_its_id_is_not_kept")
relate("hosts/claude", "tests/claude_echo", "another_session_before_or_in_the_echo_fails_the_turn_and_stops_claude",
       "a_kept_claude_that_names_another_session_fails_the_turn_and_goes")
supplement("hosts/claude", "tests/claude_echo", "a_managed_claude_in_another_session_fails_the_turn_and_the_next_resumes",
       "a_kept_claude_that_names_another_session_fails_the_turn_and_goes")
relate("hosts/claude", "src/providers/claude/echo", "a_prompt_that_is_never_echoed_fails_at_the_bound_however_busy_claude_is",
       "a_kept_claude_that_never_echoes_the_message_fails_the_turn_in_time_and_goes")
relate("hosts/claude", "tests/claude_echo", "a_kept_process_that_dies_before_its_echo_fails_without_a_replacement",
       "a_message_a_kept_claude_took_before_dying_is_never_sent_again")
supplement("hosts/claude", "tests/claude_echo", "a_managed_claude_that_dies_on_a_prompt_never_gets_it_again",
       "a_message_a_kept_claude_took_before_dying_is_never_sent_again")
supplement("profiles", "tests/account_windows", "the_latest_spent_window_within_eight_days_sets_the_hold",
       "a_spent_window_gives_the_limits_reset")
supplement("fallback", "tests/account_windows", "a_spent_login_returns_at_its_reset_or_after_a_turn_works",
       "a_login_out_of_quota_is_ready_again_at_the_providers_reset_or_once_it_works_or_signs_out")
relate("profiles", "tests/account_windows", "a_spent_model_week_is_kept_beside_the_plan_week_and_holds_nothing_longer",
       "a_models_own_week_is_kept_beside_the_plans_and_sent_only_to_a_server_that_reads_it")
relate("accounts", "tests/account_windows", "a_signed_out_read_cannot_clear_a_newer_sign_in",
       "a_signed_out_read_that_started_before_a_sign_in_leaves_the_new_account")
supplement("accounts", "tests/account_windows", "a_usage_read_started_before_a_sign_in_change_keeps_nothing",
       "a_usage_read_that_started_before_a_sign_in_keeps_nothing")
relate("accounts", "tests/account_windows", "a_usage_read_started_before_a_sign_in_change_keeps_nothing",
       "a_read_that_started_before_a_sign_out_does_not_keep_its_account")
supplement("accounts", "tests/account_windows", "only_a_different_account_drops_the_last_ones_windows",
       "another_account_on_the_same_login_drops_the_last_ones_windows")
relate("profiles", "tests/account_windows", "signing_out_the_computers_own_login_drops_only_its_windows",
       "the_computers_own_login_keeps_its_windows_until_it_signs_out")
supplement("profiles", "tests/account_windows", "a_windows_origin_comes_from_the_login_that_ran_and_not_the_event",
       "a_window_names_whose_login_it_is_only_as_the_turn_or_the_read_did")
relate("profiles", "tests/account_windows", "heartbeats_send_origins_and_model_weeks_only_while_the_hub_reads_them",
       "a_window_is_sent_with_its_origin_only_to_a_server_that_reads_it")
supplement("profiles", "tests/account_windows", "heartbeats_send_origins_and_model_weeks_only_while_the_hub_reads_them",
       "a_models_own_week_is_kept_beside_the_plans_and_sent_only_to_a_server_that_reads_it")
relate("drive", "tests/interrupt_receipt", "an_acknowledged_interruption_is_the_last_durable_row",
       "an_acknowledged_interruption_is_stored_after_the_rows_drained_before_it")
relate("drive", "tests/interrupt_receipt", "an_acknowledged_interruption_is_the_last_durable_row",
       "only_an_acknowledged_interruption_records_the_terminal_recovery_receipt")
relate("drive", "tests/interrupt_receipt", "a_failed_state_write_keeps_only_the_rows_before_it",
       "a_failed_drain_write_ends_the_drive_with_the_store_error_and_keeps_only_the_rows_before_it")
supplement("drive", "tests/interrupt_receipt", "a_joined_text_row_precedes_the_provider_interruption_receipt",
           "an_acknowledged_interruption_is_stored_after_the_rows_drained_before_it")

relate("hosts/codex", "src/turn/process/reaper", "a_pending_reaper_is_reported_at_six_seconds_and_still_finishes",
       "a_reaper_that_never_finishes_cannot_hold_the_attempt_open")
relate("hosts/codex", "src/turn/process/reaper", "a_failed_wait_is_incomplete_at_once_and_has_no_count",
       "a_failed_wait_reports_incomplete_cleanup")
supplement("hosts/codex", "tests/codex_reaper", "a_pending_reaper_holds_the_attempt_for_only_six_seconds",
       "a_reaper_that_never_finishes_cannot_hold_the_attempt_open")
supplement("hosts/codex", "tests/codex_reaper", "an_interrupted_wait_is_reported_without_a_count_or_a_delay",
       "a_failed_wait_reports_incomplete_cleanup")
relate("disk_clean", "tests/cleanup_scratch", "sign_ins_in_a_scratch_clone_keep_it_and_credential_source_does_not",
       "low_disk_removes_old_tico_checkouts_with_credential_source")
relate("disk_clean", "tests/cleanup_scratch", "sign_ins_in_a_scratch_clone_keep_it_and_credential_source_does_not",
       "an_untracked_credentials_json_keeps_a_tico_checkout")
relate("disk_clean", "tests/cleanup_scratch", "sign_ins_in_a_scratch_clone_keep_it_and_credential_source_does_not",
       "a_bare_credentials_file_keeps_a_tico_checkout")
relate("disk_clean", "tests/cleanup_scratch", "sign_ins_in_a_scratch_clone_keep_it_and_credential_source_does_not",
       "a_dot_credentials_json_keeps_a_tico_checkout")
relate("disk_clean", "tests/cleanup_scratch", "sign_ins_in_a_scratch_clone_keep_it_and_credential_source_does_not",
       "an_auth_json_keeps_a_tico_checkout")
relate("disk_clean", "tests/cleanup_scratch", "sign_ins_in_a_scratch_clone_keep_it_and_credential_source_does_not",
       "untracked_key_or_other_data_inside_source_credentials_keeps_the_checkout")
supplement("disk_clean", "tests/cleanup_scratch", "sign_ins_in_a_scratch_clone_keep_it_and_credential_source_does_not",
       "package_shaped_directories_do_not_exempt_auth_json")
relate("disk_clean", "tests/cleanup_scratch", "links_named_like_credential_source_keep_a_scratch_clone",
       "a_scratch_clone_holding_a_sign_in_or_a_link_into_a_denied_folder_stays")
relate("disk_clean", "tests/cleanup_scratch", "a_scratch_clone_goes_once_no_worktree_or_process_needs_it",
       "a_fresh_held_or_still_linked_scratch_clone_stays")
relate("disk_clean", "tests/cleanup_scratch", "edits_after_the_verdict_keep_a_finished_checkouts_cache",
       "a_checkout_holding_unsaved_work_keeps_even_its_caches")
supplement("disk_clean", "tests/cleanup_scratch", "a_cache_git_would_still_show_stays",
       "a_checkout_holding_unsaved_work_keeps_even_its_caches")
relate("disk_clean", "tests/cleanup_scratch", "a_base_clone_being_fetched_is_not_pruned_until_the_fetch_ends",
       "a_base_clone_whose_fetch_holds_its_lock_is_left")
relate("hosts/claude", "tests/claude_transcript", "only_a_message_after_the_processs_own_shows_someone_went_on",
       "only_messages_after_the_processs_own_that_are_not_stops_mean_someone_else_went_on")
supplement("hosts/claude", "tests/claude_transcript", "rows_a_stop_leaves_do_not_show_that_someone_went_on",
       "only_messages_after_the_processs_own_that_are_not_stops_mean_someone_else_went_on")
supplement("hosts/claude", "tests/claude_transcript", "a_managed_claude_goes_on_after_a_stop_row",
       "only_messages_after_the_processs_own_that_are_not_stops_mean_someone_else_went_on")
relate("hosts/claude", "tests/claude_transcript", "a_managed_claude_resumed_elsewhere_is_replaced",
       "a_kept_claude_whose_session_was_resumed_elsewhere_is_replaced")
relate("hosts/claude", "tests/claude_transcript", "a_transcript_that_cannot_be_checked_counts_as_changed",
       "a_kept_claude_whose_transcript_cannot_be_checked_is_replaced")
supplement("hosts/claude", "tests/claude_transcript", "a_managed_claude_whose_transcript_cannot_be_checked_is_replaced",
       "a_kept_claude_whose_transcript_cannot_be_checked_is_replaced")
relate("hosts/claude", "src/providers/claude/transcript", "a_tail_skips_a_cut_first_line_and_an_unfinished_last_line",
       "a_transcript_tail_drops_the_line_it_starts_in_and_the_one_still_written")
supplement("hosts/claude", "tests/claude_transcript", "a_partial_last_line_counts_only_once_it_is_complete",
       "a_transcript_tail_drops_the_line_it_starts_in_and_the_one_still_written")
supplement("accounts", "tests/profile_probes", "a_managed_read_answered_before_the_accounts_reopen_is_not_kept",
       "a_usage_read_that_started_before_a_sign_in_keeps_nothing")
supplement("accounts", "tests/profile_probes", "a_managed_read_answered_after_the_accounts_reopen_is_not_kept",
       "a_usage_read_that_started_before_a_sign_in_keeps_nothing")
relate("profiles", "tests/profile_probes", "a_managed_read_answered_after_the_accounts_reopen_is_not_kept",
       "rows_probed_while_a_sign_in_finished_are_not_kept")
supplement("accounts", "tests/profile_probes", "a_managed_signed_out_answer_leaves_the_newer_sign_in",
       "a_signed_out_read_that_started_before_a_sign_in_leaves_the_new_account")
supplement("subscription_refresh", "tests/profile_probes", "a_refresh_reports_only_the_week_its_own_read_found",
           "weekly_window_is_read_and_checked")
relate("gittests", "tests/backup_parity", "removal_saves_an_amended_commit_its_topic_refuses",
       "a_left_behind_checkouts_commits_the_branch_refuses_go_to_the_wip_copy")
relate("gittests", "tests/backup_parity", "refused_save_keeps_left_behind_drafts_and_ignored_files",
       "a_left_behind_checkout_that_cannot_be_saved_keeps_its_ignored_files")
supplement("gittests", "tests/backup_parity", "closed_task_on_its_own_machine_refuses_ignored_files",
           "a_finished_checkout_on_its_bots_own_computer_still_keeps_ignored_files")

relate("execute/tests", "tests/fallback_sessions", "expired_gateway_primary_is_refused_before_its_harness_starts",
       "an_expired_gateway_primary_is_refused_before_its_harness_starts")
relate("execute/tests", "tests/fallback_sessions", "expired_gateway_fallback_is_refused_before_its_harness_starts",
       "an_expired_gateway_fallback_is_refused_before_its_harness_starts")

relate("execute/tests", "tests/fallback_sessions", "mismatched_harness_never_starts_a_provider_or_fallback",
       "a_harness_on_another_runtime_fails_the_turn_without_starting_any_cli")

relate("follow/tests/fv_trace", "tests/schedules", "update_schedules",
       "fv_trace_an_update_is_found_launched_once_and_holds_claims")
relate("follow/tests/fv_trace", "tests/schedules", "update_schedules",
       "fv_trace_a_check_that_started_before_the_launch_never_undoes_it")
relate("follow/tests/fv_trace", "tests/schedules", "update_schedules",
       "fv_trace_a_drain_timeout_defers_the_update_and_gives_claims_back")
relate("hosts/codex/tests/fv_trace", "tests/schedules", "release_schedules",
       "fv_trace_a_released_process_is_taken_by_the_threads_next_turn")
relate("hosts/codex/tests/fv_trace", "tests/schedules", "release_schedules",
       "fv_trace_a_lease_lost_before_release_stops_the_process_and_the_next_turn_starts_fresh")
relate("hosts/codex/tests/fv_trace", "tests/schedules", "release_schedules",
       "fv_trace_a_lease_lost_after_the_handoff_leaves_the_next_turns_process_alone")
relate("hosts/codex/tests/fv_trace", "tests/schedules", "release_schedules",
       "fv_trace_a_lease_lost_after_parking_stops_only_its_own_entry")
relate("hosts/codex/tests/fv_trace", "tests/schedules", "release_schedules",
       "fv_trace_a_turn_still_running_is_never_parked")
relate("hosts/codex/tests/fv_trace", "tests/schedules", "release_schedules",
       "fv_trace_an_interrupted_turn_is_parked_once_it_ends")
relate("hosts/codex/tests/fv_trace", "tests/schedules", "release_schedules",
       "fv_trace_an_interrupted_turn_that_never_ends_is_not_parked")
relate("hosts/claude", "tests/claude_transcript", "a_managed_claude_whose_folder_was_replaced_at_the_same_path_is_replaced",
       "a_folder_replaced_at_the_same_path_gets_a_new_claude")

relate("keeper", "tests/kept_sessions", "both_replaced_children_must_stop_in_either_order",
       "a_thread_taken_after_two_replacements_waits_for_both_stops")
relate("keeper", "tests/kept_sessions", "a_new_stop_during_acquisition_is_also_awaited",
       "a_stop_set_off_while_a_take_waits_is_waited_for_too")
relate("keeper", "tests/kept_sessions", "pruned_sessions_block_only_their_own_lanes",
       "a_thread_waits_only_for_its_own_stops_from_a_prune_that_stops_others_too")
relate("keeper", "tests/kept_sessions", "failed_resume_and_expiry_cannot_skip_their_own_stop",
       "a_thread_taken_while_its_session_is_stopped_off_its_path_waits_until_it_has_gone")

relate("keeper", "tests/kept_sessions", "release_and_cold_replacement_block_another_take_until_exit",
       "release_and_cold_fallback_take_block_concurrent_take_until_stop_finishes")
relate("keeper", "src/turn/process", "a_late_owned_child_is_still_reaped_after_the_report",
       "what_a_session_holds_goes_once_it_is_released_and_a_stuck_one_is_dropped")

relate("gittests", "tests/backup_parity", "task_pushes_ignore_siblings_and_fetches",
       "a_turn_counts_only_its_own_tasks_pushes")
supplement("gittests", "tests/backup_parity", "task_pushes_require_matching_owner_task_and_registration",
           "a_turn_counts_only_its_own_tasks_pushes")
supplement("gittests", "tests/live_features", "pushes_enabled_during_output_are_frozen_before_the_lost_receipt",
           "a_turn_counts_only_its_own_tasks_pushes")

supplement("gittests", "tests/live_features", "claimed_pushes_survive_listing_failure_and_restart_without_a_receipt",
           "a_turn_counts_only_its_own_tasks_pushes")
relate("gittests", "tests/managed_restore", "a_moved_bot_publishes_its_commits_and_keeps_drafts_only_in_wip",
       "a_left_behind_checkouts_commit_goes_to_its_branch_and_its_loose_file_to_the_wip_copy")
supplement("gittests", "tests/managed_restore", "a_moved_bot_preserves_a_refused_amendment_without_overwriting_topic",
           "a_left_behind_checkouts_commits_the_branch_refuses_go_to_the_wip_copy")
supplement("gittests", "tests/managed_restore", "a_moved_bot_keeps_every_draft_when_the_wip_destination_is_occupied",
           "a_left_behind_checkout_that_cannot_be_saved_keeps_its_ignored_files")
supplement("gittests", "tests/managed_restore", "a_changed_destination_keeps_the_checkout_and_never_promotes_a_snapshot",
           "an_archived_bots_checkout_saves_a_files_staged_and_unstaged_edits_both")

relate("gittests", "tests/managed_restore", "a_queued_link_recovers_the_draft_in_an_independent_workspace",
       "a_left_behind_checkout_saved_on_its_old_computer_comes_back_with_its_loose_file_on_the_new_one")

relate("runner", "tests/heartbeat_capacity", "a_missing_turn_limit_reopens_all_machine_places_after_a_pause",
       "a_heartbeat_reply_sets_the_turn_limit_and_an_absent_one_returns_it_to_the_machines_capacity")
relate("runner", "src/supervisor/polling", "stable_heartbeat_ignores_clock_and_space_samples_but_keeps_array_order",
       "steady_drops_volatile_keys_and_sorts")

relate("runner", "src/supervisor/polling", "queued_notices_and_full_claims_alternate_without_idle_delay",
       "a_full_queue_yields_to_maintenance_and_completed_lanes_without_idle_backoff")

relate("gittests", "src/jobs/worktrees/session", "parking_only_removes_the_unchanged_original",
       "cleanup_keeps_a_replacement_at_the_recorded_parking_path")

relate("runner", "src/supervisor/heartbeat", "repeated_restart_requests_cannot_extend_the_old_hub_claim_window",
       "old_servers_keep_the_restart_claim_window")
relate("runner", "src/supervisor/heartbeat", "restart_timestamp_survives_heartbeat_rollback",
       "a_restart_under_way_rides_on_the_heartbeat_and_an_older_server_gets_it_held_back")
supplement("runner", "tests/heartbeat_capacity", "an_old_hub_can_offer_another_turn_during_a_busy_restart",
           "old_servers_keep_the_restart_claim_window")

relate("hosts/codex", "tests/runner", "a_kept_codex_reuses_the_process_only_for_the_same_effective_effort",
       "a_kept_app_server_is_kept_only_for_the_same_effort")
relate("hosts/codex", "tests/runner", "codex_reuses_threads_across_model_changes_but_never_resends_after_admission",
       "a_turn_start_the_app_server_died_on_counts_as_sent")

relate("hosts/claude", "tests/providers", "claude_keeps_server_arguments_opaque_and_labels_shell_paths",
       "a_tool_server_call_carries_no_summary")
relate("hosts/claude", "tests/providers", "claude_limits_skill_annotations_to_simple_names_on_skill_calls",
       "a_skill_call_carries_its_name_and_nothing_else")

relate("gittests", "tests/checkout_turn", "managed_base_publication_distinguishes_branches_at_the_same_commit",
       "only_a_branch_that_tracks_its_upstream_is_published_already")
supplement("gittests", "tests/managed_restore", "release_checks_the_source_even_when_the_tracking_ref_matches",
       "a_released_tree_with_a_commit_nowhere_upstream_is_kept")


relate("hosts/codex", "tests/runner", "a_codex_command_without_a_terminal_ends_in_its_own_attempt",
       "a_settled_turns_end_goes_to_its_own_attempt_not_the_next")

relate("execute/tests", "tests/parity_sessions",
       "codex_prestart_auth_refusal_reports_refused_login_without_starting",
       "a_codex_sign_in_refused_before_the_turn_starts_is_reported_as_the_refused_login")
relate("execute/tests", "tests/parity_sessions",
       "codex_prestart_auth_refusal_falls_back_and_acknowledges_once",
       "a_fallback_for_a_sign_in_refused_before_the_start_acknowledges_the_turn_before_it_acts")
relate("execute/tests", "tests/parity_sessions",
       "codex_prestart_refusal_preserved_when_fallback_cannot_start",
       "a_fallback_that_cannot_start_leaves_the_primarys_refused_sign_in_to_be_held")
relate("execute/tests", "tests/parity_sessions",
       "codex_fallback_prestart_refusal_names_its_own_login",
       "a_codex_fallback_whose_sign_in_is_refused_before_it_starts_names_its_own_login")
relate("hosts/claude", "tests/parity_sessions",
       "login_switch_and_subscription_revision_evict_kept_workers",
       "a_kept_claude_whose_sign_in_changed_under_it_is_not_used")
relate("hosts/codex", "tests/parity_sessions",
       "login_switch_and_subscription_revision_evict_kept_workers",
       "a_plan_login_at_a_new_revision_with_the_same_file_starts_the_next_turn_cold")
relate("accounts", "tests/parity_sessions",
       "account_plan_join_read_tracking_and_failed_read_cooldown",
       "a_turns_plan_joins_the_known_account",
       "a_turns_plan_never_counts_as_an_account_read",
       "a_failed_read_waits_its_turn")
relate("continuity", "tests/parity_sessions",
       "continuity_replacement_notes_respect_stateless_and_context_headroom",
       "only_a_session_that_left_one_behind_gets_the_new_session_note",
       "a_stateless_bot_is_never_told_to_read_memory_or_state",
       "only_a_session_well_under_its_compact_at_has_room_for_a_short_prompt")
supplement("watchers", "src/services/watchers/process",
           "watcher_group_kills_detached_grandchild_on_drop_and_timeout",
           "a_program_past_its_timeout_is_killed_with_its_children")
relate("hosts/codex", "tests/parity_tools_wire",
       "codex_mcp_elicitation_approves_once_and_cancels_persistent_or_url_prompts",
       "an_mcp_elicitation_is_approved_once_as_t3_does")
relate("mcp", "tests/parity_tools_wire",
       "mcp_plan_trims_urls_validates_headers_and_merges_codex_tables_safely",
       "a_block_is_validated_like_access_entry_clean_mcp",
       "merged_servers_share_one_set_of_names_and_codex_never_writes_over_a_table")
relate("client", "tests/parity_tools_wire",
       "hub_wire_types_tolerate_unknown_fields_and_refusals_classify_errors",
       "a_network_failure_is_retryable_and_says_so")

relate("hosts/mod", "tests/parity_providers",
       "codex_dead_refresh_tokens_are_auth_rejected_and_not_retryable_except_login_changed",
       "a_codex_refresh_token_that_died_is_a_sign_in_to_renew")
relate("hosts/mod", "tests/parity_providers",
       "failure_classifiers_match_limit_capacity_and_cloudflare_edge_outage",
       "the_python_classifiers_agree")
relate("hosts/mod", "tests/parity_providers",
       "output_style_and_verbosity_normalize_valid_values_and_drop_defaults_or_invalid",
       "output_style_and_verbosity_read_from_the_config_and_default_is_none")
relate("hosts/pi", "tests/parity_providers",
       "pi_args_passes_company_skills_root_without_duplicating_skill_roots",
       "a_turn_is_started_with_its_company_skills")
relate("hosts/acp", "tests/parity_providers",
       "acp_reader_skips_blank_lines_keeps_text_and_classifies_frames",
       "the_reader_skips_blank_lines_keeps_text_and_says_when_the_output_ended",
       "responses_requests_and_notifications_are_told_apart")
relate("hosts/acp", "tests/parity_providers",
       "acp_permission_requests_only_approve_allow_once_and_never_approve_questions",
       "what_the_agent_asks_is_answered_by_whether_permission_is_given",
       "a_question_from_the_agent_is_never_approved")
relate("hosts/acp", "tests/parity_providers",
       "acp_resume_follows_agent_capabilities_and_cancel_writes_once",
       "a_saved_conversation_is_resumed_by_what_the_agent_can_do",
       "a_cancel_is_written_once_and_given_up_at_its_deadline")
relate("hosts/antigravity", "tests/parity_providers",
       "acp_efforts_default_to_high_and_strip_trailing_effort_suffix",
       "efforts_default_to_high_and_pick_the_sessions_model_and_thinking_level")
relate("redact", "src/redaction/patterns",
       "a_matcher_falls_back_to_a_noncontiguous_nfa_when_the_contiguous_one_cannot_be_built",
       "a_matcher_falls_back_to_a_noncontiguous_nfa_when_the_contiguous_one_cannot_be_built")
relate("redact", "tests/parity_redaction_git",
       "masker_tables_stay_small_however_long_its_secrets_are",
       "a_maskers_tables_stay_small_however_long_its_secrets_are")
supplement("redact", "src/redaction/patterns",
           "a_maskers_tables_stay_small_however_long_its_secrets_are",
           "a_maskers_tables_stay_small_however_long_its_secrets_are")
relate("redact", "tests/parity_redaction_git",
       "renamed_non_ascii_file_is_parsed_from_porcelain_z_and_scrubbed_preserving_non_utf8_bytes",
       "a_renamed_non_ascii_file_is_parsed_and_scrubbed_in_place")
relate("redact", "src/jobs/burst/recovery",
       "a_rebase_onto_the_base_is_not_a_committed_secret_and_the_bots_own_commit_still_is",
       "a_rebase_onto_the_base_is_not_a_committed_secret_and_the_bots_own_commit_still_is")
relate("disk_clean", "tests/parity_disk_cleanup",
       "old_unheld_temp_entries_and_scratch_clones_go_while_reserved_held_and_fresh_stay",
       "old_unheld_temp_entries_and_scratch_clones_go_and_live_and_fresh_ones_stay")
relate("disk_clean", "tests/parity_disk_cleanup",
       "size_and_scan_stay_on_workspace_volume_skip_symlinks_and_reject_live_fifos",
       "a_size_counts_only_the_workspace_volume_and_never_follows_a_link")
relate("disk_clean", "tests/parity_disk_cleanup",
       "migrated_project_only_loses_old_unshared_untracked_private_generated_folders",
       "migrated_project_only_loses_old_private_generated_folders")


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
    if len(sys.argv) == 1 or not Path(sys.argv[1]).is_file():
        return defaultdict(list)
    with open(sys.argv[1], errors="replace") as stream:
        return parse_results(stream)


def parse_results(stream):
    """Accept only pretty libtest records within known Cargo target boundaries."""
    seen = defaultdict(list)
    target = None
    for line in stream:
        line = line.strip()
        if line.startswith("Running "):
            match = re.match(r"Running (?:unittests )?([\w./-]+\.rs) \(", line)
            target = match[1] if match else None
        if line.startswith("test result:"):
            target = None
        case = re.fullmatch(
            r"test ([\w:]+)(?: - should panic)? \.\.\. (ok|FAILED|ignored)(?:, .*)?", line
        )
        if target and case:
            seen[target, case[1].split("::")[-1]].append(case[2])
    return seen


def target_id(path, name):
    # tests/git_recovery.rs includes this module with an explicit #[path].
    # Keep other nested suites unclassified until their target is known.
    if path == "tests/git_recovery/conflict_preservation.rs":
        return "tests/git_recovery.rs", name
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
    index = []
    base = f"https://github.com/ticoteam/runner-rust/blob/{revision}"
    for path, rows in local.items():
        for name, line, _ in rows:
            key = target_id(path, name)
            status = seen[key][0] if count[key] == 1 and len(seen[key]) == 1 else "unknown"
            url = f"{base}/{path}#L{line}"
            index.append((path, name, url, status))
            # The log identifies tests by Cargo target and leaf name. Keep
            # ambiguous declarations in the index but never link one by guess.
            if count[key] == 1:
                checks[path, name] = f"[`{path}::{name}`]({url}) {status}"

    valid = {k: v for k, v in LINKS.items() if ref_counts[k] == 1 and all(t in checks for t in v)}
    linked = {t for targets in valid.values() for t in targets}
    omitted = len(upstream["mail_retire.rs"])
    total = ref_counts.total()
    print("# Runner source and test inventory\n")
    print(f"Tico `{PIN}` · runner-rust `{revision}`\n")
    print(f"{len(upstream)} reference Rust files and {total} named declarations. "
          f"{len(valid)} mapped in part, {omitted} omitted for fresh installs, "
          f"{total - len(valid) - omitted} unverified.\n")
    print(f"The mappings use {len(linked)} distinct rewrite checks. Each mapping indicates "
          "a shared assertion only. Results are for individual rewrite checks. "
          "No reference tests ran here. A passing check establishes neither a full match nor parity. "
          f"See [scope and gaps]({base}/docs/coverage.md), "
          f"[assertion limits]({base}/docs/crosswalk.md), "
          f"[additional assertion limits]({base}/docs/iteration_crosswalk.md), "
          f"[current assertion limits]({base}/docs/current_crosswalk.md), "
          f"[later assertion limits]({base}/docs/late_crosswalk.md), "
          f"[session and capability limits]({base}/docs/capability_crosswalk.md), "
          f"[admission and recovery limits]({base}/docs/assertions_new.md) and "
          f"[receipt, cost and package limits]({base}/docs/receipt_mapping.md).\n")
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
            notes = "<br>".join(checks[t] for t in matches)
            print(f"| [`{name}`]({url}#L{line}){label} | {state} | {notes or '—'} |")
        print()
    print("## Rewrite checks including those without a reference mapping\n")
    print("| Source | Check | Result |\n| --- | --- | --- |")
    for path, name, url, status in index:
        print(f"| [`{path}`]({url}) | `{name}` | {status} |")


if __name__ == "__main__":
    main()
