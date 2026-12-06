# 10 — Virtual input session harness, release gate and scripts audit
Auditor scope: `tools/vsession/**` (dylib, ctl, peer, scenario, canaries, user-input, tests, prototype, docs, evidence, experiments), `scripts/*` (30 files), `docs/adr/0005-virtual-input-session.md`, `docs/gate-*.txt/md`, issues #85/#86, and the harness-related commit history. Commit: 02629e6.

## 0. Executive summary

- The harness is an impressive piece of systems engineering that has become a **second operating system inside the product's process**, and the product has become its test rig. It re-implements WindowServer routing, AppKit focus, tracking areas, cooperative activation, Carbon hotkeys and the pasteboard, then proves equivalence with an oracle that shares its own assumptions. **20 of the 37 `fix(vsession)` commits are fidelity/routing/level repairs to that shadow OS**, not product fixes. The tax is structural, not incidental.
- The release gate does not gate. `scripts/verify-release-gate.sh --final` both *verifies* a calibration record and *re-runs* the entire 25-minute away ceremony; every recorded **`--final`** attempt in `tools/vsession/evidence/v133-*` ended in `exit 65 calibration required`, `exit 3` (user input) or `exit 5` (no-go), and **v1.3.3 was tagged 21:11 on 2026-12-05 after a `--final` whose away re-run aborted** (PR #87 says so in plain text). The gate's central promise — "a release is certified by one command" — is false today.
- The four #86 harness problems are all real and all verified in code: calibration is keyed to the app executable and to raw tool source bytes (so a comment edit forces a 25-minute recalibration, while a semantic change in `Scenarios.swift` does not); `--final` re-runs the away bundle instead of trusting the hashed record; hidden memory is not "14 MB worse" but +18.2 MB open / +21.4 MB closed versus visible on the same build, and it is **filtered out**, not deferred; and the prune script's default root points at a tree that does not exist (`~/dev/glance-v12`), so it cannot find the pinned Rune rev and would delete `81a4765` after 30 days.
- Fidelity is weaker than the documentation claims. Hidden mode overrides `occlusionState` for every window (so occlusion, ordering and release bugs are invisible), does not virtualize `NSWorkspace.frontmostApplication` or `NSScreen` (so hidden runs are not hermetic and the harness only works on the primary display), and "captures" are certified by opacity ≥ 0.99, not by content. The user's Settings clipping bug would pass every current check: the product's layout audit checks the titlebar band, padding, page title and first sidebar row, and `collect_page_controls` silently skips controls outside the clip.
- The workflow is 7 languages (Objective-C, C, Swift, bash, POSIX sh, zsh, Python, plus embedded awk/sed), 30 scripts, 72 log-parse sites in 9 scripts, 51 public `qa_` hooks, 96 `GLANCE_*` env names and 4.6k product lines that exist only for the harness. A `--final` run is 45–65 minutes and 9–11 manual steps, and a SIGKILLed session leaves a lock directory that refuses every future start. **The single highest-leverage change is to replace the ad-hoc surface (51 `qa_` functions + 96 env vars + `GATE_*` stdout) with one typed `snapshot`/`act` protocol and rebuild the gate as one Swift client of it.** That deletes most of the parsing, makes invariant checking possible, and lets evidence records bind to the environment instead of the app binary.

**Top 10 findings**

| # | Severity | Finding |
|---|---|---|
| 1 | **P0** | The release gate does not gate: v1.3.3 shipped after `--final` failed; the gate both verifies and re-runs calibration (10-F1) |
| 2 | **P1** | Calibration key is wrong: app executable + raw tool source bytes, so comments invalidate it and scenario semantics do not (10-F2) |
| 3 | **P1** | `--final` re-runs the away bundle instead of verifying the hashed record; every re-run can only fail (10-F3) |
| 4 | **P1** | Hidden memory cannot be certified; the "~14 MB" overhead is wrong (+18.2 open / +21.4 closed) and hidden memory failures are filtered, not deferred (10-F4) |
| 5 | **P1** | `prune-rust-artifacts.sh` defaults to a non-existent v12 tree and would delete the pinned Rune checkout; the release gate runs it on exit (10-F5) |
| 6 | **P1** | The shadow-OS design is the root cause of 20/37 vsession fixes; the routing oracle shares the model's assumptions (10-F6) |
| 7 | **P1** | The Settings clipping class is invisible: only band/padding/title/first row are checked; off-clip controls are skipped, not failed (10-F9) |
| 8 | **P1** | Visual certification is opacity ≥ 0.99, not content; a blank opaque Settings window passes every capture check (10-F8) |
| 9 | **P1** | Hidden mode is not hermetic: `NSWorkspace`/`NSScreen` are real, occlusion is overridden globally, multi-display is unsupported (18 sites assume the primary screen) (10-F10, 10-F11) |
| 10 | **P1** | Friction and fragility: 7 languages, 72 parse sites, 9–11 manual steps, 45–65 min, and a crashed session bricks the harness via a stale lock (10-F15, 10-F17, 10-F24) |

**The single highest-leverage change:** define one product↔harness seam — `--harness=<name> --harness-socket=<path>` serving `snapshot`, `act` and `wait` as typed JSON — and delete every `GATE_*` print, every `qa_*` free function and every `GLANCE_*` behavioural env var behind it. The harness then asserts a product-owned declarative snapshot (rows, controls, document height, reach, focus, memory) instead of reconstructing the UI from AppKit objects and text logs. Everything else in this report (invariants, model-based exploration, correct records, one-command gate) becomes possible once that seam exists.

---

## 1. Map of the area

### 1.1 What is actually in the 49k lines

Measured with `find … | xargs wc -l` and `du`:

| Part | Files | Lines | Notes |
|---|---:|---:|---|
| `tools/vsession` total | 214 | **49,487** | the number in the brief |
| `tools/vsession/evidence` | 99 | **39,654** | committed logs, 1.53 MB, 90 text + 9 PNG |
| `tools/vsession` non-evidence | 115 | **9,833** | code + docs + prototype |
| `scripts/` | 30 | **6,544** | all orchestration |
| **Harness code (excl. evidence, docs, prototype)** | **114** | **14,333** | 7.8k vsession + 6.5k scripts |
| `docs/gate-*` dumps | 35 | **2,036** | 646 KB |
| Product test-only Rust | — | **~4,600** | `gate.rs` 740 + `main.rs` gate harness ~2,650 + `qa_*` fns ~1,227 |

So **80% of the "49k-line harness" is generated evidence**, and the code that can change a verdict is ~14.3k lines plus ~4.6k lines inside the product. The evidence-to-code ratio is 2.9:1 (`evidence` + `docs/gate-*` = 41,690 lines vs 14.3k harness code), and none of the evidence is schema-versioned or indexed.

By language (code only, excluding evidence):

| Language | Files | Lines | Where |
|---|---:|---:|---|
| Objective-C | 21 | 3,577 | `dylib/src/*.m` (incl. 595-line prototype) |
| C | 3 | 375 | `vp_route.c`, tests |
| C headers | 22 | 456 | `dylib/include` |
| Swift | 25 | 4,799 | ctl, scenario, peer, user-input, real-input gate, prototype probes |
| bash/sh | 41 | 3,452 | 30 scripts + tests/builders |
| Python | 16 | 2,802 | 11 orchestration/parsers + 5 tests |
| zsh | 5 | 161 | prototype only |
| awk/sed | — | embedded | ~57 parse expressions in `verify-release-gate.sh` alone |

### 1.2 Architecture diagram

```
                         ORCHESTRATION (host processes, no AppKit)
┌───────────────────────────────────────────────────────────────────────────────────────────────┐
│ scripts/verify-release-gate.sh  (bash, 851)                                                    │
│   ├─ check-regressions.sh ── cargo test regression_guards (48 source-grep tests)               │
│   ├─ vsession-mac-gate.sh (sh, 117)                                                            │
│   │    ├─ inline python source-guard over Scenarios.swift                                      │
│   │    ├─ dylib/build.sh, ctl/build.sh, scenario/build.sh                                     │
│   │    ├─ vsession-hidden-consistency.sh (all vs minimal hooks, both hidden)                    │
│   │    └─ 28 × vsession-scenario <name> --app <fixed.app>  ───────────────┐                    │
│   ├─ vsession-soak.sh 10 (chained) ── 10 × scenario chain ────────────────┤                    │
│   ├─ [--final only] vsession-away-bundle.sh (sh, 417)                     │                    │
│   │    ├─ user-input-detect --seconds 180/600  (listen-only CGEventTap)    │                    │
│   │    ├─ vsession-visible-oracle.py (226)                                 │                    │
│   │    ├─ vsession-peer-tie.py (192)                                       │                    │
│   │    ├─ vsession-fidelity.sh → vsession-fidelity.py (389)                │                    │
│   │    ├─ real_input_gate.swift (1400, real HID)                           │                    │
│   │    ├─ gate-settings.sh --hidden / --visible                            │                    │
│   │    └─ vsession-calibration.py write (552)                              │                    │
│   └─ product app --glance-harness=release-gate → GATE_* on stdout ────────┘                    │
│                                                                                                │
│ scripts/gate-settings.sh (255) → product app --glance-harness=gate-settings → GATE_* to file   │
│   └─ vsession-gate-classify.py (194) → summary.json                                            │
└───────────────────────────────────────────────────────────────────────────────────────────────┘
        │ control: run-dir FIFO + poll vp.jsonl (50 ms)          │ input: CGEventPostToPid(tag)
        ▼                                                        ▼
┌──────────────────────────── run directory (per session) ──────────────────────────────────────┐
│ session.json · vp.jsonl (structured, 1 object/line) · app.log · vp.cmd (FIFO) · vp.state      │
│ cursor · captures/*.png · home/ (temp HOME) · data/ (config.toml, shelf.json, Logs/)          │
└───────────────────────────────────────────────────────────────────────────────────────────────┘
        ▲                                                        │
        │ DYLD_INSERT_LIBRARIES=vpointer.dylib                   │
┌───────┴──────────────────────── product process (Glance .dev) ────────────────────────────────┐
│ main thread: Rune/Metal notch · AppKit Settings · gate harness (--glance-harness=…)            │
│   ├─ vpointer.dylib  (in-process swizzles + SkyLight private API)                              │
│   │    vp_events   nextEvent twin, drop untagged, route RAW, repost LOCAL                     │
│   │    vp_focus    activate/isActive/keyWindow/makeKey/orderOut + notifications                │
│   │    vp_hidden   _level ivar swap in AppKit order funnels + band + occlusion override        │
│   │    vp_tracking enter/exit/moved emulation from the virtual cursor                          │
│   │    vp_hotkey   interpose RegisterEventHotKey (never claims the chord)                      │
│   │    vp_pasteboard private named pasteboard                                                 │
│   │    vp_ax / vp_capture / vp_commands / vp_status / vp_manifest / vp_preflight               │
│   │    background: FIFO reader (utility queue) → dispatch_sync(main)                          │
│   └─ SkyLight: SLSFindWindowAndOwner, SLSGetWindowTags, SLS(Get|Set)WindowLevel                │
└───────────────────────────────────────────────────────────────────────────────────────────────┘
```

### 1.3 Module responsibilities

| Module | Lines | Responsibility | Interface to the rest |
|---|---:|---|---|
| `dylib/src/vp_events.m` | 341 | Event dequeue filter; drop untagged; route RAW; repost window-addressed | Swizzles `nextEvent…` + private twin; reads `vp.state` |
| `dylib/src/vp_route.c` | 151 | Pure routing model (no AppKit) | Plain C structs; unit-tested on Linux |
| `dylib/src/vp_route_ws.m` | 322 | Adapter: live WS/AppKit → `vp_route_decide` | Calls SkyLight + CGWindowList |
| `dylib/src/vp_focus.m` | 336 | Virtual `NSApp`/`NSWindow` activation and key/main | Swizzles 14 selectors; posts notifications |
| `dylib/src/vp_hidden.m` | 385 | Hidden/raised level bands via `_level` ivar inside AppKit funnels; occlusion override; enforcer | SkyLight set/get level; CFRunLoop observer |
| `dylib/src/vp_tracking.m` | 101 | Emulate `mouseEntered/Exited/moved` | Reads tracking areas; calls owners directly |
| `dylib/src/vp_hotkey.m` | 162 | Carbon `RegisterEventHotKey` interpose; deliver `kEventHotKeyPressed` | `__DATA,__interpose` |
| `dylib/src/vp_commands.m` | 281 | FIFO command channel (`state`, `stats`, `capture`, `ax-*`, `route`, `level`, …) | FIFO + JSONL replies |
| `dylib/src/vp_manifest.m` | 160 | Private-symbol/selector/encoding/ivar manifest | String table + preflight |
| `dylib/src/vp_preflight.m` | 181 | Startup gate: manifest, hidden band, leak sampling, routing self-test | Called by `vsessionctl start` |
| `ctl/` | 1,385 | `vsessionctl`: start/stop/identity/lock, driver, AX/WS observers, CLI | The only process allowed to post events |
| `scenario/` | 1,169 | 11 named scenarios + `chain`, safety attribution, path guard | Uses ctl sources directly |
| `peer/` | 125 | Repo-owned "other app" for the real tier | Launched by exact path |
| `user-input/` | 187 | Listen-only detector for real user input | CGEventTap |
| `canaries/` | 72 | Binary mutation of `activateIgnoringOtherApps:` | Ad-hoc signed copy |
| `scripts/` | 6,544 | Gate orchestration, parsing, calibration, evidence | Bash/Python/Swift |

### 1.4 Control and data flow (one hidden scenario)

1. `vsessionctl start --app <dev> --id X` (VSSession.swift:55-228) validates the bundle (refuses `/Applications`, production id, anything outside `~/dev/glance-v13`), takes an exclusive **lock directory**, creates a run dir with a fresh `HOME`, `GLANCE_DATA_DIR`, `GLANCE_SETTINGS_QA_DIR`, copies the dylib to a fresh inode, sets `DYLD_INSERT_LIBRARIES`, launches the binary directly, waits ≤15 s for `installed`, waits ≤12 s for a window, then sends `preflight` and aborts if it fails.
2. The dylib constructor (vp_install.m:19-70) opens `vp.jsonl`, checks the manifest, installs focus → hidden → events → monitors → tracking → status → commands, and `_exit(70)` if hidden hooks failed.
3. The scenario (Scenarios.swift) drives via `VSDriver`: it writes `vp.state` atomically (`X Y buttons`), builds a CGEvent (raw or window-addressed with `CGEventSetWindowLocation`), tags it `GLNL/GLNG/GLNR`, and `postToPid`.
4. The app's `nextEventMatchingMask` (and the private twin) dequeues the event. Untagged events are dropped; tagged RAW events go through `vp_route_at` (WS answer + candidate collection + pure model), then are re-posted to self as window-addressed `NSEvent`s; tagged LOCAL events are delivered with tracking updates; GLOBAL events feed captured global monitors.
5. Observations come from three different truths: `vsessionctl state/stats` (in-process AppKit), WindowServer (`CGWindowList`, `SLSFindWindowAndOwner`), and product text (`app.log`, `GlanceDev-targets.log`, `config.toml`, captured PNGs). The scenario asserts on whichever it can reach.
6. `stop` verifies path + start stamp before SIGTERM, then removes the lock if it owns it.

Threads: product main thread (all AppKit + Rune), dylib FIFO reader on a utility queue with `dispatch_sync(main)` per command, CFRunLoop observer for the hidden enforcer (main), signal dispatch sources (main), orchestrator sleeps/polls at 50 ms. The driver itself has no threads; every step is a synchronous `Thread.sleep`.

### 1.5 Tier map

| Tier | Window levels | Occlusion | Input | What it can certify | Where |
|---|---|---|---|---|---|
| hidden | base + rank, below every wallpaper | **overridden to visible** | tagged, virtual cursor/focus | functional flow, path exercise, leak slope | default gate, soak |
| visible | real | real | same virtual cursor | routing oracle, fidelity, **memory**, timing | away bundle |
| real | real | real | real HID + AX permission | real click/level/focus, calibration | away bundle |

`TIERS.md:3-9` states the tiers; `README.md:155-164` and `EVIDENCE.md:230-244` state the gate policy. The policy and the code disagree in three places: memory is filtered rather than deferred (10-F4), `--final` re-runs the away tier (10-F3), and the visible tier is entered by a CLI string, not a recorded user authorization (10-F13).

A fourth, undocumented mode is **raised**: `GLANCE_RAISED=1` maps the app's intended levels into a band above the highest ordinary user window but below the menu bar (`vp_hidden.m:87-130`, `vp_route_raised_level` in `vp_route.c:122-128`). It exists only for real-cursor calibration when the user's window (a Discord call) covers the screen. It is a safety compromise — test windows are genuinely above user windows — and is gated by the away token, but it is not in `TIERS.md` and its failure modes (`raised_refused`, collision with system levels) are only in the log.

### 1.6 History in numbers

- 557 commits total; 513 in the brief's count; **46 harness-scope fixes** (`fix(vsession)` 37, plus `fix(gate|release|scripts|harness|real-input)` 9); 71 harness-scope commits including features/tests/docs.
- `docs/regressions.md`: **157 rows**, **49 of them reference `tools/vsession` or `scripts/` (31%)**; **57 rows (36%)** cite a source-grep guard (`regression_guards.rs`) or a gate script as (part of) their evidence, often alongside another test.
- Issues: **#85** is the umbrella; its only comment records "Released in v1.3.3 (PR #87, tag v1.3.3 at 02629e6; DMG SHA-256 6a23ffe1…). Follow-ups in #86." **#86** is the four-problem follow-up analysed in 10-F2…10-F5 (calibration binding, `--final` re-run, hidden memory, prune root/rev), plus the visible timing residuals (first tab switch dropped 2 frames vs ceiling 1; Memory page idle 0.18 % CPU).
- `regression_guards.rs`: 1,673 lines, 48 tests, **203 `.contains(` source-string assertions**.
- `tools/vsession/tests`: 21 files, **13 of 21 grep the source text** rather than exercising behaviour.

The 37 `fix(vsession)` commits classify as:

| Root cause | Count | Examples |
|---|---:|---|
| Fidelity: routing / level / status menu / occlusion / input equivalence | **20** | `eadf6cb` hidden occlusion, `52e9614` hidden-front routing, `83584fe` menu-bar priority, `88e96a1` intended-level calibration, `5e2ac94` hidden status menu, `2acf2aa` cursor authority |
| Safety turned into checks | 6 | `11e297a` explicit approval, `b47e336` restore on abort, `5b705e2` P0/P1 safety, `6e77b72` production-quit exception |
| Timing / load / retries | 4 | `60407cc` dwell hover, `3c251af` retry soak, `c10f351` load flag |
| Calibration / evidence binding | 4 | `ea3a665` evidence-bound calibration, `2db0034` parse fields |
| Script glue / parsing | 2 | `4cacd59` spaced `HIDIdleTime`, `da59d51` attribution |
| Release wiring | 1 | `4bd6446` 180 s floor / canary |

The distribution is the finding: **the harness spends most of its maintenance budget proving that its own fake OS behaves like the real one**, and the fixes cluster exactly where the fake is deepest (levels, occlusion, status menu, routing).

---

## 2. Findings

Each finding is numbered `10-Fn` and carries severity, evidence labels, the bug class, the root design cause, blast radius, target design, estimated effect and verification.

---

### 10-F1 — The release gate does not gate: v1.3.3 shipped after `--final` failed

**Severity: P0** (release process certifies an unverified binary; the user trusts the gate).

**Evidence.**
- `scripts/verify-release-gate.sh:78-90`: `--final` first requires a calibration record, then `:129-135` runs the entire away bundle again. The two steps are independent: the record check passes or fails before the re-run starts.
- PR #87 body (read with `gh pr view 87`): *"The `--final` re-run of the away tier inside run 7 aborted on real mouse input (safety stop); it would have re-proved the same binary with the same tool already covered by run 8. Per-release re-running is a wiring limitation tracked in #86."* — i.e. the command printed by the gate itself did not complete, and the release was tagged anyway.
- `tools/vsession/evidence/v133-final/final-verdict2.log` ends `calibration required: no record … ABORT: calibration required`; `v133-release/README.md`, `v133-release2/README.md`, `v133-release3/README.md` and `v133-rc/README.md` each record `exit 65` or a real-gate abort. Five "FINAL" evidence directories, no green end-to-end run.
- `git tag -l v1.3.3 --format='%(creatordate:iso)'` = `2026-12-05 21:11:31`; the last evidence run is from the same evening and is red.
- The only green end-to-end artefacts are the hidden gate/soak (200 PASS + 22 expected canary/negative FAIL) and a calibration record written by run 8 (`26B131-b214bc39413fa90f`). The record is valid, but no `--final` invocation is green. **MEASURED** (files, tags, PR text).

**Bug class:** the gate's exit status and the release decision are two different facts, and only the first is automated. A human (or the lead agent) has to interpret a red gate and decide to ship. This is the same class as the 157-row regression ledger: the process records what happened but does not make the wrong outcome impossible.

**Root design cause:** `--final` is a *workflow* (check record, build app, run hidden gate, run soak, run away bundle, run memory stages, print verdict) with no state machine and no single definition of "certified". Each stage can abort for environmental reasons; the operator is left to reconcile. There is no `certified=true` token that is produced once and consumed by the release step.

**Blast radius:** every release. The user's stated goal ("without frictions", "a bug found that easily means hidden bugs") depends on the gate being trustworthy; a gate that is routinely bypassed gives false confidence and trains the operator to ignore it.

**Target design:** one `gate` binary with a persisted `ReleaseRun` object:
```
ReleaseRun { id, app{commit,code_sha}, environment, stages: [StageResult], verdict: Certified|Rejected|Incomplete }
```
`--final` produces `Certified` only if every required stage is `passed` *in this run*. A `--final` that reuses a prior calibration record is allowed; a `--final` that reuses a prior *gate run* is not. `release` (tag + DMG) refuses to run unless it is handed a `Certified` run id for the exact code hash. Delete the prose "PASSED" prints; print the token and the stage table.

**Estimated effect:** one concept, one exit path; removes the ambiguity that allowed v1.3.3 to ship red. Small code (a struct + a `match`), large process change. Migration risk: low; start by making `--final` fail closed if any stage is `Incomplete` (it effectively does today) and by refusing `package-dmg.sh` without a token.

**How to verify:** a test that runs `gate --final` with a stale/absent record and asserts no `Certified` token is produced; a test that the release script refuses without a token; a history check that every release commit has a `ReleaseRun` artifact in `dist/`.

---

### 10-F2 — Calibration is bound to the app build and to raw tool source bytes, not to the environment

**Severity: P1** (every app build forces a 25-minute manual ceremony; irrelevant edits invalidate it; relevant edits do not).

**Evidence.**
- `scripts/vsession-calibration.py:87-88`: the record path is `<macOS build>-<tool[:16]>.json`, so the *key* is macOS build + tool hash. Good.
- `scripts/verify-release-gate.sh:84-90` calls `check --app-commit "$APP_COMMIT" --app-code-sha256 "$APP_CODE_SHA"`. `scripts/vsession-calibration.py:412-418` rejects when either differs. So the *effective* key is macOS build + tool hash + app commit + app executable hash. **READ.**
- `tools/vsession/calibration/README.md:5-7` says the record is bound to "the macOS build and the vession tool hash" and does not mention the app. The code and the doc disagree; `tests/test_calibration.py:119-190` (`test_tampered_evidence_and_stale_app_are_rejected`) *enshrines* the stale-app rejection, and its module docstring calls the record "app-bound".
- `scripts/vsession-calibration.py:21-27` `TOOL_PATHS` hashes `dylib/src`, `dylib/include`, `VSDriver.swift`, `VSCore.swift`, `real_input_gate.swift` — raw bytes, comments included. It **excludes** `scenario/Sources/*`, `ctl/main.swift`, `VSSession.swift`, `VSAX.swift`, `VSObserve.swift`, every `scripts/vsession-*.py`, the peer, user-input, and the calibration parser itself. So:
  - editing a comment in `VSDriver.swift` invalidates calibration (25 min, user away);
  - changing a scenario check or the gate classifier (which decides pass/fail) does not.
- Commit `ea3a665` ("evidence-bound calibration") introduced this; the release then needed a new record after `final2`/`final3` harness changes (`v133-final/final-verdict2.log` shows tool hash `f6ce4d77…` while the shipped record is `b214bc39…`). **MEASURED** (commit, logs).

**Bug class:** hand-maintained key that measures the wrong thing. It produces two failures at once: false invalidation (friction) and false validity (a changed verdict function still trusts an old record).

**Root design cause:** the key is derived from *source paths chosen by hand* instead of from *the artefacts that actually run*. A hash of source files is neither stable (comments) nor complete (omitted files); the app hash is stable but irrelevant to the environment the calibration measures.

**Blast radius:** every release and every harness edit; the 25-minute away ceremony is the single largest manual cost in the workflow. It also makes the record fragile enough that operators route around it (10-F1).

**Target design:**
```
record_key = {
  macos_build, hw_model, display_profile{count, sizes, scales},
  dylib_sha256, orchestrator_sha256, protocol_version
}
record.provenance = { app_commit, app_code_sha256, measured_at }   // informational, not a validity key
```
- Hash the **compiled dylib** and the **compiled orchestrator**, not source. A comment change does not invalidate; a semantic change does, even in `Scenarios.swift`.
- `protocol_version` invalidates when the snapshot/act schema changes.
- The app identity is recorded for provenance and for the visible-memory comparison, but `check` does not reject a different app commit. The physical calibration (routing, focus, window levels) depends on macOS + tool + display, not on the app's code.
- Add `--recalibrate` as the only way to run the away ceremony; `check` never runs it.
- Delete `tools/vsession/calibration/README.md`'s stale "tool hash" wording and the app-bound test's expectation.

**Estimated effect:** recalibrations drop from "every app build + any tool comment" to "macOS update, hardware/display change, dylib/orchestrator/protocol change" — roughly 1 per OS update instead of 1–3 per release. Deletes ~25 lines of key logic, adds ~10 lines of binary hashing.

**How to verify:** unit test: write a record, change a comment in `VSDriver.swift`, `check` still passes; change the compiled dylib's bytes, `check` fails; change `Scenarios.swift`, rebuild the orchestrator, `check` fails; change the app commit, `check` passes and prints provenance.

---

### 10-F3 — `--final` re-runs the away bundle instead of verifying the record

**Severity: P1** (the 25-minute ceremony runs twice; every re-run can only fail).

**Evidence.**
- `scripts/verify-release-gate.sh:86-90` checks the record; `:129-135` then runs `vsession-away-bundle.sh` again under `--final`.
- `scripts/vsession-away-bundle.sh:364-415` writes the record at the *end* of the bundle (`vsession-calibration.py write`), so the `--final` invocation both consumes and produces a record in the same command. The record it consumes was produced by a previous run; the record it produces is from this run. Two records, one command.
- Five evidence READMEs show the pattern: a valid record exists, then `--final` re-runs and aborts (`exit 3` user input) or fails placement (`exit 5 no_free_region`). **MEASURED** (`tools/vsession/evidence/v133-*/README.md`, PR #87).

**Bug class:** idempotence lost. A verification command that mutates the evidence it verifies cannot be re-run safely, and its failure is ambiguous (was the old evidence bad, or did the new run fail for an environmental reason?).

**Root design cause:** "calibration" and "certification" are conflated in one flag. The record is evidence about the *environment/tool*; the run is evidence about *this app*. Once the record is hashed and self-contained (`evidence/*.sha256`, `check` re-parses it), re-running is unnecessary.

**Blast radius:** every release, and the operator's patience. It also means the gate cannot be run when the user is present (the away re-run needs an away window), even though the record already proves the environment.

**Target design:**
```
gate --final            # verify record + hidden gate + soak-lite + visible-memory stage
gate --recalibrate      # away bundle; writes a new record; never part of --final
gate --final --reuse-record <id>   # explicit, printed in the verdict
```
- `--final` must *read* the record and *never* invoke `vsession-away-bundle.sh`.
- The verdict prints `calibration record <id> created <date> from app <commit> (provenance)`.
- A missing/stale record fails with the exact key that changed (`macos_build`, `dylib_sha`, `display_profile`) and the command to fix it.
- Delete the `--user-approved-away` requirement from `--final` when `--hidden` and a valid record exist; that requirement belongs to `--recalibrate` and to visible runs.

**Estimated effect:** removes 20–35 minutes and 4–6 manual steps from every `--final`; removes the largest source of false red. Migration risk: medium only in policy (the user must accept that a record ages), not in code.

**How to verify:** run `--final` with a valid record and assert `vsession-away-bundle.sh` is not invoked (strace/`bash -x` or a `PATH` shim); run with a stale record and assert the message names the changed key; run twice and assert the second run reuses the same record id.

---

### 10-F4 — Hidden memory cannot be certified; the "~14 MB" overhead is wrong, and hidden failures are filtered rather than deferred

**Severity: P1** (the primary reason for the visible tier is a measurement that the code does not actually take; a hidden-only leak is invisible).

**Evidence.**
- `scripts/verify-release-gate.sh:508-513`: `if [[ "${MODE}" != "final" || "${HIDDEN}" -eq 1 ]]; then ceiling=""; fi` and `GATE_MEMORY deferred=visible`. So hidden runs never enforce a ceiling.
- `scripts/vsession-calibration.py:171-203`: `parse_settings_gate(text, hidden=True)` hard-codes `"memory_passed": True` and removes every `target7 …mb` failure by prefix (`:175-183`). It is not deferred; it is **discarded**.
- `scripts/vsession-settings-compare.py:118-124` allows hidden `open_mb/after_mb/close10_mb` to exceed visible by 10 MB before failing, and `scripts/vsession-away-bundle.sh:319-341` continues when the only failures are the three memory rows (REG-187).
- Measured on the same build: hidden `GATE memory_open_mb=46.00`, `close10_mb=44.78`, baseline 25.20 (`evidence/v133-release/gate.log:4,14,48,58`); visible `memory_open_mb=27.84`, `close10_mb=23.41`, baseline 12.41 (`docs/gate-ca-final.txt`). **Delta: +18.16 MB open, +21.37 MB closed**, not 14 MB. `#86` says "~14 MB"; that is the baseline delta (25.20 − 12.41 = 12.79) and it understates the post-Settings delta. **MEASURED.**
- Why it grows after Settings: hidden mode keeps the occlusion override (`vp_hidden.m:19-26`), so the app never enters its occluded/release path; `vp_view_cache_alpha` allocates a full-window bitmap on every per-pixel route miss (`vp_route_ws.m:81-102`, e.g. 720×500@2x ≈ 5.8 MB); `vp_capture_windows` allocates full-window bitmaps and PNGs (`vp_capture.m:35-89`); `vp_enforce_hidden` allocates an NSArray/NSDictionary per window per pass via `CGWindowListCopyWindowInfo` (`vp_hidden.m:159-187`). **INFERRED** from code; the measured persistence after close is **READ** from the log.
- Product-side memory ceilings are also duplicated: `crates/glance-app/src/main.rs:6951-6962` defaults 28.0/24.4, `vsession-calibration.py:45-48` 28.0/24.4, `vsession-away-bundle.sh:299-302` 28.0/24.4, while `verify-release-gate.sh:499-504` uses 22/18/30/46/55/30 for the release-gate stages. Four tables, three vocabularies.

**Bug class:** a measurement that is not comparable across tiers is compared anyway, then excused by a constant. A hidden-only leak (e.g. a new cache in the dylib or a retained view) is filtered, so the harness can regress by 20 MB and still certify.

**Root design cause:** absolute RSS is used as the invariant. Absolute footprint is a property of the *whole process in a specific compositing environment*; hidden mode changes the environment (levels, occlusion, capture) and therefore the number. The invariant should be about *growth caused by the product's actions*, not about the environment's floor.

**Blast radius:** memory is the user's most sensitive metric (11.91/18.72/28.24/26.33 MB certified). A hidden-only leak directly threatens the shipped numbers, and the current filter hides it.

**Target design:**
- **Absolute ceilings only on the visible/real-display tier**, where the product's compositing path is real: deep 18 / warm 22 / compact 30 / expanded 46 / Settings 28 open, 24.4 closed (the user-approved table in the brief). One table, one owner (`CertifiedCeilings` in the product or the orchestrator, not four copies).
- **Hidden tier asserts shape, not level:** per-stage `phys_footprint` delta from the stage's own baseline ≤ budget; `owned_graphics` dirty = 0; `malloc_small` slope over N open/close cycles ≤ ε (e.g. 0.5 MB/cycle); after close, footprint ≤ baseline + 3 MB. These are leak invariants and are meaningful in any environment.
- **Report the hidden/visible offset** as a measured metric with a bound (≤ 25 MB) so a harness regression (a new cache) fails the *harness* check, not the product check.
- Delete `parse_settings_gate(hidden=True)`'s `memory_passed=True`; either compute the delta or mark the row `not_applicable` explicitly in the schema.

**Estimated effect:** a real invariant instead of a filtered one; catches hidden leaks; removes 3 ceiling tables (≈40 lines) and the 10 MB compare allowance. Migration risk: low; the hidden tier stops pretending to certify MB.

**How to verify:** inject a 10 MB hidden-only leak (e.g. retain a view cache in the dylib) and assert the hidden leak invariant fails; run a clean build and assert the hidden slope is ~0; assert the visible numbers match the single ceiling table.

---

### 10-F5 — `prune-rust-artifacts.sh` defaults to a non-existent v12 tree and can delete the pinned Rune checkout; the release gate runs it on exit

**Severity: P1** (can delete the only Rune checkout used by the repo; silently no-ops on the current tree).

**Evidence.**
- `scripts/prune-rust-artifacts.sh:26` `ROOT="${HOME}/dev/glance-v12"`. On this machine `~/dev/glance-v12` does not exist; the repo is `~/dev/glance` with worktrees under `~/dev/glance-v13`. **MEASURED** (`ls -d`).
- `:148-153` computes `current_rune_rev` from `$ROOT/integration/Cargo.lock` or `integration/Cargo.toml`. This repo has no `integration/` and pins Rune in the root `Cargo.lock:2127` (`rev=81a476506c1b…`). So `current_rune_rev` is empty; the script prints no `Rune rev:` line. **MEASURED** by running `bash scripts/prune-rust-artifacts.sh --dry-run --root /home/tristan/dev/glance` (output: no Rune rev, `recent 297M …/rune-bbfe5f2e091d7bf2/81a4765 (3d)`).
- `:188-205`: with no `current_rune_rev`, every Rune checkout older than `--toolchain-age-days` (30) is removed, including `81a4765` — the only checkout on the machine (`ls ~/.cargo/git/checkouts/rune-bbfe5f2e091d7bf2/` → `81a4765`). **MEASURED**.
- `:246-264` `--apply` deletes; `scripts/install-macos-prune-rust.sh:45-60` installs a weekly LaunchAgent with `--apply --age-days 7 --keep glance-target-v12-base`; `scripts/verify-release-gate.sh:260-265` runs `prune --apply --age-days 7 --keep glance-target-v12-base` on **every gate exit**, including failed gates. The kept name is stale: no `glance-target-v12-base` exists; the active targets are `glance-target-v133`, `-t84`, etc.
- Because `ROOT` is v12, the per-worktree scan (`:169-175`, `find "$ROOT" -maxdepth 4 -name target`) never sees the current worktrees; the shared glob (`:178-182`, `~/dev/glance-target-*`) still does. So the script is simultaneously a no-op for the intended tree and a live deleter for shared targets and Rune checkouts. **READ + MEASURED.**
- Issue #86 (third comment) states exactly this: "defaults ROOT to ~/dev/glance-v12 and reports the 'current Rune' as a912b1f, while v1.3.3 pins 81a476506c1b."

**Bug class:** hand-maintained root/rev/keep invariants that drifted from the repo. A "safe by default" destructive script whose safety predicate is silently false.

**Root design cause:** the script is location-based (`$HOME/dev/glance-v12`) instead of repo-based (`git rev-parse --show-toplevel`, `Cargo.lock`), and it treats "no rev found" as "no rev to keep" instead of "refuse to run".

**Blast radius:** the next weekly prune after 30 days deletes the pinned Rune checkout, forcing a multi-GB re-fetch (or, if offline, blocking all builds). The release gate's exit prune can delete shared targets from other tickets. No source or `.git` is at risk.

**Target design:**
```
REPO=$(git -C "$(dirname "$0")/.." rev-parse --show-toplevel)
RUNE_REV=$(python3 - <<'PY'  # parse root Cargo.lock for the rune package source rev
...
PY
)
[ -n "$RUNE_REV" ] || { echo "refusing: cannot determine current Rune rev"; exit 2; }
```
- Keep by rev prefix, not by a hard-coded target name; read the keep list from `AGENTS.md`/config or derive it from the active `CARGO_TARGET_DIR` + `target/`.
- Refuse `--apply` if the repo root is not a git work tree or if no rev is found.
- Remove the gate-exit prune entirely; pruning is a maintenance job, not a release step. If it must run, run it **before** the gate (so the gate measures a clean tree), with `--dry-run` and a human confirmation.
- Add a test: `--dry-run` must print the current rev and must not list `81a4765` as stale; run it in `regression_guards.rs` with a temp `CARGO_HOME`.

**Estimated effect:** removes a destructive failure mode and the "mystery re-download"; ~30 lines changed, one test added. Migration risk: low.

**How to verify:** dry-run on a clean checkout prints `Rune rev: 81a476506c1b` and `keep .../81a4765`; a fixture with an old checkout and no lock rev exits 2; the weekly LaunchAgent's copy is regenerated from the fixed script.

---

### 10-F6 — The harness re-implements five OS subsystems; its oracle shares the model's assumptions; that is why there are 37 fixes

**Severity: P1** (the dominant maintenance cost and the source of the fidelity bug class).

**Evidence.**
- The dylib interposes/emulates: event dequeue (`vp_events.m`), routing (`vp_route.c` + `vp_route_ws.m`), focus/activation (`vp_focus.m`), tracking areas (`vp_tracking.m`), Carbon hotkeys (`vp_hotkey.m`), pasteboard (`vp_pasteboard.m`), global monitors (`vp_monitors.m`), status item (`vp_status.m`), plus hidden window levels (`vp_hidden.m`). That is nine OS behaviours.
- The routing "oracle" (`vp_route_ws.m:300-318`) compares the model's decision with `SLSFindWindowAndOwner`'s answer, but the model is *fed by the same adapter* (`vp_collect_candidates` uses `vp_window_mouse_mode`, `vp_intended_level`, `vp_window_is_onscreen`). A wrong interpretation of tags or levels makes both sides agree. The 911/911 result proves self-consistency, not correctness; the REG-157 incident is the counter-example (the oracle passed while the panel was blank).
- Fidelity fixes cluster exactly on the emulated layers: `eadf6cb` (occlusion), `320e5a9` (hover/gear), `1c255a7` (status menu), `52e9614` (hidden front), `5a8a2de` (events on test windows), `2acf2aa` (cursor authority), `83584fe` (menu bar), `88e96a1` (intended level), `9fabd92` (panels above raised), `d492ba5`/`cef708d`/`8d29375` (Settings level at creation). **20 of 37.**
- The *inherent* part is small: the private `_level` ivar and the four order funnels, `_nextEventMatchingEventMask:`, the system-hosted status menu, `NSStatusBarWindow` numbers ≥ 2³², and the macOS 14 cooperative activation model. Those are documented in `docs/PRIVATE_APIS.md` and `docs/ACTIVATION.md` and are the right kind of thing to pin with a manifest. The other fixes are the cost of the shadow OS.

**Bug class:** "the test double diverges from the real system, and the test cannot tell". It produces false green (REG-157) and false red (status item not displayable, menu bar at the top row, scroll not moving).

**Root design cause:** the harness answers "what would WindowServer do?" itself instead of asking WindowServer, and it answers "what would AppKit do?" itself instead of letting AppKit do it. Every answer is a hand-written model with its own private state (intended levels, virtual focus, tags, pixel rule), and each new OS behaviour adds a new model.

**Blast radius:** 20 fix commits, ~3.1k dylib lines, and the credibility of every hidden result. It also makes the harness macOS-version-specific in a way the product is not.

**Target design:** shrink the model to the irreducible:
1. **Routing:** use WindowServer as the oracle when visible. In hidden mode, use the *product's own* hit test (`NSWindow.contentView.hitTest`, `NSView.hitTest`, `ignoresMouseEvents`, Rune's published regions) and deliver to that window. Do not re-derive z-order/levels for other apps: the user's stack is irrelevant to whether the product would handle the point; it only matters for whether the click would reach the product instead of the user's window, which is exactly what the hidden tier is *not* testing. Delete `vp_route.c`'s level/tie/above/below branches (`VP_REASON_ABOVE_WS/EQUAL_LEVEL_*/HIDDEN_FRONT/BELOW_WS`) and the `vp_candidate.intended_level` field.
2. **Focus/tracking:** keep the minimum swizzles, but drive tracking from `NSView.hitTest` + `NSTrackingArea` geometry (already done) and delete the duplicated option logic by calling `-[NSTrackingArea _isActive]` if available (or keep the 20-line table).
3. **Hotkey/pasteboard/status:** keep interposition; they are small and genuinely in-process.
4. **Activation:** keep the cooperative model; it is documented and tested against a binary-mutated canary.
The pure model that remains is "which of my views contains the point and is interactive", ~60 lines, unit-testable without WindowServer.

**Estimated effect:** delete ~400 lines of routing + ~120 lines of tests + the hidden-front/raised-level branches; remove the largest cluster of future fixes. Keep the visible oracle as a *differential* check: run the product's hit test and WS's answer at the same points and report disagreements; do not use the model to decide delivery. Migration risk: medium (the hidden tier's semantics change from "would WS route to us?" to "would the product handle it?"); do it behind a feature flag and compare the two for one release.

**How to verify:** a matrix of points (notch top row, rounded corner, gear, Settings rows, transparent pixels, resize band) where the product hit test and WS agree in visible mode; hidden mode delivers to the product hit test and the event reaches the expected control; delete the model branches and show the same scenario results.

---

### 10-F7 — The fidelity guard compares one region rectangle and window frames, not the rendered contract

**Severity: P1** (fidelity can pass while the visible and hidden worlds differ in content or in the region set).

**Evidence.**
- `scripts/vsession-fidelity.py:138-146` `parse_region` uses `regions=(\[\[[^\]]*\]\])` — only the first `[[…]]` group. `parse_regions_array` (`:149-153`) then finds one rect, so `len(rrects) == len(crects)` is always 1 and only the first rectangle is compared.
- `:190-198` `geometry()` returns only `class frame visible=… alpha=…` for `RuneOverlayPanel` and `GlanceSettingsWindow`; it does not compare the content tree, the hit regions, the page document height, or any control.
- `:317-331` compares `hover` (the product's `hover.log` text, with `t=…ms` stripped), the first region, and the geometry string; `:333-378` reports timing and declares hidden timing out of scope.
- The REG-157 evidence itself shows why one rect is not enough: the stalled panel published `[[214.9,0,465,43]]` / `[[146,0,534,95]]` while the healthy one published `[[20.0,0,660,190]]` — a single union rect in these logs. But the notch/shelf can publish multiple hit regions (Rune's `hit_regions()`), and the parser would silently compare only the first. **READ + INFERRED.**
- `tools/vsession/experiments/gear_window_probe.py:30-38` has the same single-region regex; the REG-157 measurement was taken with it.
- `scripts/vsession-fidelity.py:67-69` `check_away` returns `hid_idle()` but never enforces a floor; the docstring at `:9-10` says it refuses unless idle > 600 s. Only the wrapper/away bundle enforces the detector. **READ.**

**Bug class:** a guard that samples one feature of a multi-feature signal and calls it parity. The next region-set regression (a missing gear region, a stale second region) passes.

**Root design cause:** the product publishes a *string* (`regions=[[…]]`) rather than a structured region set, and the guard parses it with a regex that cannot represent a list. This is the log-scraping tax applied to the most important fidelity signal.

**Blast radius:** the hidden tier's claim to functional parity; REG-157 was caught by luck (the first rect changed), not by the parser.

**Target design:** the product publishes `Snapshot.regions: [Rect]` in the snapshot (10-F24); the guard compares the full ordered set, plus the content tree hash. In the interim, fix the regex to capture the full `regions=\[(.*?)\]` and parse every rect; assert the count and each rect within 0.6 pt. Add `HIDIdleTime > 600` enforcement inside `fidelity.py` when it starts a visible run, not only in the wrapper.

**Estimated effect:** ~15 lines; turns a one-rect check into a real set comparison. Migration risk: none.

**How to verify:** a fixture with two regions where the second differs must fail; a fixture with a different region count must fail; run the visible/hidden pair and assert the full set matches.

---

### 10-F8 — Visual certification is opacity, not content: a blank opaque Settings window passes

**Severity: P1** (the user's bug is a visual/content bug; the harness certifies pixels only by alpha coverage).

**Evidence.**
- `tools/vsession/scenario/Sources/Scenarios.swift:701-714`: `hidden_settings_captured` accepts a capture with `ok` and `coverage >= 0.99`. `coverage` is the fraction of alpha > 0 over a 64×64 downsample (`vp_capture.m:8-33`). A completely black or blank opaque window has coverage 1.0.
- `Scenarios.swift:617-625` and `:732-740` accept the notch captures with `ok && width >= 1000`; no reference image, no luminance, no content check. The `capture` log does record `luminance`, but the scenario ignores it.
- The only visual comparison in the repo is the REG-157 manual analysis (`EVIDENCE.md:45-52`: coverage 0.0576, luminance 0.007) and the focus-check pixel diff (which is a diff, not a golden, and its contrast is fake — 10-F20).
- `EVIDENCE.md:24-29` records the incident that should have killed this class: an auditor + agent "confirmed" a clipped-notch P1 from pixel statistics; the settled capture was correct and the flagged PNG was mid-animation. The response was settle-gating (good) but still no content oracle.
- `settings_window_qa_live.rs:35-41` and `vsession-settings-audit-hidden.sh` capture 27 PNGs for a human to look at; the gate only counts them (`COUNT -lt 27`).

**Bug class:** "the window is there" is mistaken for "the window is right". The Settings clipping bug (a blank 40% band, missing rows) is exactly this class.

**Root design cause:** no declarative UI model to compare against (see 10-F24), so the only cheap check is opacity. Pixel goldens are rejected as brittle (theme, fonts, scale), which is correct, but the alternative — structural layout assertions — was never built.

**Blast radius:** every visual regression that does not change geometry or hit testing: clipped pages, missing rows, wrong colors, invisible focus rings, blank panels, stale content after a pane switch. The user found one within minutes.

**Target design:** three layers, cheapest first:
1. **Structural** (every step): the page's declared row list vs the rendered frames (10-F9). Catches clipping/missing/overlap without pixels.
2. **Region statistics** (per capture): require `coverage` in a band (e.g. 0.55–0.98 for the notch, 0.90–1.0 for Settings), `luminance > threshold`, and `nonuniform` (stddev of the 64×64 sample > ε). A blank window fails; a normal window passes. This is 10 lines in `vp_capture.m` and a schema field.
3. **Golden diff** (visible tier only, opt-in): crop to the page clip, compare to a stored reference with a perceptual threshold, and store the diff on failure. Since the visible tier already runs on the same display, the golden is meaningful; it is not used hidden.

**Estimated effect:** layer 1 is the real fix (10-F9); layer 2 is ~20 lines and would have flagged the blank band; layer 3 is ~100 lines and belongs in the visible tier.

**How to verify:** a fixture window with a blank lower half must fail layer 2; a normal window passes; a page with a missing row fails layer 1.

---

### 10-F9 — The Settings clipping bug is invisible to every current check

**Severity: P1** (this is the user's reported bug; the harness is supposed to catch this class).

**Evidence.**
- The product's layout audit (`crates/glance-macos/src/settings_window.rs:4818-5005`) checks: titlebar band height/top, page gap ≥ 8, left/right padding ≥ 24, 3 traffic lights and no intersection, first sidebar row ≥ 52 from the top, and — when scrolled — clip below the band and document taller than clip. It does **not** check the page's last row, the document height against the row list, or that every declared control exists.
- `collect_page_controls` (`settings_window.rs:5459-5521`) writes `reach=` only for controls whose centre is inside the clip (`:5496-5500`); controls outside the clip are silently skipped. A page that stops drawing after "Deep Dormant Timeout" has no controls below, so nothing is skipped *and* nothing fails.
- The hidden scenarios: `hidden-flow` (`Scenarios.swift:604-741`) opens Settings through the gear, finds `auto-switch` (above the clip), clicks it, checks the sidebar hover, Tab (`NSPopUpButton`, above the clip), captures the window (opacity), Esc. `settings-scroll` (`:787-857`) opens the Memory page and checks its scroll offset. Neither reads the General page's document height or the presence of `motion-speed`/Privacy rows.
- `real_input_gate.swift:1221-1287` does click `motion-speed` and `motion-preview` after scrolling them into view, and records `reach` per pane (`:1279-1282`). That is the only check that would notice missing controls, and it runs **only in the away/real tier**, not in the hidden gate. Even there, `reach` is computed for on-clip controls only.
- The reported symptom (General page clipped after "Deep Dormant Timeout": no Animation Speed row, no Privacy section, ~40% empty) leaves no log line: production Settings writes nothing (`settings_window/session_log.rs:11-35` is `.dev`-only), and the harness never asserts the row list.

**Bug class:** content completeness / layout truncation. It is not a timing bug and not a routing bug, so every existing check is orthogonal.

**Root design cause:** the page is built imperatively (row by row, with hand-set frames, `settings_window.rs` ~10.8k lines), so there is no declarative list to compare the render against. The harness reverse-engineers the result from AX frames and text; the product has no "these are the rows I intended" value. See the Settings audit (area 03) for the construction side.

**Blast radius:** all three Settings pages, at every window size, in both themes; the user sees it immediately. The same class can hit the notch's expanded sections (media/calendar) and the Shelf.

**Target design:** make the page's row list data, then assert it:
```
Pane { id, title, rows: [Row { id, kind, label, control, height }] }
```
After every layout pass, in the product (one function, used by all tiers):
1. `document.frame.height == rows.last.maxY + bottom_inset` (±1).
2. every `Row.id` appears exactly once in the view tree and in the AX dump, `height > 0`, `maxY <= document.height`.
3. rows are ordered, non-overlapping, and the gap between consecutive rows ≤ declared spacing + 1.
4. every enabled control's centre `hitTest` returns itself (the existing `reach`, but for all rows, computed in document coordinates rather than only when on-clip).
5. no empty vertical band > 24 pt inside the clip below the last row.
This is ~40 lines if the row list exists, ~150 if it must be extracted first. It runs in <1 ms and is asserted after every step in the hidden tier.

**Estimated effect:** closes the exact class the user found; removes the need for `target8`'s bespoke band checks (or absorbs them); ~40-150 lines product, ~20 lines harness.

**How to verify:** inject the reported bug (skip the last two rows in the builder, or cap the document height) and assert the invariant fails on the first open; run the fixed build and assert it passes at 720×500 and 1100×760.

---

### 10-F10 — Hidden mode is not hermetic: real `NSWorkspace`/`NSScreen`, no multi-display, no Spaces

**Severity: P1** (hidden results depend on the user's real session; the harness cannot test multi-display at all).

**Evidence.**
- `vp_focus.m` swizzles `NSApplication`/`NSWindow`/`NSRunningApplication`, but **not** `NSWorkspace.frontmostApplication`. The product reads it: `crates/glance-macos/src/focus.rs:89` (`begin_settings_focus`), `:171-178` (`capture_focus_snapshot`), `crates/glance-macos/src/shelf.rs:267`, `settings_window.rs:4032`. In hidden mode the "previous front app" is whatever the user is actually using. If the user switches apps mid-run, the product's restore target changes; `vp_focus` models activation but never makes `NSWorkspace` agree.
- The front/safety checks also use the real `NSWorkspace` (`VSObserve.swift:83-93`), which is correct for safety but means a hidden run is only valid while the user's front app is stable. The soak had to add a per-run baseline and retries (`vsession-soak.sh:42-68`) for exactly this.
- Screen geometry is always `NSScreen.screens.firstObject`: 18 sites (`vp_events.m:97,119,213`, `vp_route_ws.m:13,48,84`, `vp_preflight.m:22,77`, `vp_commands.m:198`, `vp_ax.m:28,70,157,194`, `VSDriver.swift:112-114`, `VSObserve.swift:51-53`, `real_input_gate.swift:16-17`). A window on a secondary display with a different height converts every point with the wrong origin. The product supports multiple displays (`crates/glance-macos/src/display.rs`), so this is a real blind spot, not a hypothetical.
- `settings_window_qa_live.rs:42-72` uses a synthetic 1512×982 MacBook + 2560×1440 Studio geometry, while the actual Mac is 1800×1169 (`EVIDENCE.md:3`, fixture `windowserver-stack-2026-12-04.json`). The audit captures do not represent the host's layout.
- Spaces/Stage Manager/full-screen: the harness never switches Spaces; `fullscreen.rs` behaviour is only exercised by the product's own tests. The hidden band is below the wallpaper but on the *current* Space; a window on another Space is not reachable.

**Bug class:** environment dependence and geometry assumptions. Hidden results are conditional on the user's real front app, display arrangement and Space; multi-display/scale bugs are invisible.

**Root design cause:** the virtual session virtualizes *input and focus* but not *the environment*. It has no model of a display, a Space or the workspace; it assumes the primary screen and the current Space.

**Blast radius:** multi-display users (a listed product feature), Retina scaling, window placement, the "Settings at bottom-left" rule on a secondary screen, and any bug where the user's front app matters.

**Target design:**
- Introduce a `DisplayProfile` (screens with frame/scale/safe area, primary id) and a `WorkspaceModel` (front app pid/bundle, active Space id) in the snapshot; pass them to the dylib once per run. All coordinate conversions use the profile's screen containing the window, not `firstObject`.
- In hidden mode, swizzle `NSWorkspace.frontmostApplication` to return the modelled front app (the peer in hidden tier, the real app in visible tier). This makes hidden runs hermetic and removes the "user switched apps" flake class.
- Add a two-display test on the Mac (a second virtual/physical display is not safe to create while the user is present; do it in the away/VM tier). For the default gate, at least assert the code uses the window's screen and run a unit test with two profiles.

**Estimated effect:** removes a whole false-red class (user activity), enables multi-display coverage, and makes hidden runs reproducible. ~150 lines (profile + swizzle + conversions). Migration risk: medium; the front-app swizzle must not affect safety checks, which should read the real `NSWorkspace` through a separate unswizzled path.

**How to verify:** run hidden-flow while switching the user's front app and assert the result is unchanged; place a window on a secondary display and assert the routed point hits it; a unit test with two display profiles and a window on each.

---

### 10-F11 — The occlusion override blinds the hidden tier and changes product behaviour

**Severity: P1** (hidden mode cannot see occlusion/ordering bugs; it also changes the draw/release path it measures).

**Evidence.**
- `vp_hidden.m:19-26`: `vp_occlusion_state_imp` returns `NSWindowOcclusionStateVisible` for every window whenever `VOCCLUSION` is on (default), regardless of the real state. `:316-322` installs it only in hidden mode.
- `EVIDENCE.md:8-14`: the override exists because the hidden panel is below the wallpaper, so AppKit reports it occluded and Rune's draw gate freezes the spring. The fix is honest about being harness-only.
- Consequences not documented: (a) a product bug where a window is ordered behind another window, or fails to come forward, is invisible; (b) a product bug where a window should stop drawing when occluded is invisible; (c) the memory/release path keyed on occlusion never runs, which is exactly the hidden/visible memory delta (10-F4); (d) `NSWindowOcclusionStateVisible` is also used by the product's focus/hover logic (`settings_window.rs` and Rune's draw gate), so the hidden tier tests a *different* state machine.
- `TIERS.md:3-9` lists "occlusionState override" as a tier property but not as a blind spot; `README.md:117-131` frames it as a fidelity fix.

**Bug class:** the test environment rewrites a product input, so the tested behaviour is not the shipped behaviour.

**Root design cause:** hidden mode solves "the panel is below the wallpaper" by lying to AppKit rather than by giving the product a testable occlusion model. The lie is global, so it hides real occlusion bugs along with the harness artefact.

**Blast radius:** occlusion, window ordering, activation/key, and the memory release path. The user's Settings clipping is not occlusion, but the next "window didn't come forward" bug is.

**Target design:**
- Make the override **per-window and per-scenario**: default off; a scenario that needs the draw path opts in (`--allow-occlusion-override`) and the record marks the result "occlusion-modelled".
- Add an explicit occlusion invariant in the visible tier: after every action, `window.occlusionState` and WS z-order must match the expected state (key window on top, Settings above the notch when open, etc.).
- Document the blind spot in `TIERS.md` and in the record (`blind_spots: ["occlusion"]`).
- Long term, the native notch (#67) should not depend on AppKit occlusion at all; then the override disappears.

**Estimated effect:** restores the hidden tier's ability to catch ordering bugs; makes the memory delta attributable. ~30 lines + docs. Migration risk: low (only scenarios that need the spring opt in).

**How to verify:** a negative test: order the Settings window behind the notch and assert the visible-tier occlusion invariant fails; hidden with override off reproduces the frozen spring (already REG-157 negative); hidden with override on passes and records the blind spot.

---

### 10-F12 — Certification measures a `.dev` bundle, and production Settings writes no diagnostics

**Severity: P1** (the shipped binary is not the measured binary; a user's Settings bug is undiagnosable).

**Evidence.**
- `verify-release-gate.sh:25` defaults `APP_BIN` to `dist/Glance.app/Contents/MacOS/Glance`; `:80-82` and `:123-126` build with `GLANCE_BUNDLE_ID=com.heyimteee.glance.dev` unless the caller overrides. The hidden and visible gates run the `.dev` build; the DMG is built separately with `--production` (`package-dmg.sh:60-75`).
- `scripts/vsession-app-identity.py` proves the unsigned executables are identical after removing signatures (PR #87: `ad910ed2…`), which mitigates the code difference. But the *bundle id* changes TCC identity, LaunchServices, data root, and `qa_harness_enabled` (which checks `--glance-harness=` or `GLANCE_SETTINGS_QA_DIR`, not the id). The measured app is not the installed app.
- `crates/glance-macos/src/settings_window/session_log.rs:11-35`: `enabled()` is true only when the bundle id contains `.dev` or `GLANCE_DEV_DIAG` is set. The production `Glance.log` has no Settings lines. The user's report ("nothing in Glance.log records Settings at all") is confirmed by code.
- The harness refuses the production bundle id and `/Applications` (`VSSession.swift:5-21, 70-72`), so it can never be pointed at the shipped app, even read-only.

**Bug class:** observability gap + test/production divergence. A user bug in Settings cannot be diagnosed from logs, and the harness cannot reproduce the user's exact bundle context.

**Root design cause:** the product's diagnostics are opt-in for `.dev` only, and the harness is built around the `.dev` identity for safety. There is no "diagnose the shipped app" mode.

**Blast radius:** every Settings user report, and any bug that depends on bundle id/TCC/LaunchServices. The final gate's memory numbers are from a dev build (code-identical, but a different process environment).

**Target design:**
- Keep the `.dev` identity for *input injection* safety, but add a read-only **diagnostic snapshot** to the production build: `SIGUSR2` (or a menu item "Copy diagnostics") writes a one-shot JSON snapshot of Settings state (open/closed, frame, page, row list, focus, memory) to `Glance.log`. It does not accept input and does not require a harness. This is the user-facing observability seam.
- Make `session_log` always on for a bounded ring buffer in production (e.g. last 2 MB), not `.dev`-only. The user's bug would then leave a trace.
- For certification, measure the production bundle in the visible/real tier where no injection is needed (the memory stage already runs the app directly; it can run `dist/Glance.app` with the production id and `--glance-harness=release-gate`, which is already bundled). Then the identity proof is a bonus, not the only link.

**Estimated effect:** closes the "no Settings logs" gap; makes the certified memory the shipped app's memory. ~100 lines product. Migration risk: low; the diagnostic path must be inert without a signal.

**How to verify:** reproduce the clipping bug in a production build and assert the snapshot contains the page/row state; run the memory stage against the production bundle and compare with the dev numbers.

---

### 10-F13 — Safety is by convention and source-grep, not structural

**Severity: P1** (the harness can touch user apps/displays/focus only by convention; the guards are text patterns).

**Evidence.**
- The rules (`notes/README.md:49-89`) are strong: never launch/activate a user app, never reconfigure displays, never touch Discord/Helium, data isolation, no broad pkill, Settings bottom-left. The implementation enforces them unevenly.
- **Source-grep guards:** `crates/glance-core/tests/regression_guards.rs:231-288` (`reg_170`) scans lines for `open -a`, `osascript`, `NSWorkspace.open`, `activate(options:)`. It is a line regex; `open "$APP"`, a helper function, `NSWorkspace.shared.open(URL)`, or a shell variable defeats it. It explicitly allows a production-Glance quit if the same file contains a token and a relaunch (`:249-259`).
- **Production quit exception:** `scripts/vsession-final-calibration.sh:18-27` runs `osascript -e 'tell application id "com.heyimteee.glance" to quit'` and `open /Applications/Glance.app` on every calibration attempt. This is the only script that touches the user's installed app, and the guard was relaxed to permit it (commit `6e77b72`). The token is `$1` with `:?` — any non-empty string works.
- **Broad pkill:** `scripts/gate-settings.sh:237` and `scripts/focus-ab.sh:67` use `pkill -f "<app path> … --glance-harness=…"`, contradicting "kill only exact PIDs you start" (`notes/README.md:87`).
- **Approval token is a string:** every visible/real entry point checks `--user-approved-away` is non-empty and does not start with `--` (e.g. `vsession-fidelity.py:23-33`, `gate-settings.sh:37-44`, `verify-release-gate.sh:63-66`). Nothing binds it to a user action, a time window, or a signed file. `vsession-fidelity.py` never enforces HID idle (10-F7); the away bundle accepts an idle floor of 180 s (`vsession-away-bundle.sh:19-35`) while the docs say 600.
- **One real structural guard:** `data-root.sh:6-63` refuses production data roots (absolute, no `..`, not a symlink to production). That is the model for the rest.
- **The dylib itself is structural in one place:** `vp_install.m:61-69` refuses to start hidden if the hidden hooks or manifest failed. Good.

**Bug class:** the safety invariant lives in prose and in a regex over source lines; a new script or a refactor can violate it silently. The production-quit exception is a known, deliberate hole.

**Root design cause:** there is no single module that owns "actions on the user's environment". Each script re-implements the guard, and the guard test inspects text instead of the action.

**Blast radius:** the user's session (front app, windows, clipboard, displays, focus). The incidents in the notes (a `CGVirtualDisplay` became the main display and resized Discord; an idle loop ran `open -a Discord`) are exactly this class. The current code is careful, but the architecture does not make the bad action impossible.

**Target design:**
- One `AwaySession` module (Swift) is the only code allowed to call `NSRunningApplication.activate`, `NSWorkspace.open`, `osascript`, `pkill`, `CGWarpMouseCursorPosition`, `CGConfigureDisplay*`. It exposes `visible(...)`, `realInput(...)`, `quitAndRelaunchProductionGlance(...)` and nothing else. A unit test enumerates the module's allowed syscalls and asserts no other file contains them (use `grep` over the repo, but as a *secondary* check; the primary is the module boundary).
- The approval is a **file** the user creates (`~/.config/glance/away-token`, mode 600, containing a timestamp + nonce), not a CLI string. The orchestrator reads it, checks the mtime is within N minutes, and writes it into the evidence record. A CLI string remains as a convenience only for the same-user case.
- The production-Glance quit moves into `AwaySession` and is allowed only when the token file exists and the process is the exact `/Applications/Glance.app/Contents/MacOS/Glance` (already checked); the source-grep exception is deleted.
- Delete the two `pkill -f` sites; use the PID from the launcher.
- `fidelity.py` enforces the idle floor itself, or refuses to start a visible session at all unless the caller is `away-bundle.sh`.

**Estimated effect:** one module (~200 lines) replaces 8 ad-hoc guards; the safety property becomes "only one file can do X", which is testable. Migration risk: medium (the token file changes the UX); ship it with a fallback for one release.

**How to verify:** a "forbidden action" test: add a script with `open /Applications/Glance.app` outside `AwaySession` and assert the guard fails; a token-file test (missing/expired/valid); a test that `pkill` is absent from all scripts; a test that the visible tier refuses without the file.

---

### 10-F14 — The harness's own key/main notification contract silently regressed

**Severity: P1** (the harness currently double-delivers key/main notifications; a known REG-027 class was reintroduced by an unrelated commit and no test noticed).

**Evidence.**
- Commit `ea3a665` removed the manual delegate calls from `vp_focus.m` with the comment "resignKeyWindow already posts … and invokes the delegate through AppKit. Posting/calling it again duplicated the delegate and observers (REG-027)" and "becomeKeyWindow posts the notification and calls the delegate exactly once". **READ** (`git show ea3a665 -- tools/vsession/dylib/src/vp_focus.m`).
- Commit `52e9614` ("hidden-front routing and throttled enforcer"), an unrelated routing fix, re-added the manual `windowDidResignKey:` calls in `vp_clear_key` and `vp_make_key`, and `windowDidBecomeKey:`, plus `vp_post(NSWindowDidBecomeMainNotification)` in `vp_make_main`. The current file confirms it: `vp_focus.m:39-44`, `:91-108`, `:121-128`. **READ + MEASURED** (commit diff).
- The product's Settings delegate handles `windowDidBecomeKey:` / `windowDidResignKey:` with real work: `on_focus_change`, `apply_panel_level`, `clear_sidebar_hover`, `invalidate_sidebar_rows`, and `session_log::log("key_window=1/0")` (`settings_window.rs:620-675`). A double delivery runs all of it twice; the real-input gate parses those lines (`real_input_gate.swift:835`, `:1099`).
- No test catches it. `reg_189` (the "single key notifications" claim) is a source-grep test; there is no behavioural assertion that the delegate is called once. `test_cursor_authority.sh` is about the cursor.

**Bug class:** a harness-side contract regression (duplicate AppKit callbacks), which can change product state and produce flakes that look like product bugs. It is the same class as REG-027, now inside the thing that tests REG-027.

**Root design cause:** the virtual focus is implemented by calling AppKit methods *and* manually replaying their side effects, with no single owner of "what AppKit would do". The manual replay was added to make the virtual path work, removed as a fix, then re-added without a test because the contract was never written down as an invariant.

**Blast radius:** every Settings open/close, activation, hover suspend/resume, and focus-ring test. It can cause double `on_focus_change` calls, double hover re-arms, and duplicate `key_window=1` log lines that the real-input gate parses as evidence.

**Target design:**
- One `vp_focus_transition(from:to:)` function owns the notification sequence: it posts Will/Did on `NSNotificationCenter` and lets AppKit's `becomeKeyWindow`/`resignKeyWindow` call the delegate; it never calls the delegate directly. If AppKit does not call it in the virtual state, the fix is to make `isKeyWindow` transition correctly, not to replay the callback.
- Add a behavioural test with a probe window whose delegate counts calls; assert exactly one `windowDidBecomeKey:` and one `windowDidResignKey:` per transition, across `activate`, `makeKey`, `orderOut`, and `deactivate`.
- Add the same count to the `state` snapshot (`key_notifications: {became, resigned}`) so every scenario can assert it.

**Estimated effect:** removes a real double-delivery bug and a flake source; ~20 lines changed + one test. Migration risk: low.

**How to verify:** the probe test above; `hidden-flow` run 10× and assert `key_window=1` appears once per open in `vp.jsonl` and `GlanceDev.log`.

---

### 10-F15 — Log-text scraping: 72 parse sites, 9 scripts, 6 re-implementations of the GATE grammar

**Severity: P1** (the orchestration is coupled to product log formatting; a format change breaks the gate; structured data exists but is not used).

**Evidence.**
- **72** regex/log-parse expressions across `scripts/` (`grep -rnE "re\.search\(…GATE|sed -n 's/.*GATE|grep -E '\^GATE|GATE_[A-Z_]+ " scripts | wc -l`), in 9 scripts: `verify-release-gate.sh`, `gate-settings.sh`, `focus-ab.sh`, `vsession-ab.py`, `vsession-away-bundle.sh`, `vsession-calibration.py`, `vsession-gate-classify.py`, `vsession-load.py`, `vsession-settings-compare.py`. **MEASURED.**
- `verify-release-gate.sh` alone has 57 `sed -n`/`awk`/`grep` parse expressions (`:414, :445-459, :472-480, :484-543, :580-601, :613, :630-680, :707-758, :796-833`). It re-implements a key-value parser for `GATE_*` lines five times (`soak_fp_column_mb`, `fp_column_mb`, `emit_settle_categories`, `emit_peak_categories`, `cp_value`).
- `vsession-gate-classify.py:13-27` defines `TIMING_PREFIXES` / `STRUCTURAL_PREFIXES` by matching the *text* of `GATE fail=` lines; `vsession-calibration.py:172-183` filters failures by text prefix; `vsession-settings-compare.py:34-76` parses the same lines again with different regexes. A new failure string that does not match a prefix silently becomes a "memory" failure (the catch-all at `gate-classify.py:52`).
- The product's own `GATE_*` output is the only structured channel, and it is line-oriented text with optional fields. There is a real structured channel — `vp.jsonl`, one JSON object per line (`vp_log.m:24-57`) — but it lives in the run directory and is **not committed** with the evidence; none of the 99 evidence files contains a `vp.jsonl` (verified with `find tools/vsession/evidence -name 'vp*'` → none).
- `docs/gate-*`: 35 files, 2,036 lines; 21 are `gate-latency-final*.txt`, near-identical 56-59 line dumps, with no commit/date/display header (first lines are `GATE start pid=…`). The evidence cannot be tied to a build. **MEASURED.**
- `real_input_gate.swift` parses `GlanceDev-targets.log` (`:304-333`) and `GlanceDev.log` (`:1112-1119`, `:1221-1244`, `:1325-1331`) with string `contains`, and reads `hash=` / `key_window=1` / `sidebar row=` / `closed` / `preview rekey`. The scenario does the same (`Scenarios.swift:301-312`).

**Bug class:** the gate's semantics are defined by string formatting. A message change is a gate change; a message that no regex matches is silently reclassified. The fix is a typed event stream.

**Root design cause:** the product prints text because the shell is the orchestrator, and the shell can only parse text. The dylib already has JSONL; the product does not. The evidence format follows the orchestrator, not the data.

**Blast radius:** every gate run; every refactor of a log line; every new check that needs a new field. The 6 classifiers also disagree on tolerances, so the same run can pass one and fail another.

**Target design:** one schema, one parser, one place:
```
Event = Snapshot | Step | Violation | Metric | Record
```
- Product emits `Snapshot` (typed) on request, not `GATE_*` text.
- Orchestrator writes one `run.json` per run: `{run, env, app, steps[], violations[], metrics{}}`.
- Evidence = `run.json` + referenced PNGs + the dylib's `vp.jsonl` (compressed), all hashed in a manifest.
- Delete the 72 parse sites; the only text left is the human summary printed from `run.json`.
- If a product log must remain for humans, keep it, but never parse it.

**Estimated effect:** −2,800 lines of Python parsers/classifiers and −1,500 lines of shell parsing; one schema (~150 lines) and one renderer (~100). The gate becomes testable with fixtures. Migration risk: medium; dual-publish for one release and compare verdicts.

**How to verify:** replay the five existing `v133-*` gate logs through the new parser and assert the same pass/fail per check; fuzz a log line and assert no parser panic; assert the new run.json validates against a JSON schema.

---

### 10-F16 — Gate assertions encode one display and one product layout; legitimate changes turn the gate red, bugs elsewhere stay green

**Severity: P1** (the gate is both overfit and underfit: brittle to layout changes, blind to layout bugs).

**Evidence.**
- Hard-coded display/product geometry: `Scenarios.swift:198` `frame.contains("680, 220")`; `:296` gear click at `(1146, 26)`; `:483-493` Memory row using `frame[0] < 720, frame[1] > 600`; `:677` sidebar fallback `+100, top+127`; `:805` `top + 63`; `real_input_gate.swift:16-17` `1800×1169` defaults; `:935` gear `panel.minX + 586, panel.minY + 26`; `:1153` row fallback `window.minY + height - 110`; `vsession-fidelity.py:202-205` moves to `(900,600)` then `(900,8)`; `vsession-visible-oracle.py:154-202` sweeps fixed grids for 1800×1169.
- `settings-scroll` requires `down.y > before.y + 0.5` (`Scenarios.swift:845-846`) after a `-20` wheel. In the final RC the page's `max_y` was 4 pt and the check failed 3/3 (`evidence/v133-final/README.md`, `v133-release/README.md`), i.e. a product layout change (the Memory pane no longer overflows 115 pt) made the gate red. `scroll_page_ready` passes with `max_y=4` (`Scenarios.swift:818-821`), so the gate accepts a page that cannot meaningfully scroll and then requires it to scroll.
- `expanded()` uses an AppKit `frame` string (`Scenarios.swift:193-200`); a native notch (#67) with a different frame fails every scenario.
- Conversely, the clipping bug (10-F9) passes because no assertion covers the page content. The gate is precise about the pixels it knows and silent about the ones it does not.

**Bug class:** overfitting to a recorded environment + under-specification of the real invariant. It produces false red on legitimate change and false green on real bugs.

**Root design cause:** assertions are written against observed values ("the panel is 680×220 at x=560", "the gear is at 1146,26") instead of against relationships ("the gear is inside the expanded header", "the page scrolls if and only if content > clip", "the last row is inside the document"). The same mistake as a test that asserts a specific timestamp.

**Blast radius:** every layout change; the v1.4 native-notch migration will fail the entire hidden suite for non-bugs; the Settings redesign already produced two false-red scroll checks.

**Target design:**
- All coordinates derive from the snapshot: `snapshot.notch.frame`, `snapshot.controls["gear"].frame`, `snapshot.page.clip`, `snapshot.page.document`. No literal `1146`, `680`, `220`, `720`, `500`, `900`.
- Assertions become invariants: `gear.frame` is inside `notch.header` and `hitTest(gear.center) == gear`; `page.scrollable == (document.height > clip.height + 1)`; `if scrollable then scroll(-20) changes offset else offset stays 0`; `settings.frame.size == snapshot.preferred_size`.
- A `DisplayProfile` in the snapshot (10-F10) makes the same scenario run on any screen.

**Estimated effect:** removes ~30 literals and the false-red class; makes the suite portable to the native notch. ~200 lines changed. Migration risk: medium; start by adding the snapshot fields and asserting both the literal and the derived value for one release.

**How to verify:** run the suite on a 1440×900 profile and a 1800×1169 profile with the same build; both pass. Change the Memory pane so it no longer overflows; `settings-scroll` passes (with a "not scrollable" evidence row). Inject a missing gear region; the gear invariant fails.

---

### 10-F17 — A crashed session bricks the harness: stale lock and stale `current-*` pointers

**Severity: P1** (friction: after a crash or SIGKILL, every command refuses until manual cleanup; the soak/gate then look broken).

**Evidence.**
- `VSSession.swift:83-93`: `start` creates `~/Library/Caches/glance-vsession/lock` with `createDirectory(withIntermediateDirectories: false)`; if it exists, it refuses with "another session is active". The `defer` removes it only on a normal return. A SIGKILL, a panic, or a power loss leaves it. There is no PID file, no `flock`, no liveness check.
- `VSCore.swift:46-65`: `loadSession` lists `current-*` files and throws "multiple active sessions" if more than one. `saveSession` writes `current-<id>` and `current`; `stopSession` removes both (`VSSession.swift:246-255`). A crashed run leaves `current-<id>` forever; after two crashes, every `vsessionctl` command without `--session` fails. **READ.**
- `vsession-soak.sh:63-67` checks for a leftover `current` and calls `stop`; it does not clean `current-<id>` or the lock. `test_session_lock.sh` only tests the happy path (start A, start B fails, stop, start C).
- The release gate checks `-s "$HOME/Library/Caches/glance-vsession/current"` (`verify-release-gate.sh:295-298`, `gate-settings.sh:90-93`, `away-bundle.sh:81-84`) and aborts. A stale file from a crashed run blocks every script with an unhelpful message.

**Bug class:** resource leak in the control plane; a crash has a permanent side effect. It is the harness equivalent of a stale PID file.

**Root design cause:** the lock is a directory, not an advisory lock, and identity is a file name, not a live PID + start stamp. The stop path already verifies PID/path/start stamp (`VSSession.swift:230-243`); the lock path should use the same information.

**Blast radius:** developer/agent friction after any crash; the 100-run soak is exactly the workload that crashes. It also makes the "one-command gate" fragile.

**Target design:**
- `flock(LOCK_EX|LOCK_NB)` on a single lock file held for the process lifetime; the kernel releases it on death. Store `{pid, start_stamp, run_dir}` inside; on contention, read it and check `kill(pid,0)` + `proc_pidpath` + start stamp; if dead, take the lock.
- Replace `current-*` with a single `current` JSON `{id, pid, start_stamp, run_dir}` and a `sessions/` index; on load, verify the PID; drop dead entries.
- Add `vsessionctl doctor` that reports and cleans stale state (explicitly, with output).
- Test: SIGKILL a session, then start a new one; SIGKILL twice, then `state` still works.

**Estimated effect:** removes a whole "stuck harness" class; ~60 lines. Migration risk: low.

**How to verify:** the two tests above; a fault-injection test that kills `vsessionctl` between `mkdir` and launch.

---

### 10-F18 — Cursor/button state is passed through files, read on every AppKit query

**Severity: P2** (timing distortion and filesystem churn inside the measured process).

**Evidence.**
- Driver: `VSDriver.writeState` writes `vp.state` with `String.write(toFile:atomically:true)` (temp + rename) on every event (`VSDriver.swift:56-60`), and `post` calls it for every mouse event (`:134-145`). A 20-step hover = 20 writes; a click = 3 more.
- Dylib: `vp_sync_driver_state` `fopen`/`fscanf`/`fclose`s that file (`vp_events.m:56-68`) and is called from `NSEvent.mouseLocation`, `pressedMouseButtons`, `vp_virtual_location`, and every routed event (`:215`, `:300-315`). So every product call to `NSEvent.mouseLocation` (Rune's pointer code calls it per frame) does a filesystem read on the main thread.
- The reason is real: AppKit coalesces `mouseMoved`, so the last dequeued event is not authoritative (REG-173). The fix is a shared-memory seqlock or a Mach message, not a file.
- The dylib also logs every event with `fwrite` + `fflush` under an `NSLock` (`vp_log.m:38-57`); a 100-run soak with route logging writes a lot of small lines on the product's main thread.

**Bug class:** measurement perturbs the measured. It is small in absolute terms (µs per read) but it is on the hot path of the very latency and frame-pacing numbers the gate certifies, and it scales with event count.

**Root design cause:** the driver and the dylib are separate processes with no shared memory; the file was the simplest IPC. The protocol should be a small shared buffer or a socket.

**Blast radius:** reveal latency (103.8 ms p50), first-switch timing (12–17 ms), frame gaps. The harness's own overhead is inside the numbers.

**Target design:** a `mmap`ed `CursorState { seq, x, y, buttons, front_pid }` with a seqlock (write seq odd, write, seq even; reader retries if odd/changed). The driver writes once per event; the dylib reads a few ns. Or a `dispatch_source` on a Mach port with the last state cached. Delete `vp.state` and the `fopen`.
- Buffer the JSONL log (e.g. 64 KB) and flush on a timer/exit, not per line; keep a `--sync-log` for debugging.

**Estimated effect:** removes 2 FS ops per event and 1 FS read per `mouseLocation`; expected <1 ms per reveal, but it removes a systematic bias and a flake source. ~80 lines. Migration risk: low.

**How to verify:** microbenchmark `mouseLocation` before/after (100k calls); run the reveal latency 20× and compare p50/p95; assert no `fopen` in `vp_events.m`.

---

### 10-F19 — The hidden enforcer and the measurement tools perturb the measurement

**Severity: P2** (gate numbers include the harness's own WS round trips and `vmmap`/`footprint` suspensions).

**Evidence.**
- `vp_enforce_hidden` loops over every window and calls `SLSGetWindowLevel`, `SLSSetWindowLevel`, `CGWindowListCopyWindowInfo` per window (`vp_hidden.m:159-187`), on every run-loop pass when dirty (order events) or every 250 ms (`:152-157`), plus a CFRunLoop observer before waiting/timers (`:324-329`). Commit `52e9614`/REG-191 throttled it but did not remove the O(windows) WS calls.
- `vp_raised_level`/`vp_sorted_levels` build arrays and call `CGWindowLevelForKey` inside the ordering funnels (`:111-130`, `:39-47`).
- The gate runs `/usr/bin/vmmap` at baseline/open/tab/close (`main.rs` vmmap closure, ~6264-6288 and ~6390-6400) and `/usr/bin/footprint` per stage and per churn cycle (`verify-release-gate.sh:327-376`, `:212-224`). `vmmap` reads another process's memory and can suspend it; `footprint` is a separate process doing a full task dump. The gate measures open latency while launching these.
- `session_log::log` opens the file, appends, and flushes on every call (`session_log.rs:26-44`); `trace_mark` is called 94 times in `settings_window.rs` and 10 in `pages.rs`, so a Settings open does ~100 open/write/flush cycles on the main thread. The gate's own `open_ms` is measured across that.

**Bug class:** observer effect. The numbers are real but they are the numbers of the instrumented build, not the shipped build.

**Root design cause:** the product does the instrumentation (text logs, WS enforcement) and the gate does the sampling with external tools, both on the critical path. There is no "measure with low overhead, report separately" design.

**Blast radius:** all timing and memory numbers; the gate's ability to see a 1-frame regression when its own overhead is ~1 frame.

**Target design:**
- Move the enforcer to the minimum: enforce on order events only, and verify with one `CGWindowListCopyWindowInfo` for all windows (not per window). Cache the level; compare only when the window's `windowNumber`/order changed.
- Replace `vmmap` with `task_info`/`proc_pid_rusage` in-process (`phys_footprint`, `ledger_tag` graphics) sampled at stage boundaries; keep one external `footprint` as a *post-hoc* cross-check, after the timing window.
- Buffer `session_log` in memory and flush on a timer; keep the trace marks as in-memory ring buffers exposed via the snapshot, not files.
- Report `harness_overhead` in the record (e.g. hidden/visible delta, log bytes) so the reader can judge.

**Estimated effect:** removes the per-window WS calls (10 windows × 4 Hz = 40 calls/s), ~100 file opens per Settings open, and the `vmmap` suspensions. Expected 1–3 ms off `open_ms` and fewer frame-gap transients. ~150 lines. Migration risk: medium; dual-measure for one release.

**How to verify:** compare `open_ms` p50 with the enforcer on/off and with `session_log` buffered; assert the difference is < 1 ms; assert `hide_fixes` still converges to 0 at steady state.

---

### 10-F20 — The focus-check "contrast" is a constant, and the responder is product-written

**Severity: P2** (a fake verification: the WCAG claim cannot fail).

**Evidence.**
- `scripts/vsession-focus-check.py:19-25`: `TOKEN_RATIOS = {"switch": 3.55, "preview": 18.10, "primary": 4.72}`; `:71-72`: `ratio = TOKEN_RATIOS[kind]; ok = changed >= min_diff and ratio >= 3.0 and responder == "1"`. The ratio is a literal, not measured from the image, so `ratio >= 3.0` is always true. The only real checks are a pixel diff count and a `focus-<kind>.ok` file written by the product.
- The PNG diff is real (`ImageChops.difference` over a fixed crop), but the crop rectangles (`:14-18`) are hard-coded for 1440×1000 captures; the current captures are 720×500 or 1100×760 (`settings_window_qa_live.rs`). A size mismatch fails (`:60-64`) but a wrong crop on a different size would silently measure the wrong region.
- `EVIDENCE.md:157-158` reports "green 15/15" and PR #87 reports focus rings "verified"; the contrast numbers are quoted from the product's design tokens, not measured.

**Bug class:** verification theater. The test passes because it compares a constant to itself; a focus ring with 1.1:1 contrast would pass.

**Root design cause:** the check was written to document a known token value, not to measure the rendered result. The responder file is a second product assertion smuggled through the filesystem.

**Blast radius:** accessibility claims (WCAG 2.4.11), the focus-ring regression class (5 Settings fixes), and trust in "verified" language.

**Target design:** measure contrast from the two PNGs: find the ring pixels (diff mask), take the foreground and background colors, compute the WCAG ratio, and assert ≥ 3.0 (and ≥ 4.5 for the text variant). Remove `TOKEN_RATIOS` and the `.ok` file; the pixel diff already proves the state change, and the snapshot (`first_responder`, `focused_control`) proves the responder.

**Estimated effect:** ~40 lines, replaces 3 constants and a side-channel file; makes the claim falsifiable. Migration risk: low (the measured ratios should match the tokens; if not, that is the finding).

**How to verify:** a fixture with a low-contrast ring fails; the current build's measured ratios are printed and compared to the tokens.

---

### 10-F21 — The A/B escape hatch is an unbound JSON file; it can certify timing under load with no tie to the run

**Severity: P2** (a soundness hole in the "honest load verdicts" design).

**Evidence.**
- `vsession-gate-classify.py:154-171` `_ab_evidence` accepts any JSON with `method == "relative-ab"`, `passed == true`, `interleaved` containing `a`, `b`, `c`, and a non-empty `ci`. Nothing binds it to the gate run, the app, the tool, or the metrics. `scripts/vsession-calibration.py:278-296` and `vsession-settings-compare.py:160-171` repeat the same check.
- `apply_ab` (`vsession-calibration.py:319-337`) uses that file to mark a sustained-busy load as passed, to pass hidden timing failures, and to pass a load-flagged summary. So a hand-written `{"method":"relative-ab","passed":true,"interleaved":["a","b","c"],"ci":[0,1]}` turns "INCONCLUSIVE" into "PASS" for timing.
- The A/B producer `vsession-ab.py` reads `rc-*.log`/`pv-*.log` from the gate runner, but the consumer does not require those files or their hashes. The evidence record stores the parsed A/B object (`record.ab_evidence`), not the raw files.

**Bug class:** an unauthenticated override. It is local, not adversarial, but it is the same class as a `--force` flag hidden in a data file: the operator can accidentally (or conveniently) certify noise.

**Root design cause:** the escape hatch was added to handle a real problem (timing under load), but the evidence contract was not extended to bind it: the A/B file is a peer of the gate, not a child of it.

**Blast radius:** timing certification on a busy host; the user's approved ceilings (17 ms/1 drop, 18 ms/3 drops) can be waved through by a file that does not contain those metrics.

**Target design:**
- The A/B producer writes `ab.json` with `{run_id, app_sha, tool_sha, pairs: [{a: metrics, b: metrics}], method, ci, winner}`; the consumer recomputes the statistic from the pairs and requires the same `run_id`/`app_sha`/`tool_sha` as the gate run.
- The calibration record stores the raw `ab.json` hash (like every other evidence file) and `check` re-parses it.
- If no A/B is present, sustained load stays INCONCLUSIVE (exit 75), which is the correct default.

**Estimated effect:** closes the override; ~80 lines across the producer/consumer. Migration risk: low.

**How to verify:** a fake A/B with a different run id is rejected; a real A/B with matching ids passes; a fake with the right shape but wrong metric names is rejected.

---

### 10-F22 — Preflight sampling is coarse, the manifest has always-pass entries, and the tag docs contradict the code

**Severity: P2** (the private-API safety net has holes exactly where the fidelity bugs live).

**Evidence.**
- `vp_preflight.m:74-109` samples a 3×3 grid at 10/50/90% of each window (`for ix in 1,5,9`) and calls it `hidden_not_routable`. A leak in a 10% border strip or a small region is missed. `Scenarios.swift:245-271` uses the same 3×3 for `unroutable`.
- `vp_manifest.m:130-138` adds entries with `ok=YES` unconditionally: `SLSGetWindowTags` ("input-mode"), `mouseAcceptance`, `resizeBand`, `containment`, `hiddenLevel`. Those are exactly the rules that changed most often; the manifest cannot fail on them.
- `vp_manifest.m:121-127` checks `kCGMinimumWindowLevelKey` and `kCGDesktopWindowLevelKey` with one combined `levelsOK`, so a report can say "levels" failed without saying which. Minor.
- Tag contradiction: `vp_route_ws.m:65-79` treats `SLSGetWindowTags` bits as authoritative when `get_tags` is available (always after preflight), returning `IGNORE` on `0x200` and `ACCEPT` on `0x400`. `docs/PRIVATE_APIS.md:53-60` says the bits are "not a stable ignore switch" and that the adapter "decides acceptance from AppKit's `ignoresMouseEvents` … and the rendered pixel alpha, and keeps the tag bits in logs only." `reg_189` only asserts both files contain `0x200`/`0x400`, so the contradiction passes. **READ.**
- `vp_ax.m:137` compares `NSString` identifiers with `==` (pointer equality) in the fuzzy fallback, not `isEqualToString:`. Exact identifiers are handled earlier, so `ax-find` on an id works; a label-only match can fail to return the view. **READ.**
- `vp_commands.m:71` reports `"monitors": @(0)` although `vp_monitors_count()` exists. A false field in `state`.

**Bug class:** checks that cannot fail; docs that disagree with code; a safety net with holes. It is the same pattern as the source-grep tests: the appearance of verification.

**Root design cause:** the manifest is a hand-written table of "things we measured", with no requirement that each entry be *falsifiable* (an expected value that can differ). The tag rule was measured twice with different conclusions and both were kept.

**Blast radius:** hidden leak detection (safety), mouse acceptance (routing), and the manifest's credibility. The tag rule is on the routing hot path.

**Target design:**
- Manifest entries carry an expected value and a live probe: for tags, measure and compare; for containment/resize, run the pure test in preflight; for the hidden band, measure the stack and compare. Delete entries that cannot fail.
- Fix the tag rule to match the doc (or the doc to match the code) and add a test that a window with `ignoresMouseEvents=YES` is not routed; a window with `isOpaque=NO` and a transparent pixel is not routed.
- Dense leak sampling: sample every 8 px along the window perimeter and a 16×16 grid inside, or use `SLSFindWindowAndOwner` at the *published region* corners and center. Cost: ~100 WS calls once per preflight, negligible.
- Fix `vp_ax.m:137` to `isEqualToString:`; fix `monitors` to `vp_monitors_count()`.

**Estimated effect:** makes preflight able to catch the next tag/level change; ~50 lines. Migration risk: low, but the tag fix may change routing on some windows — test it in visible mode first.

**How to verify:** a probe window that ignores the mouse is not routed; a transparent per-pixel point is not routed; a leak window placed at a 5% inset is detected; the manifest reports a mismatch when a selector encoding changes.

---

### 10-F23 — 96 env vars, 51 `qa_` functions and a 2,650-line gate harness live in the shipped product

**Severity: P2** (the product is the test rig; a large test-only surface is compiled into the app and can drift).

**Evidence.**
- **96 distinct `GLANCE_*` names** in `crates/` (`grep -rhoE 'GLANCE_[A-Z0-9_]+' crates | sort -u | wc -l`); 121 env reads. Many are harness/gate/QA: `GLANCE_GATE_MODE`, `GLANCE_GATE_OPEN_MB`, `GLANCE_GATE_CLOSE_MB`, `GLANCE_SETTINGS_QA_*`, `GLANCE_SOAK_*`, `GLANCE_PACING_PROBE*`, `GLANCE_WAKE_TRACE`, `GLANCE_FOCUS_PROBE`, `GLANCE_SETTINGS_ORIGIN`, `GLANCE_REAL_INPUT_*`, `GLANCE_V*` (dylib). **MEASURED.**
- **51 `pub fn qa_*`** in `settings_window.rs` (`grep -c '^pub fn qa_'`), 65 `fn qa_*` including private; ~1,227 lines (brace-counted). Plus `gate.rs` 740 lines and `spawn_release_gate` (main.rs:4765-5991) + `spawn_gate_settings_harness` (5992-7023) + `spawn_focus_ab_harness` (7024-…) ≈ 2,650 lines. **MEASURED/estimated.**
- `trace_mark` is called 94 times in `settings_window.rs`, 10 in `pages.rs`, 6 in `gate.rs`; `gate::` has 115 references in `settings_window.rs`. The mark names are strings, consumed by `gate.rs` and printed.
- `qa_harness_enabled()` (`settings_window.rs:249-252`) is true if `--glance-harness=` is present *or* `GLANCE_SETTINGS_QA_DIR` is set; the placement and tray hooks check it (`reg_189` asserts this). The harness also uses `--glance-harness=release-gate`, `gate-settings`, `focus-ab`, `soak`, `real-input`, `live-e2e`, `pacing`, `cold-open`, `settings-soak` — nine entry modes.
- The product's `main.rs` has 89 `GLANCE_*` occurrences and 26 `harness_active`/`harness_name` uses; the release-gate logic is ~2,650 lines inside the app, not in a separate crate.

**Bug class:** test/production coupling. A QA hook can change product behaviour; a gate-only env var can be set in production (the data-root guard catches only one); the shipped binary carries the whole rig. It also makes the app's `main.rs` (7,279 lines) the god file the brief already flags.

**Root design cause:** the harness was built by adding hooks to the product rather than by defining a product API. Each new check added a `qa_` function, an env var, or a `GATE_*` print; nothing was ever deleted.

**Blast radius:** compile time/binary size (small), code comprehension, the risk that a hook fires outside a harness, and the "shipped code is the tested code" question. The `--glance-harness=` gate and `enforce_harness_data_isolation` (main.rs:1181-1205) mitigate the worst case but do not remove the surface.

**Target design:** one `harness` module in a separate crate (`glance-harness`) with a single `#[cfg(feature = "harness")]` or a runtime-checked `Harness` struct, exposing `snapshot`, `act`, `wait` (10-F24). Delete `qa_*` free functions, `GATE_*` prints, and all behavioural env vars except `GLANCE_DATA_DIR` and `GLANCE_HARNESS_SOCKET`. Keep `--glance-harness` as the only mode flag. The release gate becomes a client of the protocol; it no longer needs the app to print anything.

**Estimated effect:** deletes ~2,000 product lines (gate.rs printing, GATE sections, 51 qa_ fns) and ~60 env vars; the app shrinks and the harness surface becomes one interface. Migration risk: high (it is a refactor of the gate and the Settings QA paths); do it module by module behind the protocol.

**How to verify:** `grep -c 'GLANCE_' crates/glance-app/src/main.rs` drops to <10; `grep -c '^pub fn qa_' settings_window.rs` = 0; the gate passes using only `snapshot`/`act`; a production build with the harness feature off has no harness code.

---

### 10-F24 — Evidence is heavy, unindexed and not reproducible; the structured channel is thrown away

**Severity: P2** (the audit trail cannot answer "which build produced this number?"; 40k lines of logs cost review time and git weight).

**Evidence.**
- 99 evidence files, 39,654 lines, 1.53 MB; 35 `docs/gate-*` files, 2,036 lines, 646 KB. 21 of the docs files are `gate-latency-final*.txt` with no commit/date/display header (first line `GATE start pid=…`). **MEASURED.**
- The five `v133-*` evidence directories are five attempts at the same release, each with a README, gate log, soak, identity JSON, calibration attempt. The READMEs are excellent prose, but the logs are raw `GATE_*`/`REAL_*` text and the verdicts are in prose, not data.
- No `vp.jsonl` (the dylib's structured log) is committed (`find evidence -name 'vp*'` → none), so the route/dequeue/hide-fix decisions cannot be re-examined. The scenario JSON is present (`oldscroll-*.json`, `final-*-gate.log` tails), but the run directory is not.
- Run directories accumulate in `~/Library/Caches/glance-vsession/runs/` with no retention: each `hidden-flow` writes 12+ PNGs plus `app.log`/`vp.jsonl`; a 100-run soak writes hundreds of directories. `vsession-soak.sh` keeps them in `/tmp/opencode/…`, which is wiped on reboot (the notes' first line warns about this).
- The calibration record stores hashed copies of 8 evidence files (good), but the record itself is a local JSON in a gitignored directory (`tools/vsession/calibration/.gitignore` `*.json`), so a release's calibration is not in the repo. The PR quotes the hash; the artifact is on one Mac.

**Bug class:** evidence that cannot be reproduced or queried. The audit is prose plus raw logs; a reviewer cannot diff two runs mechanically.

**Root design cause:** the evidence format is whatever the gate printed. There is no schema, no run manifest, no retention policy, and no link from a release tag to a record.

**Blast radius:** release review, postmortems, the user's trust in the numbers. It also makes the repo heavier (2.2 MB of logs, growing every release).

**Target design:**
- `run.json` (schema v1) + `manifest.json` (hashes of every artifact) + `artifacts/` (PNGs, `vp.jsonl.gz`). The README is generated from `run.json`.
- `docs/gate-*` dumps are deleted from the repo; keep the last N runs in `dist/evidence/` or an external artifact store, linked from the release notes by hash.
- Retention: keep the last 3 runs per tier + any failure, prune the rest; the release record is kept forever.
- `gate show <run.json>` renders the human table; `gate diff <a> <b>` compares checks/metrics.

**Estimated effect:** −39k lines / −1.5 MB from the repo; evidence becomes queryable; review time per release drops from hours to minutes. Migration: archive the existing `docs/gate-*` and `evidence/` under a `history/` folder, then delete.

**How to verify:** `gate show` on a synthetic run; a schema validation test; a `diff` test that detects one changed check; a retention test.

---

### 10-F25 — Duplicated defaults and magic numbers across the harness (19 fixed-app paths, 4 tag copies, 4 ceiling tables, 4 tier places)

**Severity: P2** (every copy is a place to drift; several already have).

**Evidence.**
- **19** references to `~/dev/glance-v13/t84` across 15 files (`grep -rn "glance-v13/t84" scripts tools/vsession`), including `vsession-mac-gate.sh:24-27`, `vsession-soak.sh:12`, `vsession-fidelity.py:38`, `vsession-visible-oracle.py:34`, `vsession-peer-tie.py:40`, `vsession-hidden-consistency.sh:11`, `vsession-final-calibration.sh:8-9`, and 9 test files. The app default is one worktree name (`t84`); a new worktree means editing 19 places or setting `VSESSION_FIXED` everywhere. **MEASURED.**
- **55** hard-coded `~/dev/glance-v13` paths total; `VSSession.swift:61-69` refuses any app outside `~/dev/glance-v13`, so the harness cannot run from a normal checkout (`~/dev/glance`).
- **4 copies of the event tag magic:** `dylib/include/vp_tags.h`, `VSDriver.swift:15-19`, `real_input_gate.swift:19`, `user_input.swift:15-20` (plus two consumers that read the header constants, `vp_monitors.m` and `vp_events.m`). A new tag means editing 4 files.
- **4 ceiling tables:** `main.rs:6951-6962` (28/24.4), `vsession-calibration.py:45-48` (28/24.4), `vsession-away-bundle.sh:299-302` (28/24.4), `verify-release-gate.sh:499-504` (22/18/30/46/55/30). The brief's approved table is deep 18 / warm 22 / compact 30 / expanded 46 / Settings 28/24.4; the release-gate table uses 55 open / 30 closed for Settings, i.e. 27 MB looser than the user-approved numbers.
- **3 tier vocabularies:** `docs/regressions.md` Tier column (`headless`, `hidden`, `visible`, `real-cursor`, `real-display-perf`), `regression_guards.rs` (validates the column), `TIERS.md` (hidden/visible/real), and the gate comments (`verify-release-gate.sh:113-118`).
- **3 session/current mechanisms:** `current`, `current-<id>`, `lock` (10-F17).
- **3 canary identity sources:** `canaries/identity.json`, `vsession-mac-gate.sh:31-40`, `test_canary_identity.sh`.

**Bug class:** config drift. Several copies already disagree (Settings ceiling 55 vs 28; calibration README vs check; tag docs vs code). Every disagreement is a latent false pass/fail.

**Root design cause:** no single source of truth for run configuration. Bash scripts use env vars with defaults; Python uses constants; Swift uses literals; the product uses env reads.

**Blast radius:** every gate run; the approved ceilings are a user contract and the release gate uses looser ones.

**Target design:** one `harness.toml` (or a Swift `HarnessConfig` struct) with `repo_root`, `app_path`, `canaries`, `ceilings`, `tags`, `tiers`; the orchestrator loads it and passes values explicitly. The product reads ceilings from the same file in the release-gate mode (or the orchestrator passes them in the request). Delete the 19 defaults, the 4 tables, the 5 tag copies (generate the Swift/dylib constants from one header), and the 3 tier enums (one enum, one string).

**Estimated effect:** removes ~80 literal sites; makes the approved ceiling table executable. ~1 file + a loader. Migration risk: low.

**How to verify:** `grep -rn "glance-v13/t84"` = 0; `grep -rn "28.0"` in scripts = 1; a test that every ceiling in `harness.toml` matches the brief's approved table.

---

### 10-F26 — Stale and contradictory documentation is part of the interface

**Severity: P3** (operators read the docs; they lie in small ways that cost time).

**Evidence.**
- `tools/vsession/README.md:113-115` says the activation scenario uses `setup_direct_menu_action`; `Scenarios.swift:29` `scenarioSetupDirect` is empty and no scenario uses it. **READ.**
- ADR 0005:32-36 says the scenario runner uses "typed enums/structs with black-box observers … rather than product-log greps"; `Scenarios.swift:301-312` greps `app.log` for `source=regions` and `:198` greps a frame string; `real_input_gate.swift` greps `GlanceDev.log` and `GlanceDev-targets.log` throughout.
- `calibration/README.md:5-7` says macOS build + tool hash; `check` also binds app commit/code (10-F2).
- `TIERS.md:38-41` says hidden timing is "reported and remains a visible/real-tier assertion"; `vsession-fidelity.py:369-378` only prints a note and returns 0 for timing differences (unless the visible reference itself is slow), so hidden timing is not an assertion anywhere.
- `vsession-fidelity.sh` says "Requires HIDIdleTime > 600 s" (`:5-6`); `fidelity.py` does not enforce it (10-F7).
- `notes/virtual-session.md:40-42` says REG-154 "does NOT reproduce with real-equivalent delivery … very likely an in-process-harness artefact"; `EVIDENCE.md` and PR #87 later reclassify it as a confirmation (real clicks toggle 6/6). The note is stale; the evidence is newer.
- `AGENTS.md` says the Rust prune "always keeps … the current Rune checkout"; the script cannot (10-F5).

**Bug class:** documentation drift in the operator interface. It causes wrong commands, wrong expectations, and wasted debugging.

**Root design cause:** docs are prose, not generated from the code; no test checks the examples.

**Blast radius:** operator time; the audit's own confusion. Low severity, easy fix.

**Target design:** generate the CLI reference and the tier/ceiling tables from `harness.toml`; keep one README per directory with tested examples; delete the duplicate prose in `EVIDENCE.md`/`TIERS.md`/`README.md` (one source, links). Add a `docs` test that every `$S <scenario>` example names a real scenario and every env var exists.

**Estimated effect:** ~200 lines of docs deleted/merged; fewer wrong turns. Migration risk: none.

**How to verify:** a doc test that extracts fenced commands and checks the binaries/subcommands exist.

---

## 3. Hand-maintained invariants inventory

| Invariant | Places that must agree | What breaks when they don't | How to make it structural |
|---|---|---|---|
| Settings control list: id, label, kind, focus-chain position, divider, callback | `crates/glance-macos/src/settings_window/pages.rs` builder (per page), `settings_window.rs:5682-5683` id list, `real_input_gate.swift` `targets.controls` ids (`auto-switch`, `display`, `motion-speed`, `motion-preview`), `Scenarios.swift` `toggleInfo`/`settingsMemoryPoint` ids, the AX dump | A control exists but is not clickable/findable; the gate clicks nothing and reports a false pass, or the real gate says `ctl missing` | Declarative `Row`/`Pane` list is the single source; snapshot exposes it; the gate derives ids from the snapshot |
| Page layout: row order, heights, spacings, document height, clip | `pages.rs` (frames), `settings_window.rs` (page scroll/size), `gate_layout_audit` expectations, `Scenarios.settingsPageScroll` thresholds | Clipping, overlap, empty bands, scroll that cannot move (10-F9/F16) | Layout invariant (10-F9) asserted after every pass; no literal heights |
| Tier vocabulary | `docs/regressions.md` Tier column, `regression_guards.rs` validator, `TIERS.md`, `verify-release-gate.sh:113-118` comments | A ledger row claims a tier the gate does not run; a row is "covered" by a comment | One enum in `harness.toml`; generate the ledger column check from it |
| Memory ceilings | `main.rs:6951-6962`, `vsession-calibration.py:45-48`, `vsession-away-bundle.sh:299-302`, `verify-release-gate.sh:499-504` | The gate certifies 55 MB where the user approved 28 MB; a leaked 30 MB passes | One `Ceilings` table read by all; test it against the approved brief |
| Hidden/visible memory offset assumption (~14 MB) | `#86`, `vsession-settings-compare.py:118-124` (+10 MB), `vsession-calibration.py:171-183` (filter), `verify-release-gate.sh:508-513` (defer) | A hidden-only leak is invisible; a visible regression is excused (10-F4) | Per-stage delta invariants + a measured offset metric with a bound; no constant |
| Calibration key | `calibration/README.md`, `vsession-calibration.py:21-27` (tool paths), `:87-88` (path), `:393-418` (check), `verify-release-gate.sh:84-90` (app args), `test_calibration.py` | Every app build/comment edit forces a recalibration; a scenario change does not (10-F2) | Key = macOS + hardware/display + compiled dylib/orchestrator + protocol; app is provenance |
| Rune revision to keep | `Cargo.lock:2127`, `prune-rust-artifacts.sh:148-153` (looks in `integration/`), `install-macos-prune-rust.sh:45-60`, `AGENTS.md` | The pinned checkout is deleted after 30 days (10-F5) | Parse the root `Cargo.lock`; refuse if absent; keep by rev prefix |
| Fixed app / repo root | 19 `~/dev/glance-v13/t84` defaults, `VSSession.swift:61-69`, 9 test files, `vsession-final-calibration.sh:8-9` | A new worktree runs stale binaries or refuses to start (10-F25) | One `repo_root`/`app_path` in `harness.toml`, resolved from the script location |
| Event tags (`GLNL/GLNG/GLNR/GLNH`) | `vp_tags.h`, `VSDriver.swift:15-19`, `real_input_gate.swift:19`, `user_input.swift:15-20`, `vp_monitors.m`, `vp_events.m` | A new tag is not dropped by the monitor/detector; a real event leaks through (safety) | One generated header/constant; the detector imports it |
| Private API manifest | `vp_manifest.m:28-54`, `docs/PRIVATE_APIS.md`, `docs/ACTIVATION.md`, `reg_189` string test | A macOS update changes an encoding; the hook silently skips or corrupts (10-F22) | One manifest data file; generated docs; a live probe per entry |
| Mouse-acceptance rule | `vp_route.c:24-54` (tag bits), `vp_route_ws.m:65-79` (tags authoritative), `PRIVATE_APIS.md:53-60` (tags not stable), `reg_189` (both strings) | Routing disagrees with WindowServer; a click falls through or hits the wrong window (10-F22) | One measured rule, one probe, one test; docs generated |
| Hidden band base/rank | `vp_route.h:VP_HIDDEN_BAND`, `vp_route_hidden_base`, `vp_hidden_band_fits` (+7), `test_route.c:197-203` (16 ranks), fixture note (≤8) | A window lands on/above the wallpaper (visible to the user — safety) or is not routable | One `HiddenBand` type with `base`, `rank_count`, `fits(stack)`; preflight asserts it |
| Status item identity | `vp_status.m` (captures the item), `openSettingsViaStatusMenu`, `statusItemEnvironment`, `hiddenMenuEnvironment` (Scenarios.swift:439-455) | A hidden status item is reported as an environment limit and the path is not exercised (10-F13/F16) | Snapshot exposes `status_item { frame, visible, menu_window }`; the scenario asserts the real path or fails |
| Canary identity | `canaries/identity.json`, `vsession-mac-gate.sh:31-40`, `test_canary_identity.sh`, the on-disk apps | A canary is replaced by the fixed app; the negative test passes for the wrong reason | Identity check in the orchestrator, one JSON, hashes regenerated by the builder |
| Session lock/current | `lock` dir, `current`, `current-<id>`, `VSCore.swift:46-65`, `VSSession.swift:83-93, 246-255` | A crash bricks the harness (10-F17) | `flock` + PID/start-stamp; one `current.json`; `doctor` |
| Safety rules (no user app/display/focus) | `notes/README.md:49-89`, `reg_170` line regex, `vsession-final-calibration.sh:18-27`, `pkill` sites | The harness touches a user app; the guard passes on a refactor (10-F13) | One `AwaySession` module; structural test of the module boundary |
| Gate check ids / `GATE_*` grammar | 9 scripts, 72 parse sites, the product's print sites, the calibration `REQUIRED_CHECKS`, the compare prefixes | A format change or a new check silently reclassifies (10-F15) | One `run.json` schema; typed check ids; one parser |
| `--final` semantics | `verify-release-gate.sh:63-138`, `vsession-final-calibration.sh:39-56`, PR #87 prose, `#86` | The gate re-runs the ceremony and fails; the release ships red (10-F1/F3) | `ReleaseRun` state machine + `Certified` token |

---

## 4. State inventory

| State | Owner | Where duplicated/derived | Invalidation story | Risk |
|---|---|---|---|---|
| Virtual cursor | Driver (`VSDriver.cursor`) | `cursor` file, `vp.state`, `gVP.location`, `NSEvent.mouseLocation`, AppKit's real cursor | Driver writes on every event; dylib rereads on every query | Coalescing (REG-173); FS churn (10-F18) |
| Virtual buttons | Driver (`virtualButtons`) | `vp.state`, `gVP.buttons`, `NSEvent.pressedMouseButtons` | Same write | A missed up leaves a stuck button; `state` can disagree with the event stream |
| Front app | Real `NSWorkspace` | `gVP.other_front`, product `focus::SESSION`, `VSESSION_BASELINE_FRONT_*`, scenario `startFront*`, `peer-tie` `front_pid` | `resign`/`grant` commands; per-run baseline | Not hermetic (10-F10); user switching apps causes false failures |
| Window level | AppKit `window.level` | `_level` ivar (swapped), `gIntendedLevels` side table, WS level, `raised_base`, `hidden_base`, log text | `vp_intended_level`; `vp_hidden_set_enabled(NO)` restores | The side table can be stale; a level read inside the band is ambiguous; 10 fixes |
| Window visibility | AppKit `isVisible` | WS on-screen list, `vp_window_is_onscreen`, `occlusionState` (overridden), `state.windows[].onscreen` | Queried per route/state | The on-screen list omits hidden windows by construction; two different "visible" meanings |
| Page geometry | Settings layout | Real frame, `GlanceDev-targets.log`, in-process AX frames, `state.windows[].frame` string, hard-coded points | Layout pass; `write_real_input_targets` rewrites the file | Five copies, three coordinate spaces (AppKit bottom-left, WS top-left, window-local) |
| Page scroll | `NSScrollView` | `scroll-state` (in-process), `GlanceDev.log` `scroll_chain`, AX scrollbar, `settingsPageScroll()` | Each scroll event | Hidden retained panes were probed (REG-…); a stale pane reads 0 |
| Focus/key | AppKit `NSApp`/`NSWindow` | `gVP.active`, `gKeyWindow`, `gMainWindow`, product `focus::SESSION`, `state.key_window`, `GlanceDev.log key_window=1/0` | `vp_focus_set_active`/`makeKey`/`orderOut`; double notifications (10-F14) | Duplicate callbacks; log lines parsed by the real gate |
| Clipboard | `NSPasteboard.generalPasteboard` | Private named pasteboard (`vp_pasteboard`) | `private-paste` command | The swizzle returns the private board only after it is set; before that, the real board |
| Memory ceilings | Product + calibration + away bundle + shell | 4 tables (10-F25) | None (copied) | Certifies the wrong number |
| Calibration record | `vsession-calibration.py` | JSON + `.d/` evidence copies + README + test expectations | `check` re-hashes | App-bound key (10-F2) |
| Session identity | `session.json`, `current`, `current-<id>`, `lock/id` | 4 files | `stop` removes; crash leaves | Bricks the harness (10-F17) |
| Gate verdict | Shell exit code + `GATE_SUMMARY` text + prose README | 3 places | None | No `Certified` token (10-F1) |
| Evidence | Run dir + `tools/vsession/evidence` + `docs/gate-*` | 3 copies (run dir, committed, PR prose) | Manual | Not reproducible (10-F24) |
| Display/space | Real `NSScreen`/Space | `firstObject` assumptions, `settings_window_qa_live` synthetic geometry | Never | Multi-display unsupported (10-F10) |
| Tier membership | `docs/regressions.md`, `TIERS.md`, gate comments | 3 | Manual | A row claims a tier the gate doesn't run (10-F25) |

---

## 5. Performance & memory notes for this area

**Inside the product (harness overhead, measured or inferred):**

| Cost | Where | Magnitude | Effect |
|---|---|---|---|
| File read per `mouseLocation`/`pressedMouseButtons` | `vp_events.m:56-68`, `:299-315` | `fopen`+`fscanf`+`fclose` per call; Rune calls it per frame/event | µs per call, but on the 120 fps path; 2 FS ops per routed event (driver write + dylib read) |
| Hidden enforcer | `vp_hidden.m:152-189` | O(windows) `SLSGetWindowLevel` + `SLSSetWindowLevel` + `CGWindowListCopyWindowInfo`; 4 Hz + order events | ~40 WS calls/s with 10 windows; main-thread jitter during animation; `hide_fixes` can reach thousands |
| Occlusion override | `vp_hidden.m:19-26` | One method swizzle | Prevents the product's occluded-release path → persistent +18–21 MB (10-F4) |
| View-cache alpha | `vp_route_ws.m:81-102` | Full-window `bitmapImageRepForCachingDisplayInRect` + `cacheDisplayInRect` on a per-pixel route miss | 720×500@2x ≈ 5.8 MB, 680×220@2x ≈ 2.4 MB per call; allocator churn |
| Own-window capture | `vp_capture.m:35-89` | Full-window bitmap + PNG per visible window per `capture` | 12 captures in hidden-flow; ~10–30 MB transient per capture; `captureSettledNotch` does 2× per attempt, up to 6 attempts |
| Session log | `session_log.rs:26-44` | Open+append+flush per line, main thread; 94 `trace_mark` + 10 in pages per Settings open | ~100 file opens per open; adds to `open_ms` |
| Gate instrumentation | `gate.rs` CADisplayLink, `trace_mark` ring buffers, `vmmap`/`footprint` | CADisplayLink at 120 Hz; `vmmap` at 4 stages; `footprint` per stage/cycle | `vmmap` suspends the target; `footprint` is a separate process; timing skew |
| Dylib log | `vp_log.m:38-57` | `fwrite` + `fflush` per event under an `NSLock` | Small but on the hot path; a 100-run soak can write hundreds of MB to the run dir |

**Measured memory facts (visible):** deep 11.91, compact 18.72, expanded 28.24, Settings 26.33 open / 22.72 closed, startup high-water 66.58 MB (brief). `docs/gate-ca-final.txt`: baseline 12.41, open 27.84, close10 23.41. The hidden delta is 18.2/21.4 MB (10-F4), which is of the same order as the product's entire Settings footprint — a harness that adds more memory than the feature it measures.

**Throughput/friction:**

| Stage | Estimated time | Evidence |
|---|---:|---|
| Build dylib + ctl + scenario | 30–60 s | `vsession-mac-gate.sh:44-48`; Swift compile of 5 files |
| Route unit tests | <1 s | 66 checks (`gate-reg157-2026-12-04.txt:12`) |
| Hidden all-vs-minimal consistency | ~12 s | 2 sessions × 5 s sleep + hover + captures |
| 28 hidden scenario launches | 5–8 min | 28 × 10–20 s; hidden-flow alone has 3 settle captures + Settings + tab + Esc + rehover |
| Soak-lite 10 chains | 5–7 min | 10 × 4 scenarios in one session, 420 checks |
| Away bundle | 20–35 min | 180–600 s quiet + 225-point oracle + peer + fidelity + 10 real runs + REG-154 6 runs + 2 Settings gates |
| Release memory gate (14 stages) | 8–12 min | 14 s settle × stages + 10-cycle churn + 12 `footprint` calls |
| **`--final` total** | **45–65 min** | sum; the PR target is ≤25 min |

**Manual steps today (counted from the scripts):** (1) ensure the user is away and approves in chat; (2) pass a token string; (3) quit the production Glance (or let the wrapper do it); (4) wait for a quiet window (180–600 s); (5) retry on any user input; (6) ensure no current session/stale lock; (7) ensure Settings + peer free region; (8) run the away bundle; (9) run `--final` (which re-runs 8); (10) verify the record/tag; (11) prune artifacts. **11 steps, 3 of which are "try again".**

**Storage:** `~/Library/Caches/glance-vsession/runs/` grows per run (app.log + vp.jsonl + captures); no retention. `tools/vsession/evidence` + `docs/gate-*` = 2.2 MB in git and 41.7k lines. `/tmp/opencode` is wiped on reboot, which is where the soak output lives (`vsession-soak.sh:15`).

---

## 6. Testability & observability

**What can be tested without the real OS today:**
- The pure routing model on Linux (`dylib/tests/test_route.c`, 66 checks) — the one genuinely portable piece.
- The pixel-route decision (`tests/test_pixel_route.c`).
- The calibration parser, app identity, load classifier (`test_calibration.py`, `test_app_identity.py`, `test_load_classify.py`) — pure Python with fixtures.
- The safety attribution pure function (`scenario/Sources/Scenarios.swift:52-95`, `safety-self-test`).
- The soak failure propagation with fake ctl/scenario (`test_soak_exit.sh`).
- 13 of 21 harness tests are **source greps**, not behaviour: they cannot be run against a refactor and cannot fail on a logic bug (10-F13/F22).

**What cannot be tested without the real OS:**
- WindowServer routing/occlusion/levels (the oracle needs a real WS).
- AppKit focus/key/main/tracking/status menu (the virtual session needs a real app).
- Real HID click/level/focus (the real gate needs an away window and Accessibility).
- Multi-display, Spaces, Stage Manager, screen lock, display sleep.
- Calendar/Reminders TCC, MediaRemote, browser media, AirDrop/Quick Look/drag.
- The shipped production bundle (the harness refuses it).

**Where the seam is missing:** the product has no typed runtime state to assert against. The only ways in are (a) `qa_*` functions (51, ad hoc), (b) text logs (`.dev` only), (c) AX/AppKit object graphs (fragile, coordinate-space soup), (d) WindowServer (external, real). There is no `snapshot()` that says "these are my windows, rows, controls, focus, memory, and here is what I intended". That is why the harness reverse-engineers, and why the clipping bug is invisible.

**Blind spots, explicitly (what no current tier can see):**
1. **Content completeness and layout truncation** inside any window — missing rows, clipped pages, empty bands, overlapping controls (10-F8/F9).
2. **Occlusion, ordering, and activation failures** in hidden mode — the override makes every window "visible" (10-F11).
3. **Multi-display, Retina scale, Spaces, Stage Manager, screen lock/sleep** — every conversion uses the primary screen; the harness never changes Space (10-F10).
4. **Real HID event shape and timing** — the driver interpolates 20 steps at 16 ms, a click is 60/60 ms, there is no trackpad momentum/precision/double-click timing (10-F16).
5. **Drag/drop, right-click/context menus, text/IME, global hotkey at the Carbon tier** — declared real-tier-only in `TIERS.md`, so the default gate never exercises them.
6. **Real product data**: Calendar/Reminders, MediaRemote, browser media, artwork, battery, network, first-run/upgrade/corrupt config.
7. **The shipped bundle**: TCC/LaunchServices/identity, and the production Settings path (no logs) (10-F12).
8. **Long-session and fragmentation behaviour** — the soak is minutes, the user's session is days; the 50 MB malloc floor (#63/#64) is not an invariant.
9. **Other apps' UI**: menu-bar overflow, notifications, Control Center, a real status menu (only a synthetic routed click), AirDrop/Quick Look panels.
10. **Accessibility clients** (VoiceOver, full keyboard navigation) — one Tab assertion, no AX tree contract.

**What a user bug report would let us diagnose today:**
- `Glance.log` (production): Calendar/TCC only; **nothing about Settings** (`session_log.rs:11-35` is `.dev`-only). The user's own report confirms it.
- No memory/geometry/focus snapshot in production. No way to ask the running app "what is your page document height / last row / first responder?".
- The harness evidence is not on the user's Mac and is not reproducible from the release tag (the calibration record is gitignored).
- The only diagnostic artifact a user can produce is a screenshot; the harness has no code to ingest one or compare it.

**Minimal observability to add (one module, ~150 lines):**
1. A production `SIGUSR2`/menu "Copy diagnostics" that writes a one-shot JSON snapshot (10-F12): `{version, commit, windows[], settings{open, frame, pane, document, rows[], controls[], first_responder}, memory, focus, display}`.
2. A bounded ring buffer in `Glance.log` for Settings lifecycle (open/close/pane/scroll/focus), always on in production (2 MB cap).
3. The harness's `snapshot` protocol (10-F24) reuses the same struct, so a user's snapshot and a gate snapshot are the same schema.

---

## 7. Target architecture for this area

### 7.1 Principles

1. **One seam.** The product exposes one typed `snapshot`/`act`/`wait` protocol; the harness never reads logs, AX trees or `qa_*` functions.
2. **One orchestrator.** Swift, one binary, one config. Bash remains only for build/package (product) and a 5-line `gate` wrapper.
3. **Invariants, not scripts.** Every step ends with the same cheap checks (geometry, visibility, focus, memory slope, liveness). A scenario is data (steps + required paths + expected state), not code.
4. **The environment is part of the record.** Records bind to macOS/hardware/display/tool binaries/protocol, never to the app binary.
5. **Hidden is functional; visible is authoritative for pixels/memory/timing.** State that in the schema, not in prose.
6. **Safety is a module boundary**, not a source regex.
7. **The gate produces a token, not a paragraph.**

### 7.2 The product↔harness seam (the one narrow interface)

```
// crate glance-harness (compiled into the app; inert unless --harness is present)
pub enum Request {
    Snapshot,
    Act(Action),
    Wait { predicate: Predicate, timeout_ms: u32 },
}
pub struct Snapshot {
    pub version: u32, pub commit: String, pub mode: Mode,       // Hidden|Visible|Real|ReleaseGate
    pub display: DisplayProfile,                                // screens, scales, safe areas
    pub workspace: Workspace,                                   // front_pid, front_bundle, space
    pub windows: Vec<WindowState>,                              // id, class, frame, level, visible, onscreen, occlusion, key, main, alpha
    pub focus: FocusState,                                      // active, key, main, first_responder, notifications{became,resigned}
    pub settings: Option<SettingsState>,                        // frame, pane, page{title, clip, document, rows[], controls[]}, scroll
    pub notch: Option<NotchState>,                              // frame, phase, regions[], header{gear}, media{...}
    pub status_item: Option<StatusItemState>,                   // frame, visible, menu_window
    pub memory: MemoryState,                                    // phys, resident, owned_graphics, malloc_small, fds
    pub metrics: Metrics,                                       // open_ms, frame_gaps, tick_gaps, cpu, presents, wakes
    pub violations: Vec<Violation>,                             // invariant results from the last act
}
pub enum Action {
    Hover(Point), Click(ControlId), Key(Key), Scroll(ControlId, i32),
    ShowPane(PaneId), Resize(Size), Activate, Resign, Grant, OrderOut(WindowId),
    WaitFor(Predicate), Capture(CaptureSpec),
}
pub struct Violation { pub code: ViolationCode, pub detail: serde_json::Value }
```

Transport: `--harness=<mode> --harness-socket=<path>` (two args). One line-delimited JSON request/response. The app serves it on a dedicated queue and marshals `act` to the main thread with a timeout; `snapshot` is produced on the main thread. The socket is created with mode 600 and removed on exit. The only env vars the harness sets are `GLANCE_DATA_DIR`, `GLANCE_HARNESS_SOCKET`, `DYLD_INSERT_LIBRARIES`.

What this replaces:
- 51 `qa_*` functions → `snapshot` + `act` (the functions become private implementation).
- 96 env vars → a `Request` with an options struct; the 9 `--glance-harness=` names collapse to `mode`.
- All `GATE_*` prints → `Snapshot.metrics` + `Violation`s.
- `GlanceDev-targets.log`, `GlanceDev.log` parsing → `SettingsState`.
- AX walks for control frames → `SettingsState.controls`.
- `glance-macos/src/settings_window/gate.rs` (740 lines) → ~200 lines of snapshot serialization + metrics.
- `spawn_release_gate` / `spawn_gate_settings_harness` (2,650 lines) → a driver loop (~300 lines) in the new module.
- `session_log` → a bounded ring buffer for humans (no parser).

### 7.3 The orchestrator (one language)

```
gate/
  main.swift            CLI: hidden | visible | real | final | recalibrate | doctor | show | diff
  Config.swift          harness.toml: repo root, app path, canaries, ceilings, tiers
  Session.swift         start/stop, flock, identity, data root, dylib copy
  Protocol.swift        typed client for snapshot/act/wait
  Invariants.swift      geometry, visibility, focus, memory, liveness
  Scenarios.swift       declarative: [Step], requiredPaths, expected
  Explore.swift         seeded model-based walk
  Record.swift          run.json + manifest + hashes
  Render.swift          human table from run.json
```

- **No log parsing.** Every assertion reads `Snapshot`.
- **No fixed coordinates.** Everything derives from `Snapshot` (10-F16).
- **One config.** `harness.toml` (10-F25).
- **One record.** `run.json` + `manifest.json` (10-F24).
- **One exit code.** 0 = all required checks pass; 75 = inconclusive (load); 65 = calibration required; 64 = usage; 1 = failure. The token is printed only on 0.

### 7.4 Invariant checkers (run after every step)

| Invariant | Check | Cost |
|---|---|---|
| `geometry.window_in_screen` | every visible window is within the display's frame or fully offscreen by design; Settings at the visible frame's bottom-left | O(windows) |
| `geometry.page_consistent` | `document.height == rows.last.maxY + inset`; every declared row present exactly once; rows ordered, no gap > spacing+1; no empty band > 24 pt; every enabled control's centre hit-tests to itself; control inside document | O(rows+controls) |
| `visibility.hidden_below_wallpaper` | every test window's WS layer < lowest wallpaper; `occlusionState` matches the tier's declared model | O(windows) WS calls once per step |
| `visibility.visible_on_top` | at each window's centre, WS owner == test pid; z-order matches key/main | O(windows) |
| `focus.expected` | `NSApp.isActive`, `keyWindow`, `firstResponder` in the expected set; front pid/bundle equals the baseline (real) or the model (virtual); `notifications` counts exactly 1 per transition | O(1) |
| `memory.delta` | `phys_footprint - stage_baseline <= budget`; `owned_graphics == 0`; `malloc_small` slope over cycles <= ε; after close <= baseline + 3 MB | `task_info`, µs |
| `liveness` | main-thread heartbeat < 50 ms; no frame gap > 2× cadence during an animation; no `RefCount` panic/ObjC exception | timer + existing `gate.rs` metrics |
| `path.exercised` | the scenario's declared primitives were actually used (existing `declared_paths_exercised`) | O(1) |
| `safety` | real cursor/front unchanged, no user app activated, data root isolated | O(1) |

A violation fails the step immediately and attaches `Snapshot` to `run.json`. This is how the Settings clipping bug becomes a deterministic failure: `page_consistent` fails on the first open, with the exact missing row id.

### 7.5 Model-based exploration

Replace the 11 named scenarios + `chain` with a state machine:

```
States:  Dormant | Compact | Expanded | Settings(pane) | Preview | Closed
Actions: hover(notch), leave, click(gear), click(row), toggle(control), scroll(page|sidebar),
         key(tab|esc|cmd-v), open(status-menu), click(settings-item), resign, grant,
         wait(ms), capture
Guards:  pane ready, control reachable, window visible
```
- A scenario is a named path through the model (the 11 existing ones become seeds), plus a **random walk** (`--explore N --seed S`) that picks enabled actions with weights and asserts the invariants after each.
- **Differential mode:** run the same seed against the fixed build and a canary; a check that passes on the fixed build and fails on the canary is a *discriminating* check; a check that fails on both is not evidence. Report `discrimination = passed_fixed && !passed_canary` per check. This is the metric the 157-row ledger should carry, instead of "yes (Mac PASS; red not re-proven)".
- Cost: ~300 lines of model + the invariant suite. Replaces ~1,000 lines of bespoke scenario code and ~20 bespoke assertions; the random walk finds combinations no one wrote (hover during Settings build, Esc during Preview, double gear click, scroll then resize).

### 7.6 Tiers and records

| Tier | Runs | Certifies | Record binds to |
|---|---|---|---|
| `headless` | `cargo test` (regression guards, pure model, parsers) | source/contract | commit |
| `hidden` | gate + soak + explore | functional flow, invariants, leak slope | macOS + tool + protocol |
| `visible` | gate + oracle + fidelity + memory | routing, pixels, **absolute memory**, timing | macOS + hardware/display + tool + protocol |
| `real` | real HID + level + AX | input/level/focus fidelity | macOS + hardware/display + tool + protocol + Accessibility grant |
| `release` | `--final` | token | consumes the records above; never re-runs them |

`--final` = `verify(hidden record) && verify(visible record) && verify(real record) && run(hidden gate) && run(soak) && token`. `--recalibrate` is the only producer of visible/real records.

### 7.7 Safety (structural)

- One `AwaySession` module owns every call that can touch the user's environment (`NSRunningApplication.activate`, `NSWorkspace.open`, `osascript`, `pkill`, `CGWarpMouseCursorPosition`, `CGConfigureDisplay*`). A test enumerates the allowed call sites by AST or by `grep` and fails if a new file contains them.
- The approval is a user-created token file (`~/.config/glance/away-token`, mode 600, timestamp + nonce), copied into the record; the CLI string is a convenience only.
- The visible/real runner uses a **separate macOS user account** (fast user switching) or a VM. This is the only way to be invisible *and* real: no user app is touched, no display is reconfigured, no production Glance is quit. If that is out of scope, the production-quit exception stays but is confined to `AwaySession` and recorded.
- The hidden dylib refuses to load without `--harness` and a `.dev` bundle; the data-root guard stays.
- No `pkill`; exact PIDs only.

### 7.8 Before / after

| Metric | Today | Target | Δ |
|---|---:|---:|---:|
| Harness code (excl. evidence) | ~14.3k lines | ~6.0k | **−8.3k** |
| Languages | 7 (+awk/sed) | 2 (Swift, ObjC) + sh wrappers | **−5** |
| Orchestration files | 30 scripts + 21 tests | 1 binary + 6 dev helpers + 1 config | **−43 files** |
| Log-parse sites | 72 | 0 | **−72** |
| Product test-only code | ~4.6k lines | ~1.2k | **−3.4k** |
| `GLANCE_*` env names | 96 | 3 (`DATA_DIR`, `HARNESS_SOCKET`, `DYLD_*`) | **−93** |
| `qa_` free functions | 51 pub / 65 total | 0 (private impl of `snapshot`/`act`) | **−65** |
| Checks per hidden gate | 222 | ~300 (invariants) + ~60 scenario checks | +140, cheaper each |
| App launches per hidden gate | 28 + 2 | ~8 chained sessions | **−22** |
| Hidden gate time | 6–8 min | 3–4 min | **−3 min** |
| Soak-lite | 5–7 min | 3 min | **−3 min** |
| `--final` | 45–65 min | 12–18 min | **−35 min** |
| Manual steps | 11 | 2 (`gate --final`, `gate --recalibrate` when the key changes) | **−9** |
| Recalibrations | every app build + any tool comment | macOS/hardware/display/tool binary/protocol | **−80–90%** |
| Committed evidence | 41.7k lines / 2.2 MB | `run.json` + manifest, last 3 per tier | **−95%** |
| Fidelity fixes per month | 20/37 of all fixes | expected ≤1/3 of today | **−2/3** |

These are estimates, marked as such; the line counts are measured from the current tree and the reductions are from the deletions named in 7.2–7.5.

### 7.9 Migration path (shippable at every step)

1. **Dual-publish (1–2 days).** Add `glance-harness` with `snapshot` (read-only) and the socket; keep `GATE_*` prints and `qa_*` functions. Build the orchestrator's protocol client and one invariant suite. Run it beside the existing gate and compare verdicts. No behaviour change.
2. **Port the snapshot readers (2–3 days).** Move `settings_window/gate.rs` metrics, `state`, `scroll-state`, AX control frames and `GlanceDev-targets.log` into `Snapshot`. Delete the readers one by one; keep the logs for humans.
3. **Port scenarios (3–4 days).** Rewrite `hidden-flow`, `reg027`, `reg076`, `settings-scroll`, `shelf-hotkey`, `menu-settings`, `activation`, `preflight`, `cursor-authority` as data on the model. Delete the Swift scenario code and its 20 bespoke checks as each ports. The path guard becomes a field in the scenario.
4. **Delete the routing model (2 days).** Replace hidden delivery with `hitTest` + `act(Click(control))`; keep the pure containment test and the visible oracle as a differential check. Remove the hidden-front/raised-level branches. Compare hidden results for one release behind `--legacy-routing`.
5. **Fix the record (1 day).** New key (binaries + protocol + macOS + display), `--recalibrate`, `--final` verify-only, delete the app-bound test. Write one `run.json`; archive the old evidence.
6. **Collapse the scripts (2 days).** One `gate` binary; keep `bundle-macos.sh`, `package-dmg.sh`, `prune-rust-artifacts.sh` (fixed), `data-root.sh` (or move into the binary). Delete the 26 vsession scripts/tests that are replaced. Keep the Python parsers only as fixture generators for one release, then delete.
7. **Explore + second account (ongoing).** Add `--explore N --seed S` nightly; add the separate-account/VM visible runner; retire the production-quit exception. Add the production diagnostic snapshot (10-F12) so user reports are diagnosable.

Each step keeps the app shippable: the product keeps the old hooks until the new path is proven, and the gate keeps both verdicts until they agree. The risky steps are 3 (scenario semantics), 4 (routing semantics) and 7 (infrastructure); do them in that order, one release apart.

---

## 8. Cross-area observations

- **Settings construction (area 03):** the page builder is imperative; a declarative `Row`/`Pane` list is the prerequisite for the layout invariant that catches the clipping bug (10-F9). `settings_window.rs:3046` copies the scroll frame at build; `:3466` admits the staged layout can leave the window at the fitting height. The harness cannot compensate for a missing model.
- **Settings logging (area 03):** `settings_window/session_log.rs:11-35` is `.dev`-only; production `Glance.log` has no Settings lines. This is both an observability gap (10-F12) and the reason the user's bug is undiagnosable.
- **Product `main.rs` (area 02/01):** `spawn_release_gate` (4765-5991) and `spawn_gate_settings_harness` (5992-7023) are ~2,650 lines of test logic in the app entry point; they should move behind the harness module (10-F23).
- **Regression ledger (area 12):** 157 rows; 57 cite a source-grep guard or a gate script as part of their evidence; the ledger's Tier column duplicates the tier vocabulary (10-F25). A `discrimination` field (fixed pass, canary fail) would make the ledger honest.
- **Memory accounting (area 06):** the hidden/visible delta (+18–21 MB) is larger than the Settings feature itself; the occlusion override and capture caches are the likely causes (10-F4/F11). The MEMORY page's `procwatch` `snapshot()` and `/usr/bin/footprint` disagree by up to 4 MB in the gate's own cross-check (`verify-release-gate.sh:490-495`), which is a product-observability question for area 06.
- **Prune/disk policy (home AGENTS.md):** `prune-rust-artifacts.sh` is also referenced by `AGENTS.md` as the Rust hygiene tool; the v12 root and v12 keep name are stale there too (10-F5). The disk steward's `disk-tidy` has the same "never prune the current checkout" invariant and a better pin mechanism; reuse it.
- **Release process (area 11):** `package-dmg.sh` refuses to overwrite a Downloads file (good), but nothing refuses a DMG without a `Certified` run (10-F1). The tag/DMG step should consume the token.
- **Notes/incidents (user):** the `CGVirtualDisplay` incident and the `open -a Discord` idle loop are the two historical safety failures; the current code is careful, but the guards are text patterns (10-F13). A second user account/VM would make both impossible.

---

## 9. Open questions for the user / lead

1. **Is a separate macOS user account (or a VM) acceptable for the visible/real tier?** It is the only way to get real levels/occlusion/input without touching the user's session. If yes, the 25-minute away ceremony and the production-quit exception both disappear. If no, the ceremony stays and the gate must be honest that it requires the user to be away.
2. **Which memory numbers are the contract?** The brief says deep 18 / warm 22 / compact 30 / expanded 46 / Settings 28 open, 24.4 closed. `verify-release-gate.sh:499-504` uses 55/30 for Settings. Confirm the table and whether hidden deltas are acceptable evidence (my recommendation: no, visible only).
3. **Is the calibration record allowed to age without the app commit?** My recommendation: yes — bind to macOS/hardware/display/tool binaries/protocol, record the app as provenance. That means a new app build can reuse a record. Confirm.
4. **Do you want the production app to accept a read-only diagnostic snapshot (SIGUSR2/menu)?** It is the only way to diagnose a user's Settings bug from their Mac without a harness. It adds a small, inert surface to the shipped app.
5. **Is deleting the routing model acceptable?** It changes the hidden tier's semantics from "would WindowServer route to us?" to "would the product handle this point?". I believe the latter is what the product bugs care about; the former is only relevant to the user's stack, which hidden mode deliberately ignores. Confirm before step 4.
6. **How much of `tools/vsession/evidence` and `docs/gate-*` should be kept?** My recommendation: archive under `history/` (or an external store) and delete from the main tree; keep the last 3 runs per tier in `dist/evidence/`. The repo would lose 41.7k lines and 2.2 MB of review noise.
7. **Should the harness keep the 157-row regression ledger's canaries forever?** The canaries are 3 apps + hashes; they are the only discrimination evidence. My recommendation: keep, but make `discrimination` a required field and regenerate the canaries from the release tag.

---

## 10. Coverage table

Read status: **yes** = complete; **partial: ranges** = the ranges read; **index+sample** = the structure/index plus representative files, as allowed by the brief for generated evidence.

### 10.1 `tools/vsession` — root and docs

| File | Lines | Read |
|---|---:|---|
| `tools/vsession/README.md` | 173 | yes |
| `tools/vsession/TIERS.md` | 41 | yes |
| `tools/vsession/EVIDENCE.md` | 244 | yes |
| `tools/vsession/.gitignore` | 2 | yes |
| `tools/vsession/calibration/README.md` | 7 | yes |
| `tools/vsession/calibration/.gitignore` | 1 | yes |

### 10.2 `dylib/include` (22 files)

| File | Lines | Read |
|---|---:|---|
| `vp_ax.h` | 15 | yes |
| `vp_capture.h` | 11 | yes |
| `vp_commands.h` | 13 | yes |
| `vp_events.h` | 15 | yes |
| `vp_features.h` | 10 | yes |
| `vp_focus.h` | 15 | yes |
| `vp_hidden.h` | 18 | yes |
| `vp_hotkey.h` | 18 | yes |
| `vp_install.h` | 7 | yes |
| `vp_log.h` | 11 | yes |
| `vp_manifest.h` | 12 | yes |
| `vp_monitors.h` | 12 | yes |
| `vp_pasteboard.h` | 15 | yes |
| `vp_preflight.h` | 10 | yes |
| `vp_route.h` | 120 | yes |
| `vp_route_ws.h` | 30 | yes |
| `vp_sky.h` | 37 | yes |
| `vp_state.h` | 42 | yes |
| `vp_status.h` | 11 | yes |
| `vp_swizzle.h` | 13 | yes |
| `vp_tags.h` | 10 | yes |
| `vp_tracking.h` | 11 | yes |

### 10.3 `dylib/src` and `dylib/tests`

| File | Lines | Read |
|---|---:|---|
| `vp_ax.m` | 210 | yes |
| `vp_capture.m` | 89 | yes |
| `vp_commands.m` | 281 | yes |
| `vp_events.m` | 341 | yes |
| `vp_features.m` | 11 | yes |
| `vp_focus.m` | 336 | yes |
| `vp_hidden.m` | 385 | yes |
| `vp_hotkey.m` | 162 | yes |
| `vp_install.m` | 72 | yes |
| `vp_log.m` | 57 | yes |
| `vp_manifest.m` | 160 | yes |
| `vp_monitors.m` | 79 | yes |
| `vp_pasteboard.m` | 33 | yes |
| `vp_preflight.m` | 181 | yes |
| `vp_route.c` | 151 | yes |
| `vp_route_ws.m` | 322 | yes |
| `vp_sky.m` | 54 | yes |
| `vp_state.m` | 4 | yes |
| `vp_status.m` | 45 | yes |
| `vp_swizzle.m` | 59 | yes |
| `vp_tracking.m` | 101 | yes |
| `tests/test_route.c` | 214 | yes |
| `tests/fixtures/windowserver-stack-2026-12-04.json` | 17 | yes |
| `build.sh` | 41 | yes |

### 10.4 `ctl`, `scenario`, `peer`, `user-input`, `canaries`, `experiments`

| File | Lines | Read |
|---|---:|---|
| `ctl/Sources/main.swift` | 340 | yes |
| `ctl/Sources/VSAX.swift` | 180 | yes |
| `ctl/Sources/VSCore.swift` | 160 | yes |
| `ctl/Sources/VSDriver.swift` | 346 | yes |
| `ctl/Sources/VSObserve.swift` | 97 | yes |
| `ctl/Sources/VSSession.swift` | 262 | yes |
| `ctl/build.sh` | 16 | yes |
| `scenario/Sources/main.swift` | 162 | yes |
| `scenario/Sources/Scenarios.swift` | 1,007 | yes |
| `scenario/build.sh` | 21 | yes |
| `peer/Sources/main.swift` | 125 | yes |
| `peer/build.sh` | 12 | yes |
| `peer/Info.plist` | 17 | yes |
| `user-input/user_input.swift` | 164 | yes |
| `user-input/fixture.swift` | 23 | yes |
| `user-input/build.sh` | 9 | yes |
| `user-input/test.sh` | 35 | yes |
| `canaries/activation/build-activation-canary.sh` | 72 | yes |
| `canaries/identity.json` | 14 | yes |
| `experiments/gear_window_probe.py` | 120 | yes |

### 10.5 `docs` and `tests`

| File | Lines | Read |
|---|---:|---|
| `docs/ACTIVATION.md` | 78 | yes |
| `docs/PRIVATE_APIS.md` | 98 | yes |
| `tests/run-harness-tests.sh` | 47 | yes |
| `tests/test_app_identity.py` | 70 | yes |
| `tests/test_away_approval.sh` | 31 | yes |
| `tests/test_away_bundle.sh` | 22 | yes |
| `tests/test_calibration.py` | 212 | yes |
| `tests/test_canary_builder.sh` | 28 | yes |
| `tests/test_canary_identity.sh` | 26 | yes |
| `tests/test_cf_adr.sh` | 9 | yes |
| `tests/test_cursor_authority.sh` | 11 | yes |
| `tests/test_expect_fail.sh` | 18 | yes |
| `tests/test_hidden_top_strip.sh` | 21 | yes |
| `tests/test_load_classify.py` | 83 | yes |
| `tests/test_monitor_wrapper.sh` | 9 | yes |
| `tests/test_pixel_route.c` | 10 | yes |
| `tests/test_reg157_negative.sh` | 15 | yes |
| `tests/test_safety_attribution.sh` | 11 | yes |
| `tests/test_safety_env.sh` | 34 | yes |
| `tests/test_scenario_paths.sh` | 21 | yes |
| `tests/test_session_lock.sh` | 16 | yes |
| `tests/test_soak_exit.sh` | 86 | yes |
| `tests/test_visible_tier.sh` | 14 | yes |

### 10.6 `prototype` (historical; read for design context)

| File | Lines | Read |
|---|---:|---|
| `prototype/vpointer.m` | 595 | yes |
| `prototype/vdrive.swift` | 113 | yes |
| `prototype/axprobe.swift` | 122 | yes |
| `prototype/bgclick.swift` | 64 | yes |
| `prototype/ctrlapp.swift` | 49 | yes |
| `prototype/disp.swift` | 2 | yes |
| `prototype/focusprobe.swift` | 14 | yes |
| `prototype/layout.swift` | 13 | yes |
| `prototype/levelprobe.swift` | 25 | yes |
| `prototype/shapeprobe.swift` | 30 | yes |
| `prototype/stack.swift` | 8 | yes |
| `prototype/tagprobe.swift` | 22 | yes |
| `prototype/trackprobe.swift` | 65 | yes |
| `prototype/winlist.swift` | 6 | yes |
| `prototype/hidden-flow.zsh` | 60 | yes |
| `prototype/oracle-sweep.zsh` | 20 | yes |
| `prototype/reg027.zsh` | 19 | yes |
| `prototype/reg076.zsh` | 18 | yes |
| `prototype/vsession.zsh` | 44 | yes |
| `prototype/EVIDENCE.md` | 63 | yes |

### 10.7 `scripts` (30 files)

| File | Lines | Read |
|---|---:|---|
| `bundle-macos.sh` | 178 | yes |
| `check-regressions.sh` | 19 | yes |
| `data-root.sh` | 63 | yes |
| `focus-ab.sh` | 73 | yes |
| `gate-settings.sh` | 255 | yes |
| `install-macos-prune-rust.sh` | 87 | yes |
| `package-dmg.sh` | 137 | yes |
| `prune-rust-artifacts.sh` | 264 | yes |
| `real_input_gate.swift` | 1,400 | yes |
| `verify-release-gate.sh` | 851 | yes |
| `vsession-ab.py` | 125 | yes |
| `vsession-app-identity.py` | 127 | yes |
| `vsession-away-bundle.sh` | 417 | yes |
| `vsession-calibration.py` | 552 | yes |
| `vsession-calibration-test.py` | 32 | yes |
| `vsession-canary-identity.sh` | 24 | yes |
| `vsession-fair-ab.py` | 92 | yes |
| `vsession-fidelity.py` | 389 | yes |
| `vsession-fidelity.sh` | 16 | yes |
| `vsession-final-calibration.sh` | 59 | yes |
| `vsession-focus-check.py` | 67 | yes |
| `vsession-gate-classify.py` | 194 | yes |
| `vsession-hidden-consistency.sh` | 73 | yes |
| `vsession-load.py` | 109 | yes |
| `vsession-mac-gate.sh` | 117 | yes |
| `vsession-peer-tie.py` | 192 | yes |
| `vsession-settings-audit-hidden.sh` | 52 | yes |
| `vsession-settings-compare.py` | 212 | yes |
| `vsession-soak.sh` | 142 | yes |
| `vsession-visible-oracle.py` | 226 | yes |

### 10.8 `evidence/` (99 files, 39,654 lines)

- **Read fully (5):** `v133-final/README.md`, `v133-rc/README.md`, `v133-release/README.md`, `v133-release2/README.md`, `v133-release3/README.md`.
- **Read fully (4):** `soak-100-2026-12-04.txt` (254), `soak-lite-10-2026-12-04.txt` (30), `hidden-timing-2026-12-04.txt` (48), `v133-final/oldscroll-1.json` (all).
- **Read partially (representative):** `v133-release/gate.log` lines 1-70 (header, layout, timeline, failures), `v133-final/final-hidden-gate.log` lines 1-40 and tail 30, `v133-final/final-verdict2.log` lines 1-60, `v133-rc/rc-hidden-gate4.log` grep for memory/load, `v133-release/final4-gate.log` grep, `v133-release3/final3-gate.log` grep, `chain-30-2026-12-04.txt` structure, `gate-review-2026-12-04.txt` structure.
- **Index+sample (remaining ~86):** the REG-157 captures (`reg157/*.png`), the away-authority logs, the `v133-*` gate/soak/identity logs. They share the same `GATE_*`/`REAL_*` grammar; I sampled the ones that carry numbers used in this report. Not read line-by-line; flagged here rather than claimed.

### 10.9 `docs/gate-*` (35 files)

- **Read fully (1):** `gate-latency-final30.txt`.
- **Read head/grep (all 35):** first 3 lines and `GATE memory_open_mb|close10_mb|baseline_mb|fail=` across the set.
- **Not read line-by-line:** the 21 `gate-latency-final*.txt` variants and the `gate-*` evidence dumps; they are repeated runs of the same grammar with different numbers. This is the "representative sample" allowed by the brief.

### 10.10 External context

| File | Lines | Read |
|---|---:|---|
| `docs/adr/0005-virtual-input-session.md` | 68 | yes |
| `docs/regressions.md` (harness rows + structure) | 157 rows | yes (structure; 49 harness rows + tail read) |
| issue #85 (`gh issue view 85 --comments`) | — | yes |
| issue #86 (`gh issue view 86 --comments`) | — | yes |
| issue #84 (`gh issue view 84 --comments`) | — | yes (context) |
| `notes/README.md` (external) | 106 | yes |
| `notes/virtual-session.md` (external) | 63 | yes |
| `notes/e2e-desktop-evaluation.md` (external) | 92 | yes |
| `crates/glance-macos/src/settings_window/gate.rs` | 740 | yes (structure + key functions) |
| `crates/glance-app/src/main.rs` gate sections | ~2,650 | partial: 1166-1205, 4167-4306, 4765-5005, 6240-6310, 6873-7010, 7233-7310 |
| `crates/glance-macos/src/settings_window.rs` qa/gate | ~1,227 | partial: 249-252, 4560-4680, 4818-5050, 5459-5537, 5682-5683 |
| `crates/glance-macos/src/settings_window/session_log.rs` | 46 | yes |
| `crates/glance-core/tests/regression_guards.rs` | 1,673 | partial: 231-288 (reg_170), reg_172, header |

---

### Appendix A — Commands used for the measured claims

```sh
# size split
find tools/vsession -type f -exec cat {} + | wc -l                       # 49487
find tools/vsession/evidence -type f -exec cat {} + | wc -l             # 39654
find tools/vsession -type f -not -path '*/evidence/*' -exec cat {} + | wc -l  # 9833
wc -l scripts/* | tail -1                                               # 6544
# languages
find tools/vsession scripts -type f -name '*.m' -not -path '*/evidence/*' | wc -l  # 21
# product coupling
grep -rhoE 'GLANCE_[A-Z0-9_]+' crates/ | sort -u | wc -l                # 96
grep -rEo '\b(gate::|qa_[a-z_]+|trace_mark|live_e2e)' crates/ | wc -l   # 748
grep -c '^pub fn qa_' crates/glance-macos/src/settings_window.rs        # 51
# parsing
grep -rnE "re\.search\(r?\"\^?GATE|sed -n 's/.*GATE|grep -E '\^GATE|GATE_[A-Z_]+ " scripts | wc -l  # 72
# history
git log --format='%s' | grep -c 'fix(vsession)'                         # 37
git log --format='%s' | grep -cE '^fix\((vsession|gate|release|scripts|harness|real-input)\)'  # 46
grep -c '^| REG-' docs/regressions.md                                   # 157
# prune
bash scripts/prune-rust-artifacts.sh --dry-run --root /home/tristan/dev/glance \
  --shared-glob '/home/tristan/dev/does-not-exist-*'                    # no Rune rev; 81a4765 "recent 3d"
grep -n -A3 'name = "rune"' Cargo.lock                                  # rev=81a476506c1b…
# hidden vs visible memory
grep -E '^GATE (memory_open_mb|close10_mb)' tools/vsession/evidence/v133-release/gate.log
grep -E '^GATE (memory_open_mb|close10_mb)' docs/gate-ca-final.txt
```

### Appendix B — Severity roll-up

| Severity | Findings |
|---|---|
| P0 | 10-F1 |
| P1 | 10-F2, F3, F4, F5, F6, F7, F8, F9, F10, F11, F12, F13, F14, F15, F16, F17 |
| P2 | 10-F18, F19, F20, F21, F22, F23, F24, F25 |
| P3 | 10-F26 |

**What would make this area "100x better" in one sentence:** stop emulating an operating system and start asking the product what it is doing — one typed snapshot, one orchestrator, invariants after every step, and a gate that returns a token instead of a paragraph.



