# Source-text guards awaiting a behavioural replacement

Audit finding 09-F4: 43 of 48 guards in `crates/glance-core/tests/regression_guards.rs` read
repository text and assert on strings. They fail on refactors, pass on behavioural regressions
that keep the string, and make the ledger claim a guard where there is only a citation. The
renewal policy has three levels (09-F4): **behaviour** is the default, **structural** is allowed
only for build/config/identity/policy facts that have no runtime behaviour, and call-site or
comment guards are not a level.

This file is the work list. Every source-reading `reg_*` guard must appear here with a
disposition. `source_text_guards_are_listed_for_later_replacement` in `regression_guards.rs`
fails if a new source guard appears without an entry, or if an entry outlives its guard.

- **replace** — a behavioural test at an existing or planned seam can assert the same property.
  Delete the source assertion when that test lands.
- **move to gate** — the property is a release-gate or harness-policy fact; assert it from the
  gate's parsed evidence rather than from the script's text.
- **keep (structural)** — the guard encodes a committed build/config/identity/safety decision
  with no runtime behaviour. It stays, but is reviewed as policy.

| Guard | Ledger rows | Asserts today | Disposition | Follow-up |
|---|---|---|---|---|
| `reg_056_settings_recheck_calendar_on_open_focus_and_pane` | REG-056 | The Settings source calls `on_recheck_calendar` from open, `window_became_key`, and pane appearance. | replace: assert the recheck request from the Settings session model on open/focus/page switch. | #91 |
| `reg_072_settings_geometry_is_fixed_before_show` | REG-072 | The window origin is fixed before ordering front and the app has a `show_place` stage. | replace: assert the window frame is final before the first visible frame in the live harness. | #103, #105 |
| `reg_073_settings_pages_are_layer_backed_not_cg_drawn` | REG-073 | Page/view sources contain no `drawRect`. | replace: assert the page views are layer-backed at runtime through the native view seam. | #122 |
| `reg_074_settings_releases_controller_and_telemetry_worker` | REG-074 | The app prints `close_retained`/`telemetry_workers`; the window clears its theme registry. | move to gate: parse the gate's `controllers=0 telemetry_workers=0` evidence instead of the print site. | #104 |
| `reg_079_settings_keeps_the_titlebar_band` | REG-079 | `contentLayoutGuide`, `band_top`/`band_height`, and a layout-audit call exist in source. | replace: the layout audit checks the band frame and the first row's position. | #91, #105 |
| `reg_080_settings_never_advertises_a_native_metal_renderer` | REG-080 | The Settings source does not contain the "Native Metal" footer copy or Rune imports. | replace: assert the footer text through the page spec/UI tree. | #128, #131 |
| `reg_090_settings_has_no_rune_or_metal_dependency` | REG-090 | The Settings source and app contain no forbidden Rune/Metal symbols; the gate prints a zero graphics budget. | keep (structural): the dependency rule becomes a crate-layering check, not a string scan. | #144 |
| `reg_093_app_never_reexecs_itself_to_inject_environment` | REG-093 | The app does not name a self re-exec; the bundle keeps `MallocSpaceEfficient` in `LSEnvironment`. | keep (structural): startup identity/environment policy. | unassigned |
| `reg_095_gate_reports_display_link_gaps` | REG-095 | The gate source contains `frame_gaps`/`max_frame_gap_ms` and no `GATE timer_tick`. | move to gate: assert the parsed gate record carries display-link gaps. | #104 |
| `reg_101_test_bundles_use_a_dev_identity_with_an_isolated_root` | REG-101 | The gate and harness scripts contain the dev bundle id and `GLANCE_DATA_DIR`. | keep (structural): the behaviour half already lives in `data_root_isolation.rs`; the script check stays as identity policy. | unassigned |
| `reg_102_certifying_harnesses_do_not_pre_activate_or_force_regular` | REG-102 | Harness sources do not use `qa_activate_app`, `.regular`, or background-only opens. | keep (structural): harness safety policy; the typed harness must make pre-activation unrepresentable. | #103 |
| `reg_103_live_pixel_checks_capture_the_screen_without_forced_redraw` | REG-103 | The pixel harness calls `qa_capture_screen`, not `qa_capture`. | replace: the capture API itself should return the screen without a forced redraw, asserted by a content check. | #103, #104 |
| `reg_104_live_click_harnesses_hit_test_before_clicking` | REG-104 | The harness resolves a control frame and hit-tests it; it does not call `qa_perform_click`. | replace: the typed harness `act(click)` goes through hit-testing by construction. | #103 |
| `reg_107_live_pasteboard_harnesses_never_use_the_general_board` | REG-107 | The pasteboard harness uses a unique named board, not the general board. | keep (structural): harness safety policy; a fidelity self-test can also assert the board name. | #103 |
| `reg_108_package_dmg_refuses_to_overwrite_an_existing_download` | REG-108 | `package-dmg.sh` checks the destination and needs `GLANCE_DMG_OVERWRITE`. | replace: a shell test in a temp directory runs the script twice and asserts refusal. | unassigned |
| `reg_109_version_labels_match_the_workspace_version` | REG-109 | `Cargo.toml`, the Settings version constant and the scripts agree. | keep (structural): version identity. | unassigned |
| `reg_129_watchdog_failure_fails_the_helper_start` | REG-129 | The media adapter source checks the watchdog spawn result instead of ignoring it. | replace: inject a watchdog spawn failure and assert the helper start fails. | #115, #134 |
| `reg_142_store_change_notifications_are_coalesced_and_never_one_shot` | REG-142 | The calendar worker has no `swap(true)` latch and names the coalescing delay/message. | replace: the CalendarService behaviour test asserts two bursts coalesce and every expand refetches. | #138 |
| `reg_143_release_unwinds_and_every_appkit_callback_is_guarded` | REG-143, REG-T114-1 | `[profile.release]` has `panic = "unwind"`, every AppKit method crosses `objc_guard`, and no raw `catch_unwind` or bare block constructor appears outside `objc_guard.rs`. | keep (structural): FFI-guard-by-construction landed in #114 (the guard is the only block constructor); the behavioural half is `crates/glance-core/tests/ffi_guard.rs`. | — |
| `reg_144_failed_or_panicking_build_tears_down_and_closes` | REG-144 | The app/window error branches call `fail_build`/`teardown_and_close`. | replace: the Settings session model asserts a failed or panicking build tears down and closes. | #91, #113 |
| `reg_145_reopen_never_resets_a_user_resized_settings_window` | REG-145 | `show()` pins the size only on first show; the reopen path has no `setContentSize`/`setFrame`. | replace: resize, close, reopen in the live harness and assert the user size survives. | #103 |
| `reg_146_target1_measures_from_the_user_request` | REG-146 | The gate measures latency from `request_at`, not `action_at`. | replace: the telemetry model asserts the origin and the gate record carries `latency_origin=request`. | #104, #108 |
| `reg_147_media_first_switch_ceiling_is_the_documented_accepted_exception` | REG-147 | The accepted-exception comment and tuple are present in the gate and this ledger. | keep (structural): policy citation; #108 moves the ceiling to one committed file. | #108 |
| `reg_148_real_input_certifies_the_built_binary_and_places_settings_bottom_left` | REG-148 | The real-input driver hashes the built bundle and checks bottom-left placement. | move to gate: the gate asserts build-id equality and the placement result in its parsed evidence. | #104, #108 |
| `reg_151_missing_override_leaf_under_a_symlinked_production_ancestor_is_refused` | REG-151 | The data-root source uses `canonicalize_nearest_existing` instead of canonicalizing both paths. | replace: the existing `data_root_isolation.rs` behaviour test covers this; delete the source copy. | #117 |
| `reg_152_bundle_defaults_to_dev_and_production_needs_an_explicit_flag` | REG-152 | `bundle-macos.sh` defaults to the dev id and requires `--production`; the DMG requests it. | keep (structural): bundle identity policy. | unassigned |
| `reg_158_gate_tier_steps_are_executable_not_comments` | REG-158 | The release gate's hidden, recalibrate and visible-only steps are executable lines, not comments. | keep (structural): the executable-line policy; `scripts/tests/test_visible_only.py` covers the visible-only stages on Linux. | FAST-135 |
| `reg_170_scripts_never_launch_or_activate_other_apps` | REG-170 | No harness script uses `open -a/-b`, `osascript` activation, or a non-test `.activate(`. | keep (structural): the hard safety rule; it cannot be proven by running the forbidden path. | unassigned |
| `reg_172_away_tier_requires_explicit_approval` | REG-172 | Every away entry point requires `--user-approved-away`; no idle wait loop exists. | keep (structural): safety policy, backed by `test_away_approval.sh`. | unassigned |
| `reg_179_switch_and_preview_ceilings_stay_user_approved` | REG-179 | The exact Media/Preview ceiling tuples appear in the gate. | keep (structural): policy; #108 replaces the literals with the committed ceilings file. | #108 |
| `reg_180_gate_uses_repo_peer_not_textedit` | REG-180 | The gate uses the repo peer bundle and never names TextEdit. | keep (structural): the never-launch-user-apps policy. | unassigned |
| `reg_181_real_gate_aborts_restore_before_exit` | REG-181 | Every post-launch exit in `real_input_gate.swift` calls `restore()`. | keep (structural) until the real-input gate has a test mode that can exercise an abort. | #104 |
| `reg_182_final_requires_matching_calibration` | REG-182 | The final gate invokes calibration and refuses a missing/stale record. | move to gate: #108 makes `--final` verify the recorded evidence; assert that with fixtures. | #108 |
| `reg_183_hidden_gate_flags_load` | REG-183 | The hidden gate emits load fields and a structural failure still fails. | move to gate: classify parsed measurements in a CLI fixture test. | #104 |
| `reg_184_hidden_audit_uses_own_window_capture` | REG-184 | The hidden audit calls `qa_capture_own` and skips `displayIfNeeded`; the peer has a below-wallpaper mode. | replace: the hidden capture harness returns own-window content and the audit checks it. | #103, #104 |
| `reg_185_calibration_is_evidence_bound` | REG-185 | The calibration script keeps an evidence tuple and does not default every result to true. | replace: `tools/vsession/tests/test_calibration.py` already covers this at the behaviour seam; delete the source copy. | #108 |
| `reg_186_load_is_inconclusive_not_pass` | REG-186 | The classifier returns INCONCLUSIVE on sustained load; settings A/B needs evidence. | move to gate: a classifier CLI test feeds a busy fixture and asserts exit 75. | #104 |
| `reg_187_hidden_memory_deferred_to_visible` | REG-187 | The gate prints `GATE_MEMORY deferred=visible`; calibration carries the visible memory result. | move to gate: assert the parsed record's memory tier, not the script text. | #104, #109 |
| `reg_188_final_requires_production_code_identity` | REG-188 | The final gate compares unsigned executable hashes and allowlists plist keys. | move to gate: a fixture app pair asserts equal/different identity in the gate's own test. | #108 |
| `reg_189_review_followups` | REG-189 | A menu window is asserted, key notifications are single, QA hooks are harness-gated, and the input-mode tags are documented. | replace: move each item to the scenario/harness test that observes it. | #103 |
| `reg_190_hidden_front_wins_below_user_window` | REG-190 | The route model names `VP_REASON_HIDDEN_FRONT` and the fixture covers the hidden front. | replace: `tools/vsession/dylib/tests/test_route.c` already covers the decision; delete the Rust copy. | #103 |
| `reg_191_hidden_enforcer_is_throttled` | REG-191 | The hidden enforcer has a dirty flag and a 250 ms idle throttle. | replace: sample the enforcer's window-list calls over an idle interval in the dylib test. | #103, #142 |
| `reg_t184_3_panel_never_isa_swizzled_and_kvo_guard_precedes_set_class` | REG-T184-3 | No panel-level runtime-class replacement remains in the macOS sources, and the content-view pin consults the real-isa KVO guard before its sole class replacement. | keep (structural): the never-swizzle-a-live-window rule cannot be proven from a passing run alone; the behavioural half is the native KVO/panel-dealloc unit tests in `window.rs`. | #184 |
| `reg_000_every_ledger_entry_has_a_resolvable_tagged_test` | REG-T102-1 | The ledger schema, red-proof status, ticket id format, guard link and admission snapshot. | keep (structural): this is the ledger's own meta-check. | #102 |

The pure decision guards (reg_174, reg_175, reg_176, reg_178) are already behavioural
fixtures of pure functions and are not part of this list. reg_158 also reads
`verify-release-gate.sh` to assert the executable visible-only/proof lines, so it is listed.
