# Gates parity map (#165 prep): old scripts to glance-gate stages

This is the check-by-check audit behind #165. It was produced by reading the four old
scripts in full (`scripts/vsession-mac-gate.sh`, `scripts/vsession-away-bundle.sh`,
`scripts/verify-release-gate.sh`, `scripts/gate-settings.sh`) against
`crates/glance-gate/src/catalog.rs`, `away.rs` and `prepare.rs` at the Wave 1 base.
Every old check below is either mapped to an exact stage/preflight ID, to a prepare
step, to a plan-level guard, to the script that a stage still invokes, explicitly
removed with its approval reference, or marked UNMAPPED. Nothing was mapped by
guesswork: a name that no stage carries is recorded as unmapped. Rows for C8, V2, V23, C1 and
decision 6 were updated by #165 for the work that landed after the Wave 1 audit (#168 data
scenarios, #170 work budgets, #172 paired harness, #174 release engine); rows not listed there
are unchanged, and unmapped rows stay unmapped unless a stage was verified in code.

Status codes used in the tables:

- `stage` — a named glance-gate stage or preflight check carries the check.
- `prepare` — a numbered step of `prepare` (`prepare.rs`) carries it; prepare has no
  stage IDs of its own, so the step number is the exact reference.
- `plan` — the typed plan/runner carries it (approval, quiet floor, guard, cleanup);
  no stage ID exists for it.
- `script` — the check still runs, but only inside a script that a stage invokes
  (`away.final` runs `verify-release-gate.sh`; `away.settings.visible` and
  `settings.hidden` run `gate-settings.sh`). Preserved, but not broken into stage
  IDs. This is the granularity gap #165 must close or accept before deletion.
- `removed` — deliberately deleted, with the user approval that allows it.
- `unmapped` — no new home found at this base. Listed so nobody has to rediscover it.

The executable companion is [gates-old-vs-new.md](gates-old-vs-new.md): recording-stub
tests match the old bundle's and mac-gate's calls to the new plans. This map adds the
two scripts that companion does not execute end to end (`verify-release-gate.sh`
internals and `gate-settings.sh` internals) and the canary accounting.

## Coverage counts

Counts are over the rows of the four audit tables plus the canary table below
(1 canary row = 1 named control). They are recomputed from the tables, not estimated.

<!-- COUNTS:START -->

| Class | Rows |
|---|---|
| stage | 66 |
| prepare | 4 |
| plan | 6 |
| script | 32 |
| removed | 2 |
| unmapped | 5 |
| total | 115 |

<!-- COUNTS:END -->

## vsession-mac-gate.sh (hidden gate)

| ID | Old check | New home | Status |
|---|---|---|---|
| M1 | Refuse `GLANCE_SETTINGS_VISIBLE` set | `preflight.env.visible` | stage |
| M2 | Refuse `VSESSION_MATRIX_BIN` set | `preflight.env.matrix-fixture` | stage |
| M3 | Source guard: hidden-flow/reg027/reg076/menu scenarios use no direct menu action | `preflight.user-paths` (`USER_PATH_GUARD` in catalog.rs) | stage |
| M4 | `VSESSION_FIXED` required, exists, not under /Applications | `preflight.app.exists`, `preflight.app.production-path` | stage |
| M5 | Canary identity (bundle id + SHA-256 vs `canaries/identity.json`) for all three canaries | `preflight.canary.reg027`, `preflight.canary.reg076`, `preflight.canary.activation` | stage |
| M6 | Fixed app bundle id is not production | `preflight.app.bundle-id` | stage |
| M7 | Rebuild dylib (+tests), ctl, scenario | `preflight.build.dylib`, `preflight.build.dylib-tests`, `preflight.build.ctl`, `preflight.build.scenario`; also prepare step 1 compiles once | stage |
| M8 | `focusprobe` probe at start and end when present | `preflight.focusprobe.start`; end probe `probe.focus.end` | stage |
| M9 | `vsession-hidden-consistency.sh` below-wallpaper checks | `hidden.consistency` | stage |
| M10 | hidden-flow fixed | `scenario.hidden-flow.fixed` | stage |
| M11 | reg027 fixed | `scenario.reg027.fixed` | stage |
| M12 | reg027 canary must fail `hover_opens_with_settings_behind_another_app` | `scenario.reg027.canary` | stage |
| M13 | reg076 fixed | `scenario.reg076.fixed` | stage |
| M14 | reg076 canary must fail `routed_click_changes_toggle` | `scenario.reg076.canary` | stage |
| M15 | menu-settings fixed | `scenario.menu-settings.fixed` | stage |
| M16 | reg-t155 inactive keys (`--no-settings-qa`) | `scenario.reg-t155.fixed` | stage |
| M17 | settings-close-focus | `scenario.settings-close-focus.fixed` | stage |
| M18 | activation fixed | `scenario.activation.fixed` | stage |
| M19 | activation canary must fail `settings_activation_grants_active`, `settings_becomes_key` | `scenario.activation.canary` | stage |
| M20 | preflight scenario | `scenario.preflight.fixed` | stage |
| M21 | Settings scroll fixed ×3 | `scenario.settings-scroll.fixed.{n}` | stage |
| M22 | Settings scroll canary ×3 must fail `page_scroll_moves_page` | `scenario.settings-scroll.canary.{n}` | stage |
| M23 | Settings size/reopen | `scenario.settings-size.fixed` | stage |
| M24 | Settings typed seam script | `script.settings-seam` | stage |
| M25 | Settings clipping explorer (`VSESSION_REPRO_*`) | `script.settings-clipping` | stage |
| M26 | Settings interaction matrix script | `script.settings-matrix` | stage |
| M27 | Shelf hotkey fixed ×3 | `scenario.shelf-hotkey.fixed.{n}` | stage |
| M28 | Shelf hotkey leak canary ×3 (`GLANCE_VHOTKEYLEAK=1`) | `scenario.shelf-hotkey.leak-canary.{n}` | stage |
| M29 | Shelf hotkey off canary ×3 (`GLANCE_VHOTKEY=0`) | `scenario.shelf-hotkey.off-canary.{n}` | stage |
| M30 | REG-157 override-off negative ×3 (`GLANCE_VOCCLUSION=0`) | `scenario.reg157.negative.{n}` | stage |
| M31 | REG-157 cold first hover | `scenario.reg157.cold-first-hover` | stage |

## vsession-away-bundle.sh (away bundle)

| ID | Old check | New home | Status |
|---|---|---|---|
| A1 | `--user-approved-away` token required; never auto-started | Typed `AwayApproval` in the away plan; no visible stage starts without it | plan |
| A2 | Idle floor ≥180 s (default 600 s) before visible work | `away.quiet`, floor 30 s (FAST-135 decision 4; `QUIET_FLOOR_SECONDS`/`DEFAULT_QUIET_SECONDS` in away.rs) | stage |
| A3 | Real-cursor runs ≥3, default strictly 10 (`GLANCE_AWAY_RUNS`) | `away.real.current` input `away.real_cursor_rounds`; schema-6 record check | stage |
| A4 | Quiet detector `--seconds` (or wrapper-quiet) | `away.quiet` | stage |
| A5 | Current virtual session aborts | `away.preflight.current-session` | stage |
| A6 | Production bundle id aborts | `away.preflight.production-bundle` | stage |
| A7 | `/Applications` path aborts | `away.preflight.production-path` | stage |
| A8 | User's production Glance running aborts unless explicitly allowed | `away.preflight.not-running` plus the user-app policy refusal (plan level) | stage |
| A9 | focusprobe at start | `away.focusprobe.start` | stage |
| A10 | Persistent listen-only watch (`--watch-out`); real input aborts exit 3 | Guard's persistent detector and `real_input_since_last`; not a stage | plan |
| A11 | Visible routing oracle | `away.oracle` | stage |
| A12 | Peer otherFront tie (warn-and-continue on failure) | `away.peer.tie` (warn, as before) | stage |
| A13 | Visible-vs-hidden fidelity | `away.fidelity.visible` (hidden half: prepare step 5) | stage |
| A14 | Hidden chained matrix as functional reference | Prepare step 5 (hidden chain); copied into away evidence by `away.hidden.copy` | prepare |
| A15 | Compile `real_input_gate.swift`, install to shared build dir | Prepare step 1 (compiled under `prepared/`) | prepare |
| A16 | Real-current runs; cursor restored within 1.5 px; `user_windows_unchanged` and `user_ok` true | `away.real.current` + `away.real.check` | stage |
| A17 | REG-154: clone/build 453e07b and run real gate on the old build; confirmation requires runs > 0 | Deleted. FAST-135 decision 3 (user approval 2026-12-08, "go with everything"): the old-build rounds leave the away run; schema 6 does not require `real-reg154.txt` | removed |
| A18 | Inline real-vs-hidden step comparison (hover→gear, menu, Tab, Esc, sidebar; keeps/takes real-only) | `away.evidence` (`vsession-calibration-evidence.py` writes the same flags from the current evidence) | stage |
| A19 | Real user input during the run aborts (watch file non-empty) | Guard detector (A10); runner stops the run | plan |
| A20 | Hidden Settings gate in the bundle: structural failure aborts, timing inconclusive is deferred | The duplicate in-away copy is deleted (FAST-135 decision 3); the check itself runs in prepare step 3 as `settings.hidden` + `settings.hidden.check`, and its evidence is copied by `away.hidden.copy` | removed |
| A21 | Visible Settings gate; memory within `release.toml` ceilings | `away.settings.visible` + `away.settings.check` | stage |
| A22 | Visible-vs-hidden Settings compare; exit 75 inconclusive; hidden memory must stay deferred | `away.settings.compare` + `away.settings.compare.check` | stage |
| A23 | Front baseline (pid + bundle) restored at end | `away.focus.start`, `away.focus.end`, `away.front.check` | stage |
| A24 | Calibration evidence flags all true (real_cursor, keeps, takes, hover_gear, menu_settings, tab_esc, sidebar_hover, reg154) | `away.evidence`; the `reg154` flag is deleted with A17 (schema-6 evidence has no reg154 flag) | stage |
| A25 | One-time calibration record write | `away.record.calibration` (schema 6) | stage |
| A26 | Trap: stop session, kill watch on EXIT/INT/TERM | Runner cleanup after the plan; also gated by A10 | plan |
| A27 | focusprobe at end | `away.focusprobe.end` (and mid-run `away.focusprobe.mid`) | stage |

## verify-release-gate.sh (memory / final gate)

`away.final` runs this script (`--final --visible-only`), and the hidden memory stage
`release-gate.hidden-memory` runs it (`--functional --hidden --memory-only`). Checks
that live only inside the script are therefore preserved by invocation, marked
`script`; they have no stage ID of their own at this base.

| ID | Old check | New home | Status |
|---|---|---|---|
| V1 | Mode combinations: `--memory-only`, `--visible-only`, `--stop-after-proof`, `--final` XOR `--recalibrate`, approval-required modes | Mode guards stay inside the script invoked by `away.final` / `release-gate.hidden-memory` | script |
| V2 | `GLANCE_GATE_OPEN_MB`/`CLOSE_MB` refused in `--final` (ADR 0006) | `check-release.sh` (invoked by the script's final path; the #174 release engine, `release.rs` + `scripts/glance-release.sh`, consumes the certified numbers from `evidence.env` and refuses to publish on any guard failure, but the env-override refusal itself stays in the scripts) | script |
| V3 | macOS-only script | Plan `HostOs` (planner refuses non-macOS hosts for away/final) | plan |
| V4 | Regression-ledger coverage (`check-regressions.sh`) runs first | Inside the invoked script (both `away.final` and `release-gate.hidden-memory` paths) | script |
| V5 | Visible-only fixed-app guards (not /Applications, exists, `.dev` bundle, executable, `GlanceCommit`, hash) | Script-internal under `away.final`; the same app is also `away.preflight.fixed-app` | script |
| V6 | Calibration record verified, never re-run (`check-release.sh`, bound require-live-app in visible-only) | Script-internal under `away.final`, fed by `away.record.calibration` | script |
| V7 | Focus-ring code present in binary (`CAShapeLayer`, `makeFirstResponder:` strings) | Script-internal under `away.final`; no separate stage | script |
| V8 | Dev/prod app identity (same code, signatures removed) | Prepare step 2 app identity; repeated script-internal under `away.final` | prepare |
| V9 | Proved app and measured app are the same code (dev-dev pair) | Script-internal under `away.final` | script |
| V10 | `glance-gate proved` plus proof-line validation (one `GLANCE_PROOF`, stage list, app/runner hashes, journal) | Prepare step 4 proves the one fresh hidden run; script-internal re-check under `away.final` | prepare |
| V11 | `--recalibrate` runs the away bundle and exits with its status | `away.record.calibration` writes the record in the new path; the legacy mode stays inside the script | script |
| V12 | Hidden tier (mac-gate + 10-run chained soak) in plain final/functional modes | Hidden plan stages incl. `soak.chained-10`; `--visible-only` replaces the re-run with prepare step 4's proof | stage |
| V13 | `--soak` malloc soak mode: per-cycle footprint, `SOAK_DONE`, advisory summary, exit status | No stage invokes `--soak`; the chained soak (`soak.chained-10`) is a different check. Advisory in the old script too, but its exit status is lost | unmapped |
| V14 | Hidden release-gate session start; current-session refusal | `release-gate.hidden-memory` stage (script under the hidden session) | stage |
| V15 | Live `/usr/bin/footprint` sampling per `GATE_STAGE`, peak and fast-churn captures | Script-internal sampling under `away.final` / `release-gate.hidden-memory` | script |
| V16 | procwatch vs footprint cross-check (>4 MB disagrees) per stage | Script-internal | script |
| V17 | Per-stage `release.toml` ceilings in `--final` visible mode | Script-internal | script |
| V18 | Dirty graphics >15 MB fails on settings open stages (`--final` visible) | Script-internal; distinct from the `settings.memory.graphics_mb` ceiling the product gate enforces | script |
| V19 | IOSurface ≥1 MB fails on dormant/closed stages (`--final` visible) | Script-internal | script |
| V20 | Settled-category diagnostics and host-baseline reporting | Script-internal diagnostics | script |
| V21 | Peak and fast-churn Malloc Small reports (advisory, no ceiling) | Script-internal advisory output; never enforced old or new | script |
| V22 | Settled-sample contract: `settled=true` at ≥14 s for compact/expanded/settings stages (`--final`) | Script-internal under `away.final`; the product gate still emits `GATE_SETTLE` | script |
| V23 | Compact-playing contract: 0 presents, wakes ≤ seconds+3, wing attached, `ok`, idle CPU <0.05%, timer armed (`--final`) | Script-internal under `away.final`. Per-interaction work budgets (#170: `work_budget.rs` + `scripts/vsession-work-budgets.py`) now type the presents/wakeups counters from the same `GATE_COMPACT_PLAYING` lines (`idle_open_notch`: presents 0, wakeups 0), but no catalog stage invokes them at this base and this compact-playing contract stays script-level | script |
| V24 | App exit status and `GATE_MODE` match the requested mode | Script-internal | script |
| V25 | Focus/cursor contract: start evidence present, summary unchanged, nothing changed, Glance never active | Script-internal; front-app recording also `away.focus.start`/`away.focus.end` | script |
| V26 | `GATE_KEYS forwarded=0 suppressed≥1 unchanged=true` | Script-internal (product-gate evidence parsed by the script) | script |
| V27 | `GATE_HOTKEYS forwarded=0 suppressed≥1 registered=false unchanged=true` | Script-internal | script |
| V28 | Compact timer disarmed at cleared/dormant/closed stages (`--final`) | Script-internal | script |
| V29 | `GATE_RANGE` rows and above-floor report | Script-internal report (not blocking, as before) | script |
| V30 | `GATE_SUMMARY passed/certified/mode` combinations per mode | Script-internal; the hidden Settings analogue is `settings.hidden.check` | script |
| V31 | `GATE_SETTINGS_SETTLED` pending timer false | Script-internal | script |
| V32 | `GATE_SETTINGS_DISPLAY` present and not still measuring (`--final` visible) | Script-internal | script |
| V33 | Settings host released on close (hook once, slot empty) and rapid reopen recreates it | Script-internal | script |
| V34 | Busy host (`busy=true`) in `--final` hidden refuses certification (exit 75) | Script-internal; load sampling also feeds `settings.hidden.check` | script |
| V35 | Final pass text, certified-record and proved-evidence printing | Script-internal output of `away.final` | script |

## gate-settings.sh (Settings gate)

| ID | Old check | New home | Status |
|---|---|---|---|
| G1 | Visible mode requires approval; idle floor ≥30 s; quiet detector unless `--quiet-done` | `away.quiet` (30 s, FAST-135 decision 4) then `away.settings.visible` with `--quiet-done` | stage |
| G2 | Hidden mode: app not under /Applications, exists, `.dev` bundle id only | `settings.hidden` stage inputs and its preflight (`preflight.app.*`) | stage |
| G3 | Hidden mode: current virtual session aborts | `preflight.current-session` | stage |
| G4 | Hidden peer app build/start; peer-out must be ok and hidden | `settings.hidden` peer resources/inputs | stage |
| G5 | Hidden env forwarding: `GLANCE_GATE_FAST`, `GLANCE_HIDDEN_NO_QA`, `GLANCE_HIDDEN_NO_DIAG`, `GLANCE_FOCUS_PROBE` (+capture dir) | No catalog stage sets these; verified absent from catalog.rs at this base | unmapped |
| G6 | Hidden start with `--no-settings-qa`, id `gate-settings-hidden`; 300 s deadline for `GATE done` | `settings.hidden` | stage |
| G7 | Load sampling and classification (`vsession-gate-classify.py`): structural failures, memory deferred to visible | `settings.hidden.check` with `gate.log`/`load.log`/`summary.json` artifacts | stage |
| G8 | Visible pid discipline: end only the verified gate pid (exact app path, harness arg, gate-out, never /Applications, never by pattern); publish/forget `$GLANCE_GATE_APP_PID` | Script-internal under `away.settings.visible`; the pid file path is passed by `away.settings.visible` (`GLANCE_GATE_APP_PID`) | script |
| G9 | Visible app choice: fixed `.dev` app only, else build the gate bundle; peer start/ok; stale-pid cleanup | Script-internal under `away.settings.visible` (prepare step 2 builds/identifies the bundles first) | script |
| G10 | Launch via `open -W`; gate pid must appear within 60 s | Script-internal under `away.settings.visible` | script |
| G11 | Verdict: `^GATE PASS` passes, else FAIL with `GATE fail=` lines | `away.settings.check` (`SettingsVerdict`) | stage |
| G12 | `--real-input` mode: build exact dev bundle, hash it, compile and exec the real gate (default 20 runs) | The real-cursor check itself is `away.real.current` (gate compiled in prepare step 1); no stage calls `gate-settings.sh --real-input`, so that entry point is unmapped | unmapped |
| G13 | `--shell` argument forwarded to the gate app | Script-internal option; no stage passes a shell value | unmapped |
| G14 | Cleanup traps end the exact gate pid and peer, never by pattern | Runner cleanup (plan level) plus script-internal traps under `away.settings.visible` | plan |

## Canaries and negative controls

Every control named for #165, checked against the code at this base. "Env var exists"
was verified in the named source, not assumed from the name.

| ID | Control | Exists as | Status |
|---|---|---|---|
| C1 | pre-#155 `914edea` (non-key open takes keyboard) | Mock mutation only: `data_scenario.rs` ("914edea-like") and its tests. #168 added the Notch data scenarios (`tools/vsession/scenarios/notch/*.json`) beside the Settings ones, decoded by the same Rust/Swift schema; that does not change this row. There is no canary app and no catalog stage for it; the runnable #155-family canary is the activation canary (C4) and the positive check is `scenario.reg-t155.fixed` | unmapped |
| C2 | `Canary027` (REG-027) | `VSESSION_CANARY027` app role; `scenario.reg027.canary`, `preflight.canary.reg027` | stage |
| C3 | `Pre076` (REG-076) | `VSESSION_PRE076` app role; `scenario.reg076.canary`, `scenario.settings-scroll.canary.{n}`, `preflight.canary.reg076` | stage |
| C4 | `CanaryActivation` (REG-155 selector patch) | `VSESSION_CANARY_ACT` app role; `scenario.activation.canary`, `preflight.canary.activation` | stage |
| C5 | `GLANCE_VOCCLUSION=0` (REG-157 override off) | Env on `scenario.reg157.negative.{n}`; read by the dylib | stage |
| C6 | `GLANCE_VHOTKEY=0` (hotkey not registered) | Env on `scenario.shelf-hotkey.off-canary.{n}` | stage |
| C7 | `GLANCE_VHOTKEYLEAK=1` (hotkey leak) | Env on `scenario.shelf-hotkey.leak-canary.{n}` | stage |
| C8 | `GLANCE_VCAPTUREBLANK=1` (blank opaque capture) | Env on `scenario.hidden-flow.blank.canary` (catalog.rs) and the matching run in `vsession-mac-gate.sh`. The dylib (`vp_capture.m`) substitutes coverage 1.0 / luminance 255 / stddev 0 for every capture, so `hidden_settings_captured` must fail and nothing else (`--expect-fail=hidden_settings_captured`, REG-T104-1); `script_coverage.rs` proves the shell and catalog argv/env identical | stage |

## The #157 user decisions

Issue #157 lists six numbered decisions (the brief for this ticket said five; the
issue and FAST-135 both number six). FAST-135 records the user approval of
2026-12-08 ("go with everything") and one revision. Status here means: approved
scope, at this base.

| # | Decision | Status |
|---|---|---|
| 1 | Stored verdicts reuse; canaries rerun only after harness changes | Approved. Stored pass counts only for exactly the same app, tools, scripts, macOS, display and limits from a complete run of the same release candidate (FAST-135 rule above all others) |
| 2 | Ten repeats move to nightly; hidden memory stage leaves the gate | Approved as revised by the user ("no" to nightly runs): the ten repeats run once per release candidate, hidden, before the release; hidden memory leaves the gate (evidence only, ADR 0006) |
| 3 | Dead REG-154 runs and duplicate hidden Settings gate leave the away run | Approved; see A17 (removed) and A20 (duplicate removed, check kept in prepare) |
| 4 | "Away" + 30 quiet seconds (later a 5-second countdown) instead of 10 quiet minutes | Approved at 30 s (`away.quiet`); the 5-second countdown is later work, not in this base |
| 5 | Real mouse only after macOS/display/pointer-tool changes; 3 rounds instead of 10 | Approved in part, withdrawn in part: the real cursor keeps 10 rounds (a 3-round record verifies only via the explicit `--real-cursor-rounds` switch, floor 3); env/tool-keyed reuse stands |
| 6 | Settings memory at 6 s and idle CPU over 10 s/page, after paired proof | Approved only after the paired proof and an ADR 0006 amendment; explicitly NOT used for v1.3.5. The #172 paired harness (`paired_measure.rs`) landed to judge exactly that proof (`EligibleForProposal` vs `KeepCurrent`) without activating shorter windows; no measurement window changes in this base |

## What is still required before switching or deleting the old scripts

Parity on paper is not parity on the Mac. Before any legacy script is deleted or a
mode is switched by default, the lead still owes, on the Mac:

1. Same-build old-vs-new runs of the hidden gate, the away run, `--final` (plain and
   `--visible-only`) and both `gate-settings.sh` tiers, with the three canary apps
   present and identity-pinned, comparing verdicts stage by stage.
2. Measured timings per mode recorded against the #157 targets (estimates until
   measured there), including side-by-side lanes if they disturb each other.
3. The three canary apps built/present on the Mac and the negative controls C5–C7
   observed failing on their named checks; a decision on C1 (real 914edea canary vs
   mock-only). C8 now has its stage (`scenario.hidden-flow.blank.canary`) in both the
   shell gate and the catalog; observing it fail `hidden_settings_captured` on the Mac
   is still owed here.
4. A decision on the `script`-class checks (V1–V35, G8–G10): keep the scripts as
   stage commands indefinitely, or break them into stage IDs. Until then their
   internal checks are preserved by invocation only, and V13/G5/G12/G13 remain
   unmapped losses if the scripts are deleted.
5. One end-to-end Mac rehearsal of prepare → away → final → package → release
   (`glance-release.sh --dry-run`, then a real publish only with the user's approval
   and `GLANCE_RELEASE_ALLOW_PUBLISH=1`), under macOS `/bin/bash` 3.2.
6. Per #157's own constraint: no Mac run before v1.3.5 is out (lead session,
   2026-12-08). Everything above is therefore still owed, not yet done.
