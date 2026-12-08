# Tests that touch a real adapter

Every file below uses `SystemGuard`, `ProcessExecutor`, `SystemUserGlance`, `SystemClock` or
`SystemFacts`. Each one constructs the `MacSafe` fixture in `tests/support/mac_safe.rs`, calls
`assert_complete`, and passes the fixture home, temp, ps, pmset, ioreg, open, quit helper,
watcher directory and `/Applications` path. The structural test `tests/mac_safe.rs` fails if a
new adapter test skips the fixture.

## `e2e_away.rs`

- `prepare_rehearse_and_a_passing_away_run_leave_the_fake_glance_back`
- `discord_appearing_mid_run_stops_within_a_second_and_restores_glance`
- `a_term_to_the_runner_stops_the_children_and_restores_glance`
- `an_unknown_settings_failure_stops_after_that_stage_and_restores_glance`
- `the_two_known_settings_failures_are_printed_as_known_and_do_not_block`

## `mac_parsers.rs`

- `pmset_assertions_detect_microphone_camera_and_failure`
- `screen_lock_absent_key_means_unlocked_but_unreadable_means_locked`
- `the_watcher_directory_is_healthy_only_when_its_pid_is_alive_and_not_violated`
- `a_visible_sample_without_the_user_input_detector_blocks`
- `discord_is_found_by_bundle_path_or_by_its_command_name`
- `a_playing_video_is_another_process_display_assertion_not_caffeinate`
- `the_hidden_watcher_stops_on_stop_and_comes_back_on_restart`
- `a_hung_or_unknown_guard_probe_blocks_within_two_seconds`

## `process.rs`

- `the_process_adapter_starts_polls_reads_output_and_cleans_up`
- `a_retired_stage_output_is_removed_unless_it_is_kept`
- `a_stopped_stage_output_can_still_be_captured_before_it_is_released`
- `dropping_the_executor_removes_an_unretired_output`
- `a_failed_stage_keeps_its_output_path_for_the_report`
- `background_priority_requests_nice_19`
- `background_priority_uses_nice_19`
- `a_stage_inherits_only_the_allowlist_and_its_declared_values`
- `poll_after_completion_returns_the_real_exit_status`
- `the_process_adapter_refuses_to_stop_a_handle_it_did_not_start`
- `stop_lets_the_shell_trap_run_before_the_group_dies`
- `a_terr_ignoring_child_is_killed_after_the_grace_window`
- `a_started_process_group_can_be_stopped_by_its_own_handle`
- `a_stubborn_grandchild_does_not_outlive_its_stopped_parent`
- `a_hung_session_stop_is_bounded_and_ends_the_exact_child`
- `preparing_a_stage_moves_its_old_evidence_aside_before_it_can_run_again`
- `dropping_the_executor_stops_a_running_child`

## `proved_inputs.rs`

- `changing_the_app_bundle_refuses_the_old_proof`
- `changing_a_tool_binary_refuses_the_old_proof`
- `changing_a_scenario_script_refuses_the_old_proof`
- `changing_release_toml_refuses_the_old_proof`

## `rerun.rs`

- `an_uncommitted_edit_and_a_new_untracked_file_each_force_a_run`
- `a_toolchain_change_forces_a_run`
- `an_edit_while_the_stage_runs_leaves_no_stored_pass_and_no_key`

## `resolve.rs`

- `two_checkouts_with_the_same_bundle_key_the_same`
- `changing_one_bundled_resource_changes_the_key`
- `an_mtime_change_does_not_change_the_key`
- `a_missing_input_has_no_fingerprint_and_no_key`
- `a_keyed_allowlisted_value_changes_the_key_and_an_unkeyed_one_does_not`
- `the_runner_binary_is_part_of_every_resolution`
- `an_uncommitted_edit_and_a_new_untracked_file_change_the_source_tree_digest`
- `an_ignored_file_does_not_change_the_source_tree_digest`
- `the_source_tree_digest_is_computed_once_per_run`
- `the_source_tree_digest_is_well_under_a_second_on_this_repo`
- `a_toolchain_change_changes_the_version_report`
- `a_script_is_hashed_by_content`

