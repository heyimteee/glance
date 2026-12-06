# Glance Grand Audit — Synthesis

Commit audited: `02629e6` (v1.3.3). 13 area reports (13,911 lines) in this folder, plus `09-appendix/` (all 157 regression-ledger rows classified). Audit only: no code was changed.

How to read the labels in this document:
- **[LEAD-VERIFIED]**: the lead read the cited code and confirmed the claim.
- **[REPORTED]**: an auditor's claim with file:line evidence, not independently re-checked by the lead. Labels inside the reports (MEASURED/READ/INFERRED/SPECULATIVE) still apply.
- **Estimates are estimates.** Every before/after number below is a reasoned projection from the reports. None has been measured on new code.

---

## 1. The verdict

You were right. **Glance's code got the logic right and the structure wrong.**

The parts that were *designed* are good:
- the media clock, session state machine and artwork store (04);
- the pure shelf model and drop geometry (05);
- battery (06), and the notch `NSPanel` itself (07);
- the core's "effects as data" idea (03);
- disciplined `unsafe` (12): 609 sites, all documented, 0 `.unwrap()`, 0 product `panic!`;
- 800 tests, with a genuinely testable core (09).

The parts that were *accumulated* are where nearly every bug lives: the integration glue, the UI wiring, the lifecycles, the test hooks and the verification.

Each was built locally correct and shipped under a six-releases-in-five-days sprint (13), with no step back to design the layer that would make a whole class of bugs impossible. Only 6 files have been deleted in 513 commits. The codebase grew by accretion.

The user's Settings bug is not an accident. It is the predictable output of this structure, and the audit found it **three times independently** (§4).

---

## 2. Area scoreboard

| # | Area | Strong | Weak | Single highest-leverage change |
|---|---|---|---|---|
| 01 | Settings window | measurement | no model: 3 layout systems, ~95 state cells, 12–22 hand edits per setting, deferred hide/unhide machine | declarative `SettingSpec` table + one renderer + one invariant check |
| 02 | App composition | product path is recognisable | `main.rs` is 77% harness; silent subsystem failures; no sleep/wake; 574-line effect closure | `glance-app` as a library + thin binary, `Ports`/`Subsystem` with health, harness moved out |
| 03 | Core state machine | effects as data, pure sub-machines | 38-field coordinator, 10 bools, 6 timer latches; `hovered` covers 7 causes; config in 6 forms | explicit `Phase × Surface × RevealHolds × Deadlines` + declarative settings registry |
| 04 | Media | clock, session state machine, artwork store, 186 tests | full-snapshot fabrication, ownerless artwork, revision coupling, no end-of-track | partial, source-owned `MediaSnapshot` + `SourceTable` + one reducer/clock |
| 05 | Shelf & transfer | pure core, `DropLayout` | no owner of payload lifetime: 4 stores, 5 outbound policies, 2 writers, data-loss path | one `ShelfStorage` (single writer, leases, backup, quarantine) + `ShelfCommand` reducer |
| 06 | System integrations | battery | calendar has two control paths and three auth copies; Memory page mostly gate code; blind logs | one `CalendarService` (auth + absolute week + generation, latest-wins) |
| 07 | Windowing & input | the `NSPanel` | 5 hover detectors, 4 display copies, 3 full-screen copies; focus safety by convention | one `InputHub` + pure `PresenceState` + `DisplayWorld` + `ActivationLedger` + one FFI guard |
| 08 | Notch UI / Rune | Rune's capabilities | two renderers in one window; Rune's Metal memory dead end; colour tokens drifted; a11y unused | **a shared declarative native UI foundation**, not a bare native notch |
| 09 | Tests | core model tests, `NotchDriver` e2e seam | cannot see an incomplete page; 49% of ledger never red; 43/48 guards grep source; no CI | executable invariants + `PageSpec` + conformance suite + seeded explorer |
| 10 | Harness & gate | impressive engineering | a "shadow OS"; the gate doesn't gate; certifies opacity, not content; 7 languages, 45–65 min | one typed `snapshot/act/wait` seam, one orchestrator, invariants after every step |
| 11 | Performance | push-based services, bounded caches | Metal at launch, counting allocator, thread per Settings step, Perl per hover, 120 Hz poll while expanded | lazy GPU now; native notch on a foundation later |
| 12 | Reliability | unsafe discipline | conventions, not structure: 3 deferral mechanisms, 5 worker shutdown policies, unguarded blocks, blind logs | one generation-fenced main-actor scheduler + one FFI/worker module |
| 13 | Project & process | — | layering by technology; 1,394 `pub` items, no facades; no CI, glossary or review; docs contradict code | crate layering by responsibility + CI contracts + glossary + ADRs |

---

## 3. The eight root causes

Every finding in the 13 reports traces to one or more of these. Fix the causes, and the instances stop recurring.

### R1. One truth, many copies, hand-synced (the biggest one)

The same fact lives in several places and code keeps them in sync by hand.

| Fact | Copies | Report |
|---|---|---|
| "pointer near notch" | 5 detectors, 38 direct writes | 07 |
| active display | 4 | 07 |
| full screen | 3 | 07 |
| `AppConfig` | 6 forms, 9-branch hand diff on change | 03 |
| media track | 2 untyped slots + a selected clone | 04 |
| shelf data | 4 stores, 2 writers of `shelf.json` | 05 |
| calendar auth / week | 3 auth copies; week held in the UI only | 06 |
| theme tokens | 3 tables, already drifted (138 vs 143) [LEAD-VERIFIED] | 08 |
| notch phase | mirrored into `live_phase` (stale) | 02 |
| drop-hover | 3 producers with producer-side dedupe | 05 |

Ledger evidence (09 appendix): **S1 state-staleness is the largest product bug class (24 rows)**, plus S2 duplicate truth 5, S3 6, I1 input-routing 5, and P1 async-completion 6.

### R2. Hand-wired declarations instead of descriptions

- A setting costs **12–22 edits across ~8 files** (01, 03): labels written 2–4 times, three copies of the same enum map, ids in four lists, and focus order in three places.
- The v1.4.0 plan (#67) as written would repeat this for the notch: "bare" native, realistically 8–12k lines, not 5–7k (08).

### R3. Time and deferral are ad hoc

- Three scheduling mechanisms: `performSelector:` via a thread-per-step sleeper, `NSTimer`, and Rune `wake_after` (12).
  - The Settings path spawns ~35–45 OS threads per open (11) [LEAD-VERIFIED pattern at `settings_window.rs:1807-1821`].
- Timers live in the UI crate (03), fenced by five redundant `Seq`s.
- There are five "now" bases and six rate clamps in media (04).
- **No system sleep/wake handling exists anywhere** (02, 11) [LEAD-VERIFIED].

### R4. The tested app is not the shipped app

- `main.rs` is 77% harness (02). Product source holds ~500 gate/QA/trace references, 55–96 `GLANCE_*` env names (counts differ by method) and 51 `qa_*` functions.
- The counting allocator runs on every allocation in release (11) [LEAD-VERIFIED `main.rs:4-5`].
- Headless tests run a different app spec; live tests turn off 4 subsystems; the gate suppresses keyboard input (02).
- The test seam `PlatformBridge` is implemented only by `FakePlatform`, while production uses a 41-arm match (03, 09).

### R5. Lifecycles have no owner

- Five worker shutdown policies (12). The media monitor joins a thread stuck in AppleScript at quit.
- Shelf payload lifetime has no owner, which is the data-loss chain (05) [LEAD-VERIFIED].
- Subsystem install failures are silent (02).
- FFI panic containment is conventional: 102/119 methods and 12/23 blocks are guarded (07, 12).

### R6. Blind in the field

- Production Settings, Shelf and macOS media write **zero** log lines.
- `eprintln!` goes to `/dev/null` for a Finder-launched app.
- `Glance.log` is wiped wholesale at 512 KiB, is unbounded within a session, uses 3 formats, and logs raw song titles at 0644 (02, 04, 05, 06, 12).
- The user's bug report was undiagnosable by construction.

### R7. Verification measures the wrong things and certifies itself

- The gate checks timing, opacity and first-row presence, never content completeness. `collect_page_controls` *skips* off-screen controls [LEAD-VERIFIED `settings_window.rs:5494-5500`].
- `--final` re-runs instead of verifying [LEAD-VERIFIED `verify-release-gate.sh:129-135`]. Every recorded `--final` is red, and v1.3.3 shipped on a disclosed exception (10).
- 77/157 ledger rows were never observed failing; 43/48 guards grep source; `--scenario all` asserts nothing [LEAD-VERIFIED] (09).
- No CI (13).
- **49 of 157 regressions (31%) are bugs in the test tooling itself** (H1 35 + H2 9 + …): the harness is a second product.

### R8. Process: speed over design

- Six releases in five days; 150/513 commits are fixes; 57 commits / 29 fixes in the final 24 h; three design directions, three Settings implementations, two renderers (13).
- No glossary, 5 ADRs, docs contradict code in ~12 places. `implementation_plan.md` still prescribes `panic = "abort"`, the REG-143 crash setting, and still has `<<GATE NUMBERS>>` placeholders [LEAD-VERIFIED].

### Plus the one technology root: Rune's in-process Metal device

It causes the 124–133 MB hover peaks, the 66.6 MB startup high-water (prewarmed at launch, `rune/event_loop.rs:136`), the ~50 MB long-session fragmentation floor, the 120 Hz expanded poll, 26 MB of binary and 347 crates (08, 11). It is real, but it explains the *memory* complaints, not the *bug* density. R1–R8 explain the bugs.

---

## 4. The user's Settings clipping bug — status

**Not yet reproduced.** Three auditors independently traced three paths. All three live in the same mechanism: the hand-built, uncancellable chain of deferred layout/pre-display steps added to shave milliseconds off the first page switch.

| Hypothesis | Path | Evidence |
|---|---|---|
| H-A (12-F1, P0) | A stale `predisplayFinish:` consumes the shared `predisplay_in_flight` cursor, so the live pane's last cards stay `hidden`/alpha 0 | `settings_window.rs:1280, 1387-1425` [LEAD-VERIFIED mechanism] |
| H-B (09) | `layout_next_pane` clears `pane_layout_scheduled` and returns while not open, leaving queued cards; `ensure_page` can't re-arm an existing page, so the tail cards are never laid out | `settings_window.rs:1084-1097, 3085` [LEAD-VERIFIED mechanism] |
| H-C (01-F1/F2) | The visible scroll frame is copied once from `anchor_scroll` and never re-derived; plus the hide/unhide/alpha-0 machine over arranged subviews | `settings_window.rs:3046`, `:1300-1303` |

Also relevant (01, open question 1): at 720×500 the General page needs ~559 pt, so Privacy & System is below the fold *by design*. The user's screenshot shows the *Timing card itself cut and blank canvas below it*, which a normal scroll position doesn't produce. So the gap is a defect, not just the fold, but the default size should still be decided.

**Fix strategy (when implementation is approved):**
1. Build a red-capable repro first: drive open/close/reopen/switch timings in the hidden tier, with a geometry/visibility invariant (every row present, framed, inside the document, document height = content height).
2. Then **delete the deferred machinery** rather than patch one path. That retires H-A, H-B and H-C together.

---

## 5. Defect register (user-facing; things that are wrong today)

| ID | Defect | Sev | Status |
|---|---|---|---|
| 05-F1 / 12-F3 | Corrupt/unreadable `shelf.json` → empty Shelf, no backup; the next drop/paste GCs the cache → **pasted images permanently deleted** | P1 (data loss) | LEAD-VERIFIED (`shelf.rs:856-881`, `main.rs:1826-1841`) |
| 05-F3 | Two unsynchronized writers of `shelf.json` (a plausible corruption source for F1) | P1 | REPORTED |
| 05-F2 | Unmounted / unreadable staged files pruned as deleted at startup | P1 | REPORTED |
| 03-F2 | Press Preview, close Settings within the window → notch stays expanded with no collapse deadline | P0 | LEAD-VERIFIED (`machine.rs:1411-1428`, `1917-1946`) |
| 07-F3 | Closing Settings re-activates the app you came from even if you've since switched apps (steals focus) | P1 | LEAD-VERIFIED (`focus.rs:100-123`) |
| 06-F2 | Revoked Calendar permission → empty week instead of the permission prompt | P1 | LEAD-VERIFIED (`calendar_worker.rs:416-427`) |
| 06-F1 | Duplicate calendar rechecks/fetches from 3 Settings hooks (visible in the user's own log) | P1 | LEAD-VERIFIED |
| 06-F3/F5 | Calendar background refresh ignores the selected week; relative week offset jumps at midnight | P1/P2 | REPORTED |
| 02-F3 | No sleep/wake handling: calendar day, media position, timers and GPU surface not revalidated after lid close | P1 | LEAD-VERIFIED |
| 04-F1 | Provider stops while "Playing" → pill stuck at 100% | P1 | REPORTED |
| 04-F2 | Slow artwork can attach to the next track | P1 | LEAD-VERIFIED (`media.rs:1232-1243`) |
| 04-F3 | Helper RSS sample bumps the media revision every 5 s → notch rebuilds (breaks the certified "0 presents") | P1 | REPORTED |
| 04-F4 | Metadata-only sources zero shuffle/repeat/rate/duration | P1 | REPORTED |
| 07-F2 | Connecting a display can kill the compact pill's wing hover | P1 | REPORTED |
| 05-F4 | Drag-out of a moved file broken; AirDrop sends hash names | P1 | REPORTED |
| 05-F6 | winit's window delegate is a second drag destination that can swallow a drop | P1 | REPORTED |
| 12-F2 | Quit can block on a timeout-less AppleScript join | P1 | REPORTED |
| 12-F4 | 11/23 AppKit blocks unguarded → a panic there aborts with no log | P1 | REPORTED |
| 12-F7 | Config fsync on the main thread at every slider detent | P2 | REPORTED |
| 12-F10 | `try_borrow_mut` filters silently drop platform commands | P2 | REPORTED |
| 08 | Reduce Motion ignored by Shelf and Calendar | P2 | LEAD-VERIFIED (`notch_shell.rs:216` vs `:221`) |
| 08 | VoiceOver: 3 labels, no roles for ~18 controls | P2 | REPORTED |
| 11 | Expanded notch: 120 Hz pointer poll (120 wakes/s) | P1 | REPORTED (matches #67) |
| 11 | Each hover can spawn 2 Perl processes + threads + 20 ms poll | P2 | REPORTED |
| 06/11 | Memory page idle 0.117–0.18% vs 0.1% target (5 s label redraw) | P2 | REPORTED (matches CHANGELOG) |
| 06-F11 | Memory page shows a GPU row that is always 0.0 MB | P2 | REPORTED |
| 01-F4 | In-app QA soak schedules a deleted selector (`qaStressTick:`) | P1 (QA path only) | LEAD-VERIFIED |
| 09-F3 | `settings_interaction_live --scenario all` asserts nothing, yet docs cite it as PASS | P0 (evidence) | LEAD-VERIFIED |
| 10-F5 | Prune script defaults to `~/dev/glance-v12` and would delete the pinned Rune checkout | P1 (tooling) | LEAD-VERIFIED (default root) |

---

## 6. Target architecture

One picture, assembled from the 13 target designs. Each box is a **deep module** (small interface, lots behind it), with a real seam (two adapters: production + test).

```
                ┌─────────────────────────── glance-app (lib) + thin bin ───────────────────────────┐
                │ Host: assembles Ports, starts Subsystems (start/stop/suspend/resume + health),     │
                │ one effect executor, one main-actor scheduler, power (sleep/wake) → resync(Wake)   │
                └───────────────┬──────────────────────────────────────────────┬────────────────────┘
                                │ events                                         │ effects (data)
                ┌───────────────▼──────────────────── glance-domain (pure) ─────▼────────────────────┐
                │ NotchState = Phase × Surface × RevealHolds × Deadlines;  step(state, event, now)   │
                │ MediaModel: SourceTable(partial snapshots, TTL/health) → reducer → one clock       │
                │ ShelfStore: apply(ShelfCommand) → ShelfView;  CalendarModel: absolute week + gen   │
                │ PresenceState (pointer/display/fullscreen, one copy each)                           │
                │ SettingsRegistry: one declarative table → AppConfig, validation, apply, UI spec     │
                │ (no Rune, no procwatch, no gate types; injected clock)                              │
                └───────────────┬──────────────────────────────────────────────┬────────────────────┘
                                │ traits                                        │ view specs
  ┌─────────────────────────────▼──────── glance-platform ───────┐  ┌──────────▼──────── glance-ui-native ─────────────┐
  │ adapters per OS service (media sources, EventKit, battery,    │  │ ONE declarative view foundation over CA/AppKit:  │
  │ display, input hub, fullscreen, pasteboard/drag/share/QL)     │  │ one layout model, one animation model (CA        │
  │ shared primitives: ffi (uniform guard), worker (one lifecycle │  │ springs), hit test from the render tree, a11y,   │
  │ policy), store (atomic+backup+quarantine), log (structured,   │  │ one token table, built-in invariants (geometry/  │
  │ bounded ring, privacy policy), scheduler (generation-fenced)  │  │ visibility/focus).  Settings = SettingSpec rows; │
  └───────────────────────────────────────────────────────────────┘  │ notch = views on the same foundation.            │
                                                                       └──────────────────────────────────────────────────┘
  ┌──────────────────────────────── glance-harness (dev only, separate binary, links glance-app lib) ────────────────────┐
  │ typed snapshot/act/wait protocol (replaces 51 qa_*, GLANCE_* behaviour vars, GATE_* scraping); invariants after every │
  │ step; seeded explorer over domain + live hosts; PlatformBridge conformance suite (fake vs real); ~7 live smoke tests;  │
  │ gate = one orchestrator; evidence records bound to macOS/hardware/tool binaries; evidence stored outside the repo.     │
  └────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────┘
  Process: CI (cargo test --workspace + architecture/doc/release contracts), GLOSSARY.md, ADR backlog (~8), design review
  before any new surface, invariant-first tests, curated pub facades.
```

### What changes for you (estimates; see the reports for derivations)

| Measure | Today | Target | Source |
|---|---|---|---|
| Edits to add one setting | 12–22 across ~8 files | **1 table row** | 01, 03 |
| Settings code | 10,793 lines | ~2.3–3k (on the shared foundation: ~1.5k) | 01, 08 |
| `main.rs` | 7,279 | ~90 bin + ~1.5k host lib; ~4.4k harness lines leave the shipped app | 02, 13 |
| Core coordinator | 38 fields / 10 bools / 6 timer latches | explicit state; −2.3–3k lines | 03 |
| Media | — | −2.9k lines (~31%), 3 bug classes unrepresentable | 04 |
| Shelf & transfer | 4 stores, 5 policies | 1 storage owner; −1.2–1.6k lines; data-loss classes removed | 05 |
| Windowing & input | 5/4/3 copies | 1 each; −1k lines, 5 bug classes | 07 |
| Notch + Settings UI | Rune + 10.8k bare + planned 8–12k bare | ~4k foundation + ~3k notch + ~1.5k Settings: **net −10k vs plan** | 08 |
| Reliability primitives | 3 deferral mechanisms, 5 worker policies | 1 + 1; +1.07k / −1k lines | 12 |
| Test suite | 47.1k lines, can't see layout | ~34.6k (−26%) and detects strictly more | 09 |
| Committed evidence | ~41.7k lines in repo | moved out; last 3 runs kept | 10, 13 |
| Gate | 45–65 min, 9–11 manual steps, 7 languages | one command, invariants after every step | 10 |
| Historical regressions made structurally impossible | — | **73 of 157 (46%)** | 09 appendix |
| Hover peak / startup peak / long-session floor | 124–133 / 66.6 / ~50 MB | 25–35 / 15–25 / 20–30 MB, flat | 08, 11, #65 |
| Binary / crates | 26.2 MB / 347 | 8–12 MB / ~90–120 | 11 |
| Field diagnosability | none for Settings/Shelf/media | structured bounded log + optional diagnostic snapshot | 06, 12 |

**About "100x"** (honest framing): no metric here moves 100× on its own. What the evidence supports:
- per-setting cost ~15–20× lower;
- about half of all historical regressions impossible by construction;
- memory peaks ~4× lower;
- UI code ~2–3× smaller for the same features;
- field diagnosability going from zero to real.

Compounded across every future feature, that is the step change you asked for. The gain comes from removing whole classes of bugs, not from making code paths faster.

---

## 7. Proposed plan (each phase ships; nothing starts without your approval)

A feature freeze is recommended for the duration (13 Q2). Order is by risk-to-user first, then leverage.

| Phase | What | Exit criteria |
|---|---|---|
| **0. Stop the bleeding** (small, surgical, each red-test-first) | Shelf: GC only after a durable save; keep `.corrupt-<ts>` backups; never GC after a recovery load. Preview-stuck fix. Settings focus-restore check. Calendar revoke. Structured bounded log incl. Settings geometry/visibility trace. | each defect has a failing test that goes green; no ceiling regressions |
| **1. Verification you can trust** | CI (workspace tests + seeds). Typed harness seam (snapshot/act/wait). Geometry/visibility/focus invariants. Fix #86 (calibration key, `--final` verify-only, honest memory tier, prune script). Ledger honesty (proven vs unproven). | the clipping bug reproduces red in the harness; `--final` can pass |
| **2. Reliability primitives** | `scheduler`, `worker`, `ffi`, `store`, `log` modules; sleep/wake `resync`; subsystem health. | no thread-per-step; every callback guarded by construction; quit bounded |
| **3. Core & composition** | Explicit `NotchState`; declarative `SettingsRegistry`; `glance-app` lib + host; harness moved out of the shipped binary; core freed of Rune/procwatch/gate types (#68). | tested app = shipped app; one effect executor; `PlatformBridge` has two real adapters |
| **4. Native UI foundation, proven on Settings** | Build the foundation; re-implement Settings as `SettingSpec` rows. The clipping class dies here. | Settings ceilings held (17 ms/1 drop, 28/24.4 MB, 0 MB graphics) without the deferred machinery |
| **5. Domain integrations** | Media snapshot model; `ShelfStorage`; `CalendarService`; `InputHub`/`PresenceState`/`DisplayWorld`. | the listed bug classes unrepresentable; logs diagnose each area |
| **6. v1.4.0 notch on the foundation** | Port compact/Home/Shelf; remove Rune, Metal, wgpu, winit; replace `procwatch` dependency. | 25–35 MB hover peak, flat soak, 120 fps, a11y roles; binary 8–12 MB |
| **7. Process** (in parallel) | GLOSSARY.md, ADR backlog, docs made authoritative (fix `implementation_plan.md`), evidence out of the repo, crate layering + curated `pub` facades. | `check-architecture`/`check-docs` contracts green in CI |

Cheap independent wins that could ride in Phase 0–2 (11):
- lazy GPU prewarm (removes most of the 66.6 MB startup spike);
- counting allocator only while the Memory page is open;
- no Perl probe per hover.

---

## 8. Decisions only you can make

Deduplicated from 72 open questions across the reports. Each has a recommendation; the full list is in each report's §9.

**Scope & process**
1. **Feature freeze** for Phases 0–4 (~2–3 weeks of agent work)? *Recommend: yes.*
2. **Order:** Phase 0 safety fixes first, even before the verification work? *Recommend: yes; they're small and include data loss.*
3. **CI on your MacBook** (self-hosted runner, under the away/quiet rules) or Linux-only CI for the pure crates? *Recommend: Linux CI for domain crates now; Mac runner later.*
4. **Version policy:** the foundation + Settings rewrite as 1.4.0, and the notch as 1.5.0? *Recommend: yes; it decouples the risky renderer swap.*

**Architecture constraints**

5. **Rust + objc2 only**, or is a small Swift target acceptable (for the harness orchestrator and/or UI)? *Recommend: product stays Rust+objc2; Swift allowed for the dev-only harness.*
6. **The harness as a second executable**, and the gate certifying via the shared library? *Recommend: yes; the release gate keeps running the shipped binary for memory/latency.*
7. **A separate macOS user account or VM** for the visible/real tier, to end the "away" ceremony on your session? *Recommend: try a second user account.*
8. **Ceilings:** confirm one authoritative set (Settings 28/24.4 MB vs the scripts' 55/30; notch 18/22/30/46) stored in one committed file, not env-overridable in `--final`. Allow a measured +2–4 ms on first page switch if it removes the deferred machinery? *Recommend: one file; decide the ms trade after measuring.*

**Product behaviour**

9. **Shelf deletes:** move to macOS Trash instead of unlinking pasted images? Show offline files with a badge instead of pruning them? *Recommend: yes to both.*
10. **Logs:** an always-on bounded structured log, including a Settings geometry trace, with song titles hashed by default? *Recommend: yes.*
11. **Settings activation contract:** a non-activating panel with no focus restore at all (ADR 0003 updated)? *Recommend: yes; it deletes the restore path that steals focus.*
12. **Settings default size:** raise to ~620 pt so General fits, or keep 500 pt with clear scrolling? *Recommend: raise.*
13. **Preview while Settings is open:** collapse on Settings close? *Recommend: yes.*
14. **Calendar week:** absolute (stays on the chosen week across midnight)? *Recommend: absolute.*
15. **Signing:** stay ad-hoc (re-grant Calendar after each update), or move to Developer ID + notarization? *Recommend: stay ad-hoc for now and revisit at 1.5.*
16. **The browser-media Perl helper:** keep it for now, or plan the browser-extension successor (ADR 0001)? *Recommend: keep, but stop probing per hover; revisit after Phase 5.*

---

### 8.1 User decisions (2026-12-06)

| # | Decision |
|---|---|
| 1 | Feature freeze for Phases 0–4: **yes** |
| 2 | Phase 0 safety fixes first: **yes** |
| 3 | Linux CI for the domain crates now; Mac runner later: **yes** |
| 4 | Foundation + Settings rewrite = 1.4.0; notch = 1.5.0: **yes** |
| 5 | No new Swift. The product stays Rust + objc2; the harness orchestration moves to Rust over time, linking the `glance-app` library; the small ObjC/C in-process piece stays: **yes** |
| 6 | Harness as a second executable; gate keeps running the shipped binary: **yes** |
| 7 | **No VM, no second account.** Keep the current flow: hidden tier for most work; away/visible runs only when needed and only after explicit permission in chat. |
| 8 | One authoritative ceilings file, not env-overridable in `--final`; measure the ms trade before deciding: **yes** |
| 9 | Shelf: Finder file references are never touched (unchanged). **Glance-owned copies** (pasted images, file promises, the 17th-item eviction) go to the macOS Trash instead of being unlinked. Entries on an **unmounted/unreadable volume stay visible with an "offline" badge** instead of being pruned: **yes** |
| 10 | Always-on bounded structured log with a Settings geometry trace; song titles hashed by default: **yes** |
| 11 | Settings = non-activating panel, no focus restore; ADR 0003 updated: **yes** |
| 12 | Settings default height raised (~620 pt) so General fits: **yes** |
| 13 | Closing Settings collapses a running Preview: **yes** |
| 14 | Calendar: the default is always the week containing today. A navigated week snaps back to the current week when the notch collapses; while open it never jumps at midnight (absolute week anchor): **yes** |
| 15 | Signing stays ad-hoc: **yes** |
| 16 | Keep the MediaRemote/Perl helper as the single system-wide source, made **event-driven**: no probe per hover; don't start it while a native source (Music/Spotify) covers playback; one probe per audio transition; behind one `MediaSource` interface so a browser extension could replace it only if macOS breaks the Perl path. ADR 0001 to be updated (the extension is a fallback, not the successor): **yes** |

## 9. Report index

| # | Report | Lines |
|---|---|---|
| 00 | `00-BRIEF.md` (auditor brief) | — |
| 01 | `01-settings-window.md` | 841 |
| 02 | `02-app-composition.md` | 1,169 |
| 03 | `03-core-state-machine.md` | 1,152 |
| 04 | `04-media-pipeline.md` | 912 |
| 05 | `05-shelf-transfer.md` | 918 |
| 06 | `06-system-integrations.md` | 1,093 |
| 07 | `07-macos-windowing-input.md` | 817 |
| 08 | `08-notch-ui-rune.md` | 948 |
| 09 | `09-test-architecture.md` (+ `09-appendix/`: ledger classification, coverage) | 1,167 |
| 10 | `10-harness-gate.md` | 1,516 |
| 11 | `11-performance-efficiency.md` | 1,131 |
| 12 | `12-reliability-safety.md` | 861 |
| 13 | `13-project-process.md` | 1,191 |

## 10. Published plan (2026-12-06)

Spec **#88** (sub-issues #89–#144, 82 native blocked-by edges). Local ticket N → issue: N+88 for 1–44; 46→#133 … 57→#144 (see `publish/published.json`).
Checkpoints (ready-for-human): #112 (P0–1), #121 (P2), #130 (P3), #140 (P5). Frontier (no blockers): #89, #90, #96, #97, #99, #100, #101, #107, #110.
Old v1.4.0 issues #67–#78 → `needs-triage` with a pointer to #88/#141. #86 mapped to #107–#110 (close when they land).
