# glance-gate parsers and their producers

Every document, line or field the runner parses is listed with the code that writes it. A
fixture must come from the real producer: a test runs the producer with stub input where that
works on Linux, otherwise the fixture copies the producer's format string and names its line.
The review round of 2026-12-08 found two fixtures that invented their producer's key
(`structural` instead of `structural_failures`, and an old `REAL_SUMMARY` form). This table is
the rule that prevents the next one.

## Artifact checks (`src/checks.rs`)

| Parser | Producer | Fixture / test |
|---|---|---|
| `parse_real_summary` (`REAL_SUMMARY` fields) | `scripts/real_input_gate.swift:1540` today (`key=`); `renewal/integration:scripts/real_input_gate.swift:1581` (`keeps=`, `takes=`) | `tests/checks.rs::both_real_summary_forms_are_accepted`; `tests/away_coverage.rs`'s `xcrun` stub prints both forms |
| `cursor_pair` (`REAL restored cursor=, cursor_now=`) | `scripts/real_input_gate.swift:736` | `tests/checks.rs` `real()`/`real_today()` copy the format; the away coverage stub prints it |
| `hidden_checks` (`scenarios[].checks[].{id,ok}`) | `tools/vsession/scenario/Sources/main.swift:107-111` (JSONSerialization of `runner.checks`) | `tests/checks.rs::hidden_chain`; the away coverage `vsession-scenario` stub |
| `front_restored` (`front_pid`, `front_bundle`) | `tools/vsession/ctl/Sources/VSObserve.swift:88-89` | `tests/checks.rs::the_front_app_check_compares_the_recorded_baseline_exactly` |
| `hidden_memory_deferred` (`memory.tier`, `memory.certified`) | `scripts/vsession-settings-compare.py` with `scripts/vsession_memory_tier.py:84-85` (`deferred-to-visible`, `certified: false`) | `tests/checks.rs::hidden_memory_must_stay_deferred_to_visible` |
| `hidden_settings` (`structural_failures`) | `scripts/vsession-gate-classify.py:68-75` writes `summary.json` | `tests/checks.rs::a_hidden_settings_structural_failure_is_not_swallowed_by_the_timing_warning` runs the real classifier with stub gate/load logs |
| `visible_settings` (`GATE PASS`, `GATE memory_open_mb=`, `GATE close10_mb=`, `GATE done`) | `crates/glance-app/src/main.rs:7268`, `:7331`, `:7580`, `:7584` | `tests/checks.rs::visible_settings_timing_may_be_inconclusive_when_memory_is_inside_the_ceilings` |
| `contains` | the named tool's own text (currently `REAL_SUMMARY` and `front=`) | `tests/checks.rs::a_contains_check_needs_every_needle` |

## Runner and preflight

| Parser | Producer | Fixture / test |
|---|---|---|
| `scenario::parse_output` | `tools/vsession/scenario/Sources/main.swift:107-111` | `tests/support/mod.rs::write_scenario_output`, `tests/scenario.rs` |
| `PreflightSpec::BundleIdNot` / `PathExists` | `/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier'` and the file system | `tests/run.rs`, `tests/fixture/mod.rs` build a real `Info.plist` |
| `PreflightSpec::CanaryIdentity` (identity JSON) | `tools/vsession/canaries/identity.json` (repo file, schema from `scripts/vsession-canary-identity.sh:17-23`) | `tests/fixture/mod.rs:457-464` writes the real keys |
| journal records | `src/journal.rs` (our writer) | `tests/journal.rs` round-trip; `tests/resume_run.rs` |
| stored verdicts | `src/stored.rs` (our writer) | `tests/stored.rs`, `tests/stored_run.rs` |
| rehearsal token | `src/rehearse/token.rs` (our writer) | `tests/rehearse.rs` |

## Host adapters

| Parser | Producer | Fixture / test |
|---|---|---|
| `nightly::parse_battery` | `pmset -g batt` | `tests/nightly.rs` uses the recorded `Now drawing from 'Battery Power' ... 42%` shape |
| `nightly::parse_df_free_bytes`, `rehearse::facts::free_disk_bytes` | `df -Pk` (last row, column 4) | `tests/nightly.rs`, `tests/rehearse.rs` copy a real `df` row |
| `user_app::parse_running_glance`, `rehearse::facts::processes` | `ps -axo pid=,command=` | `src/user_app.rs` unit test; `tests/rehearse.rs` |
| `mac::parse_pgrep` | `pgrep -f Discord.app/Contents/` | `tests/mac_parsers.rs` |
| `mac::parse_pmset` | `pmset -g assertions` (`audio-in`, `cameracaptured-idle`) | `tests/mac_parsers.rs` |
| `mac::parse_screen_lock` | `ioreg -n Root -d 1` (`IOConsoleUsers`, `CGSSessionScreenIsLocked`) | `tests/mac_parsers.rs` |
| `mac::parse_hid_idle` | `ioreg -c IOHIDSystem` (`HIDIdleTime`) | `tests/mac_parsers.rs` |
| `rehearse::facts` (versions, tags) | `sw_vers`, `sysctl`, `system_profiler`, `git tag` | `tests/rehearse.rs` runs the real commands where Linux has them |

## Repository files (not tool output)

`src/rehearse/versions.rs` reads `Cargo.toml`, `Cargo.lock`, `release.toml`, the bundle/DMG
scripts, the Settings label, `CHANGELOG.md` and the Info.plist template; `src/rehearse/scripts.rs`
reads the shell scripts themselves. These producers are the files in the checkout, so the tests
read the real ones (the rehearsal fixture copies a minimal tree with the same syntax).
