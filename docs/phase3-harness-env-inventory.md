# Phase 3 harness and `GLANCE_*` environment inventory (#123, #124)

Date: 2026-12-19
Branch: `phase3/123-124-harness-binary`
Base: `P3W2_BASE_SHA` = `856daf8ba36a9f6ba83b3673bd4e0c80d928b44c`

This document records the before/after inventory for the extraction of the dev-only
`glance-harness` binary and the removal of behavioural `GLANCE_*` environment variables from the
shipped `glance-app` product code.

## 1. Source moved out of `crates/glance-app`

| Moved from `crates/glance-app` | Destination in `crates/glance-harness/src/` |
|---|---|
| `src/live_e2e.rs` (1,434 lines, JSON-over-stdio live driver, `record_action`, `defer_quit`) | `live_e2e.rs` |
| 40 Rune `--scene` fixtures and `notch_app_spec` table (~883 lines) | `scenes.rs` (`SCENE_NAMES`, `scene_table()`, `sample_*` fixtures, `sample_calendar_scene_for_week`) |
| Release gate, gate helpers (`GateFocusProbe`, `StagePeakSampler`, `gate_host_label`, `gate_epoch_ms`, `capture_focus_on_ui_thread`, `vmmap_graphics_mb`, `spawn_startup_peak_sampler`) and soak (`spawn_soak`) | `headless.rs` |
| Pacing / wake-autopilot / dormant / compact-live / compact-time / media-time probes | `probes.rs` |
| Settings gate harness, Settings soak, Settings QA capture driver, cold-open, close-memory, shell-probe, focus-A/B, real-input, `--open-settings`, `settings_bundle_id` | `headless.rs` |
| Harness data-root isolation guard (`enforce_harness_data_isolation`), `--glance-harness=<mode>` dispatch, env/arg to `HostOptions` mapping | `headless.rs::run`, `HarnessHooks` |

`crates/glance-app/src/lib.rs` now exposes a clean public host/runtime builder API under
`glance_app::host` (macOS runtime) and `glance_app::run_with(HostOptions)`:

- `HostOptions`: resolved host configuration (background policy, quiet service switches,
  Settings placement/tab/appearance, NotchConfig timing overrides, `host_label`, optional hooks).
- `HostHooks`: `scenes()` (headless scene table; empty for the shipped product),
  `on_start()`, `on_overlay_attached(ctx)`, `on_started(ctx)`,
  `record_command(command, delivery)`, `defer_quit()`.
- `HostContext`: typed access to the overlay/app handles, Settings slot/status helpers,
  status-item menu/rect, Settings counters, media probe, edge-monitor live seams, and
  `request_exit_failure()`.
- `CommandDelivery` / `SettingsSlot` / `SceneFixture` type aliases.
- The shipped `glance-app/src/main.rs` remains the same thin `glance_app::run()` entry point.
- `glance_app::run()` calls `run_with(HostOptions::default())`; `glance-harness` calls
  `glance_app::run_with(options)` with `HarnessHooks`.

No behavioural `GLANCE_*` read remains in `crates/glance-app/src/` product code. All moved
drivers still read their old env names from `crates/glance-harness/src/`, so existing invocations
keep working when pointed at `glance-harness`.

## 2. Complete `GLANCE_*` inventory (before → after)

Measured with `GLANCE_[A-Z0-9_]+` over `crates/glance-app/src/*.rs` at base `856daf8`
(`lib.rs`, `live_e2e.rs`, `main.rs`, `executor.rs`, `hidden_gate.rs`, `harness_socket.rs`):
**61 distinct names**, of which **54 were env reads** (`std::env::var` / `var_os`), and 7 were
comment-only, printed output prefixes, or read via a core constant.

After the change:

- `crates/glance-app/src/` code contains **1** `GLANCE_*` env read:
  `GLANCE_DIAG_REVEAL_PRIVATE` (documented diagnostic opt-in, ADR 0009/0011). The frozen
  `src/main.rs` comments still name `GLANCE_GATE_PEER_BUNDLE` and `GLANCE_VHIDDEN` as text
  anchors for `crates/glance-core/tests/regression_guards.rs`; there is no code read of either.
- `GLANCE_DATA_DIR` is read only by `crates/glance-core/src/data_root.rs` (`DATA_DIR_ENV`), the
  product data-root isolation guard (unchanged, outside this ticket's file boundary).
- `GLANCE_LOG` and `GLANCE_DIAG_JSON` do not exist in this tree at base or after this change.
- `crates/glance-harness/src/` contains the moved harness reads: **53** distinct behavioural env
  names. It preserves old harness CLI/env invocations; `headless::run` resolves the host policy
  (`GLANCE_BACKGROUND`, `GLANCE_LIVE_E2E`, `GLANCE_LIVE_EDGE_MONITOR`, `GLANCE_PACING_PROBE`,
  `GLANCE_RELEASE_GATE`, `GLANCE_GATE_MODE`, `GLANCE_SOAK`,
  `GLANCE_DEEP_DORMANT_MS`, `GLANCE_HOVER_DELAY_MS`, `GLANCE_SETTINGS_QA_DIR`,
  `GLANCE_SETTINGS_QA_STATE`/`--settings-qa-state`, `--settings-qa-appearance`,
  `--settings-qa-background`) once into `HostOptions`; the moved drivers read the remaining
  knobs locally.

### 2.1 Kept in the shipped app (diagnostic/isolation only)

| Name | Where | Reason |
|---|---|---|
| `GLANCE_DATA_DIR` | `crates/glance-core/src/data_root.rs` (`DATA_DIR_ENV`), read by `glance-app::run()` | Data-root isolation guard (ADR 0004); product code in `glance-app` uses the core constant, not a literal read. |
| `GLANCE_DIAG_REVEAL_PRIVATE` | `crates/glance-app/src/lib.rs` (`diag::Config.reveal_private`) | Documented diagnostic opt-in (ADR 0009 §4, ADR 0011). Only enables private-value text in the local diagnostic log. |
| `--glance-share-helper` | `crates/glance-app/src/lib.rs` via `glance_core::share_helper` | Ephemeral `#184` share-helper self-spawn (arg, not env; ADR 0009 exception). |
| `--harness-socket=<path>` + `--harness-fault=` | `crates/glance-app/src/harness_socket.rs`, `#[cfg(all(target_os = "macos", feature = "harness"))]` | Typed snapshot/act/wait seam (ADR 0010); compiled only in dev `harness` feature builds, inert unless the path arg is passed. `--glance-harness=harness` is no longer required or read by the product. |

### 2.2 Moved to `crates/glance-harness` (behavioural harness switches)

All 53 names below were env reads in `glance-app/src` at base and are no longer read by product
code; they are read by the harness binary only (52 literal reads in `glance-harness/src` plus
`GLANCE_DEEP_DORMANT_MS` resolved in `headless::run` through `parse_env_ms`).

`GLANCE_BACKGROUND`, `GLANCE_COLD_ACTIVE`, `GLANCE_COMPACT_LIVE_PROBE`,
`GLANCE_COMPACT_TIME_ADVANCE`, `GLANCE_COMPACT_TIME_OUT`, `GLANCE_COMPACT_TIME_PROBE`,
`GLANCE_DEEP_DORMANT_MS`, `GLANCE_DORMANT_PROBE`, `GLANCE_FOCUS_CAPTURE_DIR`,
`GLANCE_FOCUS_PROBE`, `GLANCE_GATE_CLOSE_MB`, `GLANCE_GATE_FAST`, `GLANCE_GATE_HIDDEN`,
`GLANCE_GATE_HOLD_MS`, `GLANCE_GATE_MODE`, `GLANCE_GATE_OPEN_MB`, `GLANCE_GATE_OUT`,
`GLANCE_GATE_PANE_SAMPLE`, `GLANCE_GATE_PEER_BUNDLE`, `GLANCE_GATE_SWITCH_DELAY_MS`,
`GLANCE_GATE_SWITCH_SAMPLE`, `GLANCE_HOVER_DELAY_MS`, `GLANCE_LIVE_E2E`,
`GLANCE_LIVE_EDGE_MONITOR`, `GLANCE_MEDIA_TIME_PROBE`, `GLANCE_PACING_PROBE`,
`GLANCE_PACING_PROBE_TRIALS`, `GLANCE_RELEASE_GATE`, `GLANCE_SETTINGS_ABOVE_DISCORD`,
`GLANCE_SETTINGS_CAPTURE_ONCE`, `GLANCE_SETTINGS_MEASURE`, `GLANCE_SETTINGS_QA_DIR`,
`GLANCE_SETTINGS_QA_SEQUENCE`, `GLANCE_SETTINGS_QA_STATE`, `GLANCE_SETTINGS_SHELL`,
`GLANCE_SETTINGS_SOAK_CYCLES`, `GLANCE_SETTINGS_SOAK_GAP_SECS`,
`GLANCE_SETTINGS_SOAK_SECS`, `GLANCE_SETTINGS_SOAK_SEGMENT_SECS`,
`GLANCE_SETTINGS_SOAK_SKIP_STRESS`, `GLANCE_SOAK`, `GLANCE_SOAK_ARTWORK`,
`GLANCE_SOAK_CYCLE_MS`, `GLANCE_SOAK_FINAL_MS`, `GLANCE_SOAK_MINUTES`,
`GLANCE_SOAK_NO_ARTWORK`, `GLANCE_SOAK_NO_CALENDAR`, `GLANCE_SOAK_NO_SHELF`,
`GLANCE_SOAK_PARKED_MS`, `GLANCE_SOAK_SETTINGS_EVERY`, `GLANCE_VHIDDEN`,
`GLANCE_WAKE_AUTOPILOT`, `GLANCE_WAKE_AUTOPILOT_WARM`.

`GLANCE_DEEP_DORMANT_MS` and `GLANCE_HOVER_DELAY_MS` are parsed by the harness into
`HostOptions::{deep_dormant_timeout,hover_delay}`; all the others keep their old owners in the
moved driver code. `crates/glance-harness/src` contains 59 distinct `GLANCE_*` strings: the 53
reads above plus six moved comments/printed prefixes (`GLANCE_MEDIAREMOTE_ADAPTER_DIR` and
`GLANCE_WAKE_TRACE` doc comments, `GLANCE_CAPTURE_ONCE`, `GLANCE_SETTINGS_QA`,
`GLANCE_WAKE_AUTOPILOT_MEM`, `GLANCE_WAKE_AUTOPILOT_DONE`).

### 2.3 Removed from `glance-app` (comment-only or other-crate reads)

| Name | Before in `glance-app/src` | After |
|---|---|---|
| `GLANCE_MEDIAREMOTE_ADAPTER_DIR` | Mentioned in a `lib.rs` comment; read by `crates/glance-macos/src/media_adapter.rs` | Not present in `glance-app`/`glance-harness`; still read by `glance-macos` (out of this ticket's boundary; follow-up for the macOS adapter/harness pass). |
| `GLANCE_WAKE_TRACE` | Mentioned in a comment/parsed output; read by `crates/glance-ui/src/notch_shell.rs` | Not present in `glance-app`/`glance-harness`; still read by `glance-ui` (out of boundary). |
| `GLANCE_CAPTURE_ONCE` | Printed marker only (read env was `GLANCE_SETTINGS_CAPTURE_ONCE`) | Moved printed prefix into `glance-harness/src/headless.rs`; product has none. |
| `GLANCE_SETTINGS_QA` | Printed prefix (`GLANCE_SETTINGS_QA child=...`) | Moved into `glance-harness/src/headless.rs`; product has none. |
| `GLANCE_WAKE_AUTOPILOT_MEM`, `GLANCE_WAKE_AUTOPILOT_DONE` | Printed markers | Moved with `spawn_wake_autopilot` into `glance-harness/src/probes.rs`. |

## 3. Moved harness CLI surface

`crates/glance-harness` is a workspace member (`bin = "glance-harness"`) linking the
`glance-app` library. It preserves the old invocations:

- `--glance-harness=<mode>` for `release-gate`, `soak`, `pacing`, `compact-live`, `compact-time`,
  `media-time`, `dormant`, `wake-autopilot`, `live-e2e`, `settings-qa`, `settings-soak`,
  `gate-settings`, `close-memory`, `shell-probe`, `focus-ab`, `cold-open`, `real-input`, `harness`
  (the typed socket itself remains a product `harness`-feature seam; `--glance-harness=harness` is
  accepted as an ignored arg by the product and recognized by the harness).
- `--open-settings` / `--open-settings-capture`, `--settings-qa-*`, `--gate-out`,
  `--gate-shell=`, `--ab-*`, `--harness-fault=`.
- Rune headless tooling flags (`--scene`, `--snap`, `--tree`, `--list-scenes`, `--script`, ...)
  are handled by the Rune host; the 40-scene fixture table is supplied to the product library via
  `HostHooks::scenes()`. The shipped `glance-app` binary supplies no scene table.
- On Linux (no product runtime), `glance-harness --help` and `--list-scenes` run cleanly and the
  pure scene fixtures/CLI are unit-tested; the macOS modules are cross-type-checked by clippy.

## 4. Follow-up gate/test wiring for GATES when switching gates to `glance-harness`

No scripts, gate crate, or test wrappers were edited in this ticket (strict file boundary).
These are the exact call sites still naming the shipped binary and needing a GATES follow-up:

1. **`scripts/verify-release-gate.sh`**: lines launching `"${APP_BIN}" --glance-harness=release-gate`
   and `"${APP_BIN}" --glance-harness=soak` must launch the built `glance-harness` binary (with
   the same `GLANCE_RELEASE_GATE` / `GLANCE_SOAK` / `GLANCE_GATE_*` env and isolated
   `GLANCE_DATA_DIR`). Keep measuring the shipped artifact for release memory/latency per ADR
   0010 once the gate client (#130/#169) reads the typed protocol; the driver now runs in the
   harness executable, not in the shipped binary.
2. **`scripts/gate-settings.sh`**: the bundle `open ... --args --glance-harness=gate-settings
   --gate-out "${OUT}"` (and the `ps`/`pkill` match at line ~203, plus the script tests
   `scripts/tests/test_gate_settings.py` and `scripts/tests/test_visible_only.py` that assert
   the old app args) must target the harness executable/bundle; env `GLANCE_GATE_OUT`, `GLANCE_GATE_MODE`, `GLANCE_GATE_OPEN_MB`,
   `GLANCE_GATE_CLOSE_MB`, `GLANCE_GATE_FAST`, `GLANCE_VHIDDEN`, `GLANCE_GATE_HIDDEN`,
   `GLANCE_GATE_PEER_BUNDLE`, `GLANCE_FOCUS_PROBE`, `GLANCE_FOCUS_CAPTURE_DIR`,
   `GLANCE_SETTINGS_SHELL`, `GLANCE_SETTINGS_ABOVE_DISCORD`, `GLANCE_GATE_SWITCH_DELAY_MS`,
   `GLANCE_GATE_SWITCH_SAMPLE`, `GLANCE_GATE_PANE_SAMPLE`, `GLANCE_SETTINGS_QA_DIR` are read by
   the harness driver unchanged. Decide in #130/#169 whether the harness is packaged/signed as a
   separate executable or driven through the typed socket.
3. **`scripts/focus-ab.sh`**: `--glance-harness=focus-ab --ab-mode --ab-runs --ab-out` (lines 67-71)
   must launch `glance-harness`; `GLANCE_GATE_PEER_BUNDLE` and `GLANCE_DATA_DIR` stay.
4. **`scripts/vsession-fidelity.py`**: `args += ["--arg", "--glance-harness=pacing"]` (line 273)
   plus `GLANCE_PACING_PROBE` / `GLANCE_PACING_PROBE_TRIALS` / `GLANCE_HOVER_DELAY_MS` should
   launch `glance-harness`.
5. **`scripts/vsession-compact-time-hidden.sh`**: `--glance-harness=compact-time` with
   `GLANCE_COMPACT_TIME_PROBE` / `GLANCE_COMPACT_TIME_OUT` / `GLANCE_COMPACT_TIME_ADVANCE` and
   `GLANCE_MEDIAREMOTE_ADAPTER_DIR` (still read by `glance-macos/src/media_adapter.rs`).
6. **`scripts/real_input_gate.swift`**: `open.arguments = ["--glance-harness=real-input"]` (line
   1036) must open the harness binary (or its bundle) so the `real-input` driver runs; keep
   `GLANCE_REAL_INPUT_*`, `GLANCE_V*`, `GLANCE_SETTINGS_ORIGIN`, `GLANCE_DATA_DIR`.
7. **`scripts/vsession-settings-page-build.sh`, `scripts/vsession-settings-seam.sh`,
   `scripts/vsession-settings-clipping-repro.sh`**: pass `--glance-harness=harness
   --harness-socket=<sock>` to a build with `--features harness`; the product still serves the
   typed socket (`glance-app/src/harness_socket.rs`), now gated only on the socket path arg and
   `feature = "harness"`. No script change is strictly required beyond ensuring the feature-enabled
   binary is the target; confirm in the next gate pass.
8. **`crates/glance-e2e/src/live.rs`**: spawns a sibling `glance-app` with
   `--glance-harness=live-e2e` and `GLANCE_LIVE_E2E=1` / `GLANCE_BACKGROUND=1`
   (`GLANCE_LIVE_EDGE_MONITOR` opt-in). Point the default sibling lookup / `GLANCE_E2E_BIN`
   default at `glance-harness` (the parity driver now lives there and links the same app library).
9. **`crates/glance-app/tests/headless_e2e.rs` and `notch_contrast_live.rs`**: spawn
   `CARGO_BIN_EXE_glance-app` with `--scene`/`--snap`/`--tree`; retarget to the
   `glance-harness` binary (e.g. build it first and pass its path / a `GLANCE_HARNESS_BIN`
   env like `GLANCE_E2E_BIN`) because the shipped binary no longer includes the scene table.
10. **`crates/glance-app/tests/cold_open_live.rs`**: spawns the app bundle with
    `--glance-harness=cold-open` and `GLANCE_COLD_ACTIVE`; retarget to the harness binary.
11. **Release-artifact string/symbol check**: update ADR 0009 enforcement to expect the shipped
    binary to carry no `GLANCE_*` names beyond the diagnostic/isolation allowlist
    (`GLANCE_DATA_DIR` via core, `GLANCE_DIAG_REVEAL_PRIVATE`) and no scene/gate/soak/probe
    strings; `crates/glance-app/tests/shipped_boundary.rs` already guards the source level.
12. **Settings QA child launch**: `spawn_settings_qa` in `crates/glance-harness/src/headless.rs`
    still relaunches the current executable through `/usr/bin/open -W -n <bundle> --args
    --settings-qa-state ...` using the old `.app/Contents/MacOS` ancestor assumption. When
    `glance-harness` is run standalone (not inside a bundle), the parent must pass the harness
    binary/bundle path explicitly (or the packaging step must place it where `open` can launch
    it) before routing `--glance-harness=settings-qa` through the harness.
13. **Follow-up ownership note**: `glance-core`/`glance-ui`/`glance-macos` still contain their
    own `GLANCE_*` reads and `qa_*` hooks (`crates/glance-macos`,
    `crates/glance-ui`, `crates/glance-core/src/telemetry.rs`, etc.). They were outside this
    ticket's file boundary; a later phase ticket should move them behind the typed protocol or
    harness feature as decided in #129/#130.
