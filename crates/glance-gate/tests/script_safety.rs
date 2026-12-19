//! Source guards for the two Swift scripts this branch changes. The scripts need macOS to run,
//! so the structural contract is pinned here: the harness event tag, the WindowServer owner check,
//! the signal restore and the keyboard guard cannot disappear silently.

use std::path::PathBuf;

fn script(name: &str) -> String {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    std::fs::read_to_string(root.join("scripts").join(name)).expect("script")
}

#[test]
fn the_level_order_click_is_tagged_and_checks_the_window_owner_first() {
    let text = script("settings-level-order.swift");
    assert!(text.contains("0x474C4E48"), "the detector tag is missing");
    assert!(
        text.contains("eventSourceUserData"),
        "the click is not tagged for the listen-only detector"
    );
    // The owner lookup skips dock-or-above system chrome (30fb23a); it must still be the
    // topmost window containing the click point.
    assert!(
        text.contains("onScreenWindows().first(where:")
            && text.contains("!isSystemChromeOverlay($0) && $0.bounds.contains(clickPoint)")
            && text.contains("guard window.layer >= dock else { return false }"),
        "the click point's WindowServer owner is not checked (and non-system overlays must not be skipped)"
    );
    assert!(
        text.contains("owner == peerPid"),
        "a foreign window at the click point must abort before posting"
    );
    for signal in ["SIGINT", "SIGTERM", "SIGHUP"] {
        assert!(text.contains(signal), "{signal} is not handled");
    }
    assert!(
        text.contains("NSRunningApplication(processIdentifier: pid)?.terminate()"),
        "every exit path must end the exact peer/dev app"
    );
}

#[test]
fn the_display_popup_check_tries_both_down_and_up() {
    let text = script("real_input_gate.swift");
    assert!(
        text.contains("var popupDirectionDown = true"),
        "the popup direction must start as a tracked round state (#186)"
    );
    assert!(
        text.contains("popupDirectionDown ? 125 : 126")
            && text.contains("popupDirectionDown ? 126 : 125"),
        "the display popup check must try the tracked direction and fall back to the opposite one (#186)"
    );
    assert!(
        text.contains("key(primaryKey)") && text.contains("key(fallbackKey)"),
        "both the primary and fallback popup keys must actually be posted (#186)"
    );
}

#[test]
fn the_real_input_keyboard_guard_and_user_return_are_present() {
    let text = script("real_input_gate.swift");
    assert!(
        text.contains("guardedKeys") && text.contains("frontmostBundle()"),
        "Tab/Esc/arrow/Return are posted without a front-app check"
    );
    assert!(
        text.contains("keyboard_not_ours"),
        "the keyboard guard does not abort when a foreign app is front"
    );
    assert!(
        text.contains("user_returned") && text.contains("releasing held input only"),
        "a returning user's cursor is still warped back"
    );
    assert!(
        text.contains("harnessEventTag"),
        "the real-input events are not tagged"
    );
}

#[test]
fn the_hidden_chain_uses_the_shipped_no_settings_qa_focus_path() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let main = std::fs::read_to_string(root.join("tools/vsession/scenario/Sources/main.swift"))
        .expect("scenario main.swift");
    let scenarios =
        std::fs::read_to_string(root.join("tools/vsession/scenario/Sources/Scenarios.swift"))
            .expect("scenario Scenarios.swift");
    assert!(
        main.contains("settingsQa: settingsQa")
            && main.contains("--no-settings-qa cannot be combined with --activation-debug"),
        "scenario main.swift must forward settingsQa and reject --activation-debug with --no-settings-qa"
    );
    assert!(
        scenarios.contains("settings_open_stays_non_key")
            && scenarios.contains("click_makes_settings_key")
            && scenarios.contains("ensureInactiveForUserOpen"),
        "Scenarios.swift must assert non-key open while inactive and key handover after click (#175)"
    );
}

#[test]
fn capture_settled_notch_waits_condition_based_with_a_longer_cap() {
    // The settled-capture pair must stay byte-identical (same
    // assertions); only the wait widens: more attempts and a short
    // inter-capture gap so a per-second clock tick / synth animation
    // phase does not straddle nearly every pair within 6 attempts.
    let scenarios = repo_file("tools/vsession/scenario/Sources/Scenarios.swift");
    let start = scenarios
        .find("func captureSettledNotch")
        .expect("captureSettledNotch exists");
    let body = &scenarios[start..start + 2400];
    assert!(
        body.contains("for attempt in 0..<16"),
        "captureSettledNotch must allow enough settled-pair attempts"
    );
    assert!(
        body.contains("sleep(0.1)"),
        "the two captures of a pair must be close in time (same tick/animation phase)"
    );
    assert!(
        !body.contains("sleep(0.35)"),
        "the old 0.35s intra-pair gap straddled per-second ticks too often"
    );
}

fn repo_file(relative: &str) -> String {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    std::fs::read_to_string(root.join(relative)).expect(relative)
}

#[test]
fn session_slots_are_per_slot_and_ambiguous_loads_fail() {
    let core = repo_file("tools/vsession/ctl/Sources/VSCore.swift");
    let session = repo_file("tools/vsession/ctl/Sources/VSSession.swift");
    assert!(
        core.contains("decodeIfPresent(Int.self, forKey: .slot)")
            && core.contains("currentSlotFile")
            && core.contains("current-\\(slot)")
            && core.contains("no current session for slot")
            && core.contains("multiple active sessions"),
        "VSSession.slot must decode default 0 and unqualified loads must refuse ambiguity (ADR 0013)"
    );
    assert!(
        core.contains("if session.slot == 0")
            && core.contains("write(to: currentFile(for: session.id)"),
        "saveSession must keep the shared current pointer for slot 0 only"
    );
    assert!(
        core.contains("guard (0...1).contains(value)")
            && core.contains("wallpaper begins at base + 17")
            && core.contains("\"0\", \"1\""),
        "VSCore must reject slots >= 2 noting wallpaper begins at base + 17 (ADR 0013 addendum)"
    );
    assert!(
        session.contains("slots")
            && session.contains("lock")
            && session.contains("slot-\\(slot)")
            && session.contains("environment[\"VSESSION_SLOT\"] = \"\\(slot)\""),
        "the lock and runDir must be per-slot and the app env must carry VSESSION_SLOT"
    );
    for main in [
        "tools/vsession/ctl/Sources/main.swift",
        "tools/vsession/scenario/Sources/main.swift",
    ] {
        let text = repo_file(main);
        assert!(
            text.contains("--slot") && text.contains("invalid slot") && text.contains("0...1"),
            "{main} must parse and validate --slot 0...1"
        );
    }
}

#[test]
fn pasteboard_and_hidden_bands_are_per_slot_and_preflights_are_sibling_safe() {
    let pasteboard = repo_file("tools/vsession/dylib/src/vp_pasteboard.m");
    assert!(
        pasteboard.contains("VSESSION_SLOT")
            && pasteboard.contains("pasteboard.%")
            && pasteboard.contains("slot > 1")
            && pasteboard.contains("com.heyimteee.glance.vsession.pasteboard"),
        "slot 0 keeps the legacy pasteboard name, slot 1 gets a suffix (ADR 0013 addendum)"
    );
    let route_h = repo_file("tools/vsession/dylib/include/vp_route.h");
    let route_c = repo_file("tools/vsession/dylib/src/vp_route.c");
    assert!(
        route_h.contains("vp_route_hidden_slot_level")
            && route_h.contains("#define VP_MAX_HIDDEN_SLOT 1")
            && route_h.contains("#define VP_HIDDEN_BAND 16")
            && route_c.contains("hidden_base + slot * 8 + rank")
            && route_c.contains("slot > VP_MAX_HIDDEN_SLOT"),
        "the hidden band must clamp slots to 0..=1 below wallpaper (base+15 < base+17)"
    );
    let hidden = repo_file("tools/vsession/dylib/src/vp_hidden.m");
    assert!(
        hidden.contains("VSESSION_SLOT")
            && hidden.contains("vp_route_hidden_slot_level")
            && hidden.contains("VP_MAX_HIDDEN_SLOT"),
        "hidden windows must be placed in their slot's sub-band"
    );
    let preflight = repo_file("tools/vsession/dylib/src/vp_preflight.m");
    assert!(
        preflight.contains("ws.pid == getpid()")
            && preflight.contains("vp_route_in_hidden_band(ws.level")
            && preflight.contains("ws_pid")
            && preflight.contains("ws_layer"),
        "preflight must fail on own-pid at any layer OR any window in the hidden band and record owner/layer"
    );
    let scenarios = repo_file("tools/vsession/scenario/Sources/Scenarios.swift");
    assert!(
        scenarios.contains("route.pid == session.pid")
            && scenarios.contains("route.layer >= hiddenBase")
            && scenarios.contains("route.layer < hiddenBase + 16")
            && scenarios.contains("\"owner\": route.pid"),
        "unroutable() must fail on own-pid at any layer OR any hidden-band window and record its owner pid (#166)"
    );
}

#[test]
fn scripts_stop_only_their_own_session_and_soak_keeps_no_settings_qa() {
    for name in [
        "vsession-hidden-consistency.sh",
        "vsession-settings-seam.sh",
        "vsession-settings-clipping-repro.sh",
        "vsession-settings-page-build.sh",
        "vsession-soak.sh",
        "vsession-compact-time-hidden.sh",
    ] {
        let text = script(name);
        assert!(
            text.contains("stop --session") && !text.contains("\"$V\" stop >"),
            "{name} must stop --session <run-dir>, never unqualified"
        );
        assert!(
            !text.contains("glance-vsession/current\""),
            "{name} must not read the shared current pointer"
        );
    }
    let soak = script("vsession-soak.sh");
    assert!(
        soak.matches("--no-settings-qa").count() == 2
            && soak.contains("export VSESSION_SLOT=\"$SLOT\""),
        "soak must keep #175 --no-settings-qa and export its slot to the scenario"
    );
    let fidelity = script("vsession-fidelity.py");
    assert!(
        fidelity.contains("\"--session\"")
            && fidelity.contains("stop(run_dir)")
            && fidelity.contains("document.get(\"session\")"),
        "fidelity must take the run dir from start JSON and stop it in a finally block"
    );
}

#[test]
fn data_scenario_cli_is_wired_from_the_spec_before_start_session() {
    let main = repo_file("tools/vsession/scenario/Sources/main.swift");
    let data = repo_file("tools/vsession/scenario/Sources/DataScenario.swift");
    assert!(
        main.contains("\"--data-scenario\"")
            && main.contains("loadDataScenarioSpec(atPath: path)")
            && main.contains("settingsQa = spec.settingsQa")
            && main.contains("activationDebug = spec.activationDebug")
            && main.contains("settingsQa: spec.settingsQa")
            && main.contains("runDataScenario(atPath: dataPath, runner: dataRunner)")
            && main.contains("\"slot\": session.slot")
            && main.contains("\"setup_direct\""),
        "main.swift must pre-parse the spec, start with its exact settingsQa/activationDebug, run it, and print the typed JSON including slot"
    );
    assert!(
        main.contains("contradicts data scenario settings_qa=true")
            && main.contains("contradicts data scenario activation_debug")
            && main.contains("--data-scenario requires the data scenario"),
        "contradictory CLI flags must be refused before a session starts (#167 wiring)"
    );
    assert!(
        data.contains("func loadDataScenarioSpec(atPath path: String) throws -> DataScenarioSpec"),
        "the spec pre-parse must reuse the unknown-key rejection, not a second lax decoder"
    );
}

#[test]
fn notch_scenario_files_name_the_new_kinds() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = root.join("tools/vsession/scenarios/notch");
    for file in [
        "hover.json",
        "wake.json",
        "shelf-hotkey.json",
        "hidden-consistency.json",
        "compact-time.json",
    ] {
        assert!(dir.join(file).is_file(), "missing notch scenario {file}");
    }
    let hover = repo_file("tools/vsession/scenarios/notch/hover.json");
    assert!(
        hover.contains("\"hover-edge\"")
            && hover.contains("\"park-pointer\"")
            && hover.contains("\"capture-notch\""),
        "hover.json must use the declarative notch actions"
    );
    let shelf = repo_file("tools/vsession/scenarios/notch/shelf-hotkey.json");
    assert!(
        shelf.contains("\"private-paste\"")
            && shelf.contains("\"hotkey-paste\"")
            && shelf.contains("\"shelf-text-staged\""),
        "shelf-hotkey.json must drive the private-paste shelf path"
    );
}

#[test]
fn stage_status_menu_activates_before_pressing_the_status_extra() {
    let scenarios = repo_file("tools/vsession/scenario/Sources/Scenarios.swift");
    let start = scenarios
        .find("func openSettingsViaStageStatusMenu() -> Bool {")
        .expect("openSettingsViaStageStatusMenu exists");
    let end = scenarios[start..]
        .find("func openSettingsViaStatusMenu() -> Bool {")
        .map(|offset| start + offset)
        .expect("openSettingsViaStatusMenu follows the Stage path");
    let body = &scenarios[start..end];
    let activate = body
        .find("_ = command(\"activate\")")
        .expect("Stage status menu must activate the app first");
    let press = body
        .find("let press = command(\"status-press\")")
        .expect("Stage status menu presses the status item");
    assert!(
        activate < press,
        "Stage status menu must call command(\"activate\") before command(\"status-press\")"
    );
}

#[test]
fn soak_exit_test_simulates_the_slot_zero_pointer() {
    let text = repo_file("tools/vsession/tests/test_soak_exit.sh");
    assert!(
        text.contains("glance-vsession/current-0")
            && text.contains("rm -f \"$H/Library/Caches/glance-vsession/current-0\"")
            && !text.contains("glance-vsession/current\""),
        "LEAK_CTL must leave the slot-0 pointer vsession-soak.sh checks (ADR 0013), not the retired shared current"
    );
}
