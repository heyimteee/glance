# 09 — Automated test suite as a system audit

Auditor scope: every file under `crates/*/tests/` (110 files, 47,071 lines), `crates/glance-e2e/src/{lib.rs,live.rs}`, `crates/glance-e2e/README.md`, `crates/glance-core/tests/regression_guards.rs`, `docs/regressions.md`, `docs/glance-dev-check.md`, and test-related commit history. The vsession harness itself is auditor 10's area; it appears here only as a consumer/claimant.

Commit: `02629e6` (v1.3.3, 2026-12-05). Read-only audit; no builds or test runs. Every finding carries its evidence label (MEASURED = counted/grepped with the command shown; READ = the code/docs say so; INFERRED = a reasoned link; SPECULATIVE = unverified).

## 0. Executive summary

The suite is large and, in the core, unusually good: 800 `#[test]`s plus 20 procedural live binaries, 47k lines, a real renderer-independent end-to-end seam (`NotchDriver`), 26 real-world media payloads, three randomised state-machine walks, and a core model that is genuinely testable without a Mac. But the suite is **structurally unable to see the class of bug the user found**: there is no test anywhere that asserts a native Settings pane is *complete* — that every row exists, has a non-zero frame, sits inside the document, and is reachable. The one harness that touches the real pane (`settings_interaction_live`) enumerates control IDs and clicks them; its default `--scenario all` arm is a no-op that prints "no matrix scenario selected"; no gate script runs the matrix scenario at all. Meanwhile the certification record (`docs/settings-redesign-status.md:25-30`) cites `settings_interaction --scenario all PASS` as evidence.

The second problem is evidence integrity. `docs/regressions.md` claims "157 entries, 123 verified-red". Measured: 52 rows say "added with fix" and 25 say "red not re-proven" — **77 of 157 (49%) admit they were never observed failing against pre-fix code** — and of the remaining 80, most are source-pattern tests or live rows that were only re-run green, so at most 77 rows could carry a red proof by the table's own wording. The ledger is three days old (created 2026-12-03, 37 commits) and is a retrospective catalogue, not a lived control loop. Its enforcement test (`reg_000`) proves that an ID appears within 8 lines of a `fn` name, not that the test can fail.

The third is that the guard layer is mostly a source-text analyser. 43 of 48 guards in `regression_guards.rs` read repository files and assert on string presence/absence. They fail on refactors, pass on behavioural regressions that keep the string, and enumerate their file lists by hand — one of those lists (REG-102) already misses `settings_window_qa_live.rs:50`, which sets the forbidden `ActivationPolicy::Regular`.

None of this is fixed by "more tests". It is fixed by changing what a test *is* in this repo: one declarative description per surface, invariant checkers callable after any step, a conformance suite that proves the fake platform and the real platform agree, and a small live smoke set. That change deletes about a quarter of the suite, bounds the rest, and detects strictly more.

Top 10 findings:

1. **P0** — No automated test can detect an incomplete native Settings pane (the user's clipping bug). The only layout audit checks band/padding/title; the matrix scrolls to reach the bottom rows; REG-078's guard is a model test. `09-F1`
2. **P0** — 49% of the regression ledger was never proven red; the ledger enforces citations, not behaviour. `09-F2`
3. **P0** — The certified Settings interaction run is a no-op (`--scenario all`), and no gate runs the matrix. `09-F3`
4. **P1** — 43/48 regression guards are source-text greps; they break on refactor, pass on behavioural regressions, and their hand-written file lists already have a hole. `09-F4`
5. **P1** — The seam the tests use (`PlatformBridge`/`FakePlatform`) is not the seam production uses (a 41-arm match in `main.rs`); 144 assertions test the fake's mirrored bookkeeping. REG-154 is the proof that the two diverge. `09-F5`
6. **P1** — The test topology is inverted: 560 model tests for core, zero behavioural tests for the 10,793-line Settings view, which carries 1,033 lines of gate code and 810 lines of `qa_*` hooks and still cannot see layout. `09-F6`
7. **P1** — 49 of 157 ledger entries (31%) are test-side bugs; the harness is a second product with its own regression history. `09-F7`
8. **P1** — 12,000 lines of Rune-bound UI/scene tests (417 element-key references) are attached to the component v1.4 deletes, while the only layer designed to survive (`glance-e2e`, 2,371 lines) covers 51 tests. `09-F8`
9. **P1** — There are no visual baselines. Pixel tests assert alpha containment and contrast, never "this is what it should look like", so a wrong-but-inside-bounds UI passes. `09-F9`
10. **P2** — Fixtures are copy-pasted (12× `make_runtime`, 12× `macbook_display`, 8× `fast_config`), 6,868 lines of preamble, no shared test-support crate; no CI runs any of it. `09-F10`, `09-F11`

The single highest-leverage change: **make the surface a description and the invariants executable.** A `PageSpec`/`SurfaceSpec` that both generates the view and feeds a `LayoutComplete` checker (every row present, framed, contained, non-overlapping, document height = content height) turns the user's bug class into a build failure on every commit, and deletes the hand-wired row/focus/identifier duplication that produced it. Pair it with a platform conformance suite (same command script through `FakePlatform` and the real interpreter) to kill the fake-drift class, and a seeded explorer that runs the same invariant checker over random event sequences on both hosts. Estimated: 47,071 test lines → ~34,600 (−26%), with more detection, not less; the 12k Rune-bound lines are the bulk of the reduction.

## 1. Map of the area

### 1.1 What exists

Six test tiers, five test locations, three separate ways to build a "running app".

| Tier | Location | Count (MEASURED) | Needs | Runs in `cargo test`? |
|---|---|---|---|---|
| Core model / bridge (real `NotchSession` + `FakePlatform`) | `crates/glance-core/tests` | 560 tests, 23,625 lines | CPU only | yes (Linux) |
| UI tree (real `NotchShellState` + Rune `Runtime`, headless) | `crates/glance-ui/tests` | 123 tests, 9,383 lines | Rune/wgpu; macOS toolchain | yes on macOS |
| Renderer-independent e2e (`NotchDriver`) | `crates/glance-e2e/tests` | 51 tests, 2,371 lines | CPU (core driver) or real app (live driver) | yes (headless mode) |
| Headless real-binary scene tests | `crates/glance-app/tests/headless_e2e.rs`, `notch_contrast_live.rs` | 25 tests, 2,027+259 lines | Metal + real app binary | yes on macOS |
| Live AppKit/IOKit/EventKit harnesses | `crates/glance-macos/tests` | 18 `harness=false` binaries (0 `#[test]`, 6,418 lines) + 8 programmatic files (41 `#[test]`) | real window server, permissions, displays, audio | builds; 6 binaries no-op by default |
| Live app/input harnesses | `crates/glance-app/tests` | 2 `harness=false` binaries (72+293 lines) + 3 `#[test]` files (337+157+259 lines) | real cursor, real hotkey, Screen Recording | builds; gated |
| Source-text guards / meta | `regression_guards.rs` | 48 tests, 1,673 lines | repository checkout | yes |
| Inline unit tests | `crates/*/src` `#[cfg(test)]` | 36 tests in 14 files | CPU | yes |

Totals (MEASURED): `git ls-files 'crates/*/tests/*.rs' | wc -l` = 110; `cat crates/*/tests/*.rs | wc -l` = 47,071; `grep -rh '#\[test\]' crates/*/tests/*.rs | wc -l` = 800; `grep -rh '#\[test\]' crates/*/src/*.rs | wc -l` = 36. The docs claim "89/89 test binaries, 753 tests" (`docs/settings-redesign-status.md:25`); the difference is platform-gated files and lib-test counting.

Twenty test binaries declare `harness = false` (18 in `crates/glance-macos/Cargo.toml:196-266`, 2 in `crates/glance-app/Cargo.toml:42-48`). They contain **zero `#[test]`**: each is one `fn main()` script of 44–1,528 lines, 6,783 lines and ~840 `assert` calls in total.

```
                        ┌───────────────────────────────┐
   product              │ glance-core: NotchSession     │  pure state machine
                        │  (phase, timers, shelf, ...)  │
                        └──────────────┬────────────────┘
                                       │ PlatformCommand (60 variants)
                     ┌─────────────────┴──────────────────┐
        production   │                                    │  tests
   ┌─────────────────▼──────────┐          ┌──────────────▼─────────────────┐
   │ glance-app main.rs         │          │ FakePlatform (platform.rs:465) │
   │ 41-arm match + side       │          │ 294 lines, mirrors 18 fields   │
   │ effects (AppKit/Rune/IO)   │          └──────────────┬─────────────────┘
   └───────┬───────────┬────────┘                         │
           │           │                      560 core tests assert commands
   ┌───────▼──────┐ ┌──▼──────────────┐       + 144 fake-field assertions
   │ Rune overlay │ │ native Settings │
   │ (glance-ui)  │ │ 10,793 lines    │
   └───────┬──────┘ └──┬──────────────┘
           │           │
   ┌───────▼──────┐    │  ┌─────────────────────────────────────────────┐
   │ Runtime tests│    └──┤ 18 live harness binaries (harness=false)     │
   │ 123 tests    │       │ real AppKit/IOKit/EventKit/CoreAudio        │
   └──────────────┘       └─────────────────────────────────────────────┘
           │
   ┌───────▼───────────────────────────────────────────────────────────┐
   │ NotchDriver trait (glance-e2e/src/lib.rs:126)                     │
   │   CoreNotchDriver  = NotchSession + FakePlatform  (headless)       │
   │   LiveAppDriver    = spawns real app, JSON stdin/stdout (live)     │
   │ 51 scenarios run unchanged against both                           │
   └───────────────────────────────────────────────────────────────────┘
```

### 1.2 How a change is actually verified today

Certification is three shell paths and they do not run the suite:

- `scripts/check-regressions.sh:19` runs **only** `cargo test -p glance-core --test regression_guards -- --test-threads=1`. That is the entire "headless tier" of the release gate (`scripts/verify-release-gate.sh:113-127`).
- `scripts/verify-release-gate.sh` adds the vsession hidden gate, a 10-run soak, `footprint` sampling and a 20-minute malloc soak.
- `scripts/vsession-away-bundle.sh` (manual, `--user-approved-away`) owns visible/real-cursor tiers.
- There is **no CI**: no `.github/workflows`, no other automation. `grep -rn 'cargo test' scripts/` finds two call sites, both single-target.

So the 800-test suite runs when a human types `cargo test`; the gate certifies with 48 meta-guards plus macOS harnesses; the Settings interaction matrix is run by hand (and, as found below, usually not).

### 1.3 Control flow of a test

- Core test: construct `NotchSession::start(config, FakePlatform::new(displays))`, `dispatch(event)`, then read `session.machine()` fields, `session.platform()` mirrored fields, and `platform.commands()` / `pending_timer(kind)`. Time is not a thing the test controls: timers are fired explicitly with `fire_timer(kind)` and the fence `Attempt` is returned to the test.
- UI test: `NotchShellState::new(config, geometry)` + `Runtime::new(state, view, canvas, Env)`; `rt.frame(t)`/`rt.poll` drives animation; assertions read element trees (`ElementInfo`, rects, text, colors) by `KEY_*`.
- E2E test: `Box<dyn NotchDriver>`; `dispatch`, `advance(Duration)`, `content()`, `take_actions()`, `timers()`.
- Live e2e: `LiveAppDriver` spawns `glance-app --glance-harness=live-e2e` with a temp `HOME`/`GLANCE_DATA_DIR`, speaks line JSON, sleeps wall-clock for `advance`.
- App scene test: `Command::new(CARGO_BIN_EXE_glance-app).args(["--scene", …, "--snap", …, "--tree", …, "--script", …])`, then reads JSON tree + PNG pixels.
- macOS live harness: `fn main()` on the main thread, creates throwaway windows offscreen, drives real APIs, asserts and prints.
- Guard: `std::fs::read_to_string(workspace_root().join(path))` then `.contains(...)` / `!contains(...)`.

### 1.4 History (MEASURED)

- 513 commits total; 150 subjects start with `fix`; 51 start with `test` (42 with `test(`); 258 commits touch a `crates/*/tests/` path; 167 touch `crates/glance-core/tests/`.
- **93 of the 150 fix commits (62%) also touch a test file** — tests are added with the fix, which is good practice, but it is also why 52 ledger rows say "added with fix" and were never seen red (09-F2).
- Growth: `src` 46,173 lines / `tests` 38,471 on 2026-11-28 → `src` 59,580 / `tests` 47,071 on 2026-12-05. Test:source line ratio 0.79.
- `regression_guards.rs` was created 2026-12-03 (`4bd6fb1`); `docs/regressions.md` the same day; the ledger's 157 rows were added in 37 commits over three days.
- `glance-e2e` (the renderer-independent seam) was created 2026-11-28 (`9873118`), five days before release, and covers 45 of the behaviours that matter for v1.4.
- The largest test files were born in the scaffold commit: `headless_e2e.rs` and `notch_machine.rs` both date to 2026-11-23 (`46a59fd`), so the suite grew with the code; the *guard* and *ledger* layers did not.

## 2. Findings

### 09-F1 — The suite cannot see an incomplete native Settings pane (the user's bug class)

**Severity: P0.** This is the finding the audit exists for.

**Evidence (READ).**
- The General page builds `Animation Speed` at `crates/glance-macos/src/settings_window/pages.rs:412` and the next section header `Privacy & System` at `:421`. Both are arranged subviews of the page stack; the page document's height is a derived Auto Layout result (`views.rs:2052-2097`: `doc.bottomAnchor == column.bottomAnchor`, `stack` pinned to `column`).
- Each pane's scroll view is created by copying another pane's frame at build time: `scroll.setFrame(anchor_scroll.frame())` (`settings_window.rs:3046`) with autoresizing masks, then hidden until attached (`:3068`).
- Pane content is laid out **one card per run-loop turn** by a queue: `layout_next_pane` (`settings_window.rs:1084`) walks `pane_layout`, lays out one card, and only then lays out the document and marks `pane_laid_out[index] = true` (`:1143-1175`).
- That queue is armed only inside `ensure_page` (`:3085-3097`). `ensure_page` returns immediately when the page already exists (`:2996-3007`). And `layout_next_pane` **returns early, clears `pane_layout_scheduled`, and leaves the remaining queue items unscheduled** whenever `!status.is_open()` (`:1087-1097`). Once that happens nothing re-arms the queue: the page exists, so `ensure_page` never reaches the arming code again. Cards that were never laid out keep zero/stale frames. **INFERRED:** this is the mechanism that produces "rows missing from the bottom of the pane, with the remaining height left empty" — the exact shape of the v1.3.3 report — because the unlaid tail is the last cards of the stack (Animation Speed, then the Privacy section), and the window still paints the scroll background behind them.
- The code comment at `crates/glance-macos/src/settings_window.rs:3463-3472` already admits "The staged pane/layout work can leave the window at the content view's fitting height", and the fix is to re-pin the size on first show only.
- This is the *same* defect recorded as REG-078 ("Media/Memory panes were never laid out after show (pane_layout_scheduled stuck)"), and REG-078's cited guards are `settings_session::pane_switch_samples_immediately_and_keeps_the_settle_sample` and `::pane_switch_uses_the_light_entry_sample_and_full_settle` — both headless model tests of the telemetry sampler. They cannot fail if the view staging wedges.
- No test asserts frame completeness. The live `inventory` scenario (`settings_interaction_live.rs:778-800`) collects control IDs per pane and asserts only that expected IDs exist; it never reads a frame. The `matrix` scenario reaches the Privacy controls by calling `settings_window::qa_scroll(true)` first (`:871-905`), i.e. the harness compensates for the pane being taller than the viewport and never checks that the bottom content was laid out.
- `gate_layout_audit` (`settings_window.rs:4818-4975`) checks band height, page padding, traffic-light intersection, first sidebar row, title gap and (only when scrolled) `doc_height > clip_height`. It never checks that the last row is inside the document, that rows tile the stack, or that any row has a non-zero frame.
- The manual check (`docs/glance-dev-check.md:17-31`) asks a human to look at all three panes — the last line of defence is the user's eyes.

**Bug class.** Derived-layout completeness: a UI whose content is produced by an incremental, cancellable staging process with no reconciliation and no post-condition. Variants: partial pane, stale frame, wrong document height, missing focus-chain entry, invisible control. History: REG-078 (panes never laid out), REG-071 (shared document swap), REG-072 (post-show resize), REG-079 (titlebar band), REG-145 (reopen resize), and the v1.3.3 clipping report.

**Root design cause.** The Settings view is hand-wired and imperative: 16 controls × (identifier, label ×2, caption, focus-chain push, divider, selector, config write) with layout produced by side effects spread across 5,834+ lines and 15 `layoutSubtreeIfNeeded` calls. There is no description of what the page *is*, so there is no way to ask "is the page complete?" — the only artefact that knows the intended content is the code that builds it, and it has no post-condition.

**Blast radius.** Every native pane, every window size, every appearance, every open path (cold, gear, menu, ⌘,). The user sees a half-empty window with no log line. Support cost is unbounded because nothing records the failure.

**Target design.** A declarative `PageSpec` (sections → rows → control kind + binding) that is the single source for building the view, the focus chain, the identifiers, the labels and the tests; a `LayoutComplete` invariant run after every build, every show, every resize and every pane switch:

```rust
struct PageSpec { tab: SettingsTab, title: &'static str, sections: Vec<Section> }
struct Section  { title: &'static str, rows: Vec<Row> }
struct Row      { id: RowId, label: &'static str, caption: Caption, control: ControlKind, bind: Binding }

fn build_page(spec: &PageSpec, model: &SettingsModel) -> PageView;   // one implementation
fn check_layout(spec: &PageSpec, view: &PageView) -> Vec<Violation>; // every row framed, ordered,
                                                                    // contained, non-overlapping,
                                                                    // document height == content
```
`check_layout` runs in debug builds after every `layoutSubtreeIfNeeded`, in the live harness after every scenario, and as an assertion in `gate_layout_audit`. A missing/zero/overlapping row is a hard failure with the row ID in the message.

**Estimated effect.** Deletes the 6-place-per-control wiring (≈2,500 lines of `pages.rs`+`views.rs` construction), the 17-entry hand-maintained ID list in the test, and the 810 lines of `qa_*` accessors (the spec can be queried directly). Turns the user's bug class into a deterministic failure. Migration risk: medium — build the spec for General first, generate it, keep the existing view for the other two panes behind the same `PageView` interface, then move them.

**How to verify.** Introduce a deliberate fault (drop the last row from the stack, or make `layout_next_pane` return early) and confirm the checker fails with the row ID; then run it on the current tree and confirm it passes. That is the red/green proof REG-078 never had.

---

### 09-F2 — The regression ledger is a citation index, not evidence: 49% of entries were never red

**Severity: P0** (the control system reports assurance it does not have).

**Evidence (MEASURED).**
- `docs/regressions.md:19-25` claims "157 entries, 123 verified-red (fix-commit evidence or a guard run against a simulated pre-fix pattern)".
- Measured over the 157 rows: 154 last cells start with "yes", 1 "partly" (REG-011), 1 "no" (REG-147), 1 "confirmation" (REG-154). Of those, 52 contain "added with fix" (the test was written after the fix and never run against the old code) and 25 contain "red not re-proven" (a live row that passes now). Union = **77 rows (49%)**. A further 22 mention a source guard, and the "yes (guard)" rows were proven red by reintroducing a forbidden *pattern*, not the bug. By the table's own wording, at most 77 rows could carry a red proof — not 123.
- The ledger was created 2026-12-03 (`git log --diff-filter=A -- docs/regressions.md` → `4bd6fb1 test(regressions): enforce the ledger and guard the infrastructure that hid bugs`) and has 157 rows after 37 commits on three days. It is a retrospective archaeology exercise performed two days before v1.3.3 shipped, not a practice that grew with the code.
- `reg_000_every_ledger_entry_has_a_resolvable_tagged_test` (`regression_guards.rs:1169-1320`) is the enforcement. It: parses the markdown table, requires a file to exist, requires `fn <name>` to exist, and requires the REG id to appear in the 8 lines *before* the `fn` (line 1251). It does **not** require the test to be able to fail on the bug. A comment `// REG-078: see docs/regressions.md` above an unrelated model test satisfies it.
- If a row cites a file with no `::fn` (e.g. "`settings_interaction_live` (reentrancy scenario)"), only `path.is_file()` is checked (`:1241-1245`). 38 such references across 34 rows are satisfied by the file existing, including whole source files (`main.rs`, `settings_window.rs`) cited as "gate stage audit".
- The floor is `ids.len() >= 106` (`:1263`), so 51 entries can be deleted without failing the meta-guard.
- REG-147 and REG-179 overlap (same ceilings, same evidence); REG-147 is explicitly "no" (documentation row) yet sits in the ledger as an entry.

**Bug class.** Assurance theatre: a control that measures the existence of paperwork rather than the property. Consequences: reviewers trust "123 verified-red"; new entries are copied in the same weak form; the ledger grows monotonically (157 and rising) while no class is retired.

**Root design cause.** The ledger has no executable semantics: "verified red" is a free-text cell, not a fact the build can check. The test ID is a string in markdown, not a typed link.

**Blast radius.** Every release decision that cites "N/N regression guards". The v1.3.3 certification explicitly says "28/28 regression guards PASS" (`docs/v133-perf-residuals.md:56`) while the user finds a P0 within minutes.

**Target design.** Make the claim executable:
```rust
struct Regression { id: RegId, bug: &'static str, class: BugClass,
                    guard: GuardRef, red: RedProof }
enum RedProof { FailsOnCommit(CommitHash), FailsOnMutation(MutationId),
                Structural(&'static str /* invariant that makes it unrepresentable */) }
```
`RedProof` is checked by CI: `FailsOnCommit` runs the guard against that commit in a worktree; `FailsOnMutation` applies a named patch from `tests/mutations/*.patch` and requires the guard to fail; `Structural` requires the invariant checker (09-F1) to be named and exercised. Rows without a proof are allowed but labelled `unproven` and excluded from the release claim. Delete the `>= 106` floor; derive the count.

**Estimated effect.** 77 rows get relabelled or must earn a red proof; 49 `reg_*` tests and 186 markers become a typed registry. Cost: one mutation harness (a directory of patch files + a `cargo test` per patch) — a day's work; it is the only way the ledger's number can be trusted.

**How to verify.** Add a mutation that reintroduces REG-078's wedge; the guard must fail. Today it passes.

---

### 09-F3 — The certified Settings interaction run is a no-op, and no gate runs the real matrix

**Severity: P0** (a green certification step that exercises nothing).

**Evidence (READ).**
- `settings_interaction_live.rs:574-582`: default scenario is `"all"`.
- `:1500-1503`: `"all" => { eprintln!("settings interaction harness: no matrix scenario selected"); }`. The only remaining assertion is the focus guard at `:1506-1521` ("the harness must never activate Glance"), which is also true of a harness that does nothing.
- The real coverage lives in `"matrix"` (`:823-980`), `"sidebar-live"` (`:1396-1450`), `"keyboard"` (`:1451-1499`), `"preview"`, `"first-open"`, `"inventory"`, etc.
- No gate script invokes the binary at all: `grep -rn 'settings_interaction' scripts/` returns nothing. The docs cite it as evidence: `docs/settings-redesign-status.md:28` "`settings_interaction --scenario all` and `first-open` PASS"; `docs/v133-perf-residuals.md:55-56` the same.
- The 1,528-line file's own header says the stress phase is opt-in (`GLANCE_SETTINGS_STRESS_SECS`, minimum 600 s).
- Six of the 20 `harness = false` binaries return early by default (`cold_open_live` if the app is missing, `hotkey_live`, `quicklook_live`, `settings_hover_protocol_live`, `settings_window_qa_live`, plus `wake_live`'s env gate), and 8 `#[test]` call sites either print "skipped" and return success when their env gate is off (e.g. `live_window.rs:13-15`) or relax an assertion on a busy host (`pasteboard_live.rs:1144`). A green `cargo test` therefore includes ~14 no-op targets that look like passes.

**Bug class.** Silent-skip certification. The suite's green is not a statement about behaviour; it is a statement about the absence of failures among the things that ran.

**Root design cause.** Test opt-in is expressed as an early `return` instead of `#[ignore]` or a hard failure, and the harness has grown "scenario" subcommands with a default that is empty. Nothing ties "certified" to "this list of scenarios ran and asserted N things".

**Blast radius.** Any claim that cites a harness by name. The Settings matrix — the only test that exercises 16 controls against real AppKit — is effectively dead code on the release path.

**Target design.** Delete the scenario multiplexer: one binary per scenario, each `#[test]`-shaped, each with a machine-readable verdict line (`SETTINGS_MATRIX pass=17 controls=17 frames_ok=17`), and a gate step that runs all of them and parses the counts. Skips become `#[ignore]` (visible) or hard failures when a required env var is absent in gate mode.

**Estimated effect.** Turns an asserted-nothing run into ~6 real runs of ~2–5 s each; makes the certification claim true or false.

**How to verify.** `settings_interaction_live --scenario all` today prints OK with zero assertions; after the change the default must fail if no scenario is selected.

---

### 09-F4 — 43 of 48 regression guards assert on source text; the file lists are hand-maintained and already wrong

**Severity: P1.**

**Evidence (MEASURED/READ).**
- `regression_guards.rs` is 1,673 lines / 48 tests. 43 tests call `read()`/`source_corpus()` and assert `contains`/`!contains` on repository files. Five are pure fixtures (`reg_174/175/176/178`, plus the helper checks in `reg_158`).
- Examples of guards whose object is source shape, not behaviour:
  - `reg_074` (`:502-514`) asserts `main.rs` contains `close_retained` and `telemetry_workers` — i.e. that the gate prints a marker. A leak that keeps the print passes.
  - `reg_145` (`:984-1005`) requires the literal `window.setContentSize(NSSize::new(WINDOW_MIN_W, WINDOW_MIN_H))`. Renaming to a constant, or pinning through a helper, breaks the guard; a second resize path elsewhere passes.
  - `reg_147` (`:1034-1054`) and `reg_179` (`:1326-1364`) require the literal tuple `(10u64, 17u64, 1u64)` exactly twice. Any refactor of the ceiling table breaks both; loosening in a third place passes.
  - `reg_090` (`:554-567`) forbids `glance_ui::` in `settings_window.rs`; moving a helper into a submodule that imports `glance_ui` passes.
  - `reg_095` (`:590-600`) asserts `main.rs` contains `frame_gaps` and not `GATE timer_tick`.
  - `reg_109` (`:742-771`) parses `Cargo.toml` and two scripts for a version string — the one place a text guard is the right tool.
- The file lists are hand-written and incomplete: `reg_102` (`:630-651`) checks `["scripts/verify-release-gate.sh", "scripts/gate-settings.sh", "cold_open_live.rs", "glance-e2e/src/live.rs", "settings_hover_protocol_live.rs"]` for `ActivationPolicy::Regular`; `crates/glance-macos/tests/settings_window_qa_live.rs:50` sets exactly that and is not in the list. `reg_107` (`:704-718`) checks only `pasteboard_live.rs` for general-pasteboard use; `pasteboard_live.rs:1144` has a "busy host" skip path.
- The guard corpus is also a scan of `crates/**/*.rs` + `scripts` + `tools/vsession` (`source_corpus`, `:138-154`) for REG-id orphans — a useful check, but it means every guard run reads ~60k lines from disk.

**Bug class.** Guards that fail on refactor and pass on regression ("string tests"). They also create a false sense of coverage: a row is counted as guarded when the guard asserts a comment, a marker name, or a call-site spelling.

**Root design cause.** The behaviour is not reachable from a test, so the test asserts the code's text. That is a symptom of missing seams (09-F5, 09-F6), not a testing-style preference.

**Blast radius.** Any refactor of Settings, gate or packaging: ~23 product rows (21% of the 108 product rows, 15% of the ledger) have **no other guard** (MEASURED: rows whose only cited `.rs` guard is `regression_guards.rs`; 9 of them are Settings). The guards also encode today's file layout into release policy.

**Target design.** A three-level policy, enforced by a meta-test:
1. **Behaviour guards** — the default. Must fail on the described bug with the production code unchanged except for the bug.
2. **Structural guards** — only for build/config/identity facts that have no runtime behaviour (version string, bundle id default, release profile, file permissions). These may read files, but must be declared `Structural` in the ledger and reviewed as policy.
3. **No third level.** Delete every guard that asserts a call site or a comment.

**Estimated effect.** ~1,200 of 1,673 lines deleted; 23 rows must be re-expressed as behaviour or structural proof (several already have a live counterpart). The remaining file-reading guards: ~6.

**How to verify.** For each surviving behavioural guard, apply `git revert` of the fix commit (or the mutation patch) and require red; for each structural guard, cite the decision it encodes.

---

### 09-F5 — The tested seam is not the production seam: `PlatformBridge` has one implementation, and it is the fake

**Severity: P1.**

**Evidence (READ/MEASURED).**
- `crates/glance-core/src/platform.rs:455-463` defines `PlatformBridge` with two methods (`displays`, `execute`). The only implementation in the workspace is `impl PlatformBridge for FakePlatform` (`:627`). The real adapter does not implement it: production dispatch is a 41-arm `match` on `PlatformCommand` in `crates/glance-app/src/main.rs:1550-1650+` (71 `PlatformCommand::` references in that file), mixed with AppKit/Rune/IOKit side effects.
- `FakePlatform` is 294 lines of shipping code (`platform.rs:465-733`, 40% of the file) that mirrors 20 pieces of platform state by hand. 144 assertions in the suite read those mirrored getters (`overlay_visible` 38, `gpu_parked` 42, `passive_edge_monitor_enabled` 20, `passive_edge_focus` 2, `overlay_input` 9, `overlay_size` 8, `cache_trim_count` 5, `shelf_paste_shortcut_registered` 11, `quit_requested` 2).
- Nothing checks that the fake's semantics match the app's interpreter. The 560 core tests therefore prove: the machine emits the right commands **and** the fake models them as the test author expected. They do not prove the app handles them.
- This is not theoretical: REG-154 ("the in-process `cold_open_live` probe reported the first cold-open click dead … harness artefact: the probe posts an NSEvent directly into the app queue, bypassing the WindowServer tracking a real click uses") and REG-157 (hidden-mode occlusion) are both cases where a test-side model diverged from the real host and produced a false verdict. REG-154 was "resolved" by reclassifying the failure as a harness artefact, not by making the harness faithful.
- `glance-e2e`'s `CoreNotchDriver` is a **third** model: it re-implements timer scheduling in `lib.rs:205-264` (deadlines list, `next_due`, 10,000-iteration bound) instead of using the session's timer state.

**Bug class.** Fake drift / model-reality divergence. Every test that passes is evidence about a model, and the model is maintained by hand in parallel with the product.

**Root design cause.** The platform boundary was never made a real seam. `NotchSession` depends on a concrete fake for tests and on free side effects in `main.rs` for production; the command interpreter is a god-match in the 7,279-line `main.rs`, so it cannot be instantiated in a test.

**Blast radius.** All 560 core tests + 51 e2e tests can be green while the app mis-handles a command. The only detectors are 20 live harness binaries (6 no-op by default) and the user.

**Target design.**
```rust
// production implements the same trait the tests use
struct MacPlatform { overlay: OverlayHandle, settings: SettingsSlot, media: …, … }
impl PlatformBridge for MacPlatform { … }   // move main.rs:1550-1650 here

// one script, two implementations, compare observable state after every command
fn conformance<A: PlatformBridge, B: PlatformBridge>(a: &mut A, b: &mut B, script: &[PlatformCommand]) -> Vec<Diff>;
```
The conformance suite replays command scripts (including the 38 variants the tests already assert) through `FakePlatform` and `MacPlatform` (with AppKit stubs behind the same trait) and diffs the observable model: visible/parked/warm/input/size/timers/config. Any divergence is a test failure, not a harness artefact.

**Estimated effect.** Moves ~1,100 lines out of `main.rs` into a testable adapter; makes the fake's 294 lines a checked specification; catches the REG-154/REG-157 class before the user does. Migration: 1–2 days for the trait extraction, then the conformance script grows one command at a time.

**How to verify.** Replay a 20-command script through both and diff; then change one arm in `MacPlatform` and confirm a diff.

---

### 09-F6 — Test topology is inverted: the untestable module is the one with the most test scaffolding

**Severity: P1.**

**Evidence (MEASURED).**
- Settings model (`glance-core/src/settings.rs`, 1,421 lines) has 5 test files and 41 tests (`settings.rs`, `settings_edges.rs`, `settings_effects.rs`, `settings_hover.rs`, `settings_session.rs`, plus e2e) — all headless, all behavioural. This is the good half.
- Settings view (`settings_window.rs` 5,834 + submodules = 10,793 lines) has: 1 procedural live harness (1,528 lines), 2 more live harnesses (326 lines), 9 source-grep guards in `regression_guards.rs` (9 of the ledger's product rows), and 0 tests that can assert a row's frame.
- The view contains **1,033 lines of test/gate machinery**: `gate.rs` 740, `ca_trace.rs` 141, `telemetry.rs` 109, `session_log.rs` 43 — 9.6% of the module. Plus **810 lines** occupied by 51 top-level `pub fn qa_*` accessors in `settings_window.rs`, and 54 such functions across `glance-macos` with 140 call sites in tests.
- Total test-only code inside the Settings module ≈ 1,800 lines (16.7%). It still cannot see the bug in 09-F1.
- By contrast the core state machine (2,609 lines) has 1,311 lines of `notch_machine.rs` alone, including a 2,000-step invariant walk (`:975-1105`) — and it finds real bugs because the invariants are about observable state.

**Bug class.** Test scaffolding substituting for testability (and for architecture). The `qa_*` surface is a second API that can do things the user cannot (`qa_scroll`, `qa_hover_row`, `qa_prepare_appearance`, `qa_set_bottom_left`, `qa_inject_memory_mb`, `qa_spin`), so tests exercise paths the user never takes and miss paths the user does.

**Root design cause.** The view has no model. Layout, state, identity and behaviour are one ObjC class, so the only way to test anything is to reach in with a hook. Every hook is a fidelity risk and a maintenance cost.

**Blast radius.** Settings is 24 of 150 fix commits and the area the user hit. It is also the module v1.4 is least likely to rewrite (the notch is being replaced; Settings stays AppKit), so the cost persists.

**Target design.** The `PageSpec` + `PageView` split from 09-F1. The spec is the test surface (pure data, assertable: every control, label, caption, binding, focus order); the view is a thin interpreter testable through one `PageView` trait (`frames()`, `hit_test()`, `is_key()`, `scroll_to(row)`). `qa_*` shrinks to ~6 generic accessors on that trait. Delete `gate.rs`'s layout assertions in favour of `check_layout`; keep the pixel/contrast harness.

**Estimated effect.** −1,000 lines of `qa_*`, −400 lines of gate code; the matrix becomes ~40 lines of spec assertions plus 3 live scenarios. Model tests (41) stay; view tests become possible.

**How to verify.** The spec test fails if a control is removed from the spec; the layout checker fails if it is removed from the view. Today only the first is expressible, and neither exists.

---

### 09-F7 — 31% of the regression ledger is test-side bugs: the harness is a second product

**Severity: P1.**

**Evidence (MEASURED).** Classification of all 157 rows (full table below, `09-appendix/ledger-classification.tsv`): 35 harness artefacts, 9 harness-safety defects, 5 measurement defects = **49 rows (31%) are not product bugs at all**. Examples: REG-094 (gate sampled only settled values), REG-095 (NSTimer tick misreported 9–10 ms), REG-102 (harness pre-activated the app), REG-103 (forced redraw hid stale rows), REG-104 (synthetic click bypassed hit-testing), REG-138 (certified in background mode), REG-148 (real-input certified the wrong binary), REG-154 (in-process click false negative), REG-157 (hidden window occlusion froze the spring), REG-158 (tier guard accepted comments), REG-162 (soak masked failures), REG-185 (calibration forgeable). Nine more are harness *safety* defects: REG-107 (user's pasteboard), REG-108 (overwrote a user file), REG-170 (launched Discord), REG-172 (idle auto-start), REG-181 (`exit()` skipped restore), REG-180 (launched TextEdit).

**Bug class.** A test harness complex enough to have its own regression history. The harness (vsession ~49k lines, 54 `qa_*`, 43 env vars, 20 procedural binaries, 3 shell tiers, a calibration record) is now a second product whose bugs are indistinguishable from product bugs in the same ledger.

**Root design cause.** The product has no seam at the OS boundary (09-F5) and no description of its surfaces (09-F1), so verification had to be built as an external agent that drives pixels and private APIs. Every fidelity gap in that agent becomes a class of false verdicts, and every safety gap becomes a risk to the user's machine.

**Blast radius.** Release confidence, developer time (258 commits touch test dirs; 93/150 fix commits touch tests), and user trust (real-input runs touch the user's cursor, clipboard, menu bar and frontmost app).

**Target design.** Shrink the external agent to the irreducible minimum: (a) product seams that make behaviour testable in-process (09-F5/F6), (b) five to seven live smoke scenarios, (c) the vsession used only for the things that genuinely need a virtual display/focus (auditor 10's redesign). Every remaining harness capability must have a fidelity self-test (vsession already has some: REG-156/157), and harness bugs must live in a separate `harness-regressions.md` so the product ledger stays a product ledger.

**Estimated effect.** Test-side ledger share from 31% to <10%; −4,000 lines of harness-adjacent test code (the live harnesses, not vsession itself).

**How to verify.** Count entries per ledger; a release-gate bug and a product bug should never share a table.

---

### 09-F8 — 12,000 lines of tests are attached to the component v1.4 deletes

**Severity: P1** (imminent waste; also an opportunity).

**Evidence (MEASURED).**
- `glance-ui/tests`: 9,383 lines, 123 tests, 15 files, 417 `KEY_*` element references, 61 `assert_contained*` calls in 5 of 15 files, all built on `Runtime<NotchShellState>` and Rune element trees.
- `glance-app/tests/headless_e2e.rs` + `notch_contrast_live.rs` + `live_window_contrast.rs`: 2,443 lines of scene/pixel tests that drive `--scene`/`--snap`/`--tree` through the Rune renderer.
- v1.4 plan (brief §3, #67/#68–78) replaces Rune with a native notch. When it lands, `glance-ui` and the scene renderer go; these ~11,800 lines either die or must be rewritten against the native view.
- The one layer explicitly designed to survive is `glance-e2e` (2,371 lines, 51 tests): `NotchDriver` has no Rune type (`lib.rs:1-12`, `README.md:3-6`), and `open_driver()` is the single line a native implementation changes (`notch_e2e.rs:24-26`). But only 45 of the behaviours live there; the other ~30 UI behaviours (tab underline flight, motion speed, native media-time layer, compact spectrum, monochrome layout) exist only as Rune tests.
- The app scene fixtures (34 named scenes, ~700 lines of `sample_*` in `main.rs:183-900`, plus 1,393 lines of `live_e2e.rs`) are also Rune-shaped and test-only but compile into the shipping binary (the `dev-tooling` feature is declared at `Cargo.toml:11` but referenced nowhere in `src`, so it gates nothing).

**Bug class.** Platform-coupled test assets: tests that verify the implementation you are about to throw away, and therefore cannot protect the replacement.

**Root design cause.** The renderer-independent seam was invented late (2026-11-28) and only partially adopted. Behaviour that should live in the driver (or in the model) leaked into Rune tests because it was easier to assert on an element tree.

**Blast radius.** The v1.4 migration: 123 tests will fail to compile/run; the native notch will start with ~45 e2e scenarios and no UI-level coverage of tabs, motion, media-time or compact layout.

**Target design.** Move behaviour, not pixels, into the driver before v1.4:
- Extend `NotchContent` with the fields the UI tests assert (`tab_underline_x`, `motion_progress`, `media_time_labels`, `compact_spectrum_bars`, `layout_regions`) so the same scenarios assert behaviour on both renderers.
- Keep ~8 Rune-only tests for things that are inherently renderer-specific (pixel containment, contrast, blur) and delete the rest.
- Move scene fixtures behind `#[cfg(feature = "dev-tooling")]` so the shipping binary stops carrying them.

**Estimated effect.** UI tests 9,383 → ~2,500 lines; e2e 2,371 → ~4,000 (absorbs behaviour); net −5,000 lines with the same or better coverage of the native notch. Binary: removes ~2,100 lines of scene/QA code from the shipped app.

**How to verify.** Implement a stub `NativeNotchDriver` over the same `NotchDriver` trait with a fake view; the 45 e2e scenarios must pass unchanged. Today that is already true for 45 tests — the work is moving the other 30.

---

### 09-F9 — No visual baselines; "inside the bounds" is the whole visual contract

**Severity: P1** (it is why a wrong-looking UI can ship).

**Evidence (READ/MEASURED).**
- `headless_e2e.rs` renders real Metal PNGs but never compares them to a reference: it asserts PNG magic/len (`:138-146`), alpha pixels only inside the shell rect (`:161-203`), zero blur passes and no duplicate-key warnings (`:148-159`), and a handful of element rects/text. A pane that renders 40% empty passes every one of those.
- `notch_contrast_live.rs` samples foreground/background pairs and asserts WCAG ratios; `live_window_contrast.rs` does the same on the live overlay. Contrast is the only visual property asserted.
- `theme.rs` asserts palette tokens, luminance ordering and a banned-API list via `include_str!` (`:430-521`). Good for tokens, blind to composition.
- There are no committed golden images: `find . -name '*.png'` yields assets, one test fixture, and manual vsession evidence. No `insta`, no image diff, no snapshot directory.
- The Settings live pixel check samples sidebar pill colors (`assert_live_sidebar`, `:415-507`) — contrast and "exactly one accent row", not layout.

**Bug class.** "Looks wrong but is inside the box": clipping with a background fill, overlapping labels, wrong z-order, missing sections, stale rows that repaint the background. All pass.

**Root design cause.** Snapshot testing was never adopted (probably because the renderer was expected to change), so the only stable visual assertions are geometric inequalities.

**Blast radius.** Every visual regression that does not change a rect constant or a token. The user's bug is exactly this class plus a layout-completeness failure.

**Target design.** Two layers:
1. **Structural layout invariants** (09-F1) — the primary detector, cheap, deterministic, no baselines.
2. **A small golden set** — 6 rendered states (warm, compact music, expanded home, shelf populated, settings general top, settings general bottom) compared with a perceptual threshold, stored under `crates/glance-app/tests/golden/`, regenerated only by an explicit `UPDATE_GOLDEN=1` run. This catches composition drift that invariants miss.

**Estimated effect.** +6 files, ~150 lines of diff harness; catches the class that currently only the user catches.

**How to verify.** Remove the Animation Speed row; the golden for "settings general bottom" differs, and the layout checker fails first.

---

### 09-F10 — Fixtures are copy-pasted; 6,868 lines of preamble and no shared test-support crate

**Severity: P2.**

**Evidence (MEASURED).**
- Duplicated helper definitions across test files: `make_runtime` 12 files, `macbook_display` 12, `step_seconds` 9, `fast_config` 8, `click_key` 6, `week_snapshot` 5, `sample_track` 4, `assert_contained_in` 4, `assert_rect_approx` 4, `element_text` 2.
- Fixture preamble (lines before the first `#[test]`) totals 6,868 lines in unit-test files; the 20 harness binaries add 6,783 lines that are entirely fixture+scenario code.
- The same MacBook geometry literal (`1512×982`, `visible 38`, `aux 657/657`, scale 2.0) appears in 12 files; the same week (2026-11-23, `1_795_392_000`) in 5.
- `glance-e2e/src/lib.rs` exports `default_display()` and `default_geometry()` — the only shared fixture in the workspace — and the core tests do not use it (they cannot: `glance-core` must not depend on `glance-e2e`).

**Bug class.** Fixture drift: one file's display has a 224 pt notch, another's 202 pt, a third's 214 pt, and a test can pass because its private geometry happens to match the code. Also pure maintenance cost.

**Root design cause.** No `glance-testkit` crate. Each integration test is its own binary and cannot share modules except via a path dependency.

**Blast radius.** 6,868 lines to maintain; every geometry/model change edits N files; the "which display is the real MacBook" question has no single answer.

**Target design.** `crates/glance-testkit` (dev-dependency only): displays (14"/16"/external/non-notched), tracks/weeks/artwork/shelf fixtures, `Runtime` builder, `assert_contained`, `assert_legal` (09-F11), seeded `Rng`. Core, UI, e2e and app tests import it.

**Estimated effect.** −3,500 to −4,000 lines; one definition of the reference display; the geometry constants become named and reviewable.

**How to verify.** Delete a field from the reference display; every test that should care fails in one place.

---

### 09-F11 — No model-based exploration of the real hosts; three bespoke walks, one ignored stress run

**Severity: P1** (this is the capability that would have found the clipping bug and the next ten).

**Evidence (READ/MEASURED).**
- Three hand-written random walks, each with its own hand-written invariants: `notch_machine.rs:975-1105` (2,000 steps, 15-event alphabet, an inline ~70-line invariant block), `battery_bridge.rs:585-665` (1,500 steps), `multimonitor_fullscreen_bridge.rs:741-904` (400 steps). Each is a copy of the same idea with a different alphabet and a different invariant set.
- `glance-e2e/tests/notch_stress.rs` is a better version — 20-event alphabet, 9 invariant families (`assert_invariants`, `:128-243`), memory growth, quiescence — but it is `#[ignore]` (`:246`), defaults to 600 s, and no gate runs it (`grep notch_stress scripts/` → nothing).
- Nothing explores the UI tree, the Settings view, the platform adapter, or the live app. There is no shrinking, no seed corpus, no CI seed sweep.
- The invariant sets are local functions, not reusable: `assert_invariants` in `notch_stress.rs` cannot be called from `notch_machine.rs`, and the core walk re-implements a subset inline.
- The suite's own history shows the gap: the user's bug is a *sequence* (open → build → pane switch → close → reopen) that no test enumerates.

**Bug class.** Unenumerated state sequences: the bug needs a particular interleaving of async build, layout queue, show and resize; the suite covers the sequences someone thought of.

**Root design cause.** No shared invariant checker and no shared event alphabet; exploration is an afterthought in three files, not a capability of the suite.

**Target design.**
```rust
trait Invariants { fn violations(&self) -> Vec<Violation>; }   // implemented by machine state,
                                                              // NotchContent, PageView, app obs
struct Explorer<D: NotchDriver> { driver: D, rng: Rng, alphabet: Vec<Event>, steps: usize }
impl<D: NotchDriver> Explorer<D> {
    fn run(&mut self, seed: u64) -> Result<(), Failure>;  // checks invariants after every step
}
// same explorer over CoreNotchDriver (in-process, 10k steps/s) and LiveAppDriver (real app, 10 steps/s)
// and over a SettingsHost driver (open/close/pane/resize/scroll/theme)
```
Failing seeds are written to `tests/seeds/<n>.txt` and replayed as deterministic tests. The gate would run 100 seeds × 2,000 steps against the core driver (seconds) and 3 seeds × 100 steps against the live app (minutes).

**Estimated effect.** Turns three one-off walks into one capability; the clipping class is reached within a few hundred random (open, switch, resize, close) sequences; the same harness exercises the native notch in v1.4. Cost: ~400 lines of testkit + one driver for Settings.

**How to verify.** Seed the explorer with the current tree; it must find the pane-layout wedge (a `pane_laid_out == false` after open) within the budget — then keep that seed as a permanent test.

---

### 09-F12 — Live tests rely on sleeps and real time; the live driver cannot express long scenarios

**Severity: P2.**

**Evidence (READ/MEASURED).**
- 109 `thread::sleep`/`spin(` call sites in tests; 254 `Duration::from_millis` literals.
- `LiveAppDriver::advance` sleeps the full requested duration (`live.rs:751-770`), so a scenario that advances 60 s takes 60 s. `notch_e2e.rs` has one 60 s advance and one 3 s advance; per-test process spawn adds 350 ms + `settle_after` 50 ms on every phase change.
- `timing_slack()` is 20 ms (`live.rs:811-813`) and the e2e helpers add 1 ms around deadlines; the assertions are "just before/just after" a deadline, so a slow machine can flip them.
- The live harness's own comments admit the workaround: `settings_interaction_live.rs:1507-1519` relaxes the focus guard unless `GLANCE_SETTINGS_STRICT_FOCUS` is set, "the user may move their own pointer during a long run"; `pasteboard_live.rs:1144` skips strict equality on a busy host.
- Flakiness is handled by widening or skipping, not by making the assertion deterministic.

**Bug class.** Timing-flaky live tests that get skipped; long-duration state (sleep/wake, hour-long media, midnight rollover) never exercised live.

**Root design cause.** The live driver has no virtual clock and no way to fast-forward the app's timers; it treats wall-clock as the only time source.

**Blast radius.** Live confidence is limited to short scenarios; the 20-minute soak measures memory only. The user's machine is touched for minutes per run.

**Target design.** A test-only clock injection at the app boundary (`GLANCE_FAKE_CLOCK_MS` or a `Clock` trait), so the live app can jump to a deadline in one step while still using the real event loop for everything else. Then `advance(60s)` is a message, not a sleep, and long-session scenarios become cheap. Keep 2–3 true wall-clock tests for scheduling fidelity.

**Estimated effect.** Live suite from ~5–10 min to <60 s; enables hour-long/midnight/sleep scenarios; removes most `timing_slack`.

**How to verify.** Live `notch_e2e` full run time and flake rate before/after; both should drop.

---

### 09-F13 — No coverage denominator: 800 tests, no mapping to requirements, one "call every getter" test

**Severity: P2.**

**Evidence (READ/MEASURED).**
- No coverage tooling or config in the repo; no CI; no `tarpaulin`/`llvm-cov` in scripts.
- `settings_edges.rs:33-64` is a single test that calls every model getter and asserts trivia (`model.revision() == 0`, `tab_from_index(3) == None`, tab header strings). It raises line coverage without asserting a behaviour.
- 49 of 800 tests are named `reg_*` after ledger IDs; 186 `REG-` markers in 56 files. Names describe bugs, not behaviours, so a failure report reads "reg_072 failed" rather than "settings geometry".
- The docs' quality claim is a test count ("753 tests, 0 failed"), which is not a statement about coverage.

**Bug class.** Vanity metrics; missing requirements traceability. The suite cannot answer "is feature X tested?" except by grep.

**Root design cause.** No product spec (no `GLOSSARY.md`, no requirements table) and no convention that a test names the promise it protects.

**Blast radius.** Review and release decisions; onboarding (a newcomer cannot tell which of 800 tests matter).

**Target design.** A `docs/spec/` table of user-facing promises (`S-01 hover reveals in ≤X ms`, `S-02 every Settings control is reachable`, …) and a `#[spec("S-02")]` attribute or a naming convention (`hover_reveals_after_delay`). A meta-test asserts every spec ID has at least one behavioural test and every behavioural test cites a spec ID. Coverage of specs, not lines.

**Estimated effect.** ~150 spec rows is enough for the whole product; the mapping exposes the Settings view's zero immediately.

**How to verify.** Generate the table from the tests; the empty rows are the audit's gap list.

---

### 09-F14 — The suite's names and organisation encode bug history, not behaviour

**Severity: P3.**

**Evidence (READ).** 49 `reg_*` test names; 186 `// REG-xxx` markers, many attached to tests whose name describes something else; test files named after features but containing cross-cutting guards (`regression_guards.rs` mixes packaging, identity, gate text, FFI, Settings structure and ledger meta). `docs/regressions.md` rows cite tests by `::name` where the same behaviour has 2–4 near-duplicate tests across core/ui/e2e (e.g. REG-020 cites both `overlay_grow` and `presentation`; REG-024 cites three layers).

**Bug class.** Maintenance friction; duplicate tests that assert the same invariant at different layers and drift apart; failure reports that name a ticket rather than a promise.

**Root design cause.** The ledger ID became the primary key of the test suite, so tests were appended per bug rather than per behaviour, and the same invariant was re-asserted at every layer that could see it.

**Blast radius.** Failure triage, review time, and the ~10–15% of tests that duplicate another layer's assertion. Not a correctness risk by itself.

**Target design.** Rename by behaviour; keep the REG id in a `#[reg(...)]` attribute (or a comment) but not in the name. Deduplicate: one invariant should be asserted once, at the lowest layer that can see it, and the higher layers should assert *integration*, not repeat the invariant.

**Estimated effect.** −10–15% test count with no loss; failure messages become readable.

**How to verify.** Grep the ledger for behaviours cited at 2+ layers; for each, delete the higher-layer duplicate and confirm the failure is still caught at the lower layer.

---

### 09-F15 — The meta-guard's floor lets half the ledger be deleted

**Severity: P2** (small, precise, easy to fix).

**Evidence (READ).** `regression_guards.rs:1262-1266`: `assert!(ids.len() >= 106)`. The ledger has 157. Deleting any 51 rows passes. `refs_checked >= ids.len()` only requires one resolvable reference per remaining row. REG-147 (a documentation row, "no") and REG-154 (a "confirmation", not a bug) are counted as entries.

**Bug class.** Meta-guard weakness: the thing that protects the ledger has a tolerance larger than the information it protects. It is the same class as the product's hand-maintained registries — a threshold that once matched reality and was never re-derived.

**Root design cause.** The count was written as a floor to avoid churn, not derived from the data.

**Blast radius.** A future "cleanup" commit can halve the ledger and still pass `check-regressions.sh`, which is the only automated test step in the release gate.

**Target design.** Derive the expected set from a typed registry, or at minimum assert `ids.len() == <count>` and update it in the same commit as the ledger; separate `bug`, `policy` and `harness` registries.

**Estimated effect.** Closes a one-line hole that currently makes the ledger's own guarantee unenforceable.

**How to verify.** Delete a row; the guard must fail. Today it passes for 51 of them.

---

### 2.16 The ledger, classified (all 157 entries)

Classification method: each row read from `docs/regressions.md`, assigned one primary bug class from the vocabulary below, the area it touches, the **strongest executable guard** it cites, and whether a structural design would make the class impossible (`impossible`), always detected (`caught`), neither (`no`), or whether the row is test-side (`test-side`).

Class vocabulary: `state-staleness` (cached/derived copy not invalidated), `duplicate-truth` (same fact in ≥2 places), `derived-format` (a label/string derived in more than one place), `timer/ordering`, `geometry`, `perf/CPU`, `parse/validation`, `async-completion`, `memory`, `resource-lifetime`, `identity/namespace`, `input-routing`, `threading/reentrancy`, `FFI/panic`, `docs/copy`, `focus/keys`, `visual-contract`, `config-sync`, `data-loss`, `harness-artefact`, `harness-safety`, `measurement`.

Distribution (MEASURED, `09-appendix/ledger-classification.tsv`):

| Class | Rows |
|---|---|
| harness artefact | 35 |
| state staleness | 24 |
| harness safety | 9 |
| timer/ordering | 7 |
| geometry | 7 |
| perf/CPU | 7 |
| parse/validation | 6 |
| async completion | 6 |
| memory | 6 |
| measurement | 5 |
| duplicate truth | 5 |
| identity/namespace | 5 |
| resource lifetime | 5 |
| input routing | 5 |
| threading/reentrancy | 5 |
| FFI/panic | 4 |
| derived format | 4 |
| docs/copy | 3 |
| focus/keys | 3 |
| visual contract | 2 |
| config sync | 1 |
| data loss | 1 |

Verdicts: **impossible 73, caught 34, no 1, test-side 49.** Of the 108 product rows, 73 (68%) would be unrepresentable under a design with a single source of truth, typed state, one owner per resource and a generated UI. Of the 108 product rows, **23 are guarded by source/script text** (19 of them with no behavioural companion) and **18 only by a live harness**; the remaining 67 have a behavioural/unit/UI guard.

| REG | Tier | Class | Area | Guard | Structural fix? |
|---|---|---|---|---|---|
| REG-001 | headless | timer/ordering | compact-media | UI-tree | impossible |
| REG-002 | headless | state-staleness | media-clock | behaviour (core+fake) | impossible |
| REG-003 | headless | state-staleness | media-adapter | unit | impossible |
| REG-004 | headless | state-staleness | media-clock | behaviour (core+fake) | impossible |
| REG-005 | headless | state-staleness | media-clock | behaviour (core+fake) | impossible |
| REG-006 | headless | derived-format | media-labels | behaviour (core+fake) | impossible |
| REG-007 | visible | state-staleness | overlay-style | live AppKit | impossible |
| REG-008 | headless, visible | duplicate-truth | compact-media | UI-tree | impossible |
| REG-009 | headless | timer/ordering | compact-media | behaviour (core+fake) | caught |
| REG-010 | visible | geometry | media-labels | behaviour+UI | caught |
| REG-011 | headless | parse/validation | media-coverage | behaviour (core+fake) | no |
| REG-020 | headless | geometry | presentation | UI-tree | impossible |
| REG-021 | headless | perf/CPU | compact-pill | behaviour (core+fake) | caught |
| REG-022 | headless | input-routing | compact-pill | behaviour (core+fake) | caught |
| REG-023 | headless | timer/ordering | presentation | behaviour (core+fake) | caught |
| REG-024 | headless | state-staleness | hover | behaviour (core+fake) | impossible |
| REG-025 | headless | state-staleness | hover | behaviour (core+fake) | impossible |
| REG-026 | headless, visible | async-completion | settings-hover | behaviour (core+fake) | impossible |
| REG-027 | headless | state-staleness | settings-hover | behaviour (core+fake) | impossible |
| REG-028 | headless | duplicate-truth | hover | behaviour (core+fake) | impossible |
| REG-029 | headless | duplicate-truth | hover | behaviour (core+fake) | impossible |
| REG-030 | visible | FFI/panic | input | live AppKit | caught |
| REG-040 | headless | visual-contract | shelf-layout | UI-tree | caught |
| REG-041 | headless | parse/validation | paste | behaviour (core+fake) | impossible |
| REG-042 | headless, visible | parse/validation | paste | behaviour (core+fake) | impossible |
| REG-043 | visible | duplicate-truth | paste | live AppKit | impossible |
| REG-044 | headless | input-routing | paste | behaviour (core+fake) | caught |
| REG-045 | headless | input-routing | shelf-select | UI-tree | caught |
| REG-046 | visible | resource-lifetime | quicklook | live AppKit | impossible |
| REG-047 | headless, hidden | resource-lifetime | teardown | behaviour (core+fake) | caught |
| REG-050 | headless | state-staleness | calendar | behaviour (core+fake) | caught |
| REG-051 | headless | state-staleness | calendar | behaviour (core+fake) | impossible |
| REG-052 | headless | state-staleness | calendar | behaviour (core+fake) | impossible |
| REG-053 | headless | config-sync | calendar | behaviour (core+fake) | impossible |
| REG-054 | headless | async-completion | calendar | behaviour (core+fake) | impossible |
| REG-055 | headless | async-completion | calendar | behaviour (core+fake) | impossible |
| REG-056 | headless, visible | async-completion | settings-view | source-grep | caught |
| REG-060 | headless | FFI/panic | objc-guard | unit | impossible |
| REG-061 | headless, visible | threading/reentrancy | settings-view | live AppKit | impossible |
| REG-062 | headless | FFI/panic | objc-guard | unit | impossible |
| REG-063 | visible | duplicate-truth | settings-view | live AppKit | impossible |
| REG-064 | visible | visual-contract | settings-view | unit+live | impossible |
| REG-065 | visible | input-routing | settings-view | live AppKit | caught |
| REG-066 | headless, visible | async-completion | settings-view | grep+live | caught |
| REG-067 | headless | state-staleness | settings-telemetry | behaviour (core+fake) | impossible |
| REG-068 | visible | focus/keys | settings-view | live AppKit | caught |
| REG-069 | visible | focus/keys | activation | live AppKit | caught |
| REG-070 | headless, real-display-perf | perf/CPU | settings-build | behaviour (core+fake) | caught |
| REG-071 | headless, real-display-perf | perf/CPU | settings-panes | behaviour (core+fake) | caught |
| REG-072 | headless, visible | geometry | settings-view | source-grep | caught |
| REG-073 | headless, visible, real-display-perf | memory | settings-view | source-grep | caught |
| REG-074 | headless, real-display-perf | resource-lifetime | settings-view | source-grep | caught |
| REG-075 | headless, real-display-perf | perf/CPU | settings-telemetry | behaviour (core+fake) | caught |
| REG-076 | headless, hidden, real-cursor | input-routing | settings-view | grep+real-cursor | caught |
| REG-077 | visible | focus/keys | activation | live AppKit | caught |
| REG-078 | headless, real-display-perf | timer/ordering | settings-panes | behaviour (core+fake) | caught |
| REG-079 | headless, visible | geometry | settings-view | source-grep | caught |
| REG-080 | headless | docs/copy | settings-view | source-grep | impossible |
| REG-081 | headless, visible, real-display-perf | threading/reentrancy | settings-telemetry | behaviour (core+fake) | impossible |
| REG-090 | headless, visible | memory | settings-arch | source-grep | impossible |
| REG-091 | real-display-perf | memory | renderer | vsession | caught |
| REG-092 | headless, real-display-perf | memory | allocator | behaviour+vsession | caught |
| REG-093 | headless | identity/namespace | startup | source-grep | impossible |
| REG-094 | headless | measurement | release-gate | behaviour (core+fake) | test-side |
| REG-095 | headless, real-display-perf | measurement | release-gate | source-grep | test-side |
| REG-096 | real-display-perf | measurement | release-gate | vsession | test-side |
| REG-100 | headless | identity/namespace | data-root | unit | impossible |
| REG-101 | headless | identity/namespace | bundle | source-grep | impossible |
| REG-102 | headless | harness-artefact | harness | source-grep | test-side |
| REG-103 | headless, visible | harness-artefact | harness | source-grep | test-side |
| REG-104 | headless, real-cursor | harness-artefact | harness | source-grep | test-side |
| REG-105 | visible | harness-artefact | live-e2e | live AppKit | test-side |
| REG-106 | real-cursor | harness-artefact | real-input | gate-script text | test-side |
| REG-107 | headless, visible | harness-safety | harness | source-grep | test-side |
| REG-108 | headless | data-loss | packaging | source-grep | impossible |
| REG-109 | headless | derived-format | version | source-grep | impossible |
| REG-110 | headless | state-staleness | settings-session | behaviour (core+fake) | impossible |
| REG-111 | headless, real-display-perf | state-staleness | settings-telemetry | behaviour (core+fake) | impossible |
| REG-112 | real-display-perf | memory | renderer | vsession | caught |
| REG-113 | visible | geometry | settings-view | live AppKit | impossible |
| REG-114 | visible | geometry | share | live AppKit | caught |
| REG-115 | visible | resource-lifetime | media-helper | live AppKit | impossible |
| REG-116 | headless | timer/ordering | presentation | UI-tree | impossible |
| REG-117 | visible | threading/reentrancy | media-helper | live AppKit | impossible |
| REG-118 | headless | geometry | media-time | unit | impossible |
| REG-119 | headless | state-staleness | media-session | behaviour (core+fake) | impossible |
| REG-120 | headless, visible | state-staleness | artwork | behaviour (core+fake) | impossible |
| REG-121 | headless | parse/validation | media-parser | unit | impossible |
| REG-122 | headless | timer/ordering | media-clock | behaviour (core+fake) | impossible |
| REG-123 | headless | parse/validation | media-decode | unit | impossible |
| REG-124 | headless, real-display-perf | derived-format | settings-budget | behaviour (core+fake) | impossible |
| REG-125 | headless | state-staleness | media-revision | behaviour (core+fake) | impossible |
| REG-126 | visible | threading/reentrancy | artwork | live AppKit | impossible |
| REG-127 | headless | duplicate-truth | motion | behaviour+UI | impossible |
| REG-128 | headless | state-staleness | media-source | behaviour (core+fake) | impossible |
| REG-129 | headless | parse/validation | media-helper | source-grep | impossible |
| REG-130 | real-cursor | harness-artefact | harness | real-cursor | test-side |
| REG-131 | headless | docs/copy | docs | UI-tree | impossible |
| REG-132 | headless | duplicate-truth | tab-nav | UI-tree | impossible |
| REG-133 | headless | state-staleness | hover | behaviour (core+fake) | impossible |
| REG-134 | headless | derived-format | calendar | behaviour+UI | impossible |
| REG-135 | headless, real-display-perf | perf/CPU | settings-telemetry | behaviour (core+fake) | caught |
| REG-136 | real-display-perf | memory | settings-arch | vsession | impossible |
| REG-138 | real-display-perf | harness-artefact | release-gate | gate-script text | test-side |
| REG-139 | headless, real-display-perf | state-staleness | artwork | behaviour (core+fake) | impossible |
| REG-140 | headless | state-staleness | displays | behaviour (core+fake) | caught |
| REG-141 | headless | state-staleness | battery | behaviour (core+fake) | impossible |
| REG-142 | headless | state-staleness | calendar-worker | behaviour (core+fake) | impossible |
| REG-143 | headless | FFI/panic | build-profile | source-grep | impossible |
| REG-144 | headless | async-completion | settings-view | source-grep | caught |
| REG-145 | headless | state-staleness | settings-view | source-grep | impossible |
| REG-146 | headless | measurement | release-gate | source-grep | test-side |
| REG-147 | headless | docs/copy | release-gate | meta-guard | impossible |
| REG-148 | headless, real-cursor | harness-artefact | real-input | grep+real-cursor | test-side |
| REG-149 | headless | threading/reentrancy | calendar-worker | behaviour (core+fake) | impossible |
| REG-150 | headless | timer/ordering | preview | behaviour (core+fake) | impossible |
| REG-151 | headless | identity/namespace | data-root | unit+grep | impossible |
| REG-152 | headless | identity/namespace | bundle | source-grep | impossible |
| REG-153 | headless | perf/CPU | hover-log | unit+grep | impossible |
| REG-178 | real-cursor | harness-artefact | real-input | gate-script text | test-side |
| REG-177 | headless | harness-artefact | vsession | gate-script text | test-side |
| REG-176 | real-cursor | harness-artefact | real-input | gate-script text | test-side |
| REG-175 | real-cursor | harness-artefact | real-input | gate-script text | test-side |
| REG-174 | real-cursor | harness-safety | real-input | gate-script text | test-side |
| REG-173 | hidden | harness-artefact | vsession | vsession | test-side |
| REG-172 | headless | harness-safety | harness | gate-script text | test-side |
| REG-171 | hidden | harness-artefact | vsession | vsession | test-side |
| REG-170 | headless | harness-safety | harness | gate-script text | test-side |
| REG-158 | headless | harness-artefact | gate-meta | meta-guard | test-side |
| REG-159 | visible | harness-artefact | harness | gate-script text | test-side |
| REG-160 | hidden | harness-safety | vsession | vsession | test-side |
| REG-161 | visible | harness-artefact | harness | gate-script text | test-side |
| REG-162 | hidden | harness-artefact | harness | gate-script text | test-side |
| REG-163 | hidden | harness-artefact | harness | gate-script text | test-side |
| REG-164 | hidden | harness-artefact | harness | vsession | test-side |
| REG-165 | headless | harness-safety | vsession | unit | test-side |
| REG-166 | hidden | harness-artefact | vsession | source-grep | test-side |
| REG-167 | hidden | harness-artefact | harness | gate-script text | test-side |
| REG-168 | headless | harness-safety | harness | gate-script text | test-side |
| REG-169 | headless | resource-lifetime | vsession | source-grep | impossible |
| REG-157 | hidden | harness-artefact | vsession | vsession | test-side |
| REG-156 | hidden, visible | harness-artefact | vsession | vsession | test-side |
| REG-155 | hidden | harness-artefact | vsession | vsession | test-side |
| REG-154 | real-cursor | harness-artefact | harness | real-cursor | test-side |
| REG-179 | headless | measurement | release-gate | source-grep | test-side |
| REG-180 | headless | harness-safety | harness | source-grep | test-side |
| REG-181 | real-cursor | harness-safety | harness | source-grep | test-side |
| REG-182 | headless, hidden | harness-artefact | harness | gate-script text | test-side |
| REG-185 | headless | harness-artefact | harness | gate-script text | test-side |
| REG-190 | hidden | harness-artefact | vsession | gate-script text | test-side |
| REG-191 | hidden | perf/CPU | vsession | source-grep | caught |
| REG-186 | headless | harness-artefact | harness | gate-script text | test-side |
| REG-187 | hidden, visible | harness-artefact | harness | gate-script text | test-side |
| REG-188 | headless | harness-artefact | harness | gate-script text | test-side |
| REG-189 | hidden | harness-artefact | harness | source-grep | test-side |
| REG-183 | hidden | harness-artefact | harness | gate-script text | test-side |
| REG-184 | hidden | harness-artefact | harness | source-grep | test-side |


### 2.17 What the tests actually assert, by layer

**Core (560 tests).** Mostly excellent: behaviour through the public `NotchSession` API, asserting emitted `PlatformCommand`s and the resulting phase/content. 38 of 60 command variants are asserted. Examples: `notch_machine.rs` asserts timer kind + fence attempt + command order (`a_released_warm_reveal_primes_the_expanded_canvas_before_the_prewarm`); `media_truth.rs` asserts clock anchoring across provider switches; `media_coverage.rs` is a 26-case real-payload table through parse→clock→label. Weaknesses: 144 assertions read `FakePlatform`'s mirrored fields rather than commands (09-F5), and the invariants are local (09-F11).

**UI (123 tests).** Behaviour through a real `Runtime` with element-tree observation. Strong: `tab_nav` asserts exactly one underline/label after rapid switching; `notch_presentation` asserts the priming/grow/collapse geometry sequence; `music` asserts native-layer attach/detach and reduce-motion. Weak: 417 `KEY_*` references and exact pixel offsets lock the Rune tree; 61 containment assertions exist in 5 of 15 files; no file asserts that all elements in a page are inside the shell.

**E2E (51 tests).** The best-shaped layer: renderer-independent, event/virtual-time, content model + actions. `notch_e2e.rs` is 45 scenarios over 24 behaviours; `notch_stress.rs` is the only invariant-family checker. Weak: it re-implements timer scheduling (`CoreNotchDriver`) instead of reusing the machine's; the live mode is manual.

**Headless scene (25 tests).** Real Metal pixels + element tree from the real binary. Strong: exact concave bounds, zero blur, pixel containment, scripted click/hover/escape lifecycle. Weak: no baselines (09-F9), 34 hand-written scene closures in product code, assertions on magic rects.

**Live AppKit (41 tests + 18 scripts).** Strong where it exists: real bookmark/security scope, real QL panel with RAII cleanup, real supervisor process with a stub adapter, real display/fullscreen enumeration, real CPU/memory counters. Weak: procedural scripts, stdout markers as the assertion channel, opt-in by default, and the Settings harness's default scenario is empty.

**Guards (48 tests).** 43 assert source text (09-F4). The 5 pure ones (`free_origin`, `teardown_settled`, `point_blocked`, `ws_point_allowed`, `active_line`) are genuine specification tests of logic that *should* live in the product — the guard file contains a re-implementation of the real-input placement algorithm (`free_origin`, `:181-212`) that is not the Swift implementation it certifies.

## 3. Hand-maintained invariants inventory (in the test system itself)

The suite duplicates the product's hand-maintained registries instead of deriving from them. Each row is a place where two lists must agree and one can silently rot.

| Invariant | Places that must agree (file:line each) | What breaks when they don't | How to make it structural |
|---|---|---|---|
| Every ledger row has a live guard | `docs/regressions.md:28-187` (157 rows) ↔ `// REG-NNN` markers in 56 files (186 markers) ↔ `regression_guards.rs:1185-1259` | Row cites a test that exists but cannot fail; marker sits on the wrong test; deleting 51 rows passes (`:1263`) | Typed `Regression` registry (09-F2) generated from the tests; count derived |
| Tier vocabulary ↔ executable gate step | `regression_guards.rs:1175-1181` (5 tiers) ↔ `docs/regressions.md` tier cell ↔ `verify-release-gate.sh:113-129` step names | A tier is declared but no gate step runs it; `active_line` only checks a substring in any non-comment line (`:43-47`) | One enum; allocate the step from the tier; assert the step *ran* (exit + marker), not that a script contains its name |
| Control identifiers | `pages.rs` 16 `set_identifier` calls ↔ `settings_interaction_live.rs:778-800` 17-name `expected` array ↔ `pages.rs` focus-chain pushes ↔ `qa_*` lookups | Inventory passes for a renamed/missing control; focus loop skips it; clicking by ID panics or no-ops | `PageSpec` emits identifier + focus order + test inventory from one `RowId` (09-F1) |
| Reference display geometry | `macbook_display()` in 12 files; `default_display()` in `glance-e2e/src/lib.rs:371-384`; product `NotchGeometry::macbook_pro_default()` | Tests assert different notch widths; a test can pass because its private geometry matches the buggy constant | `glance-testkit` display constants + one product geometry fixture asserted against them |
| Scene names | `glance-app/src/main.rs:722-900` (26 scenes) ↔ `headless_e2e.rs` 28 literal names + `notch_contrast_live.rs` | Renaming a scene silently makes a test render an empty/unknown scene (or fail late) | Scenes from `PageSpec`-like `SceneSpec`; tests iterate the registry |
| Env var names | 43 `GLANCE_*` in tests ↔ 68 in product src ↔ `regression_guards.rs` text checks | A renamed var makes a gated test a silent no-op (09-F3) | Typed `HarnessConfig` parsed once, validated in gate mode, printed in the run header |
| Gate ceilings | `main.rs` `(10u64, 17u64, 1u64)` ×2, `ceiling_ms=18 ceiling_gaps=3` ↔ `reg_147`, `reg_179` ↔ `docs/` | A ceiling change edits 3+ places; a fourth place passes | One `Ceilings` const struct + a snapshot of the approved values with a changelog |
| Version label | `Cargo.toml` ↔ `settings.rs` `APP_VERSION_LABEL` ↔ `bundle-macos.sh` `VERSION=` ↔ `package-dmg.sh` ↔ `reg_109` | Version drift in the DMG/app/UI | Generate all from `Cargo.toml` at build time |
| `PlatformCommand` arms | `platform.rs` 60 variants ↔ `FakePlatform` 294 lines ↔ `main.rs` 41-arm match ↔ `live_e2e.rs` recording | A new command is silently unhandled in production or unmodelled in the fake | Exhaustive match (no `_ => {}`) in both; conformance suite (09-F5) |
| Timing constants | `notch_e2e.rs:18-21` literals (100/300/3s/60s) ↔ `NotchConfig::default` ↔ `notch_machine.rs:98` 60 s ↔ docs | A default change makes the e2e suite assert yesterday's timing | Read the config in the test, assert the *contract* (delay elapsed) rather than the literal |
| Files that must be safe | `reg_102` list (5 files) ↔ all `harness=false` binaries (20) ↔ `scripts/` (30+) | Already broken: `settings_window_qa_live.rs:50` uses `.regular`, the forbidden pattern | Scan by property (all files that create a window), not by hand-list |
| Live harness verdicts | 18 scripts print free-text; `cold_open_live.rs:60-72` parses `COLD_OPEN_PASS true` | A marker printed by an unrelated path satisfies the test | Structured `RESULT {json}` line + a parser that requires counts |
| "All" scenarios | `settings_interaction_live.rs:1500-1503` no-op ↔ docs citing `--scenario all` PASS | Certifies nothing (09-F3) | No default scenario; gate enumerates scenario names and requires each to report a count |

## 4. State inventory (state owned by the test system)

| State | Owner | Where duplicated/derived | Invalidation story | Risk |
|---|---|---|---|---|
| Isolated data roots | Each live/binary test (`headless_e2e.rs:44-58`, `live.rs:181-195`, `cold_open_live.rs:26-32`) | Three ad-hoc `temp_dir()` schemes; `TempDir` reimplemented in 3 files | `Drop` removes the dir; a panicking child may leave it | Disk litter; path collisions on shared `/tmp`; product code has a `TempDir`-like concept only in tests |
| App child processes | `LiveAppDriver` (`live.rs:152-315`), `cold_open_live`, `wake_live`, `hotkey_live` | Each has its own spawn/kill/wait; only `LiveAppDriver` has `Drop` | `kill()` + `wait()` on drop; SIGKILL can orphan a helper (REG-115 is the product version) | Orphaned Glance processes holding the data root/TCC; a test that kills another test's app on a shared screen |
| `FLAGS` / `BASELINE_FOCUS` statics | `glance-app/src/live_e2e.rs:39-61` | Process-global, only valid for one harness run | None; process exit | A second driver in one process sees the first's state |
| Window appearance override | `qa_set_appearance` / `qa_prepare_appearance` (`settings_window.rs:4486+`) | Global AppKit appearance; dark/light matrix toggles it | Restored by the harness at the end (not on panic) | A failing test can leave the user's app appearance changed |
| Bottom-left placement | `qa_set_bottom_left` + `harness_bottom_left()` | Live test asserts Settings at `visibleFrame` origin (`live_window.rs:44-56`) | Process exit | Tests certify a placement the product does not use |
| Scroll position | `qa_scroll(true)` before every lower-pane assertion | Matrix, contrast, keyboard scenarios each scroll | Harness resets between panes | Hides the "not laid out" state (09-F1) |
| RNG seeds | 3 hard-coded (`0x5EED_CAFE…`, `0xBA77_E81E…`, `0x5EED_1234…`) + env override in stress | Four different RNG implementations (xorshift64*, LCG, ad-hoc) | None | Coverage is one fixed path; no seed corpus |
| Golden expectations | None | — | — | No visual regression detection (09-F9) |
| Calibration record | `scripts/vsession-calibration.py` (JSON) | Bound to macOS build + tool hash + app code hash | Manual re-run; staleness fails closed (REG-182/185) | Duplicated truth between calibration, docs and gate |
| Test-only env knobs | 43 names across tests | Read at arbitrary points (`std::env::var` inline) | Process exit | Silent no-ops; inheritance from the developer's shell changes behaviour |
| Compile-time test features | `dev-tooling` declared (`Cargo.toml:11`) but unused | Scene code is always compiled | Never | Shipping binary carries fixtures/QA code; the feature is a lie |
| `WINDOW`/`CURRENT_CONTROLLER` globals | `settings_window.rs` process-global slots | Test and product share them | `teardown_and_close` takes the slot | A leaked controller changes the next test's behaviour (REG-074) |

## 5. Performance & memory notes for this area

**Compile and run cost (MEASURED where possible).**
- 110 integration test files = 110 test binaries + 5 lib targets, each linking the full dependency graph (Rune/wgpu on macOS). The 20 `harness=false` binaries are extra binaries that `cargo test` builds and runs even when they no-op.
- `headless_e2e.rs` spawns the real app 50 times for 30 scene renders (`run_glance` 50 call sites); each launch boots Metal + Rune and exits. At 0.5–2 s per launch that is 25–100 s for one file.
- `settings_interaction_live` default run is a no-op (milliseconds); the real matrix scrolls and captures pixels per control; the stress phase is ≥600 s by contract.
- Live e2e: one app process per test (45), 350 ms settle per spawn, plus wall-clock `advance`; the one 60 s advance alone costs a minute. Estimated full live run 5–10 minutes, which is why it is manual.
- `regression_guards::reg_000` builds `source_corpus()` by reading every `.rs`/`.sh`/`.swift`/`.m`/`.c`/`.py` under `crates/`, `scripts/` and `tools/vsession` (~60k lines) for each run; `check-regressions.sh` forces `--test-threads=1`.
- `assert_pixels_only_inside` iterates every pixel of a 1360×440 PNG (~598k pixels) in Rust; 3 call sites.
- No coverage instrumentation, no nextest, no test sharding; `cargo test --workspace` is a single serial-ish invocation.

**Memory/CPU of the product paid for tests (MEASURED by line count).**
- `live_e2e.rs` 1,393 lines + scene/sample fixtures ~700 lines in `main.rs` + 810 lines of `qa_*` accessors + 1,033 lines of Settings gate/trace/telemetry/session-log = **~3,900 lines of test-only code in the shipped binary** (≈6.5% of the 59,580 src lines).
- The `dev-tooling` feature (`Cargo.toml:11`, `dev-tooling = ["rune/tooling"]`) is not referenced by any `cfg` in `src`, so it cannot remove any of it. The README's "`--features dev-tooling`" instruction (`README.md:193-199`) describes a gate that does not exist.
- Sample scene fixtures build `DecodedArtwork`/`ThumbnailImage` buffers and calendar snapshots at scene start; `sample_soak_artwork` can synthesise per-cycle covers (`main.rs:551-587`). These are transient, but they exist to satisfy tests, not users.
- Release `panic = "unwind"` (REG-143) costs +17.71% binary size (`docs/settings-redesign-status.md:20-22`); that is a product/FFI trade-off: the containment guards are exercised by tests, but the property exists for users.
- The harness layer (vsession) is 49k lines and is a separate memory/CPU cost on the developer Mac; it is out of scope here but the test suite's dependence on it is the reason it exists (09-F7).

**Leverage for the target design.** Moving to a `PageSpec` + `glance-testkit` + one explorer removes ~4k lines of duplicated fixtures, ~7k lines of Rune-only UI tests and ~4.5k lines of procedural live harness, while adding ~2.5k lines of invariant/conformance/exploration infrastructure. Net: ~12k fewer lines (−26%); the suite's runtime should drop because the no-op binaries and per-test app spawns disappear.

## 6. Testability & observability

### 6.1 What can be tested without the real OS today

| Area | Seam | Quality |
|---|---|---|
| Notch lifecycle/timers/hover/fullscreen/display selection | `NotchSession<FakePlatform>` | good — 560 tests, command-level assertions |
| Media clock, adapter parsing, label formatting | pure functions + payload fixtures | very good — including 26 real-world payload shapes |
| Calendar bucketing/labels/worker | pure functions + fake worker | good (DST, offsets, truncation, coalescing) |
| Shelf model, store, thumbnails, paste, select | pure + temp dirs | good (caps, dedupe, bookmarks as data) |
| Config/serialisation | pure + temp dirs | good |
| Geometry/presentation/motion math | pure structs | very good (`presentation.rs`, `display_geometry.rs`) |
| Notch UI tree (Rune) | `Runtime<NotchShellState>` + element tree | good but renderer-bound |
| Real binary scenes | `--scene/--snap/--tree/--script` | good for pixels/geometry; no baselines |
| App command interpreter | real app + live e2e driver | thin (45 scenarios, manual) |
| Settings model/session | `SettingsModel`/`SettingsSession` | good (sampling, preview, presentation) |

### 6.2 What cannot be tested without the real OS (or at all)

| Area | Why not | Current substitute |
|---|---|---|
| Native Settings layout completeness | no model of the view; no invariant | none (09-F1) |
| Settings focus chain / key window / activation | requires a window server | live harness, first-open scenario |
| Settings hit-testing (placeholder scroll bug) | requires a real window | live harness + real-cursor gate |
| Hover monitor (passive band) | NSEvent tracking | live harness; vsession hidden tier |
| Display connect/disconnect/rearrange | NSScreen notifications | fake display lists + `display_live` (one config) |
| TCC/EventKit grant/deny | system prompt | live `calendar_live`; core flow with fakes |
| Pasteboard/Quick Look/AirDrop | AppKit services | 3 live harnesses |
| Audio activity / media helper | CoreAudio + child processes | stub adapter + one real CoreAudio test |
| Real input (first click, drag, hotkey) | WindowServer | Swift real-input gate (20 runs, manual) |
| System sleep/wake, lock/unlock | no model at all | none |
| Appearance change mid-session | `viewDidChangeEffectiveAppearance` | live matrix (light/dark) |
| Reduce Motion / accessibility | system setting | core/UI flag injection |
| Multi-display overlay placement | real geometry | model only |

**Classes with zero automated detection** (the gap list the brief asked for):

1. **Pane/content completeness** — every row present, framed, inside the document, reachable. Zero tests; the user's bug (09-F1).
2. **Random sequences over the UI/Settings host** — only the core machine is explored; the view staging, focus chain and window lifecycle are never explored (09-F11).
3. **Long-session state** — the 20-minute soak measures footprint per cycle; it asserts no state after 50 open/close cycles (pane selection, focus chain, scroll offset, controller identity, timer count). A slow leak of state (not memory) is invisible.
4. **Real multi-display transitions** — the model covers disconnect/rearrange (`multimonitor_fullscreen_bridge.rs`), but `display_live` checks one static configuration; a real unplug/replug/arrange is only exercised by the manual real-input tier.
5. **System sleep/wake, lock/unlock** — no event, no model, no test (below).
6. **Appearance × scale × locale** — dark/light is covered in Settings and tokens; scale is always 2.0; text is English-only; no RTL/long-string layout test.
7. **Accessibility** — no VoiceOver labels, no keyboard-only path beyond the Settings focus loop, no Reduce Transparency/Increase Contrast.
8. **Per-cycle memory growth in the live app** — the stress harness checks RSS growth but is ignored; the soak is advisory evidence, not a failing test (`verify-release-gate.sh` prints `SOAK_FOOTPRINT`).

**Live-test safety design (what is good, what is risky).** Good: live windows are offscreen by default (`settings_window_live.rs:33-40`, `GLANCE_LIVE_GUI` opts in); `CursorGuard` restores the pointer on unwind (`wake_live.rs:44-70`); `pasteboard_live` snapshots and restores the general pasteboard with an RAII guard and uses a private board for image cases (REG-107); every harness captures a focus snapshot and asserts Glance did not activate; each child is killed by its own pid. Risky: `wake_live` moves the real cursor 100 times for ~2 minutes; `hotkey_live` registers a system-wide Carbon hotkey (gated twice); `tray_live` creates a real `NSStatusItem` in the user's menu bar; `pasteboard_live` writes the general pasteboard once; the vsession tiers drive the user's desktop (auditor 10). The design is careful but the blast radius is the user's session, which is why so much is opt-in — and why the opt-in defaults then hide the tests (09-F3).

**Sleep/wake is a hole, not a gap.** `PlatformEvent` has no sleep/wake/lock variant (`platform.rs:78-160`); the product has no handler (`grep -rn 'DidWake|willSleep|NSWorkspaceWillSleep' crates/` → nothing). The "wake" tests are GPU/hover wake, not system wake. If the Mac sleeps for an hour: media clock anchors are wall-clock (`playback_clock`), calendar midnight rollover is an `NSTimer` that fires late, the display list is stale, and deep-dormant timers fire immediately on resume. None of that is modelled or tested. Marked SPECULATIVE for the exact failure, READ for the absence of the event.

### 6.3 The missing seam

The suite reaches past interfaces in three places, and each is a design smell, not a test convenience:

1. **Into the Settings view** via 54 `qa_*` functions (51 in `settings_window.rs`, 810 lines). They select panes, scroll, hover rows, set appearance, inject memory samples, simulate key windows, capture windows, and walk the key loop. A test that needs `qa_scroll` before asserting is telling you the view has no addressable content model.
2. **Into the process** via environment variables (43 names) and CLI flags (`--glance-harness=`, `--scene`, `--script`). The product reads env vars at arbitrary points to change behaviour; a test's setup is therefore implicit and order-dependent.
3. **Into the source** via `read_to_string` (43 guards). A test that greps source is telling you the behaviour is not reachable.

### 6.4 What a user bug report can diagnose today

- `~/Library/Logs/Glance.log` (`diag.rs`) records calendar/TCC and a few machine transitions (`machine.rs:675,691,1727,1739,2022`, `calendar_worker.rs`). **Zero Settings events**: `grep -c 'diag::' settings_window.rs` = 0.
- Settings writes `GlanceDev.log` only when the bundle id contains `.dev` or `GLANCE_DEV_DIAG` is set (`session_log.rs:12-17`, 35 call sites). The production bundle writes nothing.
- The gate writes `GATE_*` and `glance-session-*` lines only when launched as a harness.
- An in-app `hover.log` (`hover_log.rs`) records hover decisions asynchronously (REG-153) but not layout.
- Therefore the user's report ("General page clipped after Deep Dormant Timeout, intermittent, nothing in the log") is exactly what the design predicts: **the failing subsystem is the one with no production telemetry**. The first diagnostic question — which pane, which size, was the layout complete — cannot be answered from a shipped build.

**Target:** production `diag` events for the Settings lifecycle, bounded and low-volume: `settings.open{reason,tab}`, `settings.built{ms}`, `settings.shown{size}`, `settings.pane{index,laid_out,cards}`, `settings.layout{complete,failures}`, `settings.close{ms}`. This is both the observability fix and the assertion channel for the live harness: the test can read the same lines the user would send.

## 7. Target architecture for this area

### 7.1 Principles

1. **A surface is a value, not a procedure.** Pages, scenes and the notch content model are descriptions; one interpreter renders them. Tests assert the description and the interpretation, not the procedure.
2. **Invariants are executable and shared.** The same `violations()` runs after a unit step, a UI frame, a live action and a random event.
3. **The fake is checked against the real thing.** A conformance suite replays one command script through both.
4. **Exploration is a capability, not a test.** Seeded, shrinking, reproducible, with a seed corpus.
5. **Live tests are few and high-value.** They test the OS boundary, not behaviour that a model can cover.
6. **Evidence is typed.** A regression has a red proof, not a sentence.

### 7.2 The shape

```
crates/glance-spec/            (new, no OS deps)
  surface.rs    SurfaceSpec { page: PageSpec, scene: SceneSpec, content: ContentSpec }
  invariants.rs trait Invariants { fn violations(&self) -> Vec<Violation> }
                MachineInvariants, ContentInvariants, LayoutInvariants, FocusInvariants
  alphabet.rs   Event alphabet + weights, shared by explorer and conformance
  ledger.rs     Regression { id, class, guard, RedProof }

crates/glance-testkit/         (new, dev-dependency only)
  fixtures.rs   displays, tracks, weeks, artwork, shelf, panes
  driver.rs     Explorer<D: NotchDriver>, Seed, Failure, shrink()
  assert.rs     assert_legal(), assert_layout_complete(), assert_focus_contract()

crates/glance-e2e/             (existing, becomes the behaviour home)
  NotchDriver + CoreNotchDriver + LiveAppDriver + NativeNotchDriver (v1.4)
  scenarios/    one file per behaviour, shared by all drivers

crates/glance-macos/
  settings/page_spec.rs   the 3 pages as data
  settings/page_view.rs   PageView trait + one AppKit implementation
  settings/check.rs       LayoutInvariants for PageView
  platform.rs             MacPlatform: impl PlatformBridge  (moved from main.rs)
```

`PageSpec` sketch (the change that kills 09-F1 and most of 09-F6):

```rust
pub struct PageSpec { pub tab: SettingsTab, pub title: &'static str,
                      pub subtitle: &'static str, pub sections: Vec<Section> }
pub struct Section  { pub title: &'static str, pub rows: Vec<Row> }
pub struct Row      { pub id: RowId, pub label: &'static str, pub caption: Caption,
                      pub control: ControlKind, pub bind: Binding, pub focus: FocusOrder }

pub enum ControlKind { Toggle, Segmented(&'static [&'static str]), Popup(PopupSource),
                       Slider(SliderSpec), Stepper, Button, Preview, ReadOnly(ReadOnlyKind) }
pub enum Binding { Config(ConfigField), Action(SettingsActionKind), Telemetry(TelemetryField) }

pub trait PageView {
    fn frames(&self) -> Vec<(RowId, Rect)>;   // in document coordinates
    fn document_height(&self) -> f32;
    fn viewport(&self) -> Rect;
    fn hit_test(&self, p: Point) -> Option<RowId>;
    fn is_key(&self) -> bool;
    fn scroll_to(&mut self, id: RowId);
}
```

`LayoutInvariants::violations` for a page:
- every `spec` row has exactly one frame; no extra frames;
- frames are ordered by spec order and do not overlap;
- each frame has `w > 0 && h > 0`;
- `document_height >= last_frame.max_y` and `document_height - last_frame.max_y <= 1`;
- the stack's arranged-subview count equals `spec.row_count()`;
- every control's frame is inside its row;
- every row is either inside the viewport or reachable by scrolling (`scroll_to` changes the frame into view);
- the focus chain visits every `focus` row exactly once and returns to the sidebar.

This is ~120 lines, and it is the test that does not exist today.

### 7.3 The explorer

```rust
pub struct Explorer<D: NotchDriver> { pub driver: D, pub steps: usize, pub seed: u64 }
impl<D: NotchDriver> Explorer<D> {
    pub fn run(&mut self) -> Result<(), Failure> {
        for step in 0..self.steps {
            let event = self.alphabet.pick(&mut self.rng);
            self.driver.dispatch(event);
            if let Some(d) = self.alphabet.pick_delay(&mut self.rng) { self.driver.advance(d); }
            if let Err(v) = self.driver.invariants() { return Err(Failure { seed: self.seed, step, event, v }); }
        }
        Ok(())
    }
}
```

Run it at three fidelities:

| Driver | Steps/s | Budget in the gate | Finds |
|---|---|---|---|
| `CoreNotchDriver` | ~10⁵ | 100 seeds × 2,000 | machine state, timers, keys, paste shortcut, shelf caps |
| `LiveAppDriver` (real app) | ~10 | 3 seeds × 200 | command interpreter, window/focus, real timers |
| `SettingsHostDriver` (new) | ~10³ | 50 seeds × 200 (open/close/pane/resize/scroll/theme) | pane completeness, focus chain, reentrancy, layout wedge |

Failure handling: seed + step + event + violation written to `tests/seeds/<hash>.txt`, replayed as a normal test. Shrinking: drop events greedily (delta debugging over the sequence), 3 passes.

### 7.4 The conformance suite

```rust
#[test]
fn fake_and_mac_platform_agree_on_every_command() {
    for script in command_scripts() {            // ~40 scripts, generated from PlatformCommand
        let mut fake = FakePlatform::new(displays());
        let mut mac  = MacPlatform::headless_stub(displays());
        for cmd in script { fake.execute(cmd.clone()); mac.execute(cmd); }
        assert_eq!(observable(&fake), observable(&mac));
    }
}
```
`observable()` is a small struct (visible, parked, warm, input, size, display, timers, keys, config, shelf). This is the test that would have caught REG-154/REG-157 before the user did.

### 7.5 What gets deleted or merged

| Asset | Lines now | After | Change |
|---|---|---|---|
| `glance-core/tests` (58 files) | 23,625 | ~19,800 | −3,000 duplicated fixtures moved to testkit; −1,673 guards; +~850 invariant calls |
| `glance-ui/tests` (Rune) | 9,383 | ~2,500 | behaviour moves to e2e driver; 8 renderer-only tests kept |
| `glance-app/tests` (6 files) | 3,145 | ~1,800 | `headless_e2e` scenes from `SceneSpec`; contrast/wake kept as live smoke |
| `glance-macos/tests` (26 files) | 8,547 | ~4,000 | 18 harness binaries → 7 scenario binaries; matrix becomes spec assertions |
| `glance-e2e/tests` (5 files) | 2,371 | ~4,000 | absorbs UI behaviour; adds explorer + conformance |
| New: `glance-testkit` (fixtures/explorer/asserts) | 0 | ~1,500 | the capability, imported by all of the above |
| New: `glance-spec` (surfaces/invariants/ledger) | 0 | ~1,000 | the capability |
| **Total** | **47,071** | **~34,600** | **−26%** |

These are estimates from line counts and the duplication measurements above. The net is smaller than "delete the Rune tests" suggests because the core tests stay (they are the good half) and the new invariant/exploration/testkit layer costs ~2,500 lines. The direction — ~12k fewer lines, more detection, and the Rune coupling removed — is the point.

### 7.6 Incremental migration (shippable at every step)

1. **Week 1 — invariants without moving code.** Extract `assert_invariants` from `notch_stress.rs` and the inline walk in `notch_machine.rs` into `glance-testkit`; call it from every core test and from a new 100-seed × 2,000-step explorer over `CoreNotchDriver`. Fix whatever it finds. No product change.
2. **Week 1 — a real red proof.** Add the mutation harness (`tests/mutations/*.patch`) and mark the 77 unproven ledger rows. Reclassify or re-prove. This changes no code but makes the ledger honest.
3. **Week 2 — Settings description.** Write `GeneralSpec` as data, generate the General page from it, add `LayoutInvariants`, delete the 6-place wiring for that page and the corresponding `qa_*`. Keep the other two panes hand-built behind `PageView`. Run the layout checker after every build/show/resize.
4. **Week 2 — production diagnostics.** Add the nine `settings.*` diag events; make the live harness assert them. A user report becomes diagnosable.
5. **Week 3 — platform seam.** Move `main.rs:1550-1650` into `MacPlatform: PlatformBridge`; add the conformance suite; make `main.rs` a thin event loop. Delete the `FakePlatform` mirror fields the conformance makes redundant.
6. **Week 3–4 — scenarios.** Move the 30 UI behaviours into `glance-e2e` scenarios; keep 8 Rune tests; delete the rest. Delete the no-op `all` scenario; give each live binary a `RESULT` line and a gate step.
7. **Week 4 — ledger and docs.** Replace the ledger's free-text "verified red" with `RedProof`; split `harness-regressions.md`; regenerate the coverage-of-specs table from the tests.

Every step keeps `cargo test` green and the gate runnable; steps 1–2 are pure test-infrastructure and can land before v1.4.

## 8. Cross-area observations

- `crates/glance-macos/src/settings_window.rs:1084-1097` — `layout_next_pane` clears `pane_layout_scheduled` and returns when `!status.is_open()`, leaving the queue permanently unscheduled; `ensure_page` (`:2996-3007`) cannot re-arm it because the page exists. This is the most likely mechanism for the v1.3.3 clipping bug; the Settings view auditor should treat it as P0.
- `crates/glance-macos/src/settings_window.rs:3046` — each pane scroll view copies `anchor_scroll.frame()` at build time; combined with `first_show` (`:3463-3472`) this makes the pane geometry depend on build order.
- `crates/glance-macos/src/settings_window/session_log.rs:12-17` — Settings diagnostics are dev-bundle only; production has none. For the observability auditor.
- `crates/glance-app/src/main.rs:1550-1650` — the real `PlatformCommand` interpreter is a 41-arm match inside `main.rs`; `PlatformBridge` has no production implementation. For the core/platform auditor.
- `crates/glance-app/Cargo.toml:11` — `dev-tooling` is declared but never used in `src`; scene fixtures and QA code ship. For the app/binary auditor.
- `crates/glance-core/src/platform.rs:465-733` — `FakePlatform` is 294 lines of production-crate test double (40% of `platform.rs`). For the core/platform auditor.
- `docs/settings-redesign-status.md:28` and `docs/v133-perf-residuals.md:55-56` cite `settings_interaction --scenario all` PASS; that scenario is empty. For the docs/release auditor.
- `docs/glance-dev-check.md` — the Settings check is manual; 8 steps, one human. For the docs/product auditor.
- `scripts/check-regressions.sh:19` is the only automated test step in the release gate. For the release-gate auditor.
- `tools/vsession` (49k lines, harness) — auditor 10; note that 49 ledger rows (31%) are its bugs or the adjacent harnesses'.

## 9. Open questions for the user / lead

1. **Will the v1.4 native notch implement `NotchDriver`?** If yes, the 45 e2e scenarios are the migration asset and the UI tests can be retired now. If no, 12k lines of tests die with Rune and the native notch starts with no behaviour coverage.
2. **Is Settings going to become declarative/generated, or stay hand-wired AppKit?** The target design's biggest win (09-F1/F6) depends on this. If Settings stays hand-wired, invest in `LayoutInvariants` only — it still catches the bug class.
3. **What does "verified red" mean for release?** Options: (a) every ledger row needs a mutation proof (cost: ~1 day of harness + per-row work); (b) rows may be `unproven` but the release claim counts only proven ones. The current text claims 123; 77 rows explicitly say they were never red, and at most 77 carry anything resembling a proof.
4. **Do we add CI?** Without it, none of the 800 tests gate a merge; the release gate runs 48 meta-guards. A single macOS runner running `cargo test --workspace` + 20 seeds would change the economics.
5. **Can we delete the Rune UI tests before v1.4 lands?** Keeping them costs maintenance on a component being removed; deleting them loses the only tab/motion/media-time coverage until the native tests exist.
6. **Who owns the manual dev check?** It is currently the only end-to-end Settings verification a human performs; if it is not scheduled, the clipping class ships again.
7. **Do we accept a test-only clock injection in the shipped binary** (for live long-duration scenarios), or keep the suite short and rely on the model for long time?


## 10. Coverage table

Method note, stated honestly: this area is 47,071 lines of tests. I read the 10 files marked "yes" end to end, read the listed ranges of the 25 files marked with ranges, and for the remaining 75 files I extracted **every test function name and every assertion** (via `grep -n '^fn \|#\[test\]\|assert'` plus per-file `fn` dumps) and read representative bodies. No file was skipped entirely; no file outside the ranges marked below was read line by line. Where a finding depends on a specific body, the file and line are cited in the finding.

| File | Lines | Read | Note |
|---|---|---|---|
| `crates/glance-app/tests/cold_open_live.rs` | 72 | yes | full body |
| `crates/glance-app/tests/headless_e2e.rs` | 2027 | partial | partial: 1-220, fn list |
| `crates/glance-app/tests/hotkey_live.rs` | 293 | partial | partial: 1-50 |
| `crates/glance-app/tests/live_window_contrast.rs` | 157 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-app/tests/notch_contrast_live.rs` | 259 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-app/tests/wake_live.rs` | 337 | partial | partial: 1-60 |
| `crates/glance-core/tests/airdrop_drop.rs` | 376 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-core/tests/background.rs` | 80 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-core/tests/battery_bridge.rs` | 665 | partial | partial: 585-665 (walk) |
| `crates/glance-core/tests/battery_labels.rs` | 110 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-core/tests/calendar.rs` | 567 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-core/tests/calendar_bridge.rs` | 836 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-core/tests/calendar_flow.rs` | 869 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-core/tests/calendar_labels.rs` | 296 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-core/tests/calendar_worker.rs` | 149 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-core/tests/config.rs` | 292 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-core/tests/config_edges.rs` | 156 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-core/tests/contrast.rs` | 69 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-core/tests/data_root_isolation.rs` | 263 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-core/tests/diag_log.rs` | 34 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-core/tests/display_geometry.rs` | 262 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-core/tests/display_selection.rs` | 160 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-core/tests/drop.rs` | 435 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-core/tests/drop_payload.rs` | 711 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-core/tests/drop_payload_limits.rs` | 339 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-core/tests/focus.rs` | 99 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-core/tests/focus_evidence.rs` | 95 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-core/tests/gate_mode.rs` | 161 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-core/tests/hover_rearm.rs` | 515 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-core/tests/media.rs` | 248 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-core/tests/media_adapter.rs` | 415 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-core/tests/media_artwork.rs` | 283 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-core/tests/media_bridge.rs` | 373 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-core/tests/media_coverage.rs` | 788 | partial | partial: 1-60 |
| `crates/glance-core/tests/media_labels.rs` | 260 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-core/tests/media_session.rs` | 428 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-core/tests/media_source_arbitration.rs` | 416 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-core/tests/media_time.rs` | 555 | partial | partial: 1-60, fn list |
| `crates/glance-core/tests/media_truth.rs` | 662 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-core/tests/motion.rs` | 224 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-core/tests/multimonitor_fullscreen_bridge.rs` | 904 | partial | partial: 1-40 |
| `crates/glance-core/tests/notch_machine.rs` | 1311 | partial | partial: 1-400, 940-1200 |
| `crates/glance-core/tests/playback_clock.rs` | 451 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-core/tests/presentation.rs` | 321 | partial | partial: 1-120 |
| `crates/glance-core/tests/regression_guards.rs` | 1673 | yes | full body |
| `crates/glance-core/tests/settings.rs` | 273 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-core/tests/settings_edges.rs` | 232 | partial | partial: 1-80 |
| `crates/glance-core/tests/settings_effects.rs` | 77 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-core/tests/settings_hover.rs` | 190 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-core/tests/settings_session.rs` | 791 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-core/tests/share_bridge.rs` | 532 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-core/tests/share_scene.rs` | 50 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-core/tests/shelf.rs` | 233 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-core/tests/shelf_bridge.rs` | 396 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-core/tests/shelf_files.rs` | 362 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-core/tests/shelf_image_paste.rs` | 372 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-core/tests/shelf_metadata.rs` | 323 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-core/tests/shelf_paste_hotkey.rs` | 347 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-core/tests/shelf_quicklook.rs` | 231 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-core/tests/shelf_selection.rs` | 507 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-core/tests/shelf_text.rs` | 635 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-core/tests/telemetry.rs` | 733 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-core/tests/tray_and_config_session.rs` | 378 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-core/tests/wake.rs` | 112 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-e2e/tests/hour_media_live.rs` | 445 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-e2e/tests/live_window.rs` | 73 | yes | full body |
| `crates/glance-e2e/tests/notch_e2e.rs` | 1300 | yes | full body |
| `crates/glance-e2e/tests/notch_mouse_events.rs` | 44 | yes | full body |
| `crates/glance-e2e/tests/notch_stress.rs` | 509 | yes | full body |
| `crates/glance-macos/tests/airdrop_live.rs` | 186 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-macos/tests/battery_live.rs` | 83 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-macos/tests/battery_parser.rs` | 75 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-macos/tests/calendar_live.rs` | 235 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-macos/tests/display_live.rs` | 78 | partial | partial: 1-26 |
| `crates/glance-macos/tests/drop_exports.rs` | 81 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-macos/tests/drop_geometry.rs` | 118 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-macos/tests/drop_payload.rs` | 91 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-macos/tests/fullscreen_live.rs` | 103 | partial | partial: 1-26 |
| `crates/glance-macos/tests/fullscreen_parser.rs` | 221 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-macos/tests/hover_live.rs` | 95 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-macos/tests/hover_tracker.rs` | 271 | partial | partial: 1-40 |
| `crates/glance-macos/tests/media_adapter_live.rs` | 546 | partial | partial: 1-26 |
| `crates/glance-macos/tests/media_live.rs` | 142 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-macos/tests/media_supervisor_trigger.rs` | 1062 | partial | partial: 1-60, fn list |
| `crates/glance-macos/tests/media_time_overlay_live.rs` | 593 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-macos/tests/memory_live.rs` | 67 | partial | partial: 1-26 |
| `crates/glance-macos/tests/notch_logic.rs` | 210 | partial | partial: 1-40 |
| `crates/glance-macos/tests/pasteboard_live.rs` | 1178 | partial | partial: 1-26 |
| `crates/glance-macos/tests/quicklook_live.rs` | 560 | partial | partial: 1-26 |
| `crates/glance-macos/tests/settings_hover_protocol_live.rs` | 209 | partial | partial: 1-26 |
| `crates/glance-macos/tests/settings_interaction_live.rs` | 1528 | partial | partial: 1-120, 595-900, 1360-1528 |
| `crates/glance-macos/tests/settings_window_live.rs` | 111 | partial | partial: 1-80 |
| `crates/glance-macos/tests/settings_window_qa_live.rs` | 215 | partial | partial: 1-80 |
| `crates/glance-macos/tests/shelf_live.rs` | 263 | partial | partial: 1-26 |
| `crates/glance-macos/tests/tray_live.rs` | 226 | partial | partial: 1-26 |
| `crates/glance-ui/tests/airdrop_ui.rs` | 503 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-ui/tests/battery_ui.rs` | 287 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-ui/tests/calendar_strip.rs` | 951 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-ui/tests/contrast.rs` | 628 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-ui/tests/monochrome_layout.rs` | 495 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-ui/tests/motion_speed.rs` | 226 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-ui/tests/music.rs` | 1691 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-ui/tests/notch_presentation.rs` | 678 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-ui/tests/notch_shell.rs` | 598 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-ui/tests/overlay_grow.rs` | 237 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-ui/tests/shelf_ui.rs` | 1604 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-ui/tests/tab_nav.rs` | 362 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-ui/tests/theme.rs` | 521 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-ui/tests/tray_and_config_shell.rs` | 157 | partial | all test names + assertions via grep; representative bodies |
| `crates/glance-ui/tests/wake.rs` | 445 | partial | all test names + assertions via grep; representative bodies |
| **Additional in-scope evidence** | | | |
| `crates/glance-e2e/src/lib.rs` | 394 | yes | full |
| `crates/glance-e2e/src/live.rs` | 921 | yes | full |
| `crates/glance-e2e/README.md` | 18 | yes | full |
| `docs/regressions.md` | 210 | yes | full |
| `docs/glance-dev-check.md` | 34 | yes | full |
| `crates/glance-macos/src/settings_window.rs` | 5834 | partial | 1-120, 1060-1200, 2955-3130, 3440-3500, 3940-3980, 4486-5010, 5539-5620 |
| `crates/glance-macos/src/settings_window/pages.rs` | 1104 | partial | 78-500 (General/Media builders) |
| `crates/glance-macos/src/settings_window/views.rs` | 2732 | partial | 450-540, 1840-2200, 2027-2130 |
| `crates/glance-macos/src/settings_window/session_log.rs` | 43 | yes | full |
| `crates/glance-macos/src/settings_window/gate.rs` | 740 | partial | fn list + layout audit caller |
| `crates/glance-core/src/platform.rs` | 733 | partial | 440-733 (trait + FakePlatform) |
| `crates/glance-core/src/settings.rs` | 1421 | partial | fn list + presentations |
| `crates/glance-app/src/main.rs` | 7279 | partial | 1160-1240, 1990-2060, 1550-1650, 700-900, gate grep |
| `crates/glance-app/src/live_e2e.rs` | 1393 | partial | 1-120, 757-900 |
| `docs/settings-redesign-status.md` | 663 | partial | 1-70 + residual grep |
| `docs/v133-perf-residuals.md` | 102 | partial | grep |
| `scripts/check-regressions.sh` | 19 | yes | full |
| `scripts/verify-release-gate.sh` | 851 | partial | 100-152 + outline |

