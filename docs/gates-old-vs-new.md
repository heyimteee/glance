# v1.3.5 gates: old path to new path

This is the check-by-check comparison for the [GATES] change approved on 2026-12-08 ("go with
everything", revised by the "rule above all others"). It names every old tool call and every old
abort, and the new call, stage or check that keeps it.

The comparison is executable:

- `crates/glance-gate/tests/old_vs_new.rs` runs the real `scripts/vsession-away-bundle.sh` from a
  temporary root whose tools are recording stubs, then matches every recorded call and its
  environment to the hidden plan, the preparation steps and the away plan. A new old call that is
  not matched or on the exception list fails the test.
- `crates/glance-gate/tests/old_aborts.rs` asserts that each old document abort still fails a
  typed check and stops the run, and that the old preflight, guard and command aborts still stop
  it.
- `crates/glance-gate/tests/script_coverage.rs` runs the real `scripts/vsession-mac-gate.sh` and
  the ten-run soak against recording stubs and compares the hidden gate's calls with the hidden
  plan.
- `scripts/tests/test_gate_settings.py`, `test_visible_only.py`, `test_memory_only.py` and
  `test_final_verifies_record.py` run the real `scripts/gate-settings.sh` and
  `scripts/verify-release-gate.sh` modes against recording stubs and assert the hidden tier is
  not repeated, `--final --visible-only` calls `glance-gate proved`, and the memory-only entry
  skips exactly the mac-gate and the soak.

## Calls

The old bundle keeps its own order. The new path is the hidden run (`H`), the preparation (`P`,
before the user leaves) and the away run (`A`, with `F` for the final visible-only pass). Every
old call is either matched or on the explicit exception list below.

| Old call (bundle or wrapper) | New call | Where |
|---|---|---|
| quiet detector `user-input-detect --seconds N` | `user-input-detect --seconds 30` | A `away.quiet` |
| second detector `user-input-detect --watch-out` | the guard's persistent detector | exception: guard detector (not a stage) |
| `focusprobe` at start/middle/end | `focusprobe` | A `away.focusprobe.start/mid/end` |
| `vsessionctl focus` at start/end | `vsessionctl focus` | A `away.focus.start/end` |
| visible `gate-settings.sh --user-approved-away T --idle-floor 180` | `gate-settings.sh --user-approved-away T --quiet-done` | A `away.settings.visible` |
| hidden `gate-settings.sh --hidden` | `gate-settings.sh --hidden` | H `settings.hidden` |
| visible-vs-hidden `python3 vsession-settings-compare.py` | same, against the proving run's copied evidence | A `away.settings.compare` |
| `python3 vsession-visible-oracle.py` | `python3 vsession-visible-oracle.py` | A `away.oracle` |
| `python3 vsession-peer-tie.py` | `python3 vsession-peer-tie.py` | A `away.peer.tie` |
| `scripts/vsession-fidelity.sh --user-approved-away T` | `python3 scripts/vsession-fidelity.py --visible-only --hidden-result F --user-approved-away T` | A `away.fidelity.visible` |
| hidden `vsession-scenario chain --app ...` | `vsession-scenario chain` | P hidden chain |
| `xcrun swiftc -O scripts/real_input_gate.swift -o ...` | same tool, output under `prepared/` | P compile |
| `cp real-input-gate tools/vsession/build/real-input-gate` | same install copy | P |
| `real-input-gate --user-approved-away T 10` | `real-input-gate --user-approved-away T --runs 10 --report-out F` | A `away.real.current` |
| `cp /tmp/opencode/glance-real-input-report.txt ...` | the `--report-out` file is the evidence | exception: report path |
| `python3 vsession-calibration.py write` | same, schema 6 | A `away.record.calibration` |
| `vsessionctl stop` in traps/cleanup | the runner's cleanup after the plan | exception: session cleanup |
| `open`/Apple-event quit of Glance | the compiled `NSRunningApplication` helper on the exact pid | A user-app lifecycle |
| `git clone`/build 453e07b | not run | exception: REG-154 removal (user approval) |
| `real-input-gate` on 453e07b | not run | exception: REG-154 removal |
| `real-reg154.txt` and its identity block | not run; no record field | exception: REG-154 removal |
| `shasum`/`PlistBuddy`/inline `python3 -` blocks | the runner's typed input hashing and typed checks/scripts | exception: housekeeping |
| `--final` hidden gate + soak | `glance-gate proved` from one stored fresh run | F `--final --visible-only` |
| `--final` memory stages | same visible memory stages | F `--final --visible-only` |

### Environment

The old bundle exported these globally; the new stages carry them where the tool needs them:
`GLANCE_SETTINGS_ABOVE_DISCORD=1`, `GLANCE_PEER_LEVEL=4`, `GLANCE_PEER_ORIGIN=40,40`,
`GLANCE_REAL_INPUT_ABOVE_USER=1`, `GLANCE_REAL_INPUT_DYLIB=<checkout>/tools/vsession/build/vpointer.dylib`.
The old-to-new test asserts the same values on the matched Settings, scenario, fidelity, oracle,
peer-tie, real-gate and record calls. `GLANCE_USER_APPROVED_AWAY` is the typed approval; the
preparation does not need it, the away run does.

The Settings gate (visible and hidden) runs without `GLANCE_SETTINGS_ABOVE_DISCORD` and
`GLANCE_PEER_LEVEL`. With them the panel stays at level 4 in every state, so the gate's level check
(`target4`) always failed and the old bundle ignored it. Without them the shipped level change is
checked and timed. This is stricter than the old bundle (found by the lead's review).

### The exception list, with reasons

1. **REG-154 rounds and the 453e07b clone/build.** Removed by the user's approval; the old-build
   confirmation exercises the pre-fix build, not the candidate. It is not a dropped check of the
   current app.
2. **Second quiet wait.** The old bundle waited its own window and then `gate-settings.sh` waited
   `--idle-floor 180` again. The new path waits once (30 s) and passes `--quiet-done`; the
   caller's listen-only detector stays alive through the stage.
3. **Second hidden tier.** Plain `--final` runs the hidden gate and soak again; the new
   `--final --visible-only` replaces that with `glance-gate proved`, which requires one complete
   fresh hidden run. The hidden tier itself is not removed; it runs once in preparation.
4. **Report copy.** The old `/tmp/opencode/glance-real-input-report.txt` copy is replaced by the
   explicit `--report-out` path.
5. **Guard detector.** The bundle's second `user-input-detect --watch-out` is the runner's
   persistent guard detector, which is not a stage and lives across the run.
6. **Session cleanup.** `vsessionctl stop` is the runner's cleanup after the plan, not a stage.
   "No current session" is a success.
7. **Housekeeping.** `shasum`, `PlistBuddy` and the old inline `python3 -` blocks are the runner's
   typed input hashing and typed checks/scripts now.

## Aborts

| Old abort (bundle or wrapper) | New check | Test |
|---|---|---|
| front app not restored | `away.front.check` (`FrontRestored`) | `old_aborts` |
| `REAL_SUMMARY` missing | `away.real.check` (`RealCursorReport`) and `away.current.check` (`Contains`) | `old_aborts`, `checks` |
| real cursor not restored | `away.real.check` (`real_cursor_unchanged`) | `old_aborts`, `checks` |
| user windows changed or `user_ok=false` | `away.real.check` (`user_windows_unchanged`) | `old_aborts`, `checks` |
| real user input during the quiet window | `away.quiet` exit 1 → environment | `away` |
| real user input during the run | guard `real_input_since_last`; the detector's untagged events | `away_run`, `e2e_away` |
| Discord / microphone / camera during the run | guard stop within ~0.5 s | `e2e_away` |
| playing video / locked screen before the start | `AwayStart` guard sample | `away_run`, `mac_parsers` |
| production bundle id | `away.preflight.production-bundle` | `old_aborts` |
| production path | `away.preflight.production-path` | `old_aborts` |
| existing virtual session | `away.preflight.current-session` | `old_aborts` |
| quick-marked bundle | `away.preflight.not-quick` and the plan's quick refusal | `quick`, `catalog` |
| Settings `GATE done` missing or an unknown `GATE fail=` | `away.settings.check` (`SettingsVerdict`) | `old_aborts`, `e2e_away` |
| known v1.3.4 `fail=target5 pane=`/`fail=target7 cycle=` | printed as known, not blocking | `e2e_away`, `checks` |
| hidden Settings structural failure | H `settings.hidden` exit 1 is a hard failure; `settings.hidden.check` also fails; `proved` refuses a non-allowed Warn | `proved`, `catalog` |
| hidden Settings timing under load | exit 75 is inconclusive; only an allowed 75 may be a Warn | `proved` |
| comparison says hidden memory is certified | `away.settings.compare.check` (`SettingsCompareDeferred`) | `old_aborts`, `checks` |
| comparison exit other than 0/75 | `away.settings.compare` fails | `old_aborts` |
| hidden chain missing or not JSON | preparation hidden chain + `away.hidden.copy` + evidence script exit | `prepare`, `e2e_away` |
| oracle mismatch | `away.oracle` | `away` |
| peer tie mismatch | `away.peer.tie` warn, listed with the verdict; the run continues, as in the old bundle | `away_run` |
| fidelity mismatch | `away.fidelity.visible` | `away` |
| calibration record missing/stale | `prepare` rehearsal, `away.record.calibration`, `--final --visible-only` → `check-release.sh` | `prepare`, `rehearse` |
| app identity changed | preparation `vsession-app-identity.py` fails before the user leaves | `prepare` |
| hidden tier not proved | `glance-gate proved` fails before anything visible; the away command re-proves before quitting Glance | `proved`, `test_visible_only` |
| production Glance running without typed permission | user-app policy refuses before any stage | `away_run` |
| hidden watcher missing/violating | guard refuses; visible stages require it stopped | `away_run`, `e2e_away` |
| journal outside `target/glance-gate` | the hidden run copies it where `proved` looks | `fresh_dir` |

## What is still not verified here

- Every real-display check needs the Mac (Settings latency, real cursor, window order, oracle,
  peer tie, fidelity, visible memory). The Linux tests cover the plans, calls, aborts and the
  runner interface with fake or stub processes.
- The comparison test covers the old bundle and its wrapper calls. The real hidden gate, the two
  final modes and the hidden memory entry are covered by the script-level tests named above; a
  single merged harness that executes all of them in one recording is left to the lead's Mac run.
