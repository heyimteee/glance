# 13 — Project-level design: workspace, documentation, domain model, history, and release process audit

Auditor scope: `README.md`, `CHANGELOG.md`, `implementation_plan.md`, `AGENTS.md`, `.impeccable.md`, `THIRD_PARTY_LICENSES.md`, `.gitignore`, `rust-toolchain.toml`, workspace and crate manifests, crate `lib.rs` surfaces, `docs/adr/*`, `docs/agents/*`, every `docs/*.md` and `docs/*.txt`, `assets/`, `vendor/`, the full 513-commit git history, tags/merge structure, GitHub issues and release PRs, and Rune's `ARCHITECTURE.md`/`AGENTS.md` as they constrain Glance.
Commit: `02629e6` (v1.3.3, 2026-12-05). Read-only audit; no edits to the repo, no git state changes, no builds, no ssh.

Evidence labels: **MEASURED** = counted or grepped, command shown; **READ** = read in the file; **INFERRED** = reasoned from read material; **SPECULATIVE** = plausible but unverified.

---

## 0. Executive summary

The crate graph is a DAG but not a layering. The product is 49.4k lines of domain/platform/UI source, wrapped in an 8.9k-line "entrypoint" that is 46% test harness by line count of the crate and 77% of `main.rs`, a 47.1k-line test suite, a 9.1k-line virtual-input tool, 6.5k lines of shell/Swift/Python gates, and 41.6k lines of committed raw evidence. The codebase got here by append-only iteration under a six-releases-in-five-days sprint with no CI, no branch protection, no code review PRs, no glossary, and no authoritative docs. Every release after v1.2 was triggered by user-visible defects in the previous release; v1.3.3 alone added 71,519 lines across 415 files, 57 of its 173 commits and 29 of its 67 fixes landed in the final 24 hours, and it shipped 16 h 41 min past the stated deadline with its own timing gate red and disclosed as "INCONCLUSIVE" / "residual". The foundation is not missing; it was never allowed to stabilize.

**Top 10 findings**

1. **P1 — The crate split follows technology, not responsibility.** `glance-macos` is described as "thin FFI adapters" but owns 10,793 lines of native Settings UI plus the 1,740-line media-time overlay; `glance-core` is described as "pure" but depends on Rune and `procwatch` and contains gate-result models; `glance-app` is described as an "entrypoint and headless verification runner" and is 77% harness by auditor 02's count. (13-F1)
2. **P1 — There is no interface.** `lib.rs` re-exports nothing and exposes every module (`pub mod` × 28/24/9); measured 1,394 public items against 63 `pub(crate)` items (22:1). Every internal change is a public change. (13-F2)
3. **P1 — `glance-core` is not independent.** It imports `rune_core::machine::{Attempt,Effects,Seq}` in 8 files and `rune_motion::Spring` in `motion.rs`, depends on `procwatch` for `Gauge`, and owns 66 gate references plus `ReleaseGateMetrics`/`GateCheck` result types. Issue #68 ("decouple glance-core from Rune") is blocked by exactly this. (13-F3)
4. **P1 — Documentation is not authoritative.** README, CHANGELOG and `implementation_plan.md` contradict the code and each other on crate count, Rune URL/rev, panic strategy, ledger size, Settings ceilings, memory targets, and scenario counts. The plan still prescribes `panic = "abort"` — the precise setting that made every `catch_unwind` inert and caused the shipped v1.3.0 crash (REG-143). It also still contains `<<GATE NUMBERS>>` placeholders for the shipped v1.3.3. (13-F4)
5. **P1 — There is no shared language.** `AGENTS.md:15` declares a root `GLOSSARY.md`; no such file exists, and `docs/agents/domain.md:13-14` instructs agents to "proceed silently" when it is missing. The same word carries unrelated meanings (`tier`, `phase`, `stage`, `session`, `host`, `gate`, `park`, `presentation`) and the same concept has three names in Settings alone (`pane` ×133, `page` ×112, `tab` ×20). (13-F5)
6. **P1 — Five ADRs cover five product behaviours and miss every load-bearing platform/process decision.** Native Settings (#62), the Rune exit (#67), GPU release (#63), memory/timing ceilings and their exceptions (REG-147/179), test code in the shipping binary, versioning and release policy, ad-hoc signing, and dependency pinning all have no ADR. ADR 0004 and 0005 were written *after* the incidents they govern. (13-F6)
7. **P1 — Release certification is manual, self-attesting, and unenforced.** There is no `.github/`, no CI, and `main` is unprotected; the entire history contains 7 PRs, all release PRs — the first three were long-lived integration branches (2–5 days), the last four were created and merged within one minute. The release gate is 1,053 lines inside the shipped binary; the 851-line shell script decides pass/fail mostly by grepping that binary's `GATE_*` stdout, with one `/usr/bin/footprint` cross-check. The Settings ceilings are env-overridable (`GLANCE_GATE_OPEN_MB`/`_CLOSE_MB`) and the version string lives in at least five places. (13-F7)
8. **P1 — Rushing is measurable and recurring.** Six releases in five days; every patch release after v1.2 fixes P1s the user found in the previous release; 150/513 commits are `fix`; the final v1.3.3 push ran 20.5 h against a 4 h budget; four "focus ring" fixes landed in 3.5 h; 14 source/test files were modified in each of the last three patch releases. (13-F8)
9. **P2 — History is accretion without deletion.** Only six files have ever been deleted in 513 commits. There have been three complete design directions (warm-craft → Soft Studio → Monochrome), three Settings implementations, and two renderers. (13-F9)
10. **P2 — The verification apparatus became a second product.** 47.1k lines of tests, 9.1k lines of vsession code, 4.1k lines of harness inside the app, and 39.7k lines of committed evidence; 38 of the 157 regression entries are harness bugs and 37 fixes are `fix(vsession)`. (13-F10)

**The single highest-leverage change for this area:** make the architecture executable. Split `glance-macos` into a platform-adapter crate and a native-UI crate, make `glance-app` a library with a ~1,500-line composition root, move every gate/harness line into a dev-only `glance-gate` crate, own the two Rune primitives core needs (its state machine and spring) and replace `procwatch` with a sink, replace wholesale `pub mod` with curated facades, and enforce a small set of repo contracts in CI (`check-architecture`, `check-docs`, `check-release`). That is one coordinated move that deletes ~4k lines from the shipped binary, relocates ~12.5k misplaced lines, cuts the public surface by ~80%, and makes the v1.4 native-notch migration a crate swap rather than a rewrite.

---

## 1. Map of the area

### 1.1 What "project-level design" means here

This area is not a runtime module. It is the set of structures that decide what can be built, where it lives, how it is described, and how it is shipped:

- **Workspace shape**: five crates, their dependency edges, their public surfaces, and the rules (written or implicit) about what belongs where.
- **Domain language**: the vocabulary in types, tests, issues, docs, and the missing glossary.
- **Decision record**: five ADRs against roughly fifteen load-bearing decisions.
- **History**: how 513 commits over 13 days produced the current tree, and where rework clusters.
- **Repository hygiene**: what is tracked, what is generated, what is stray.
- **Release process**: gates, evidence, manual steps, versioning, tags, rollback.

There is no runtime thread model in this area; the relevant execution split is two hosts. Edits happen in the Linux checkout (`/home/tristan/dev/glance`); builds, tests, gates, captures and the DMG happen on the reference Mac (`ssh macbook`, worktrees under `~/dev/glance-v13`, targets under `~/dev/glance-target-*`). Every piece of evidence in this report that depends on AppKit, Metal, real input or memory was produced on that one machine, which is why the release process is manual and why the harness exists.

### 1.2 The workspace as declared

`Cargo.toml:1-9` declares five members and resolver 3; `[workspace.package]` version `1.3.3`, edition 2024, rust-version `1.100`, MIT. The Rune graph is pinned once per crate name (five dependency entries plus three `[patch.crates-io]` entries) at `81a476506c1b367ae6b24a5d32f8b6a06e51971f` from `github.com/heyimteee/rune` (`Cargo.toml:18-22,42-45`).

Measured crate inventory (`find`/`wc`/`grep`):

| Crate | Manifest | src lines | src files | `pub fn` | `pub struct` | `pub enum` | `pub mod` in lib.rs | integration tests | test LOC | Declared role |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `glance-core` | 20 | 18,998 | 29 | 498 | 109 | 65 | 28 | 58 files | 23,625 | "Pure state machines, display/notch geometry, and PlatformBridge testing seam" |
| `glance-macos` | 266 | 24,607 | 33 | 480 | 69 | 10 | 24 | 26 files / 18 `harness = false` bins | 8,547 | "Thin macOS FFI adapters implementing Glance's PlatformBridge seam" |
| `glance-ui` | 15 | 5,806 | 10 | 117 | 5 | 0 | 9 | 15 files | 9,383 | "Declarative Rune views and single-draw-call concave notch shell" |
| `glance-app` | 48 | 8,854 | 3 | 5 | 0 | 0 | n/a (no lib.rs) | 6 files / 2 `harness = false` bins | 3,145 | "Accessory entrypoint and headless verification runner" |
| `glance-e2e` | 35 | 1,315 | 2 | 26 | 10 | 0 | 1 | 5 files | 2,371 | "Renderer-independent end-to-end notch parity suite … (v1.4.0 native seam)" |
| **Total** | | **59,580** | **77** | **1,126** | **193** | **75** | **62** | **110 files** | **47,071** | |

Public-surface measurement: 1,394 `pub` items (functions + structs + enums) vs 63 `pub(crate)` items. `lib.rs` has **zero** `pub use` lines in core/macos/ui; `glance-e2e` has 13 re-export groups. The entire implementation is the API.

### 1.3 Dependency graph (from the manifests)

```text
                         +-------------------------------+
                         |          glance-app           |
                         |  main.rs 7,279                |
                         |  live_e2e.rs 1,393            |
                         |  hover_log.rs 182             |
                         +----+----------+----------+----+
                              |          |          |
              +---------------+          |          +----------------+
              v                          v                           v
      +-------+--------+        +--------+---------+        +--------+--------+
      |   glance-ui    |        |   glance-macos   |        |   glance-core   |
      | 5,806          |        | 24,607           |        | 18,998          |
      +---+--------+---+        +----+--------+----+        +----+----+----+--+
          |        |                 |        |                  |    |    |
          v        v                 v        v                  v    v    v
      rune +   glance-core      objc2 stack  glance-core     procwatch rune- rune-
      rune-text                    (609 unsafe)                 (Gauge)  core motion
                                                                        (machine) (Spring)

      glance-e2e (dev-dependency of glance-app only) --> glance-core + procwatch
```

There are **no dependency cycles** and no platform leakage into `core`/`ui`/`e2e` (`#[cfg(target_os = "macos")]`: core 0, ui 0, e2e 0; macos 65, app 81). `glance-core` and `glance-ui` are `#![forbid(unsafe_code)]`; `glance-macos` contains 609 `unsafe` occurrences.

The graph is clean. The **content** is not:

- `glance-core` ("pure") depends on `procwatch` (process sampling), `rune-core` (framework state-machine types), and `rune-motion` (framework springs).
- `glance-macos` ("thin FFI") owns a full AppKit Settings product (10,793 lines), the Core Animation media-time overlay (1,740), the status-item icon/menu (484), and 18 live test binaries.
- `glance-app` ("entrypoint") owns 2,690 lines of named `spawn_*` gate/QA harness functions in `main.rs`, plus the 1,393-line `live_e2e.rs`; auditor 02 measured 5,609/7,279 (77%) of `main.rs` as harness/QA/probe/scene code. It also contains application-service logic that would normally be a runtime/presenter module: `wire_overlay_command_sink` (572 lines, `main.rs:1496-2067`), `open_or_focus_settings_from_overlay` (215 lines, `:1243-1457`), `notch_config_with_env_overrides` (`:160-178`), and 40 scene fixtures. **(MEASURED/READ)**
- `glance-core` owns the release-gate data model: `GateMode` (`telemetry.rs:542`), `ReleaseGateMetrics` (`:498`), `GateCheck` (`:575`), `ReleaseGateResult` (`:604`), `StagePeak`, `SettleSample`, `GatePeakLine`, `GateFastChurnLine` — 66 `gate` references in a domain crate.

**Deletion test, per crate**

| Crate | If deleted, where does the complexity reappear? | Verdict |
|---|---|---|
| `glance-core` | State machine, media clock, shelf/calendar models, config and data root would reappear in `glance-macos`, `glance-ui` and `glance-app` (three copies of the rules). | **Passes** — it earns its keep, but it is impure (F3). |
| `glance-macos` | The FFI adapters (display, hover, media, calendar, battery, drop, quicklook, airdrop) would reappear in `app`; the Settings/media-time/tray **UI** would reappear in `glance-ui` or `app`. | **Mixed** — the adapter part passes; the UI part fails the "one reason to change" test. Split (F1). |
| `glance-ui` | Rune views would move into `app` and couple the composition root to Rune. | **Passes while Rune exists**, with a planned expiry at v1.4 (F9). |
| `glance-app` | The composition root would reappear somewhere; the 4.1k lines of harness would **not** be missed and should be deleted, not moved. | **Fails as an entrypoint** — it is two modules (app + gate) in one file (F7/F10). |
| `glance-e2e` | The renderer-independent parity seam would be lost; tests would import Rune/native views directly. | **Passes** — dev-only, small, honest. |

### 1.4 Documentation and evidence flow

```text
   GitHub issues (80)  ── specs #52/#67, bug reports #79/#82/#84, follow-up #86
          │
          ├──> implementation_plan.md (445 lines; v1 plan + release deltas + evidence; stale)
          ├──> README.md (326 lines / 48 KB; marketing + feature history + release certification)
          ├──> CHANGELOG.md (68 lines; only v1.3.3)
          ├──> docs/adr/ (5 ADRs, 397 lines)
          ├──> docs/regressions.md (210 lines, 157 rows, 77 KB)
          ├──> docs/*.md working dossiers (settings-redesign-status 663, gate evidence 233)
          ├──> docs/*.txt raw gate logs (38 files, 1,934 lines, 460 KB)
          └──> tools/vsession/evidence/ (99 files, 39,654 lines, 1.5 MB)

   workspace notes (/home/tristan/dev/glance-v13-work/notes, not in repo)
          ├── bug-ledger.md  ── source of REG-001..109
          ├── settings-research.md, interaction audits, v133-* release notes
          └── referenced by name from committed docs (#84 body, docs/regressions.md, docs/v133-*)
```

The repo is not self-contained: `docs/regressions.md:190` says REG-001..109 come from `notes/bug-ledger.md`; issue #84 cites `notes/settings-research.md`; `docs/v133-perf-residuals.md` cites `feat/85-vsession` and workspace paths. A fresh clone cannot reproduce the evidence chain.

### 1.5 Release pipeline as it actually runs

```text
1. (manual) bump version in Cargo.toml, scripts/bundle-macos.sh, scripts/package-dmg.sh,
   verify-release-gate.sh strings, README/CHANGELOG/plan ......... 5+ edits
2. (manual, Mac) cargo fmt / clippy / test --workspace ............ ~89 test binaries
3. (manual, Mac, user away) hidden tier: vsession-mac-gate + 10-run soak
4. (manual, Mac, user away) visible tier: vsession-away-bundle + gate-settings (approval token)
5. (manual, Mac, real HID) real-cursor calibration 10/10 + REG-154 6/6, one-time per macOS/tool
6. (manual, quiet host) verify-release-gate.sh --final ............ app prints GATE_*; shell greps
7. (manual) copy numbers into README blockquote, CHANGELOG, implementation_plan, docs/regressions
8. (manual) package-dmg.sh -> hdiutil verify -> codesign --deep --strict -> SHA-256
9. (manual) release PR (created and merged in minutes) -> annotated tag vX + backup/vX
10. (manual) tag Rune, close issues, delete branches, prune Rust artifacts, notify user
```

There is no `release.json`, no machine-readable manifest, no CI job, no checklist file after #61, and no protected branch. Certification is prose.

### 1.6 History in one table

Dates are commit dates (+07:00). Release boundaries are the annotated tags (v1.2.0+) or the release-gate commits for v1.0/v1.1 (which have no tags).

| Release | Window | Commits | `fix` | `test` | `docs` | Evidence record |
|---|---|---:|---:|---:|---:|---|
| v1.0 | 11-23 → 11-25 15:41 | 49 | 1 | 0 | 2 | README feature list; no tag, no DMG hash; release-gate commit `b5767cd` |
| v1.1 | 11-25 15:41 → 19:48 | 39 | 5 | 4 | 0 | README feature list; no tag, no hash; PR #23 merged 11-27 |
| v1.2 | 11-26 → 11-27 08:30 | 125 | 36 | 16 | 7 | tag + README blockquote (hash) |
| v1.3.0 | 11-27 08:30 → 11-28 21:16 | 92 | 31 | 7 | 6 | tag + README + PR #66 + plan |
| v1.3.1 | 11-28 21:16 → 11-29 09:39 | 20 | 5 | 2 | 2 | tag + README + PR #81 |
| v1.3.2 | 11-29 09:39 → 11-29 17:38 | 14 | 5 | 1 | 2 | tag + README + PR #83 |
| v1.3.3 | 11-29 17:38 → 12-05 21:11 | 173 | 67 | 21 | 30 | tag + README + PR #87 + CHANGELOG |

Repo init was 2026-11-23 (`2e093bb`); v1.3.3 landed 2026-12-05. Six releases in the first five days (v1.0 and v1.1 four hours apart on 11-25), then a six-day release. The last three days (12-03/04/05) carry 146 of the 173 v1.3.3 commits (84%). Window counts are approximate at the boundaries (commits between v1.1 and v1.2 on 11-25 fall outside both listed windows).

---

## 2. Findings

### 13-F1 — The crate split is by technology, not by responsibility

**Severity: P1.**

**Evidence**

- README:135 says "Glance separates pure state machines from macOS FFI and GPU views across **four** Cargo crates" and lists core/macos/ui/app. The workspace has five (`Cargo.toml:2-8`); `glance-e2e` is omitted. **(MEASURED/READ)**
- `glance-macos/Cargo.toml:7` declares "Thin macOS FFI adapters implementing Glance's PlatformBridge seam." The crate is 24,607 src lines, 480 public functions, 559 public items, 609 `unsafe` occurrences, and contains:
  - `settings_window.rs` 5,834 + submodules 4,959 = **10,793 lines** — a whole native UI product with views, pages, theme, telemetry, gate, and 51 `qa_*` entry points.
  - `media_time.rs` **1,740 lines** — a Core Animation overlay (UI, not FFI).
  - `tray.rs` **484 lines** — status-item menu and baked icon (UI).
  - `memory.rs` 475, `calendar.rs` 841, `media.rs` 1,345 — legitimate adapters.
  **(MEASURED via `wc -l`/`grep -c`)**
- `glance-core/Cargo.toml:7` declares "Pure state machines…". It depends on `procwatch`, `rune-core`, `rune-motion` (`:12-14`), and `telemetry.rs` owns the release-gate model (`GateMode` at `:542`, `ReleaseGateMetrics` at `:498`, `GateCheck` at `:575`, `ReleaseGateResult` at `:604`), 66 `gate` references in total. **(MEASURED)**
- `glance-app/Cargo.toml:7` declares "entrypoint and headless verification runner." `main.rs` is 7,279 lines; named `spawn_*` harness functions total 2,690 lines (`spawn_release_gate` 1,053, `spawn_gate_settings_harness` 1,028, `spawn_soak` 286, `spawn_focus_ab_harness` 190, probes 133). `live_e2e.rs` adds 1,393. Auditor 02 measured 5,609/7,279 (77%) of `main.rs` as harness/QA/scene code. **(MEASURED; cross-checked with report 02)**
- `glance-e2e` is the one crate whose role is honest: a dev-only dependency of `glance-app` (`Cargo.toml:22-24`), a renderer-independent `NotchDriver` seam (`src/lib.rs:1-20`), no Rune types. It passes the deletion test.

**Bug class it produces:** changes land in the wrong crate and acquire the wrong testing story. A Settings UI change edits the same crate as EventKit FFI; a platform adapter inherits a 10.8k-line UI build; the shipped binary inherits the harness. The historical instances are concrete:

- Native Settings was placed in `glance-macos` (#62, commit `7263529`, +10,867/−4,380 in one commit). Every Settings fix therefore modified the platform crate: `settings_window.rs` has 56 commits and the subdirectory 43; 24 scoped `fix(settings)` commits plus many unscoped ones.
- The live E2E harness was placed in the app (`live_e2e.rs`); it now ships in the release binary and is selected by `GLANCE_LIVE_E2E`.
- The v1.4 native-notch work (#68) is explicitly blocked on `glance-core` being decoupled from Rune and on a native UI home that is not `glance-macos`.

**Root design cause:** crates were named after technologies (core/macos/ui/app) rather than after reasons to change. There is no written dependency rule, no architecture check, and no owner per crate. The README's four-crate diagram was written for the v1.0 scaffold and never revised.

**Blast radius:** every subsystem. It determines where every future change goes, what can be tested on Linux, what ships, and whether v1.4 is a swap or a rewrite.

**Target design:** seven shipped crates (plus the existing dev-only `glance-e2e`) with one reason to change each (details in §7):

```text
glance-design      pure tokens, palette, typography, contrast, MotionSpec
glance-domain      notch machine, media, shelf, calendar, settings model, data root
glance-platform    macOS services/FFI only: display, hover, media, calendar, battery,
                   tray, drop, quicklook, airdrop, app identity, objc_guard
glance-ui-native   AppKit/Core Animation views: notch, Settings, media-time, tray icon
glance-ui-rune     Rune views (temporary; deleted at v1.4 cutover)
glance-app         library runtime + ~1,500-line composition root + 50-line main
glance-gate        dev-only gate/harness/parsers; never linked into the release binary
```

**Estimated effect:** move ~10.8k Settings + 1.7k media-time + 0.5k tray = **~13.0k lines** out of `glance-macos`, leaving ~11.6k of real adapters; move 2,690 `spawn_*` + 1,393 `live_e2e` + scene fixtures into `glance-gate`, leaving `glance-app` at ~1,500–2,000 lines; the release binary loses ~4.1k lines and the gate model. Net crate count +2, net source ~unchanged, but every future change has one obvious home. Migration risk: **medium** (mechanical moves, but `settings_window` has 41 ivars and 51 `qa_*` entry points tied to the app; the harness split must preserve the exact gate protocol).

**How to verify:** `scripts/check-architecture.sh` asserts (a) the allowed dependency matrix, (b) `glance-core` has no `rune`/`procwatch`/`gate` imports, (c) no `spawn_`/`gate::`/`qa_` symbol in the release binary (`nm`/`strings`), (d) public-item budget per crate. Run it in CI and in the release gate.

---

### 13-F2 — There is no interface: the whole crate is the public API

**Severity: P1.**

**Evidence**

- `crates/glance-core/src/lib.rs` is 30 lines: `pub mod` × 28, no `pub use`, no `pub(crate)` modules.
- `crates/glance-macos/src/lib.rs` is 26 lines: `pub mod` × 24 (including `settings_window`, `tray`, `media_time`), no `pub use`.
- `crates/glance-ui/src/lib.rs` is 11 lines: `pub mod` × 9, no `pub use`.
- Measured public items: core 672 (498 fn + 109 struct + 65 enum), macos 559 (480 + 69 + 10), ui 122 (117 + 5), e2e 36, app 5 = **1,394**. `pub(crate)` items: 59 fn in core, 3 in macos, 1 in ui, 0 elsewhere = **63**. Ratio **22:1**.
- Only `glance-e2e` has a facade: 13 `pub use` groups in `src/lib.rs:16-35`.

**Bug class it produces:** there is no place to put an invariant, because there is no boundary to enforce it. Every helper is callable from every crate; a "private" refactor is a breaking change in four places. Examples:

- `PlatformBridge` is a 2-method trait (`platform.rs:455-461`) but its data surface is 69 `PlatformEvent` variants and 40 `PlatformCommand` variants. Adding one feature edits the enum, the fake, every adapter match, and the gate action log; a missed arm is a silent drop (auditor 02 found a duplicated 40→25 action mapping that drops new commands).
- `glance-core::telemetry` exposes gate parsers and result types to `glance-ui` and tests; `glance-core::contrast` exposes both the notch contrast math and the native Settings palette.
- Changing `ShelfEntry` requires edits in core, macos, ui, app, and e2e tests; there is no adapter layer.

**Root design cause:** modules were made `pub` to let sibling crates reach them, instead of defining a facade per crate. Rust makes this the path of least resistance; no check prevents it.

**Blast radius:** maintainability and every refactor. It is also why the test suite is coupled to internals: 47.1k test lines can reach any symbol.

**Target design:**

- Each crate exposes ≤10 modules and a per-crate public-item budget (§7.2: domain ≤180, most others ≤60). Internals are `pub(crate)` or private.
- `lib.rs` is a curated facade: `pub use domain::{...}` with a documented prelude; no `pub mod` of implementation modules.
- The `PlatformBridge` command/event bus is split into capability traits (`DisplayPort`, `OverlayPort`, `MediaPort`, `ShelfPort`, `CalendarPort`, `SettingsPresenter`, `TelemetrySink`), each ~3–8 methods; a feature adds a variant to one capability, not to a 109-variant union.
- Use `cargo public-api` (or `cargo-semver-checks`) in CI with a checked-in baseline.

**Estimated effect:** public items 1,394 → ~250–300 (−80%); `pub(crate)` rises to ~500; the facade becomes the place where invariants live. Migration risk: **medium** (mostly mechanical `pub` → `pub(crate)` plus re-exports, but 110 test files must move to the facade).

**How to verify:** `cargo public-api --diff` against a baseline; a guard test that fails when a new `pub mod` appears in a `lib.rs`; compile all tests after each facade cut.

---

### 13-F3 — `glance-core` is not pure or independent

**Severity: P1.**

**Evidence**

- `glance-core/Cargo.toml:12-14`: `procwatch`, `rune-core`, `rune-motion`.
- `crates/glance-core/src/telemetry.rs:4`: `use procwatch::Gauge;` and five gauge functions; `telemetry.rs` is 850 lines, and the gate/stage-result models occupy roughly lines 96–660.
- `crates/glance-core/src/machine.rs:3`: `use rune_core::machine::{Attempt, Effects, Seq};` — 8 files import `rune_core`; 26 `Attempt`, 376 `Effects`, 23 `Seq` uses.
- `crates/glance-core/src/motion.rs:11`: `use rune_motion::Spring;` — 34 `Spring` uses.
- `glance-macos` also depends on `rune-core` (`Cargo.toml:12`) and imports `rune_core::machine::Effects` in `media_adapter.rs:1279,1304,1312`; the framework leaks into the platform adapter too.
- `crates/glance-core/src/contrast.rs` (728 lines) is design-system math (notch WCAG + native Settings palette); `motion.rs` (323) is the product motion language.
- `glance-core` has 66 `gate` references and the `GateMode::from_env_value` reads `GLANCE_GATE_MODE` (`telemetry.rs:550-557`) inside the domain crate.

**Bug class it produces:** the framework being replaced is a dependency of the layer that must survive the replacement. Issue #68 states the requirement: "`glance-core` stops importing Rune; its tests stay headless and cross-platform." Today it cannot. The same coupling made the `panic = "abort"` mistake possible: the release profile was a workspace-level setting, and the plan's stale instruction (`implementation_plan.md:300`) prescribed exactly the wrong value; REG-143 records that every `catch_unwind`/`objc_guard` was inert and AppKit panics aborted the app (#79 crash).

**Root design cause:** the three Rune primitives (`machine`, `Spring`, `Gauge`) were convenient at scaffold time. Nobody drew the line between "framework types we borrow" and "domain types we own". Gate models were added to core because `telemetry.rs` already existed, not because they are domain.

**Blast radius:** v1.4 cutover (#67/#68), all core tests, the release profile story, and the product/gate boundary.

**Target design:**

- Own the state-machine primitive: a `glance-machine` module (~250 lines) with `Attempt`, `Effects`, `Seq`, and the timer fencing used by `machine.rs`. The semantics are small and already tested through Glance's state machines.
- Own `Spring` values: `MotionSpec` already wraps them; define a pure `Spring { stiffness, damping, mass }` and the sampling function (~100 lines), or vendor the formula.
- Replace `procwatch::Gauge` with `trait MetricsSink { fn set(&self, name: &str, bytes: u64); }` in domain; `glance-app` implements it with `procwatch::Gauge`. Domain tests use a map sink.
- Move `contrast.rs` + `motion.rs` to `glance-design`; domain depends on design (a pure leaf), not the reverse.
- Move gate models/parsers to `glance-gate`.

**Estimated effect:** remove 2 git dependencies and 1 process dependency from core; core ~18,998 → ~17,600 lines; `cargo tree -p glance-core` becomes Rune-free; #68 unblocked. Migration risk: **low** (the primitives are small; the `Effects` type is used 376 times but is a mechanical alias).

**How to verify:** `cargo tree -p glance-core | grep -E 'rune|procwatch'` is empty; a compile-fail test that `glance-core` cannot name `rune_core`; run the core suite unchanged.

---

### 13-F4 — Documentation is not authoritative; the stale plan caused a shipped bug

**Severity: P1.**

**Evidence (contradiction table)**

| Fact | Document A | Document B / code | Consequence |
|---|---|---|---|
| Crate count | README:135 "four" | `Cargo.toml:2-8` five | Onboarding/architecture diagram wrong |
| Rune source | README:6,35,319; plan:5,292 `anomalyco/rune` | `Cargo.toml:18-45` `heyimteee/rune` + 3 patches | Wrong upstream when debugging or filing issues |
| Rune rev | plan:292 `b9a0563…` | `Cargo.toml:18-22` `81a4765…` | Plan describes the v1.0 graph, not v1.3.3 |
| Release profile | plan:300 `panic = "abort"` | `Cargo.toml:62` `panic = "unwind"`; REG-143 | The plan's instruction is the exact bug that shipped (#79 crash) |
| Members | plan:284 four members | five incl. `glance-e2e` | Plan cannot build the current workspace |
| Regression ledger | README:83,224 and plan:22 "120" / "86 verified red" | `docs/regressions.md:19` "157 entries, 123 verified-red" | Release notes understate the ledger by 37 rows |
| Settings ceiling | README:107,233,240,257 "55 MB unchanged" | `main.rs:6968-6971` 28.0/24.4; `scripts/vsession-calibration.py:46` 28.0 | The documented contract is 2× looser than what the gate enforces |
| Memory targets | README:43-50 deep 16–18, warm 19–22, compact 22–25, expanded 30–46, Settings 39–45 | README:58-64 certified 11.91/11.91/18.72/28.24/26.22 | The headline table is obsolete and contradicts the certification blockquotes |
| Parity scenarios | PR #81 "36"; plan:47 "37"; README:95 "44"; current `notch_e2e.rs` 45 `#[test]` | One suite, four numbers | Audit reports cannot be compared |
| v1.3.3 gate | plan:24,81 `<<GATE NUMBERS>>`, `<<DMG SHA256>>` | README:64 has the real numbers | Shipped plan still has unresolved template tokens |
| Status dossiers | `docs/settings-redesign-status.md:3` "Not merged" | Merged at `02629e6`; line 5 says "v1.3.4 performance residuals" inside a v1.3.3 doc | A reader cannot tell what is current |
| Log path | `glance-core/src/diag.rs:3` `~/Library/Logs/Glance.log` | `main.rs:7231` `DataRoot::log_file("Glance.log")` = Application Support/Glance/Logs | Wrong path in a diagnostic doc |
| Platform | plan:127 "Apple Silicon & Intel" | README:9 Apple Silicon; DMG `arm64` only | Unsupported claim |
| Build | README:186 "once workspace crates are scaffolded" | Crates are 12 days and 7 releases old | Stale scaffolding note |

- `implementation_plan.md` is 445 lines / 62 KB and is simultaneously the v1 plan, a v1.0 forensic audit, a memory budget, a component plan, a verification plan, and a per-release changelog. It has 23 commits and is linked from README as "Architecture Plan". **(MEASURED/READ)**
- `CHANGELOG.md` has one release. It says "Earlier releases are summarised in the README roadmap" (`CHANGELOG.md:68`) — so it is not a changelog. **(READ)**
- README is 48 KB / 326 lines and carries ~10 long blockquotes of release certification (lines 52–72, 218–302), marketing claims, a feature history, a memory table, build instructions, brand assets, and roadmap. The 16–22 MB badge (README:12) and "sub-30 MB" tagline (README:326) contradict the certified 11.9 MB dormant and 28.2 MB expanded numbers. **(MEASURED/READ)**

**Bug class it produces:** a document is followed and the product breaks. REG-143 is exactly this: the plan prescribed `panic = "abort"`, the release shipped with it, and every `catch_unwind` guard was inert; the AppKit panic aborted the app. The Settings ceiling contradiction is the same class for process: a reviewer reading README thinks 55 MB is allowed while the gate fails at 28 MB. The user's audit trigger — a Settings bug found in minutes — is made worse by README claiming the release was certified on numbers the code no longer enforces.

**Root design cause:** docs are edited by hand per release, from memory, with no single source and no check. The plan is append-only, so every release adds a delta table on top of a v1.0 plan. Nothing fails when a number drifts.

**Blast radius:** onboarding, release decisions, every audit, the user's trust. It is the cheapest area to fix and the most expensive to leave.

**Target design:**

- One source per fact, generated into docs:
  - `release.toml` (version, Rune rev, ceilings, gate commit, DMG hash/size) → generates `version.rs`, the bundle plist values, the gate constants, README's certification line, and `CHANGELOG`'s release header.
  - `docs/regressions.md` is the only ledger; README links to it and never restates the count.
  - `Cargo.toml` is the only crate list; README's architecture section is generated from a small `docs/architecture.toml` or written once and checked.
- Retire `implementation_plan.md` to `docs/history/v1-plan.md` with a banner: "Frozen v1 plan; do not follow for current behaviour." Write `docs/architecture.md` (current crate graph + rules) and `docs/design.md` (from `.impeccable.md`).
- `CHANGELOG.md` becomes Keep-a-Changelog with every release, including v1.0/v1.1 reconstructed from tags/PRs where possible.
- README becomes a 120-line landing page: what it is, install, 3 screenshots, 3 measured numbers with links, build, links to docs.
- `scripts/check-docs.sh` fails on: `<<` placeholders, known stale strings (`four Cargo crates`, `anomalyco/rune`, `panic = "abort"`), counts that disagree with `docs/regressions.md`, ceilings that disagree with `release.toml`, local workspace paths (`notes/`, `/home/tristan`), and dead relative links.

**Estimated effect:** ~10 facts fixed; 445-line plan retired; 48 KB README reduced to ~10 KB; docs become reviewable. Migration risk: **low**.

**How to verify:** `scripts/check-docs.sh` runs in CI and in the release gate; the release PR fails on a stale count, a ceiling that disagrees with `release.toml`, a placeholder, or a dead relative link.

---

### 13-F5 — No glossary, and the vocabulary is overloaded

**Severity: P1.**

**Evidence**

- `AGENTS.md:15`: "Single-context layout (`GLOSSARY.md` and `docs/adr/` at the repo root)." No `GLOSSARY.md` exists (`ls`), and no `GLOSSARY-MAP.md`. **(MEASURED)**
- `docs/agents/domain.md:13-14`: "If any of these files don't exist, **proceed silently**. Don't flag their absence; don't suggest creating them upfront." The instruction guarantees the declared artifact never gets created. **(READ)**
- Issue #61, the v1.3.0 release ticket, explicitly required "README, implementation plan, ADR 0003 and the glossary updated with the final numbers" (`gh issue view 61`). The glossary was never created. **(READ)**
- Same word, different concepts:
  - **tier**: memory tiers (Tier 0a/0b/1/2, README:148-175) and test tiers (headless/hidden/visible/real-cursor/real-display-perf, `docs/regressions.md:9-12`). 38 src + 34 doc uses.
  - **phase**: `NotchPhase` (lifecycle), `MediaSessionPhase` (media lifecycle), `SettingsFocusPhase` (activation), and the Settings "phase label" (a display of `NotchPhase`). 276 src uses.
  - **session**: `NotchSession` (app state wrapper), `MediaSession` (provider lifecycle), `SettingsSession` (controller), `SettingsFocusSession` (activation handoff), "virtual input session" (test harness), "long session" (uptime). 390 src uses.
  - **host**: "quiet-host" (machine load), `SettingsHost` (former Rune window host), AirDrop host window, Rune `LayerHost`, gate host. 111 src uses.
  - **gate**: the release gate, `GateMode`/`GateCheck`, the dismissal/close **fence** in the state machine, and "regression guard". 362 src uses.
  - **park**: `ParkGpuSurface` (enter Deep Dormant, drop panel+GPU), `ReleaseGpuSurface` (drop GPU after 3 s in Warm Dormant or while Settings is open), "park its Metal drawables", "Trim & Park" (user action). 68 src uses.
  - **presentation**: `presentation.rs` (shell entrance geometry), `CalendarPresentation`/`MemoryPresentation`/`MotionPresentation` (view models), "presentation" in design docs (visual language), and "presents" (GPU frames). 64 src uses.
  - **compact**: the `CompactPill` phase, the 680×52 canvas, the 460×38 pill, the left/right wings, and the compact *time* overlay.
- Same concept, different names:
  - Settings page: `pane` ×133, `page` ×112, `tab` ×20 in `settings_window*`; `SettingsTab` enum; `pages.rs` module; "General / Media & Calendar / Memory & Performance" labels.
  - Shelf item: code `ShelfEntry` (`shelf.rs:353`); plan `ShelfItem` (`implementation_plan.md:316`); UI "tile", "card", "row", "item"; `ShelfContent` fields `items/files/texts`.
  - Media truth: ADR 0002 "media session truth", README v1.3.0 "playback clock truth", README v1.3.3 "Media Truth" (labels only), code `media_clock.rs`/`media_time.rs`/`media_time` overlay.
  - Dormancy: `WarmDormant`/`DeepDormant` vs "warm"/"deep" vs "Tier 0a/0b" vs "parked" vs "settled".

**Bug class it produces:** specs and tests disagree about the subject. The Settings audit used "pane", the issue used "tab", the code uses both; the gate names `settings_open_warm`, the docs say "warm Settings", the enum says `SettingsFocusPhase`. A test can pass while asserting a different concept. The `park`/`release` split is a real semantic trap: two commands drop the GPU under different state assumptions, and a reader cannot tell which to use from the name.

**Root design cause:** vocabulary grew in commits and issues, and the one document that would fix it is declared but absent, with an instruction to ignore its absence. There is no naming review in the PR process (there is no PR process).

**Blast radius:** every spec, test name, issue, and UI label. It is the cheapest lever for making future specs unambiguous.

**Target design:** create `GLOSSARY.md` with ~40 terms. Draft (preferred term → definition; avoid):

- **Phase** → one of Warm Dormant, Deep Dormant, Compact, Expanded. Avoid "state", "mode", "tier" for this.
- **Warm Dormant** → hidden retained surface, alpha 0, immediate reveal. Avoid "warm".
- **Deep Dormant** → GPU/panel dropped after the quiet timeout, caches warm. Avoid "deep", "parked".
- **Compact** → the Tier-1 live pill (460×38) on the fixed 680×52 canvas.
- **Expanded** → the Tier-2 shell (640×190) on the 680×220 canvas.
- **Reveal** → the transition from dormant/compact to expanded; includes the hover delay.
- **Collapse** → expanded → compact or dormant.
- **Wake** → a platform event that starts a reveal; not the same as reveal.
- **Prewarm** → create the GPU surface during the hover delay without showing content.
- **GPU drop** → release the overlay device while staying Warm Dormant (`ReleaseGpuSurface`).
- **Park** → enter Deep Dormant and drop the panel+GPU (`ParkGpuSurface`); do not use for the 3 s drop.
- **Settled** → a memory sample on the late plateau (≥14 s, two readings ≤1 MB). Avoid for springs.
- **Peak** → a 40 ms stage-local maximum, advisory.
- **Stage** → one named step of the release gate. Avoid for Settings build steps ("staged build").
- **Gate** → the release certification suite. The state-machine guard is a **fence**, not a gate.
- **Tier (memory)** → 0a/0b/1/2. **Tier (test)** → headless/hidden/visible/real-cursor/real-display-perf. Always qualify.
- **Canvas** → the fixed 680 pt overlay surface. **Shell** → the visible notch silhouette. **Pill** → the compact silhouette. **Wing** → the left/right segment beside the housing.
- **Housing** → the hardware notch area. **Shoulder** → the concave fillet.
- **Panel** → the `NSPanel` host. **Overlay** → the Rune/native drawing surface hosted by the panel.
- **Shelf** → the expanded tab + store. **Entry** → one persisted Shelf item. Avoid "item/tile/card" for the model; "tile" is the UI.
- **Tab** → Home/Shelf (notch) or General/Media & Calendar/Memory & Performance (Settings). **Page** → the Settings content document. Avoid "pane".
- **Session** → qualify: notch session, media session, settings session, focus session, test session.
- **Host** → qualify: test host (machine), window host, media host.
- **Driver** → qualify: notch driver (test seam), GPU driver (AGX), input driver (harness).
- **Adapter** → a platform implementation of a domain port. **Bridge** → the legacy `PlatformBridge` command bus.
- **Canary** → a deliberately buggy build used to prove a test can fail. Avoid for runtime alerts.
- **Guard** → a test that fails if a forbidden pattern returns. **Ledger** → `docs/regressions.md`.
- **Ceiling** → a user-approved maximum that fails the gate. **Budget** → an advisory target. **Exception** → a user-approved ceiling with a named reason.
- **Certification** → a gate run on a named commit with recorded evidence. **Evidence** → raw logs; not committed.

Also rename the worst code symbols (a mechanical PR): `ParkGpuSurface` → `EnterDeepDormant`, `ReleaseGpuSurface` → `DropGpuKeepWarm`; `SettingsTab` stays, but delete "pane" from identifiers; `ShelfEntry` wins over `ShelfItem`; `presentation.rs` → `shell_entrance.rs`; `CalendarPresentation` → `CalendarView`.

**Estimated effect:** 40 terms, ~120 lines, one rename PR touching ~30 identifiers. Migration risk: **low** (rename-only), except `SettingsTab` strings persisted nowhere.

**How to verify:** `check-docs.sh` bans the "avoid" synonyms in new docs and code comments; the glossary is linked from AGENTS.md and the issue template; a naming guard fails on new unqualified `phase`/`tier`/`session` in public docs.

---

### 13-F6 — ADRs miss every load-bearing decision and are written after the fact

**Severity: P1.**

**Evidence**

- Five ADRs, 397 lines: 0001 browser media (11-25), 0002 media truth (11-26, amended v1.3), 0003 focus safety (11-27, amended v1.3), 0004 data-root isolation (12-03, after a real-input run overwrote the user's config), 0005 virtual input session (12-04, after the prototype).
- Decisions with no ADR, found in commits/issues:
  1. **Rune dependency, fork and patch policy** — 7 distinct Rune revs in 12 days (`b9a0563`, `1e56b55d`, `a7d1fdb`, `5edf697a`, `a912b1ff`, `438b82f`, `81a4765`), a switch from `anomalyco/rune` to `heyimteee/rune`, and three `[patch.crates-io]` forks (Cargo.toml:42-45). No document says why, how to bump, or how to roll back.
  2. **Native Settings migration (#62)** — a 10.8k-line rewrite in one commit (`7263529`), decided in issue #62 after a memory investigation; no ADR.
  3. **Settings "final iteration or revert" (#84)** — the release body says if Settings is not reliable, "the native migration is stripped and Glance returns to the Rune implementation"; no ADR.
  4. **Rune exit / native notch (#67)** — a full spec that says "new ADR: native rendering and the Rune exit" is still future; the decision is in an open issue.
  5. **GPU release policy (#63)** — 3 s after collapse, prewarm during hover, cancelled by eight events; constants in `machine.rs`, no ADR.
  6. **Memory and timing ceilings and exceptions** — 18/22/30/46/55 vs 28/24.4; Media 17 ms/1 drop; Preview 18 ms/3 drops; REG-147 and REG-179. The gate ceilings are env-overridable (`main.rs:6968-6971`), and REG-179 records a branch loosening them "without a user decision".
  7. **Test architecture**: product binary contains the gate (`spawn_release_gate` 1,053 lines), 68 `GLANCE_*` vars in product source, five test tiers, 38 harness regressions. No ADR.
  8. **Versioning/release policy** — patch releases carrying features (v1.3.3 +71.5k), missing v1.0/v1.1 tags, backup tags. No ADR.
  9. **Ad-hoc signing accepted** — issue #84 comment, with TCC re-grant consequences; no ADR.
  10. **Fixed 680 pt canvas / grow-not-slide (#53)** and **native compact media (#54)** — user-visible architecture decisions; no ADR.
  11. **Ad-hoc test hooks in shipping code** — 155 distinct `GLANCE_*` env vars repo-wide, 68 in product source, 605 `gate::`/`qa_`/`trace_mark`/`live_e2e` references; no decision record.
  12. **Issue/PR workflow** — 7 PRs, all release; release tickets became PRs after v1.3.0; no ADR/process doc.

- ADRs are not referenced from code: `grep -rn 'ADR 000' crates tools scripts` returns 0 product references (one string check in `tools/vsession/tests/test_cf_adr.sh`). A decision can be violated silently. **(MEASURED)**

**Bug class it produces:** the same decision is re-litigated in the next release, and its constraints are not testable. The Settings migration is the clearest: three implementations in ten days, each with a different activation model; #79, #82 and #84 are three consecutive tickets about the same surface. The ceiling policy is the second: REG-147 was added because the exception was undocumented; REG-179 because the branch loosened it; the README still says 55 MB. The Rune pin is the third: each bump is 8–10 hand-edited lines and no one knows which patch is load-bearing.

**Root design cause:** ADR practice was applied to product behaviours that needed a narrative (media truth, focus safety) but not to platform choices or process invariants. ADRs 0004/0005 were incident responses, not design tools. There is no ADR index, template, or "decision required" trigger.

**Blast radius:** platform strategy, release safety, and the v1.4 migration. This is where the next expensive reversal will come from.

**Target design:** an ADR backlog with an index (`docs/adr/README.md`) and a template (Status/Date/Decision/Alternatives/Consequences/How enforced). Add, in order:

- `0006` Own the state-machine/spring primitives; core has no Rune dependency.
- `0007` Crate boundaries and the dependency rule (domain / platform / design / native UI / Rune UI / app / gate).
- `0008` Native rendering and the Rune exit (supersedes the Rune dependency; includes rollback).
- `0009` GPU lifetime: deep park vs warm drop vs prewarm.
- `0010` Memory and timing ceilings, exceptions, and who may change them.
- `0011` Test architecture: external gate, tiers, evidence retention, and what may ship.
- `0012` Settings architecture: native AppKit ownership, non-activating panel, declarative rows.
- `0013` Versioning and release policy (SemVer, freeze, tags, manifest, rollback).
- `0014` Dependency policy for git forks and `[patch.crates-io]`.
- `0015` Ad-hoc signing and TCC policy.
- `0016` Observability policy (DataRoot, log files, retention, production Settings log).
- `0017` Accessibility and design-token policy (WCAG AA, focus rings, contrast tokens).
- `0018` Issue/PR workflow and definition of done.

**Estimated effect:** 13 ADRs × ~1 page = ~500 lines; 1 index; 1 template. Migration risk: **low**.

**How to verify:** `check-docs.sh` requires an ADR when a PR touches `Cargo.toml` Rune lines, `machine.rs`, ceilings, `settings_window*`, `main.rs` harness, or `.github`; the PR template links the ADR; each ADR's "How enforced" names its test.

---

### 13-F7 — Release certification is manual, self-attesting, and unenforced

**Severity: P1.**

**Evidence**

- No `.github/`, no CI config, no `Makefile`/`justfile`, no `rustfmt.toml`/`clippy.toml`/`.editorconfig` (`ls -a`). **(MEASURED)**
- `main` is unprotected: `gh api repos/heyimteee/glance/branches/main/protection` → 404 "Branch not protected"; repo has no required reviews or checks. **(MEASURED)**
- 7 PRs in the entire history (`gh pr list --state all`), all release PRs: #12, #23, #35, #66, #81, #83, #87. No feature/fix PRs, no reviews. The last four were created and merged within one minute. **(MEASURED)**
- The gate lives inside the shipped binary: `main.rs:4765` `spawn_release_gate` (1,053 lines), selected by `GLANCE_RELEASE_GATE`; `scripts/verify-release-gate.sh` (851 lines) starts the app and decides pass/fail mostly by grepping its `GATE_*` stdout, with a `/usr/bin/footprint` cross-check for some stages. The app computes its own `GATE_SUMMARY passed=…`; the script verifies the claim and the focus/cursor/key lines. **(READ)**
- Gate constants are overridable at runtime: `GLANCE_GATE_OPEN_MB` / `GLANCE_GATE_CLOSE_MB` (`main.rs:6968-6971`), `GLANCE_GATE_MODE`, `GLANCE_BACKGROUND`, `GLANCE_SOAK`, and 63 more in product source.
- Version literal appears in at least five hand-edited places: `Cargo.toml:12`, `scripts/bundle-macos.sh:9`, `scripts/package-dmg.sh:10`, `scripts/verify-release-gate.sh:5/271/846`, and the generated plist (`bundle-macos.sh:139-142`); plus README/CHANGELOG/plan.
- `scripts/check-regressions.sh:8` says it is "what CI and the release gate call", but there is no CI.
- Certification evidence is hand-copied prose: README:58-64, CHANGELOG:65, PR #87 "Evidence", tag messages. There is no machine-readable manifest, no gate log hash, no commit-to-DMG binding beyond a single "Release app identical to the certified build after removing signatures" sentence.
- v1.3.3 shipped with its own timing gate red: CHANGELOG:61 "one first tab switch dropped 2 frames (ceiling 1), and the Memory page idles at 0.18 % CPU"; PR #87 "Media first tab-switch timing could not be certified with absolute ceilings tonight … INCONCLUSIVE by the gate's own rule." **(READ)**

**Bug class it produces:** a certificate that cannot be trusted or reproduced. The gate can pass while the user's path is broken because the gate drives the app from inside the app (auditor 02: the tested app is not the shipped app in both directions). The gate can be silently loosened by an env var or a ceiling edit. The release notes can claim a number the code no longer enforces (Settings 55 vs 28). REG-186/187/188 are the ledger entries for gate escapes: load-classified timing accepted, hidden memory certified against visible ceilings, a `.dev` app not proven to be production code.

**Root design cause:** verification was built as product code because that was the fastest way to reach AppKit state. CI was never set up because the product is macOS-only and the only Mac is the user's. The gate then became the release process, and the release process is prose.

**Blast radius:** every release; the user's ability to trust "certified".

**Target design:**

- `glance-app` becomes a library; the release binary is a thin `main`. The gate/harness moves to a `glance-gate` binary (or an `xtask`) that links the library only in dev builds, or drives it through a documented automation protocol (JSON lines over stdin/stdout).
- The gate writes `dist/evidence/<version>/gate.json` (schema: commit, Rune rev, macOS build, host load, every stage, ceiling, measured, verdict, log hash) plus `certification.md`. `README` links to the file; it never restates the numbers.
- `release.toml` is the single source for version, Rune rev, ceilings, exceptions, DMG name/hash. A generator writes `version.rs`, the plist, the gate constants, and the changelog header.
- CI (GitHub Actions):
  - `linux`: `cargo fmt --check`, `cargo clippy -p glance-core -p glance-ui -p glance-e2e --all-targets -- -D warnings`, `cargo test -p glance-core -p glance-ui -p glance-e2e`, `check-regressions.sh`, `check-docs.sh`, `check-architecture.sh`.
  - `macos` (self-hosted runner on the Mac, or manual `workflow_dispatch`): `cargo test --workspace`, the functional gate.
  - `release`: manual dispatch; requires the `release` environment approval; runs the final gate, writes the manifest, builds the DMG, uploads it as an artifact, and opens the release PR with the manifest.
- Protect `main`: require PR, require `linux` checks, require one approval (the user or a delegated agent), disallow force-push. A solo owner can still self-approve, but the record exists.
- Release checklist as an issue template (`release.md`) with the exact steps and links; #61 becomes the template.

**Estimated effect:** remove 2,690 lines of named `spawn_*` + 1,393 `live_e2e` from the release binary (auditor 02: 5,609 total); one version source instead of 5+; one manifest instead of 5 prose records; ~4 CI jobs; release time cut from 20.5 h of manual work to a repeatable ~2–3 h with the same gates. Migration risk: **medium** (the in-process AppKit reach is real; the protocol must expose the same hooks before deleting them).

**How to verify:** a release PR cannot merge without `gate.json` for the exact commit and a DMG hash matching it; a guard test asserts no `GATE_` strings in the release binary; `git grep GLANCE_GATE_OPEN_MB` appears only in `glance-gate`.

---

### 13-F8 — Rushing is structural and measurable

**Severity: P1.**

**Evidence**

- **Cadence:** repo 11-23, v1.0 11-25 15:41, v1.1 11-25 19:48, v1.2 11-27, v1.3.0 11-28, v1.3.1 11-29, v1.3.2 11-29, v1.3.3 12-05. Six releases in five days (seven in eleven). v1.1 was 4 h 07 min after v1.0; v1.3.1 was 12 h 22 min after v1.3.0; v1.3.2 was 7 h 59 min after v1.3.1. **(MEASURED)**
- **Fix ratio:** 150/513 commits are `fix` (29.2%); v1.2 36/125 (28.8%), v1.3.0 31/92 (33.7%), v1.3.3 67/173 (38.7%). v1.0 had 1 fix in 49 commits because it was the initial build. **(MEASURED)**
- **Release-day burst:** in the final 24 h before v1.3.3, 57 commits, 29 fixes, 12 docs. The last three days carry 146/173 commits (84%). **(MEASURED)**
- **Fix-of-fix chains:**
  - Focus rings, four fixes in 3 h 38 min on 12-05: `7a18a28` 02:54 "visible focus rings and badge contrast" → `bde2f9d` 04:07 "layer-backed focus rings and hidden focus check" → `5f8ffb9` 04:49 "focus rings follow the real window responder" → `182d154` 06:32 "dark switch focus ring clears 3:1".
  - Settings first click: `986dcc5` 12-02 "unblock real clicks; re-key after Preview" → `9a9c804` 12-03 "restore first-open mouseDown forwarding for native buttons" → merge `df93f59` "restore cold-open control mouseDown forwarders (REG-154)" → REG-154 later reclassified as a harness artefact ("the forwarders stay; they are harmless", `docs/regressions.md:197`).
  - Settings titlebar: the #84 redesign `2710cab` 11-29 removed `contentLayoutGuide`; `6270ac8` 12-03 restored it; `docs/v133-settings-padding.md` documents that the original cause was misattributed to the guide.
  - Hover: #17 (11-25) → #82 re-arm fence (11-29) → #84 five independent wedges (12-03) → REG-024..029. Six regression rows for one behaviour.
  - Only one explicit `revert` commit exists in 513 (`dbc22da`, signing); the other corrections are forward patches, so the same symptom was fixed by adding another special case rather than removing the cause. **(MEASURED)**
- **Rework:** 14 source/test files were modified in *each* of v1.3.1, v1.3.2 and v1.3.3 (23 files including Cargo/README/plan/scripts): `main.rs`, `live_e2e.rs`, `machine.rs`, `contrast.rs`, `settings.rs`, `notch_shell.rs`, both Settings files, the Settings live test, `notch_e2e.rs`, and the e2e live driver. **(MEASURED via `git diff --name-only` intersections)**
- **Release size:** PR #87 +71,519/−1,844 across 415 files, 100 commits. PR #12 +70,156/−54 across 158 files; PR #35 +25,419/−3,414. These are release PRs, not reviewable changes. Long-lived integration branches: PR #12 was open 11-23 → 11-28 (5 days), #35 11-25 → 11-28 (3 days), #23 11-25 → 11-27 (2 days); each accumulated ~100 commits before its summary PR. **(MEASURED)**
- **Features with follow-up fix chains:**
  | Feature | Landed | Follow-up chain |
  |---|---|---|
  | Native Settings #62 | 11-28 | #79 crash/first-open (11-29) → #82 cold open/Preview (11-29) → #84 redesign (12-05) → #86 open |
  | Hover #17 | 11-25 | #82 re-arm fence (11-29) → #84 five wedges (12-03) → REG-024..029 |
  | Media clock #55 | 11-27 | ADR 0002 amendment + REG-002..005 + v1.3.3 labels |
  | Calendar #56 | 11-27 | #84 grant/persist/recheck flow (12-03) → REG-050..056 |
  | Compact native #54 | 11-27 | #82 hour-long media (11-29) → REG-010 |
  **(READ/MEASURED)**

- **Deadline:** the release-night plan (`/home/tristan/dev/glance-v13-work/notes/README.md:32-37`) budgeted 00:30–04:25 with a 04:30 deadline; the tag is `21:11` the same day, **16 h 41 min late**; commit activity runs 00:41–21:11 (20.5 h) against a 4 h budget. The same notes say "QUALITY OVER DEADLINE … if 04:30 is missed, keep going properly and report exactly how long overdue" — the overrun was not reported in the repo. **(READ)**
- **Accepted known defect in the trigger surface:** the final v1.3.3 interaction audit already recorded "light/dark-general-720x500-top cuts 'PRIVACY & SYSTEM' at the bottom (y≈966); light/dark-memory-720x500-top cuts 'Unaccounted…'" as P2 (`notes/v133-interaction-audit.md`), and it shipped. The user then found a clipped General page within minutes. **(READ)**
- **Every patch release fixes the previous release's user-found P1s:** #79 ("user-reported on the installed v1.3.0"), #82 ("user-reported on the installed v1.3.1"), #84 (the Settings redesign after v1.3.2), #86 (follow-ups). v1.3.0's own spec #52 lists five user-visible defects shipped in v1.2. **(READ)**

**Bug class it produces:** escaped defects and rework. The product is tested against the last bug, not against the invariant that would prevent the class. The ledger grows by one row per bug (157) but no class is removed — the brief's observation, confirmed by the REG-001..191 structure: 11 media-clock rows (REG-001..011), a large Settings cluster (REG-060..081, 110..114, 142..153, 179), 8 hover rows, and 38 harness rows.

**Root design cause:** no freeze, no CI, no review, no design gate for new surfaces, and features plus tooling inside patch releases. The plan's own "final iteration or revert" clause (#84) is a symptom: the decision to keep or revert a 10.8k-line subsystem was deferred to the end of the release.

**Blast radius:** user trust, maintainer energy, and the architecture itself. Every rush fix adds a special case that the next release must preserve.

**Target design:** a release train with explicit phases (details in §7.5):

- **Design gate** before code for any new surface or >500-line change: a 1-page design (states, invariants, ownership, failure modes, perf budget, test plan, rollback) approved in the issue. No code until approved.
- **Freeze** 48 h before release: only fixes for issues found in the release candidate; no new features, no new tooling, no ceiling changes.
- **Stop the line**: a P1 found by the user within 7 days of a release blocks new feature work until the class is fixed and guarded.
- **Release metrics** in `release.json`: fix ratio, escaped defects (user-found within 7 days), rework ratio (files changed that were changed in the previous release), gate exceptions. A release with fix ratio >20% or any escaped P1 is flagged in the next retro.
- **No patch-release features**: SemVer; a Settings rewrite is 1.4.0 (or 2.0.0), not 1.3.3.

**Estimated effect:** target fix ratio <20%, zero user-found P1 in the first week, release window 2 days instead of 6, last-day commits <20. Migration risk: **low** (process only) but requires the user to accept a slower first release after the change.

**How to verify:** the manifest and a monthly trend report; a release cannot be tagged if the freeze rule was violated (checked by commit dates/labels).

---

### 13-F9 — History is accretion without deletion

**Severity: P2.**

**Evidence**

- **Deletion:** `git log --diff-filter=D --name-only` yields exactly **six** deleted files in 513 commits: `crates/glance-ui/src/settings.rs`, `crates/glance-ui/tests/settings_ui.rs`, `crates/glance-macos/tests/calendar_auth.rs`, `scripts/vsession-wait-away.sh`, and two evidence files. **(MEASURED)**
- **Design systems:** warm-craft UI (`92b992d` 11-25, +5,987/−547) → Soft Studio (`ac2714c`/`80f4e2e` 11-26) → Monochrome (`5d718ee`/`e704d4f` 11-26, +1,640/−1,574). Two complete directions in 24 h; `.impeccable.md:3-5` calls Monochrome "a deliberate replacement for the warm Soft Studio pass". **(MEASURED/READ)**
- **Settings implementations:** Rune Settings (`92b992d` 11-25) → native AppKit (`7263529` 11-28, +10,867/−4,380) → redesigned native (#84, `2710cab` 11-29 onward). Three implementations in ten days. **(MEASURED)**
- **Renderers:** Rune/Metal for all of v1–v1.3.3; native Core Animation prototype #65; native notch planned #67. **(READ)**
- **No cleanup pass:** there is no commit whose purpose is deletion/consolidation; `fix` commits add. The only net-negative release diff is v1.3.1 (−355) and v1.3.2 (−288), both small. v1.3.3 net +69,675. **(MEASURED)**
- **23 files in all three patch releases** (see F8), including the same Settings and media-time files. **(MEASURED)**

**Bug class it produces:** every rewrite leaves its predecessor's concepts behind. The Rune Settings path still exists in docs and in `implementation_plan.md`; the `SettingsHost` naming survives after the host was deleted; `park`/`release` still describe two GPU drops; the soft-studio palette survives in `theme.rs` comments and contrast tests. New code must satisfy old assumptions.

**Root design cause:** no deletion budget, no deprecation/expiry mechanism, and no ownership of the old path. Rewrites are done by adding the new path beside the old one (so the app stays shippable) and then the deletion step is skipped when the deadline hits.

**Blast radius:** maintainability and binary size; the `glance-ui` crate is 5.8k lines scheduled to disappear at v1.4, but no plan deletes the Rune Settings remnants or the old docs.

**Target design:** every rewrite has a two-step plan with an expiry:

1. Add the new path behind a flag.
2. Delete the old path in the next release; the release checklist requires a `git diff --shortstat` with the deletion and a `rg` proving no references remain.

Add a per-release **deletion budget** (e.g. ≥30% of the lines added by the previous release's feature, or a named list). For v1.4, the cutover ticket deletes `glance-ui` (5.8k), the Rune Settings docs/plan sections, and the Rune dependency; estimate −5.8k src, −2 git deps, −1 crate.

**Estimated effect:** net −6k to −10k lines over two releases; one crate fewer; fewer stale concepts. Migration risk: **low** if each deletion is gated by the new path's certification.

**How to verify:** line-count trend per release; `cargo tree` shows one renderer; `rg 'rune|Rune' crates/glance-core crates/glance-macos` is empty after v1.4 (except native Metal-free names).

---

### 13-F10 — The verification apparatus became a second product

**Severity: P2.**

**Evidence**

- 47,071 lines of integration tests (110 files) + 836 `#[test]` functions; 48 regression guards in a 1,673-line meta-test (`crates/glance-core/tests/regression_guards.rs`) that greps the repo for forbidden patterns. **(MEASURED)**
- 9,078 lines of vsession code (C/Swift/Python/shell) + 39,654 lines of committed evidence in 99 files (`tools/vsession/evidence/`, 1.5 MB). **(MEASURED)**
- 4,083 lines of harness in the shipped app (`spawn_*` 2,690 + `live_e2e` 1,393); auditor 02 measures 5,609/7,279 (77%) of `main.rs` including scene fixtures and probes. **(MEASURED/READ)**
- 38 of 157 ledger rows are harness bugs (REG-154..191); 33 rows mention vsession/virtual/calibration. 37 `fix(vsession)` commits — more than any product subsystem. **(MEASURED)**
- The harness has its own spec (#85), ADR (0005), tier model, canaries, soak, calibration, approval tokens, and a 49k-line evidence trail. It consumed 12-03 → 12-05 of the 6-day v1.3.3 release. **(READ)**
- The harness exists because the product has no input seam: Rune's hover reads the real cursor and real tracking areas; the e2e evaluation (`notes/e2e-desktop-evaluation.md`) documents that AXPress misses REG-154 and REG-076, pid-posted clicks are not delivered, and injected mouseMoved events do not fire `NSTrackingArea`. The only way to test hover was to emulate WindowServer routing in an injected dylib. **(READ)**
- Harness bugs have masked product bugs and vice versa: REG-154 was a real-input claim that became a harness artefact; REG-157 (hidden occlusion freeze) was a harness/product interaction; REG-170 (the idle loop launched Discord) is a safety incident encoded as a test. **(READ)**

**Bug class it produces:** a test oracle that is itself untrusted, and a release process that spends its budget on the oracle. The user's question — "are there tons of hidden bugs?" — is partly answered by this: the apparatus that should find them has 38 of its own.

**Root design cause:** no seam for synthetic input/timers/telemetry at the AppKit boundary, and no separation between the product binary and the harness. The project built a WindowServer emulator instead of an event-injection seam in the app.

**Blast radius:** every release; the credibility of "certified"; the 9k-line tool's maintenance; the user's ability to keep the Mac free while testing.

**Target design:** (a) move the harness out of the shipped binary (`glance-gate`/`glance-harness`); (b) add a first-class **automation port** to the app: an event source trait that can be fed by real AppKit events or by a test driver, and a clock/timer trait; (c) make hover derive from event locations rather than `NSEvent::mouseLocation`/tracking areas (the v1.4 native notch plan already asks this); (d) keep vsession as a separate tool with its evidence outside git; (e) shrink the in-repo test surface to invariant tests and keep the scenario suite in `glance-e2e`.

**Estimated effect:** −4.1k lines from the shipped binary; −39.6k lines from git (evidence moves to an artifact store); vsession stays ~9k but no longer grows inside the product; the harness self-bug rate should fall because canaries and routing stay in one tool. Migration risk: **medium** (the automation port touches AppKit event delivery; the gate must be re-certified against itself).

**How to verify:** `nm`/`strings` on the release binary has no `GATE_`/`qa_`/`live_e2e`; the automation port has a fake implementation used by `glance-e2e`; vsession's routing self-test runs on Linux; the gate's canaries still discriminate REG-027/076/154.

---

### 13-F11 — Repository hygiene: generated evidence is tracked, and stray files remain

**Severity: P2.**

**Evidence**

- `docs/*.txt`: 38 files, 1,934 lines, **460,381 bytes**. 19 are unreferenced anywhere; 19 `gate-latency-final*.txt` alone are 324,878 bytes of near-identical runs; `focus-ab-a/b.txt` are raw 20-run A/B dumps. **(MEASURED: `cat docs/*.txt | wc -c`; `grep -rl <name>` for each)**
- `tools/vsession/evidence/`: 99 files, **1,527,245 bytes**, **39,654 lines**, tracked. Includes repeated `final-gate-clean.log` (144 KB each), `gate-review-2026-12-04.txt` (144 KB), and release-night logs. **(MEASURED)**
- `a.o`: a 0-byte untracked file at the repo root since 12-03. **(MEASURED: `ls -l`, `git ls-files --others`)**
- `.impeccable.md`: 145 lines at the repo root, not referenced by README, AGENTS.md, or any doc (`grep -rn impeccable` = 0 outside itself). It is the design source of truth but hidden. **(MEASURED)**
- Branches: 20 local branches; 17 are fully merged but not deleted; `audit-captures` (+2) and `fix/v133-perf2` (+3) are unmerged and preserved only by `archive/` tags. **(MEASURED)**
- Tags: 39 total: 5 version tags (v1.2.0–v1.3.3), 4 `backup/`, 30 `archive/`. No v1.0 or v1.1.0 tag. **(MEASURED)**
- Git objects: 6,761 loose, **49.18 MiB**, no pack (no `git gc`). Largest blob 0.8 MB (app icon); no accidental giant files. **(MEASURED)**
- `vendor/` 488 KB with BSD-3 license and README; `assets/` 224 KB; both legitimate.
- No `LICENSE` file at the root, while `Cargo.toml:15` declares MIT and GitHub reports the repo license as `NOASSERTION` (`gh api repos/...`). `THIRD_PARTY_LICENSES.md` covers only MediaRemoteAdapter; Rune (MIT), objc2, wgpu/winit, image, serde and the rest have no notices. **(MEASURED/READ)**
- `.gitignore` covers `/target`, `.snaps`, `/dist`, `*.app`, `*.dmg`, `.DS_Store`, swap, `.env`, `__pycache__`; it does not cover `*.log`, `*.ips`, capture PNGs, `a.o`, or a evidence directory (because evidence is intentionally tracked). **(READ)**
- Rune's own `AGENTS.md` says: "keep these out … agent handoff notes, raw evidence, logs and benchmark dumps." Glance does the opposite in 38 docs files + 99 evidence files. **(READ)**

**Bug class it produces:** a reviewer cannot tell generated from authored, current from historical. Grep and code review slow down; a stale gate log looks like evidence; the repo is 460 KB + 1.5 MB heavier than needed; `a.o` and stale branches imply an abandoned tree. The missing LICENSE is a legal/distribution gap.

**Root design cause:** no artifact policy and no ownership of `docs/`. Evidence was committed because the release narrative needed proof and there was no artifact store; once the pattern existed, every run added a file.

**Blast radius:** repo clarity, review speed, legal distribution, and the trustworthiness of "evidence".

**Target design:**

- **Evidence is an artifact, not source.** Gate output goes to `dist/evidence/<version>/` (gitignored) and is uploaded to a GitHub Release or CI artifact. Commit one `docs/evidence/<version>.md` per release: commit, gate summary, hashes, links to the artifact, and the human verdict. Delete the 38 `docs/*.txt` and `tools/vsession/evidence/` from git (keep the 3–4 that a doc actually cites, or move them to the release artifact).
- **Docs folder taxonomy:** `docs/architecture.md`, `docs/design.md`, `docs/process/`, `docs/adr/`, `docs/evidence/`, `docs/history/`. Working dossiers (`settings-redesign-status.md`, `v133-*`) move to `docs/history/` or are condensed into the release evidence.
- **Root:** add `LICENSE` (MIT), `NOTICE`/`THIRD_PARTY_LICENSES` generated by `cargo-about`, delete `a.o`, move `.impeccable.md` → `docs/design.md` and link it.
- **Branches/tags:** delete merged branches after each release; keep unmerged ones only until their archive tag is verified; add v1.0/v1.1 retro tags only if the release commits can be identified (otherwise document the gap).
- **`.gitignore`:** add `*.log`, `*.ips`, `docs/evidence/**` (if not committed), `a.o`, `.glance*`, capture directories.

**Estimated effect:** remove ~2.0 MB / ~41.6k lines from git; docs tree goes from 12 flat files to 6 folders; one LICENSE; 17 branches deleted. Migration risk: **low** (history keeps the old files; no code impact).

**How to verify:** a repo size budget in CI (`git ls-files | xargs wc -c` under 5 MB excluding assets/vendor); `git branch --merged main` empty; `ls LICENSE`; `check-docs.sh` rejects tracked `*.log`/evidence paths.

---

### 13-F12 — Versioning and the release record are incomplete

**Severity: P2.**

**Evidence**

- v1.0 and v1.1.0 have no tags and no DMG hash; only `archive/local-*` tags from those days. The first version tag is v1.2.0. **(MEASURED)**
- Rollback set: v1.3.0–v1.3.3 each have `vX` + `backup/vX` (and a tag message naming the Rune rev); v1.0/v1.1 have no tags or hashes in the repo (a DMG may exist outside it), and v1.3.3's tag message is bare "Glance v1.3.3" while the others name the gate commit, DMG hash and Rune rev. **(MEASURED)**
- `CHANGELOG.md` contains only v1.3.3; earlier releases are "summarised in the README roadmap" (`CHANGELOG.md:68`). **(READ)**
- v1.3.3 is a **patch** release carrying a full Settings rewrite, a 9k-line test harness, and +71.5k lines. SemVer says this is at least a minor. **(MEASURED)**
- DMG size is recorded for v1.3.1 (11,670,964 B) and v1.3.2 (11,712,856 B) but not v1.3.3; v1.3.0 and v1.2.0 say "11 MB". **(READ)**
- The v1.3.3 annotated tag message is just "Glance v1.3.3"; v1.3.0–1.3.2 tags include the gate commit, DMG hash, and Rune rev. **(MEASURED)**
- The release PRs are created and merged within one minute (`gh pr view` createdAt/mergedAt), so the PR is a summary, not a review. **(MEASURED)**
- The binary grew from 22,287,856 B (v1.3.2) to 26,234,320 B (v1.3.3) — +3.76 MiB / +17.7% — because `panic = "unwind"` was required for `catch_unwind` (REG-143). That is a deliberate trade-off but it is not in the changelog. **(READ, `docs/settings-redesign-status.md:19-22`)**

**Bug class it produces:** a user cannot tell what changed in a release, whether a DMG corresponds to a commit, or which version introduced a regression. A "patch" can carry a subsystem rewrite, so version-based risk assessment fails.

**Root design cause:** no version policy and no release manifest; the tag message and README blockquote are the only records.

**Blast radius:** user risk assessment, rollback, and every "what changed in X?" question.

**Target design:** `release.toml` + `CHANGELOG.md` (all releases) + `docs/evidence/<version>.md` + tag message generated from the manifest. Policy: SemVer; a release that changes a user-visible surface or adds >5k lines is at least a minor; patch releases are fixes only and must be cut from the previous tag with no feature commits. Tags annotated with version, date, gate commit, DMG SHA/size, Rune rev.

**Estimated effect:** 1 manifest per release; 5 version sources → 1; changelog becomes complete; v1.0/v1.1 documented as historical gaps. Risk: **low**.

**How to verify:** `scripts/check-release.sh <tag>` asserts the manifest, tag message, DMG hash, and `Cargo.toml` version agree; a CI job runs it on tag push.

---

### 13-F13 — Issue and PR workflow is ad hoc

**Severity: P2.**

**Evidence**

- 80 issues (67 closed, 13 open) and 7 PRs; after v1.3.0, the "release ticket" is a PR (#66, #81, #83, #87), not an issue. #61 is the only release issue with a checklist (and its boxes are unchecked). **(MEASURED)**
- No milestones (`gh api .../milestones` empty), zero assigned issues, no issue templates (`.github/ISSUE_TEMPLATE` absent), no project board. **(MEASURED)**
- #86 is open with `needs-triage` and 10 follow-ups; #67–#78 (12 v1.4 tickets) are open and unassigned for 7 days. **(MEASURED)**
- The most valuable design work lives in issue bodies (#52 ~5k words, #67 ~3k words) and then closes; nothing in the repo preserves the spec after the issue is closed except the plan's summary. **(READ)**
- Labels are compliant: every issue has a triage label and a category label (checked all 80). That part of `docs/agents/issue-tracker.md` works. **(MEASURED)**
- Release notes are duplicated across PR body, CHANGELOG, README, plan, and tag; they disagree (see F4). **(READ)**

**Bug class it produces:** work has no owner or deadline; a release can close its issue while follow-ups are untriaged; specs vanish from the code's history. The v1.4 epic exists but no ticket has started, and the blocking dependency (#68) is not on a milestone.

**Root design cause:** the issue tracker is used as a scratchpad for agent tasks, not as a plan. There is no "definition of done" beyond the PR body, and no release issue template.

**Blast radius:** planning, ownership, and the traceability of why a feature exists.

**Target design:**

- Issue templates: bug (version, log, expected/actual, data-root), feature (problem, non-goals, design gate), release (checklist from `docs/process/release.md`), ADR (decision).
- Milestones per release (`v1.4.0`), every open ticket assigned to one; the release issue is the only checklist.
- Specs that outlive the issue go to `docs/specs/<feature>.md` (linked from the issue) or become ADRs. #67 becomes `docs/specs/native-notch.md` + ADR 0008.
- Definition of done: code + invariant test + docs/ADR + gate evidence + changelog entry. A PR template mirrors it.
- Weekly triage: every `needs-triage` issue gets a severity and a milestone or `wontfix`.

**Estimated effect:** 4 templates, 1 milestone per release, ~10 specs moved into the repo. Risk: **low**.

**How to verify:** `gh issue list --label needs-triage` empty at release; every open issue has a milestone; the release issue checklist is complete before the tag.

---

### 13-F14 — Test hooks and user-specific names in the shipped product

**Severity: P3.**

**Evidence**

- 68 distinct `GLANCE_*` env vars in product source (`grep -rhoE 'GLANCE_[A-Z0-9_]+' crates/*/src | sort -u | wc -l`), 155 repo-wide, 605 `gate::`/`qa_`/`trace_mark`/`live_e2e` references. **(MEASURED)**
- `GLANCE_SETTINGS_ABOVE_DISCORD` is read in product code (`settings_window.rs:329,4082,4090`) and propagated by gate scripts. It names a private user application in the shipped binary. **(MEASURED)**
- Settings logs nothing in the production bundle: `session_log::enabled()` requires a `.dev` bundle id or `GLANCE_DEV_DIAG` (`settings_window/session_log.rs:8-13`). `glance-core::diag` is initialized, but `glance-app` has zero `diag::log` calls (auditor 02 F10). **(READ)**
- A user's Settings bug therefore cannot be diagnosed from `Glance.log`; the changelog's "Diagnostics" claim is true only for hover and Calendar flows. **(READ)**

**Bug class it produces:** test-only behaviour ships and changes production; private context leaks; the exact user-reported surface (Settings) is unobservable.

**Root design cause:** the gate and product share one binary and one env namespace; the harness needed to float Settings above a video call, so the app learned a `DISCORD` variable; production logging was never added to Settings because dev logging was sufficient for tests.

**Blast radius:** the shipped binary, user privacy, and the diagnosability of the exact surface the user complained about.

**Target design:** rename to generic `GLANCE_HARNESS_*` and compile the harness behind a `harness` feature that is not in release builds; production Settings gets a bounded `Logs/settings.log` (open/close, pane, first frame, failure reason), with a documented retention. `release.toml` lists the allowed production env vars (DataRoot override only).

**Estimated effect:** 68 vars → ~3 production vars; one production log; no user-app names in the binary. Risk: **low**.

**How to verify:** `strings` on the release binary has no `GLANCE_` names beyond the allowlist; `rg -i discord crates/*/src` empty; a Settings log appears in a dev build and in a release build with a bounded size.

---

### 13-F15 — Licensing and distribution metadata are incomplete

**Severity: P3.**

**Evidence**

- No root `LICENSE`; `Cargo.toml:15` says MIT; GitHub license is `NOASSERTION`. **(MEASURED)**
- `THIRD_PARTY_LICENSES.md` has only MediaRemoteAdapter (BSD-3). Rune (MIT), objc2/objc2-* (MIT/Apache), wgpu/winit (MIT/Apache), image (MIT/Apache), serde (MIT/Apache), toml (MIT/Apache) are bundled but not noticed. **(READ)**
- The DMG bundles `THIRD_PARTY_LICENSES.md` (`bundle-macos.sh:111`), but the app's own MIT license text is absent, and there is no `NSHumanReadableCopyright` in the plist. **(READ)**
- `repo` visibility is private, so this is not yet a public-distribution problem; the user ships a DMG, which is distribution. **(MEASURED)**

**Bug class it produces:** legal ambiguity for users and for any future open-sourcing; a missing license file is the first thing a contributor or auditor checks.

**Root design cause:** the scaffold set `license = "MIT"` in Cargo but never added the file or a notice generator.

**Blast radius:** legal distribution of the DMG and any future public repo; a re-licensing or open-sourcing decision would start from an incomplete file set.

**Target design:** add `LICENSE` (MIT, copyright holder), generate `THIRD_PARTY_LICENSES.md` with `cargo-about` from `Cargo.lock` (including git deps), add `NSHumanReadableCopyright`, and include the generated notices in the bundle. A CI job fails if the notice is stale.

**Estimated effect:** 1 file + 1 generated notice (~100 KB). Risk: **low**.

**How to verify:** `ls LICENSE`; `cargo about generate` is clean and up to date; the bundled DMG contains `LICENSE` + `THIRD_PARTY_LICENSES.md`; GitHub reports a recognized license.

---

## 3. Hand-maintained invariants inventory

These are the things that must agree for the project to be correct. Each is a place where one missed edit is a bug or a false certification.

| Invariant | Places that must agree | What breaks when they don't | Make it structural |
|---|---|---|---|
| Workspace version | `Cargo.toml:12`, `bundle-macos.sh:9`, `package-dmg.sh:10`, `verify-release-gate.sh:5/271/846`, plist `:139-142`, README/CHANGELOG/plan, tag message | DMG/plist/binary say different versions; REG-109 guard exists but only checks labels | `release.toml` → generated `version.rs`, plist, scripts; `check-release.sh` |
| Rune rev and URL | 5 dep lines + 3 patch lines in `Cargo.toml:18-45`, `Cargo.lock`, README:6/35/319, plan:5/292, tag messages, notes | Build uses a different rev than documented; 7 revs in 12 days; a bump is 8 hand edits | `release.toml` `rune.rev`; `scripts/bump-rune.sh`; `check-release.sh`; README uses the manifest |
| Memory ceilings | `main.rs:6968-6971` (28/24.4 + env overrides), `tools/vsession-calibration.py:46` (28), `docs/settings-redesign-status.md:495/576` (28.0 open / 23.6 close), README:107/233/240/257 (55), `docs/regressions.md` REG-187, `core/telemetry.rs` V1MemoryCeilings | Gate and docs disagree 2×; the close ceiling even differs 23.6 vs 24.4; a reviewer cannot know the contract | `release.toml [ceilings]`; one constant module; docs generated; env overrides removed from release |
| Timing ceilings/exceptions | `main.rs:6907` (Preview 18/3), `docs/settings-redesign-status.md:619` (16/3), REG-147 (Media 17/1), `regression_guards.rs` | A branch loosened drops 1→2 and 3→4 (REG-179); Preview has two different ceilings | `release.toml [timing]`; guard reads the manifest; user approval recorded in the manifest |
| Regression ledger count/IDs | `docs/regressions.md` (157), README:83/224 (120), plan:22 (120/86), test markers `REG-xxx`, `regression_guards.rs` | Release notes understate the ledger; an unguarded entry can be deleted | README/plan link, never restate; `check-regressions.sh` already verifies markers; add a docs check |
| Gate stages/tiers | `main.rs` `spawn_release_gate`, `verify-release-gate.sh`, `docs/regressions.md:9-12`, `tools/vsession/`, `docs/settings-redesign-status.md` | A tier can be claimed without running; REG-158/186/187/188 | One `gate.json` schema + stage list generated from the gate binary; docs link |
| Release artifact | README blockquote, CHANGELOG, PR body, tag message, DMG on disk | A DMG cannot be tied to a commit; v1.3.3 has no size, v1.0/v1.1 no hash | `release.json` generated by `package-dmg.sh`; tag message generated |
| Crate list/architecture | README:135-146 (four crates), `Cargo.toml:2-8` (five), `docs/architecture` (none) | Onboarding wrong; the v1.4 plan ignores e2e | Generate the crate table from the manifest; `check-docs.sh` |
| ADR status | `docs/adr/*` status/date vs code | An ADR says v1.2 but the code is v1.4; no one knows if it is live | ADR index + `check-docs.sh` status vocabulary; link ADRs from code/tests |
| Data-root paths | ADR 0004, `core/data_root.rs`, `scripts/data-root.sh`, every harness, `session_log.rs` | A test writes the user's config (REG-100) | `DataRoot` is the only constructor; harness guard already refuses production; add a grep for `Application Support` |
| Settings page/control set | `core/platform.rs SettingsTab` (3), `settings_window/pages.rs` (3), `settings_window.rs` labels, `.impeccable.md`, docs/README | A row is added in 6 places and one is missed (auditor 01: 12–22 edits) | One declarative row table; UI and tests derive from it |
| Issue labels | `docs/agents/issue-tracker.md` vocabulary, actual labels | An unlabeled issue falls out of triage | GitHub label sync script; `gh` check before release |
| Test tier vocabulary | `docs/regressions.md:9-12`, `regression_guards.rs`, vsession `TIERS.md`, docs | A tier is claimed that was not run (REG-187) | Enum in `glance-gate`; ledger parser validates against it |
| Tag/rollback set | `v1.3.x` tags, `backup/*`, Rune tag, DMG copy | A rollback point is missing (v1.0/v1.1) or moved | `check-release.sh` verifies tags and hashes |
| License/notices | `Cargo.toml:15` MIT, `LICENSE` (absent), `THIRD_PARTY_LICENSES.md`, bundle | No license to distribute under; missing notices | `LICENSE` + `cargo-about` check |
| Public env contract | 68 `GLANCE_*` vars in product, gate scripts, docs | A harness var changes production; a user cannot set a supported option | Allowlist in `release.toml`; grep guard |

---

## 4. State inventory

| State | Owner today | Where duplicated/derived | Invalidation story | Risk |
|---|---|---|---|---|
| Release version | `Cargo.toml` | 5 scripts + plist + 3 docs + tag | Manual bump per release; REG-109 catches some labels only | High: wrong DMG/plist/binary |
| Rune rev | `Cargo.toml` | `Cargo.lock`, README, plan, tag, notes | Manual 8-line edit; no bump script | High: silent graph drift |
| Certified memory/timing numbers | Gate log | README blockquote, CHANGELOG, plan, PR body, status docs, vsession evidence | Hand-copied after the run; no hash binding | High: stale/false claims |
| Ceilings/exceptions | `main.rs` constants + env | calibration.py, docs, README, guards | Editable by env or code; guard only covers some tuples | High: gate loosening (REG-179) |
| Regression ledger | `docs/regressions.md` | README/plan counts, test markers, guards | Added after bugs; never pruned; provenance partly outside repo | Medium: drift and unverifiable rows |
| Gate stage list | `main.rs` | shell script greps, docs, vsession tiers | Adding a stage requires edits in 3 places | Medium: a stage can be skipped silently |
| Release evidence | `docs/*.txt`, vsession evidence | README/CHANGELOG prose | Never invalidated; grows every run | Medium: stale logs look authoritative |
| Branch/tag state | Git | `archive/`/`backup/` tags, notes | Manual cleanup; 17 merged branches remain | Medium: rollback ambiguity |
| Issue state | GitHub | specs in issue bodies, notes outside repo | Closing an issue loses the spec | Medium: lost rationale |
| Docs status ("Not merged", "v1.3.4") | `docs/settings-redesign-status.md` | none | Manual; not updated after merge | Medium: misleads readers |
| Design tokens | `.impeccable.md` (unreferenced) + `theme.rs` + `core/contrast.rs` + `ui/theme.rs` | 4 places | Manual; no generator | Medium: palette drift, WCAG regressions |

---

## 5. Performance & memory notes for this area

This area does not run in the product, but it spends the project's two scarcest resources: release time and review attention. Measured costs:

| Cost | Measurement | Source |
|---|---:|---|
| Authored docs (`*.md`) | 2,979 lines / 310,463 B (303 KiB) | `wc` over root + docs |
| `docs/` total on disk | 752 KB, of which 460 KB is raw `.txt` gate logs | `du -sh docs` |
| Raw gate logs in git | 38 files / 1,934 lines / 460,381 B | `cat docs/*.txt \| wc -c` |
| vsession evidence in git | 99 files / 39,654 lines / 1,527,245 B | `find ... \| xargs cat \| wc` |
| vsession code | 9,078 lines (C 375, H 456, Swift 3,399, Python 485, shell 625, zsh 161, ObjC 3,577) | `find ... \| xargs wc` |
| Tests | 47,071 lines / 110 files / 836 `#[test]` | `find`, `grep` |
| In-app harness | 4,083 lines (`spawn_*` 2,690 + `live_e2e` 1,393); 5,609/7,279 (77%) per report 02 | `awk`, report 02 |
| Git objects | 49.18 MiB loose, 6,761 objects, no pack | `git count-objects -vH` |
| Release-night effort | 20.5 h (00:41–21:11) against a 4 h budget; 16 h 41 min past deadline | git timestamps; workspace notes |
| Binary size | 26,234,320 B v1.3.3 vs 22,287,856 B v1.3.2 (+17.7%, `panic = "unwind"`) | `docs/settings-redesign-status.md:19-22` |
| DMG | 11.7 MB (v1.3.2 11,712,856 B); v1.3.3 size unrecorded | README/CHANGELOG |
| CI | 0 jobs, 0 minutes | no `.github/` |

The indirect cost is larger: 150 fix commits and 14 source/test files touched in every patch release mean the same code is re-read and re-tested three times. At the observed 20.5 h final push, the project spent roughly **2.5 working days of release-night effort per 6-day release**, most of it on the harness and on re-measuring the same Settings surfaces.

There is no evidence that the docs/harness cost runtime performance. The runtime costs (Settings memory, hover GPU pool, startup high-water) are measured in the other areas' reports.

---

## 6. Testability & observability

**What can be tested without the real OS today**

- `glance-core` 560 integration tests + inline tests: pure state machine, media clock, shelf, calendar, config, telemetry. Run on Linux.
- `glance-ui` 123 tests: Rune headless scenes and tokens. Run on Linux.
- `glance-e2e` 45 scenarios on `CoreNotchDriver` (virtual time, fake platform); the live variant needs the app on macOS.
- `glance-app` headless scene runner (40 scenes) and `headless_e2e.rs` (2,027 lines).
- `glance-macos` unit tests (18 lib tests) plus 18 live binaries that need AppKit.

**What cannot**

- Settings as the user sees it: the only end-to-end path is the in-app gate + real-screen capture on the Mac; the shipped app writes no Settings log (F14, auditor 01 F11). The user's exact bug (a clipped page) is not diagnosable from a report.
- Hover from synthetic events: Rune reads `NSEvent::mouseLocation` and real tracking areas; the e2e evaluation shows AXPress, pid-posted clicks and injected `mouseMoved` all fail to reproduce real behaviour. That is why vsession emulates WindowServer.
- The release process itself: no CI log, no manifest, no reproducible command. A "certified" claim cannot be independently checked.
- The harness: 38 ledger rows are harness bugs; its own canaries and calibration are the only check, and REG-185 records that calibration was forgeable until fixed.
- Docs: no check, so a stale number is invisible.

**What a user bug report lets us diagnose today**

- Version: the bundle contains `Contents/Resources/GlanceCommit` (`bundle-macos.sh:169`) but the log line does not print it; the user must read About/PR.
- Hover: `Logs/hover.log` (bounded, 256 KiB, 5,000 lines/process) gives arm/disarm/suppress reasons — good.
- Calendar/media: `Logs/Glance.log` (bounded 512 KiB, truncates) covers some flows.
- Settings: nothing in production. No open/close, pane, frame timing, or failure reason.
- No diagnostic bundle command, no issue template asking for logs, no `--version` output documented.

**Missing seam**

The product needs an **automation/input port** at the AppKit boundary (event source + clock + telemetry sink) so a test can drive hover/pane changes without the real cursor. The v1.4 native-notch plan already identifies the design question ("hover logic driven by mouseMoved event locations", `notes/e2e-desktop-evaluation.md`). Adding it would let `glance-e2e` drive the native UI and shrink vsession to the parts that truly need WindowServer routing.

---

## 7. Target architecture for this area

The foundation here is not a runtime module; it is a **declarative project description plus a few deep checkers**. The description is `release.toml` (version, Rune rev, ceilings, artifact), `Cargo.toml` (crate matrix), `GLOSSARY.md`, and the ADR index. The deep checkers are `check-architecture`, `check-docs`, `check-release`, and `glance-gate`; each turns a page of declarations into a pass/fail, so no hand-maintained list survives in two places. This is the project-level equivalent of "one declarative description, one module that turns it into the real thing".

### 7.1 Crate layout and dependency direction

```text
                         +----------------------+
                         |     glance-design    |  pure: tokens, palette, type scale,
                         |       ~1,200         |  contrast, MotionSpec, geometry primitives
                         +----------+-----------+
                                    ^
                         +----------+-----------+
                         |     glance-domain    |  pure: notch machine, media clock/session,
                         |      ~17,600         |  shelf, calendar, settings model, config,
                         +----+-----------+-----+  data root, telemetry model
                              ^           ^
              +---------------+           +----------------+
              |                                            |
   +----------+-----------+                    +-----------+-----------+
   |    glance-platform   |                    |    glance-ui-native   |
   |  macOS services/FFI  |                    |  AppKit/CA views      |
   |       ~12,000        |                    |  notch, Settings,     |
   +----------+-----------+                    |  media-time, tray     |
              ^                                |       ~14,000         |
              |                                +-----------+-----------+
              |                                            ^
              |            +-------------------------------+ 
              |            |
   +----------+------------+-----------+
   |             glance-app            |  library runtime, ports, ~1,500
   |  main.rs ~50; no gate, no QA       |
   +----------------+------------------+
                    |
          +---------+----------+
          |    glance-gate     |  dev-only binary: scenarios, parsers, ceilings,
          |      ~3,000        |  evidence writer. Links the app library or drives it
          +--------------------+  over the automation protocol. Never shipped.

   glance-ui-rune (5,806) exists only until the v1.4 cutover; depends on design+domain+rune.
```

**Dependency rules (enforced by `check-architecture.sh`):**

1. `design` depends on std only (no domain, no platform).
2. `domain` depends on `design` + std (+ serde/toml/image/base64 if needed). **No** `rune*`, **no** `procwatch`, **no** objc2, **no** `gate`.
3. `platform` depends on `domain` + `design` + objc2. It contains **no view creation** beyond what a service needs (e.g. the AirDrop host window is a service detail; the Settings window is not).
4. `ui-native` depends on `domain` + `design` + objc2/AppKit/CA. It contains no EventKit/MediaRemote/IOKit business logic.
5. `ui-rune` depends on `domain` + `design` + `rune`; it is deleted at v1.4.
6. `app` depends on all of the above; it is the only crate allowed to construct concrete adapters.
7. `gate` depends on `domain` + `design` and on the app's automation protocol; it must not be linked into the release binary (feature-gated).
8. `e2e` depends on `domain` only; it is a dev-dependency.

**Why this fixes the observed problems:** the Settings UI moves out of the FFI crate; the harness leaves the shipped binary; core becomes Rune-free; the design system has one home; the gate has one owner; the app is a composition root again.

### 7.2 Public surfaces

| Crate | Public modules | Public items target | Current |
|---|---:|---:|---:|
| `glance-design` | 1 (`prelude`) | ≤60 | n/a |
| `glance-domain` | 6 (`machine`, `media`, `shelf`, `calendar`, `settings`, `config`) | ≤180 | 672 |
| `glance-platform` | 1 (`ports`) + adapter types | ≤40 | 559 |
| `glance-ui-native` | 1 (`views`) | ≤40 | n/a |
| `glance-ui-rune` | 1 (`views`) | ≤40 | 122 |
| `glance-app` | 1 (`runtime`) | ≤30 | 5 (+ no lib) |
| `glance-gate` | 1 (`gate`) | ≤40 | n/a |
| `glance-e2e` | 1 (`driver`) | ≤30 | 36 |

Internals are `pub(crate)`. The facade is the place where invariants and docs live. `cargo public-api` baseline in CI.

### 7.3 Domain model and glossary

The glossary in F5 is the deliverable. Additionally, the type model should be normalized:

- `ShelfEntry` is the persisted model; `ShelfTile` is the view; delete "item/card/row" from model names.
- `SettingsPage` + `SettingsRow` (declarative); `SettingsTab` remains the navigation enum; delete "pane".
- `NotchPhase` (lifecycle) vs `MediaSessionPhase` (media) vs `SettingsFocusPhase` (activation) are explicitly qualified; docs never say "phase" alone.
- `GpuDrop` (warm drop) vs `DeepPark` (Deep Dormant); commands renamed accordingly.
- `NotchSession` is the app state wrapper; `TestSession` is vsession; `SettingsSession` is the controller; docs qualify.
- `Tier` is always `MemoryTier` or `TestTier`.
- `Presentation` is reserved for view models (`CalendarView`, `MemoryView`); the shell entrance module is `shell_entrance`.

### 7.4 ADR backlog

See F6 for the 13 ADRs. Each ADR must have a "How enforced" section naming the test/gate/script that fails when the decision is violated. Example: ADR 0010 (ceilings) is enforced by `release.toml` + `check-release.sh` + REG-147/179 guards; ADR 0007 (crate rules) by `check-architecture.sh`; ADR 0011 (test architecture) by `strings` on the release binary and the gate manifest.

Add `docs/adr/README.md` with an index table (number, title, status, date, supersedes). Status vocabulary: Proposed / Accepted / Amended / Superseded / Rejected.

### 7.5 Documentation structure

```text
README.md                      ~120 lines: what, install, 3 screenshots, 3 numbers, links
CHANGELOG.md                   all releases, Keep a Changelog
GLOSSARY.md                    ~40 terms (F5)
LICENSE                        MIT
docs/
  architecture.md              crate graph, dependency rules, runtime flow, threads
  design.md                    from .impeccable.md: palette, type, layout, accessibility
  process/
    release.md                 checklist, gates, versioning, rollback, evidence
    testing.md                 tiers, what each proves, how to run, canaries
    issues.md                  labels, templates, definition of done
  adr/                         0001..0018 + index
  specs/                       active specs that outlive issues (native notch, settings)
  evidence/                    one <version>.md per release (summary + hashes + links)
  history/                     frozen v1 plan, old status dossiers
  regressions.md               the ledger (keep; link only)
```

Rules: README never restates a number that lives in `release.toml`; a release page is generated from `gate.json`; `docs/evidence` holds no raw logs; `docs/history` is explicitly frozen.

### 7.6 Development workflow that prevents rushing

**Definition of ready (issue):** problem, user story, non-goals, surface inventory, states/invariants, failure modes, perf budget, test plan, rollback, owner, milestone.

**Definition of done (PR):** code + invariant test + ADR/doc update + `release.toml` if a contract changed + gate evidence + changelog line. No PR without a design note for a new surface.

**Phases per release (2 weeks target):**

1. **Design week (days 1–3):** design notes for new surfaces; user approves; ADRs for decisions. No product code for unapproved surfaces.
2. **Build (days 4–8):** invariant tests first; file-size/folder rules (adopt Rune's 800-line soft cap / 1,500 hard cap); daily CI.
3. **Freeze (days 9–10):** RC tag; only fixes; no new tooling; no ceiling changes. The gate runs 3×.
4. **Certify (day 11):** final gate + evidence manifest; user approval for ceilings/signing; DMG.
5. **Ship (day 12):** release PR with manifest; tag; close issues; prune; announce.
6. **Watch (days 13–14):** user-found bugs are P0; every one becomes a ledger row + failing test before the fix.

**Stop-the-line rule:** a P1 found by the user within 7 days blocks new feature work until the class is fixed and guarded. This alone would have prevented the #79 → #82 → #84 chain from compounding.

**Metrics in `release.json`:** fix ratio, escaped defects (user-found within 7 days), rework ratio (files changed that changed in the previous release), gate exceptions, release duration, lines added/deleted. Review monthly.

**Review:** even solo, require a PR per change with a 10-minute self-review checklist and one agent review for >300-line diffs. Protect `main`. The 7-PR history is the counterexample.

**Borrow Rune's rules.** Rune's own `AGENTS.md` already defines the discipline Glance lacks: Rust files under 800 non-test lines (1,500 hard cap), capability-shaped folders, tests in sibling files under 1,000 lines, no raw evidence/logs/benchmark dumps in the repo, a dependency rule, and a state-machine rule ("one enum whose variants carry only valid data, one `step` returning effects"). Glance's `main.rs` (7,279), `settings_window.rs` (5,834), and 41.6k lines of committed evidence are direct violations of the sibling project's published standards. Adopting those rules is free and credible because they come from the same ecosystem.

### 7.7 Before/after estimate

| Measure | Now | Target | Delta |
|---|---:|---:|---:|
| Shipped crates | 5 (incl. e2e) | 8 (7 shipped + e2e dev) | +3 |
| `glance-core`/`glance-domain` | 18,998 | ~17,600 | −1,400 (design out) |
| `glance-macos` | 24,607 | ~12,000 `glance-platform` + ~14,000 `glance-ui-native` | ~0 net (moved) |
| `glance-ui`/`glance-ui-rune` | 5,806 | 5,806 until v1.4 | 0 |
| `glance-app` | 8,854 | ~1,500 | −7,350 (gate/harness moved) |
| `glance-gate` | 0 | ~3,000 | +3,000 (from app) |
| `glance-design` | 0 | ~1,200 | +1,200 (from core) |
| Public items | 1,394 | ~300 | −78% |
| `pub(crate)` items | 63 | ~500 | +437 |
| In-repo evidence | 41.6k lines | 0 (artifact store) | −41.6k |
| Docs (authored) | 3.0k lines / 12 flat files | 2.2k / 6 folders | −800, clearer |
| ADRs | 5 | 18 | +13 |
| CI jobs | 0 | 4 | +4 |
| Version sources | 5+ | 1 | −4 |
| Release manifest | prose ×5 | 1 JSON + 1 MD | −4 copies |
| Release duration | 6 days + 20.5 h final push | 2 weeks planned, 2 days final | predictable |

The product source total is roughly unchanged (~49.4k → ~50.6k) because this table is a **relocation**, not a diet; the reduction happens at the v1.4 cutover when `glance-ui` (5.8k) and the Rune settings remnants are deleted.

**Deletions not counted above:** the declarative Settings rewrite (auditor 01) can remove ~8k of the current 10.8k; `implementation_plan.md` (445 lines) retires to history; README loses ~38 KB; 41.6k lines of evidence leave git; 17 merged branches and 30 archive tags are pruned; v1.4 deletes `glance-ui` (5.8k). A realistic first-year reduction is **~20k lines of tracked text** plus the ~8k Settings rewrite, while the shipped binary loses the ~4.1k harness immediately.

### 7.8 Incremental migration path (every step ships)

1. **Baseline and guardrails (1–2 days, no product change).** Add `.github/workflows/linux.yml` (fmt, clippy on core/ui/e2e, tests, `check-regressions.sh`, `check-docs.sh`, `check-architecture.sh`), protect `main`, add `LICENSE`, delete `a.o`/merged branches. `check-docs.sh` initially only fails on placeholders, stale strings, and dead links.
2. **Extract the gate (3–5 days).** Make `glance-app` a library (`lib.rs`) with `main.rs` ~50 lines. Move `spawn_*`, `live_e2e`, gate parsers and `core/telemetry` gate models into `glance-gate` (or `glance-harness`). Keep the exact stdout protocol; the shell gate runs the harness binary, not the release app. The release binary loses 4.1k lines. Verify with the existing gate on the same commit.
3. **Extract design (2–3 days).** Move `contrast.rs`/`motion.rs`/theme tokens into `glance-design`; make `ui` and `ui-native` read it. No behaviour change; contrast tests move with the code.
4. **Free the core (3–5 days).** Add `glance-domain/machine` (Attempt/Effects/Seq) and `Spring`; replace imports; move `procwatch` behind `MetricsSink`; `cargo tree -p glance-domain` is Rune-free. Core tests unchanged. This completes #68's first half.
5. **Split the platform/UI (1–2 weeks, mechanical).** Move `settings_window/*`, `media_time.rs`, `tray.rs`, and native view helpers into `glance-ui-native`; leave `glance-platform` with display/hover/media/calendar/battery/shelf/airdrop/quicklook/app identity/objc_guard. Move the Settings live tests with the UI. The app composes both.
6. **Facades and budgets (3–5 days).** Per crate: private modules + `pub use`; `cargo public-api` baseline; `check-architecture.sh` enforces the matrix and item budgets. Update tests to the facade.
7. **Docs reset (3–5 days).** Write `GLOSSARY.md`, `docs/architecture.md`, `docs/design.md`, `docs/process/release.md`, `docs/process/testing.md`, the ADR index/backlog, and `release.toml`; move `implementation_plan.md` to `docs/history/`; rewrite README to ~120 lines; make `check-docs.sh` enforce the single sources. Backfill CHANGELOG for v1.0–v1.3.2 from tags/PRs.
8. **v1.4 native notch (the planned work) and the deletion.** Implement the native notch behind `GLANCE_NOTCH=native|rune` against the new seams; at cutover delete `glance-ui`, the Rune deps, the old Settings remnants, and the Rune docs; tag `v1.4.0` with a manifest. Then enforce the workflow/metrics for the next release.

Each step is independently shippable; steps 2–4 are pure moves with the same gate. The only risky step is 5 (Settings ownership), and it can be done file-by-file behind the existing module boundary.

---

### 7.9 Draft glossary (ready to commit as `GLOSSARY.md`)

| Term | Definition | Avoid / note |
|---|---|---|
| **Phase** | One of Warm Dormant, Deep Dormant, Compact, Expanded. | "state", "mode", "tier" |
| **Warm Dormant** | Hidden retained surface (alpha 0); immediate reveal; no GPU work. | "warm" alone |
| **Deep Dormant** | Panel and GPU dropped after the quiet timeout; caches warm. | "deep", "parked" (as a state) |
| **Compact** | Tier-1 live pill (460×38) on the 680×52 canvas. | "pill phase" |
| **Expanded** | Tier-2 shell (640×190) on the 680×220 canvas. | "open" |
| **Reveal** | Dormant/compact → expanded, including the hover delay. | "wake" (a wake may start a reveal) |
| **Collapse** | Expanded → compact or dormant. | "close" |
| **Wake** | A platform event that makes the shell eligible to reveal. | "reveal" |
| **Prewarm** | Create the GPU surface during the hover delay without showing content. | "prime" |
| **GPU drop** | Release the overlay device while staying Warm Dormant (`ReleaseGpuSurface`). | "park" |
| **Park** | Enter Deep Dormant and drop panel+GPU (`ParkGpuSurface`). | "release" |
| **Settled** | Memory sample on the late plateau (≥14 s, two readings ≤1 MB). | "idle" (CPU term) |
| **Peak** | 40 ms stage-local maximum; advisory. | "settled" |
| **Stage** | One named step of the release gate. | "phase"; Settings "staged build" is different |
| **Gate** | The release certification suite. | state-machine "fence" |
| **Fence** | A boolean guard that suppresses an action until cleared (dismissal/close). | "gate", "latch" |
| **Memory tier** | 0a/0b/1/2 memory/lifecycle class. | "tier" unqualified |
| **Test tier** | headless/hidden/visible/real-cursor/real-display-perf. | "tier" unqualified |
| **Canvas** | Fixed 680 pt overlay surface. | "window" |
| **Shell** | Visible notch silhouette. | "canvas" |
| **Pill** | Compact silhouette (460×38). | "compact" |
| **Wing** | Left/right segment of the pill beside the housing. | "side" |
| **Housing** | The hardware notch area. | "notch" (ambiguous) |
| **Shoulder** | Concave fillet joining the shell to the housing. | "corner" |
| **Panel** | The `NSPanel` host. | "overlay" |
| **Overlay** | The drawing surface hosted by the panel. | "panel" |
| **Shelf** | Expanded tab + persisted store. | "shelf" (lowercase) |
| **Entry** | One persisted Shelf item (`ShelfEntry`). | "item", "tile", "card" for the model |
| **Tile** | The UI rendering of an entry. | "entry" |
| **Tab** | Home/Shelf (notch) or General/Media & Calendar/Memory & Performance (Settings). | "page", "pane" |
| **Page** | The Settings content document for a tab. | "pane" |
| **Session** | Qualify: notch session, media session, settings session, focus session, test session. | unqualified |
| **Host** | Qualify: test host (machine), window host, media host. | unqualified |
| **Driver** | Qualify: notch driver (test seam), GPU driver (AGX), input driver (harness). | unqualified |
| **Adapter** | A platform implementation of a domain port. | "bridge" |
| **Bridge** | The legacy `PlatformBridge` command bus. | "adapter" |
| **Canary** | A deliberately buggy build used to prove a test can fail. | "alert" |
| **Guard** | A test that fails if a forbidden pattern returns. | "gate" |
| **Ledger** | `docs/regressions.md`. | "log" |
| **Ceiling** | User-approved maximum that fails the gate. | "budget" |
| **Budget** | Advisory target. | "ceiling" |
| **Exception** | A user-approved ceiling with a named reason. | "waiver" |
| **Certification** | A gate run on a named commit with recorded evidence. | "release" |
| **Evidence** | Raw logs/artifacts; not committed. | "docs" |
| **Escaped defect** | A bug found by the user within 7 days of a release. | "regression" (a regression is a reintroduced bug) |
| **Rework** | A file changed in consecutive releases. | "fix" |

---

## 8. Cross-area observations

One line each, with the file/line and the auditor who owns it.

- `crates/glance-macos/src/settings_window.rs:3046` copies `anchor_scroll.frame()` and never re-derives it; the sole geometry source for the visible pane (report 01).
- `crates/glance-macos/src/settings_window.rs:3466-3471` admits the staged build can leave the window at the content-view fitting height and re-pins only on first show (report 01).
- `crates/glance-macos/src/settings_window/session_log.rs:8-13` logs only for `.dev`/`GLANCE_DEV_DIAG`; the shipped app has no Settings diagnostics (report 01 F11).
- `crates/glance-app/src/main.rs:4765,5992` embed 2,081 lines of gate harness in the shipped binary; auditor 02 measures 77% of `main.rs` as harness/QA/scene code (report 02).
- `crates/glance-app/src/main.rs:12-13` compiles `live_e2e` and `hover_log` unconditionally; `live_e2e` is 1,393 lines of test driver (report 02).
- `crates/glance-core/src/machine.rs` is 2,609 lines with a 69-event/40-command bus; the state machine is the product's core and deserves its own audit (report 03/core).
- `crates/glance-core/src/telemetry.rs:498-660` puts release-gate result types in the domain crate; move with F1/F3.
- `crates/glance-ui/src/notch_shell.rs` is 1,921 lines; the Rune view is scheduled for deletion at v1.4 (report on UI).
- `crates/glance-macos/src/media_time.rs:1-18` is a Core Animation UI layer in the FFI crate; it says "the style is passed in from glance-ui; this module never imports the theme", but it still owns rendering (F1).
- `docs/regressions.md:154-191` contains 38 harness self-bugs; the ledger is partly a test-tool bug log (F10).
- `tools/vsession/evidence/` is 39,654 lines of committed logs; Rune's own `AGENTS.md` forbids raw evidence in the repo (F11).
- `README.md:43-50` memory table is obsolete; `README.md:107` says 55 MB while `main.rs:6968` enforces 28/24.4 (F4).
- `implementation_plan.md:300` still prescribes `panic = "abort"`, the REG-143 bug (F4).
- `Cargo.toml:18-45` pins a fork at 7 revs in 12 days with no bump script/ADR (F6).
- `crates/glance-core/src/contrast.rs` and `crates/glance-ui/src/theme.rs` duplicate palette/contrast logic; the design system has three homes (F3/F6).
- `crates/glance-app/src/main.rs:679` uses `net.imput.helium`/`Helium` as a fixture source; `GLANCE_SETTINGS_ABOVE_DISCORD` is a production env var (F14).
- `docs/settings-redesign-status.md:3` says "Not merged" and `:5` says "v1.3.4" in a v1.3.3 tree (F4).

---

## 9. Open questions for the user / lead

1. **Which architecture is the destination?** v1.3.x with Rune, or v1.4 native with Rune deleted? The target design in §7 assumes v1.4; if Rune stays, `glance-ui` and the Rune dependency policy need a different plan.
2. **Are you willing to freeze features for 2–3 weeks** to do steps 1–7? The alternative is to do them alongside v1.4, which risks another rushed release.
3. **Should the repo become public?** The license/notices, docs quality, and evidence policy differ; right now it is private and `NOASSERTION`.
4. **What is the version policy?** Is v1.3.3 a patch by intent, or should the Settings rewrite have been 1.4.0? This determines the next tag and the changelog.
5. **Who reviews?** Solo + agents is fine, but do you want a mandatory agent review PR for >300-line diffs, or only a self-checklist?
6. **Can a macOS self-hosted CI runner live on the MacBook?** It would make the final gate repeatable, but it runs on your daily machine and needs the away/quiet-host rules.
7. **Which numbers are contractual?** The 18/22/30/46/55 ceilings are documented, but the code enforces 28/24.4 for Settings and 17 ms/1 drop for Media. Please confirm the authoritative set and whether exceptions are permanent.
8. **How long should evidence be retained?** Forever in git (current), 1 year in an artifact store, or only the manifest?
9. **Is `glance-macos` allowed to become the native UI home**, or do you want a separate `glance-ui-native`? The split affects ~13k lines of moves.
10. **Is "no Swift" absolute?** vsession is Swift; the v1.4 plan says Rust only. Clarify for future tooling.
11. **Should v1.0/v1.1 tags be reconstructed?** If the release commits are known, yes; otherwise document the gap.
12. **Do you want the backlog (`#67–#78`, `#86`) scheduled** into a v1.4 milestone with owners, or kept as a menu?

---

## 10. Coverage table

Read status: "yes" = every line; "partial: ranges" = stated; "skim/classify" = all files opened, first lines and structure read, full read only where cited. Git history was processed with scripts over all 513 subjects and diffs, not read line-by-line by a human.

| File / group | Lines | Read fully? |
|---|---:|---|
| `README.md` | 326 (48 KB) | yes |
| `CHANGELOG.md` | 68 | yes |
| `implementation_plan.md` | 445 | yes |
| `AGENTS.md` | 19 | yes |
| `.impeccable.md` | 145 | yes |
| `THIRD_PARTY_LICENSES.md` | 35 | yes |
| `.gitignore` | 11 | yes |
| `rust-toolchain.toml` | 3 | yes |
| `Cargo.toml` (workspace) | 73 | yes |
| `crates/glance-app/Cargo.toml` | 48 | yes |
| `crates/glance-core/Cargo.toml` | 20 | yes |
| `crates/glance-e2e/Cargo.toml` | 35 | yes |
| `crates/glance-macos/Cargo.toml` | 266 | yes |
| `crates/glance-ui/Cargo.toml` | 15 | yes |
| `crates/glance-core/src/lib.rs` | 30 | yes |
| `crates/glance-macos/src/lib.rs` | 26 | yes |
| `crates/glance-ui/src/lib.rs` | 11 | yes |
| `crates/glance-e2e/src/lib.rs` | 394 | yes |
| `crates/glance-app/src/main.rs` | 7,279 | partial: 1-120, 2180-3414, 6900-7010, 7216-7279; symbol map + `awk` spans for all `spawn_*`; no lib.rs |
| `crates/glance-app/src/live_e2e.rs` | 1,393 | partial: 1-40 + header/purpose |
| `crates/glance-app/src/hover_log.rs` | 182 | partial: 1-30 + tests skim |
| `docs/adr/0001-browser-media-adapter.md` | 61 | yes |
| `docs/adr/0002-media-session-truth.md` | 137 | yes |
| `docs/adr/0003-focus-safety.md` | 90 | yes |
| `docs/adr/0004-data-root-isolation.md` | 41 | yes |
| `docs/adr/0005-virtual-input-session.md` | 68 | yes |
| `docs/agents/domain.md` | 51 | yes |
| `docs/agents/issue-tracker.md` | 53 | yes |
| `docs/agents/rust-artifacts.md` | 80 | yes |
| `docs/agents/triage-labels.md` | 15 | yes |
| `docs/regressions.md` | 210 (77 KB) | yes: all 157 rows' ID/bug/tier extracted and read; header/notes read |
| `docs/settings-redesign-status.md` | 663 | yes (sections; long quantitative log) |
| `docs/gate-ca-evidence.md` | 134 | yes |
| `docs/gate-mem3-evidence.md` | 99 | yes |
| `docs/v133-perf-residuals.md` | 102 | yes |
| `docs/v133-settings-padding.md` | 103 | yes |
| `docs/glance-dev-check.md` | 34 | yes |
| `docs/*.txt` (38 files) | 1,934 | skim/classify: first 2 lines each; full read of `quiet-attempt`, `gate-shell-probe`, `focus-ab-a` sample, `gate-latency-final30`, `gate-latency-final`; sizes/line counts measured |
| `tools/vsession/` | 9,078 code + 39,654 evidence | layout, README/EVIDENCE headers, file inventory, line counts; evidence classified by directory |
| `assets/` | 224 KB | inventory |
| `vendor/` | 488 KB | inventory + license/README |
| Git history | 513 commits | all subjects, dates, authors, tags, merges processed by script; representative diffs/sections read |
| Issues | 80 | list all; full body for #52 #61 #62 #63 #64 #65 #67 #79 #82 #84 #85 #86 |
| PRs | 7 | metadata all; bodies #66 #81 #83 #87; #12/#23/#35 metadata + release stats |
| Rune `AGENTS.md` | 77 | yes |
| Rune `ARCHITECTURE.md` | 147 | yes |

**Commands used for the measured numbers (representative):**

```bash
find crates -name '*.rs' -print0 | xargs -0 wc -l
grep -rhoE '^\s*pub (async )?fn ' crates/*/src | wc -l
grep -rhoE 'pub\(crate\) fn ' crates/*/src | wc -l
git log --format='%ad' --date=short | sort | uniq -c
git log --format='%s' | sed -E 's/^([a-z]+)(\([^)]*\))?:.*/\1/' | sort | uniq -c
git diff --name-only v1.3.1..v1.3.2; v1.3.2..v1.3.3; comm -12
git log --diff-filter=D --name-only
cat docs/*.txt | wc -lc
find tools/vsession/evidence -type f -print0 | xargs -0 cat | wc -lc
gh issue list --state all --limit 200 --json ...
gh api repos/heyimteee/glance/branches/main/protection
```

**Limits of this audit:** `cargo metadata --offline` failed (git deps), so the graph is from the manifests, not the resolver; no builds were run, so no compile-time or binary-size measurement beyond the recorded numbers. The 513-commit history was mined with scripts rather than read commit-by-commit; the representative chains in F8 were opened and verified. The workspace notes are outside the repo and were read only where cited.
