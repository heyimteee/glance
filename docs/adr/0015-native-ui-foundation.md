# ADR 0015 — Native UI foundation over Core Animation and AppKit

- Status: Accepted for prototype and Phase 4 foundation (2026-12-20; Design B chosen)
- Date: 2026-12-19
- Ticket: #131 (parent spec #88)
- Related: [ADR 0001](0001-browser-media-adapter.md), [ADR 0003](0003-focus-safety.md),
  [ADR 0006](0006-ceilings-policy.md), [ADR 0010](0010-harness-architecture.md),
  [design comparison](../design/native-ui-foundation-comparison.md)

## Context

The December 2026 audit found that Glance's two UI renderers and two ad-hoc native surfaces
duplicated layout, motion, theme, hit testing, focus and accessibility. The Notch was a
declarative Rune view tree over an in-process Metal runtime hosted beside native Core
Animation siblings (`glance-ui` 5,806 lines; `media_time.rs` 1,740 lines); ownership flags and
layout callbacks between them produced a chain of regressions (REG-001, 007, 008, 009, 010,
118, 122, 131). Each live Metal device cost 45–55 MB of AGX/IOGPU driver memory and hover
peaks reached 124–133 MB, while the native Core Animation prototype reached 16.4 MB and the
native Settings measured 26.3–26.6 MB open / 22.7–24.2 MB closed with 0.00 MB graphics
([notch/UI audit](../audit/2026-12/08-notch-ui-rune.md) §0, §2 08-F1/F2, §5.1;
[Settings audit](../audit/2026-12/01-settings-window.md) §5.1).

Bare native UI repeated the same bug class: Settings is ~10.8k lines for 3 pages and 16
controls, with three layout systems, 21 forced layout calls, ~95 mutable state cells, and
hand-synchronised identifiers, labels, focus vectors and theme registration (Settings audit
§0, §1.2, §3, §4; notch/UI audit 08-F4). The user's clipped General page is traced to a pane
frame copied once from another view and a multi-turn visibility protocol over arranged
subviews (Settings audit 01-F1, 01-F2). Theme tokens drifted across three palettes
(138 vs 143 ink; 59,116,81 vs 52,107,74 sage; 138,100,40 vs 128,92,36 sand; a third 126 ink;
`MediaTimeStyle` defaults 3.0/8.0/1.5 vs shipping 2.0/6.0/1.0), Reduce Motion was ignored on
Shelf and Calendar, only 3 labels and 0 roles existed across ~18 press handlers, and hit
regions were rectangles published from paint rather than the drawn shape (notch/UI audit
08-F5–F8, 08-F13). 110 of 123 UI tests were bound to Rune `Runtime` (08-F9).

The project/process audit requires one dependency rule per crate, one authoritative source
per fact and a shared foundation for the native migration ([project audit](../audit/2026-12/13-project-process.md)
§7.1–7.2, §7.4, §7.8). The renewal has since decoupled `glance-core` from Rune/`procwatch`
and extracted the harness/gate crates, so the remaining missing layer is one declarative
native UI foundation used by both Settings and the Notch.

The approved contract is [`release.toml`](../../release.toml) (recorded in
[ADR 0006](0006-ceilings-policy.md), approval 2026-12-08): Settings memory **28–33 MB open /
24.4–29.4 MB closed / 0.0 MB graphics**; Settings media first switch **≤17 ms and ≤1 dropped
frame** (stricter stage budgets: commit ≤10 ms, standard switch ≤9 ms, standard commit ≤9 ms,
standard drops 0); Preview **≤28 ms and ≤3 dropped frames** (temporary exception until
v1.5.0); Notch **Deep Dormant 18–23 MB / Warm Dormant 22–27 MB / Compact Pill 30–35 MB /
Expanded Notch 46–51 MB** (warmed Deep Dormant 30–35 MB). Settings memory ceilings apply to
the visible/real-display tier only; `0.0` graphics means no GPU device.

This ADR records the chosen architecture from the two designs compared in the
[design comparison](../design/native-ui-foundation-comparison.md). It does not itself ship
code or claim measurements; per #131 the design and prototype must be approved by the user
before build tickets are written.

## Decision

### 1. Chosen architecture: Design B — pure virtual view tree + keyed reconciler

Glance adopts a pure virtual `View` tree rendered by keyed reconciliation to native backends:

- A surface is a pure function of state and a resolved context: `fn view(&State, &ViewCx) ->
  View`. State changes bump a revision and produce a laid-out `UiTree` plus a keyed
  `PatchList`; a backend applies patches to stable handles.
- **`LiveBinding` leaves** are the only escape hatch for values that change faster than the
  view revision (1 Hz media time labels, 30 Hz compact synth bars, progress/seek values). A
  `LiveBinding` is allowed only on a value-bearing leaf with a stable key; the backend holds
  its handle and updates text/progress/layer properties directly without calling `view`,
  laying out or diffing. Animation frames never bump a revision; Core Animation interpolates
  stable keyed handles.
- Two backends consume the same `View`/`UiTree`/`PatchList`:
  - `LayerBackend` for the Notch: Core Animation `CALayer`/`CATextLayer`/`CAShapeLayer` tree,
    no `NSView` per element, no `CAMetalLayer`, no Metal device.
  - `AppKitBackend` for Settings: real `NSButton`, `NSSlider`, `NSSegmentedControl`,
    `NSPopUpButton`, `NSTextField` and stack/scroll containers configured by the backend.
- A single event-driven `GlanceRuntime` owns timers and commits: one timer at the earliest
  deadline, no polling, zero idle threads or wakes. A no-op revision produces an empty
  `PatchList` and no commit; idle produces no wake-ups.
- No per-control AppKit/CALayer subclasses or ad-hoc view construction live outside
  `glance-ui-native`; surface code declares `View` values only.

The rejected alternative was Design A, a retained scene graph with a typed spec compiler and
direct typed slot updates. It avoids transient view-tree allocation, but requires a compiler,
typed slot registry, binding projections and a separate list reconciler, and every state
combination must update the correct slots explicitly. That reintroduces the "all writers must
agree" class the audit attributed to the current Settings and native-media flags. Design B
gives one description, smaller API surface, better locality for conditional sheets/tabs/lists
and a pure Linux-testable seam; its per-revision allocation is bounded by revision-only
rebuilds and `LiveBinding` leaves (see comparison §6–§7).

### 2. Exact crate and dependency rules

The foundation chain, written foundation → consumer, is:

```text
glance-design  ->  glance-core  ->  glance-ui-native
```

Equivalently, `glance-ui-native` depends on `glance-core`, which depends on `glance-design`;
`glance-design` depends on `std` only.

| Crate / module | Allowed responsibilities | Forbidden dependencies / content |
|---|---|---|
| `glance-design` (pure leaf) | One sRGB token table (`Rgb`/`Rgba`, semantic roles, alpha constants), typography, contrast math, `MotionSpec` + `SpringPhysics::ca()`, geometry primitives (`Rect`, `Insets`, `Point`), `Shape` including the concave notch silhouette, shared icon table. | No domain state, no layout engine, no `objc2`/AppKit/Core Animation, no Rune, no `glance-core`/`glance-ui-native`, no gate/QA code. `std` only. |
| `glance-core` | Domain state machines **and** the pure UI kernel: `View` with mandatory accessibility constructors, `LayoutEngine` owning `taffy`, `UiTree`, keyed `Reconciler`/`PatchList`, `hit_test`, `A11yTree`, `LiveBinding` declarations, `invariants()`, and renderer-independent `notch_view`/`settings_view` builders. | No `objc2`, AppKit, Core Animation, Rune, `procwatch`, gate/harness types, or filesystem/OS I/O. |
| `glance-ui-native` | `LayerBackend`, `AppKitBackend`, handle tables, `GlanceRuntime` timer/commit loop, direct `LiveBinding` application, live `invariants()` adapter, bounded diagnostics. Pure backend trait and recording backend compile/test on Linux; OS calls target-gated to macOS. | No domain business rules, no EventKit/MediaRemote/IOKit service logic, no gate/harness/`qa_*`/product `GLANCE_*` environment branches. |

During migration, existing crates keep these roles:

- `glance-macos` remains the platform adapter crate (display, hover, media, calendar, battery,
  drop, Quick Look, AirDrop, data root, app identity). Native Settings/media-time/tray view
  code moves to `glance-ui-native` incrementally; new native views are not added to
  `glance-macos`.
- `glance-ui` remains the Rune view crate until cutover (step 6 below) and is never imported by
  `glance-design`, `glance-core` or `glance-ui-native`.
- `glance-app` is the composition root; `glance-gate` and `glance-harness` are dev-only and
  never linked into the release binary; `glance-e2e` remains a dev-only driver seam.

No module may reach around the facade; each crate exposes a curated public surface and
internals stay `pub(crate)`. The dependency matrix and public-item budgets are enforced by
`scripts/check-architecture.sh` (added with the crates; rules named in **How enforced**).

### 3. One layout owner: Taffy

- `taffy` (pure Rust; 0.15.1 already in `Cargo.lock`) is the single layout engine for both
  backends. `View` carries layout properties (flex row/column, fill, fixed/hug, gap, padding,
  alignment, size constraints); `glance-core::LayoutEngine` computes every node's logical-point
  `Rect` into `UiTree`.
- Text leaf sizes come from an injected measure function: CoreText text measurement in
  `glance-ui-native`, deterministic fixtures in Linux tests. The backend only applies computed
  rects; it never solves layout.
- No Auto Layout constraints, manual frames, autoresizing masks or forced
  `layoutSubtreeIfNeeded`/`displayIfNeeded` calls exist in view code. Settings pages are one
  clipped scroll viewport with a Taffy-sized document; scroll offset is a viewport state, not a
  second layout system. Existing design constants (`NotchDimensions`, page metrics) move into
  `glance-design`/`glance-core` as the one source.
- The backend converts logical points to layer/view frames once per commit in one place.

### 4. One animation model: `MotionSpec` → `CASpringAnimation`/`CATransaction`

- `MotionSpec` in `glance-design` is the only source of durations/springs (notch enter/exit,
  content reveal, compact pill, tab capsule, control, toggle, Settings tab, drop zone, shelf
  card, calendar selection, spectrum/feedback). `SpringPhysics::ca()` converts each spring
  once: `ω = 2π/duration`, `k = ω²`, `ζ = 1 − bounce` for `bounce ≥ 0`, `c = 2ζω`, mass 1, to
  `CASpringAnimation`; there is no second spring formula and no preview-specific `/2.0`
  halving (autoreverse is explicit in the one model).
- A node names its `MotionSpec` and animated property; stable keys let the backend create or
  retarget one `CASpringAnimation` per property inside a single `CATransaction` per commit.
  Views never declare durations or drive per-frame interpolation.
- Reduce Motion is resolved once into `MotionContext` (`cx.motion()`); view code cannot obtain
  an unreduced spec. Reduced motion replaces travel with instant or the 0.12 s feedback
  constant (`REDUCED_MOTION_FEEDBACK_SECS`).
- Core Animation runs animation on the window server; no timer or frame callback wakes Rust
  while an animation interpolates.

### 5. Render-tree hit testing, including the concave notch `CGPath`

- `UiTree::hit_test(point) -> Option<Key>` lives in `glance-core`, walks the tree in paint order
  and tests each node's `Shape` (rect, rounded rect, concave notch silhouette). It is
  independent of paint, occlusion, display link and skipped frames: a hidden/occluded window
  still has the same hit answer, and no hit regions are published from a draw pass.
- `Shape::notch(NotchDimensions)` defines the exact closed silhouette in pure geometry: top
  edge, concave top shoulders and bottom-radius corners. The same definition yields the
  pure point-containment test (Linux-tested) and the `CGPath` built by `glance-ui-native` for
  `CAShapeLayer` and clipping. Shoulder/corner pixels are outside the hit shape and pass
  through; interior points resolve to the deepest keyed node.
- Backends delegate hit testing to the tree (`NSView::hitTest:` maps AppKit points to the
  tree's `hit_test`; the layer-backed Notch content view does the same), and a hit key
  dispatches the node's declared `Msg`/behaviour. No paint-derived region list and no duplicate
  `ShelfTrayMetrics`-style hit table remain.
- During a running Core Animation transition, hit testing uses the current target `UiTree`;
  this is deterministic and independent of renderer presentation, matching the "clicks are
  never coupled to draw" requirement (notch/UI audit 08-F8, REG-157).

### 6. Mandatory accessibility labels and roles on `View` constructors

- Interactive and content constructors require accessibility metadata in their type:
  `View::button(key, label, msg)`, `View::toggle(key, label, value, msg)`,
  `View::segmented(key, label, options, selected, msg)`, `View::slider(...)`,
  `View::text(key, text)`, `View::image(key, alt_label, source)`, `View::group(key, label)`.
  There is no public unlabeled constructor and no way to build an interactive node without a
  `Role` and non-empty label. Empty labels are rejected by construction/validation.
- Value-bearing controls carry their value; readouts carry `label` and `value`.
- `UiTree::a11y() -> A11yTree` derives roles, labels, values, enabled state, frames and action
  messages from the same tree. `AppKitBackend` maps these to native AppKit accessibility
  properties and actions on the real controls; `LayerBackend` builds virtual
  `NSAccessibilityElement`s from the same nodes for the Notch.
- Focusability and focus order are part of the view/tree, derived from declaration order;
  keyboard policy (`KeyPolicy` explicit, focus safety) remains governed by
  [ADR 0003](0003-focus-safety.md).

### 7. One token table

- `glance-design::tokens` is the single palette and typography table, in plain sRGB with
  semantic roles and alpha constants, plus one icon table (vector path or SF Symbol name).
  It replaces `glance-ui::theme::Palette`, `glance-core::contrast::Palette`,
  `settings_window::theme`'s re-export and `MediaTimeStyle`/`CompactMediaTimeStyle` default
  colors; those modules keep only conversion helpers while they exist.
- The drifted measured values (138/143/126 ink, 59,116,81 vs 52,107,74 sage, 138,100,40 vs
  128,92,36 sand, and 3.0/8.0/1.5 vs 2.0/6.0/1.0 style defaults) collapse to the table's one
  value each. `glance-ui` (while it exists) and `glance-ui-native` convert tokens to Rune
  `Color`, `NSColor` or `CGColor`; no renderer defines colors.
- Contrast tests iterate token pairings against WCAG thresholds in `glance-core::contrast`
  derived from the same table; style code references tokens, not literal RGB.

### 8. Built-in structural invariants (`invariants()`)

`glance-core::invariants(&UiTree, &Tokens, &MotionContext) -> Vec<Violation>` is one pure
function called after every build, revision, switch, resize, appearance change and first frame;
a non-empty result logs one bounded diagnostic event and fails prototype/gate runs. It checks:

1. **Key uniqueness:** every sibling/global key is unique; no duplicate key occupies two nodes.
2. **Mandatory accessibility:** every interactive node has a role and non-empty label; every
   value control has a value; every text/image node has its label/alt; focus order equals tree
   declaration order and every focusable node appears once.
3. **Layout sanity:** every rect is finite, non-negative and inside its parent's clip unless
   explicitly marked as scroll content; text/image leaf rects match their measured sizes;
   Settings page/document/viewport geometry equals the content-guide inset and expected row
   counts (carrying forward the existing `settings_geometry` checks); active page subviews are
   visible (not hidden/detached) and document height is derived from the row layout; Notch
   shell/clip/compact/expanded rects match `NotchDimensions` and never overlap the housing.
4. **Hit/shape consistency:** every interactive node's centre hits its own key, overlapping
   siblings do not both claim the same point, concave notch inside points hit the shell and
   shoulder/rounded-corner/outside points miss or pass through.
5. **LiveBinding discipline:** `LiveBinding` appears only on value-bearing leaves with stable
   keys; no container/structure is live; a live update changes no key and emits no structural
   patch.
6. **Animation discipline:** at most one animation per node property per commit; every
   `MotionSpec` is resolved through `MotionContext` (Reduce Motion honored); no view-declared
   durations exist; no spring with invalid parameters.
7. **Token discipline:** every color/style value resolves to the token table; no ad-hoc RGB
   literal outside the table; contrast pairs listed in the table meet thresholds.
8. **Settings spec coverage:** every `SettingId` in `settings_registry` appears exactly once on
   its page; every setting view has its derived id, title, detail and accessibility label; the
   page's expected controls equal the rendered controls; no manual `set_identifier` or focus
   vector construction exists outside the backend.
9. **Live adapter checks (in `glance-ui-native`):** every keyed node has exactly one handle
   (layer or `NSView`), no orphan handles remain after patches, no `NSView`/`CALayer` is created
   outside the backends, and handle count stays within the page budget.

Live memory/graphics/latency/idle-CPU budgets are measured gates (§ Prototype plan), not pure
tree invariants; both fail certification if violated.

## Prototype and measurement plan

To run **once the user approves this written design and ADR** (per #131 acceptance criteria:
user approval before any build ticket), build a throwaway, dev-only prototype and measure it
on the reference MacBook:

1. **Scope — one Settings page: General.**
   - Render the General Settings page from a `PageSpec`-style `settings_view` over the existing
     `glance_core::settings_registry` and `SettingsModel` using `glance-design` tokens,
     `glance-core` `View`/Taffy layout/reconciler/hit/a11y/invariants and `AppKitBackend` in
     the current Settings window shell (no new product surface). General is chosen because it
     contains the user-reported clipped layout and representative controls: display popup,
     hover slider with value label, Deep Dormant popup, Motion Speed segmented control,
     custom notch preview and Preview button, toggles, help/caption text and card sections.
   - Add one minimal second fixture page (e.g. Media header plus first rows) rendered by the
     same foundation solely to measure a page switch.
   - The prototype is a dev-only harness/binary; nothing ships in the release configuration and
     no Rune code path is removed in this ticket.
2. **Procedure and environment.**
   - Run on the reference MacBook in the visible/real-display tier, because the Settings memory
     ceilings are visible/real-display tier only (`release.toml` comment). This requires explicit
     user approval relayed by the lead and the repository's hidden-watch/lock and
     Mac-safety rules; do not run `settings_interaction_live` or any away/cursor scenario
     without approval.
   - The harness reads ceilings from `release.toml` via the existing ceiling parser
     (`scripts/release_ceilings.py`/gate constants); no number is hardcoded and no environment
     override is allowed during measurement. Generated evidence is archived outside the checkout
     per `docs/evidence.md`, not committed.
   - Record raw runs (no cherry-picking): at least 10 timed cycles after one warm-up for
     switches and Preview; footprint samples for open/closed; a 60 s idle window with timer/
     wake counters; graphics pool after first frame and after switches. Report median, p95 and
     max plus every dropped-frame count and every failing run.
3. **Exact measurements and pass criteria.**

| Measurement | Method | Pass criterion |
|---|---|---|
| Settings open memory | `footprint` after first frame and settle, with the prototype window open | Within `release.toml` range: floor goal **≤28.0 MB**, enforced maximum **≤33.0 MB** (`open_floor_mb` / `open_mb`). Must not exceed maximum; report distance to floor. |
| Settings closed memory | `footprint` after teardown and settle | Floor goal **≤24.4 MB**, enforced maximum **≤29.4 MB** (`closed_floor_mb` / `closed_mb`). |
| Graphics pool | `footprint` graphics after first frame and after switches | Exactly **0.00 MB** (`graphics_mb = 0.0`; any non-zero fails; no Metal device/`CAMetalLayer`). |
| First switch (General → fixture page) | Request to commit and request to visible frame, frame drops via `CADisplayLink` | Commit **≤10 ms** (`first_switch_commit_ms`), visible **≤17 ms** (`first_switch_ms`), **≤1 dropped frame** (`first_switch_drops`). |
| Standard switch (fixture → General) | Same instrumentation | Commit **≤9 ms** (`standard_switch_commit_ms`), visible **≤9 ms** (`standard_switch_ms`), **0 dropped frames** (`standard_switch_drops`). |
| Preview | Trigger Motion Speed preview animation; visible latency and frame gaps | **≤28 ms** (`preview_ms`) and **≤3 dropped frames** (`preview_drops`; temporary exception until v1.5.0). |
| Open latency | Request to first visible frame, with build/commit breakdown | Recorded and compared with the current Settings baseline on the same machine; `release.toml` defines no open-ms ceiling, so report measured values without inventing one. |
| Idle CPU and wakes | 60 s settled idle window: CPU sampling plus commit/timer/wake counters | **≤0.01 % CPU**, **0 idle wakes** (the #131 bar; not a `release.toml` key), **0 commits**, **0 timer fires**. |
| Structural invariants | `invariants()` after build, each switch, resize, appearance change and first frame | Zero violations, logged as one bounded diagnostic event. |

Notch ceilings are out of scope for this one-page prototype and apply to later Notch
prototypes using the same harness: Deep Dormant **18–23 MB**, Warm Dormant **22–27 MB**,
Compact Pill **30–35 MB**, Expanded Notch **46–51 MB**, warmed Deep Dormant **30–35 MB**;
graphics **0.00 MB**; zero idle wakes.

4. **Outcome.** If every criterion passes, record the raw results in #131 and proceed to build
   tickets (Settings on the foundation first, then Notch compact/media, expanded shell/Home,
   Shelf, cutover as in the comparison §6(e)). If any criterion fails, stop, profile and revise
   the design within this ADR before writing build tickets; if the design is rejected or
   superseded, mark this ADR Rejected/Superseded in the index.

## How enforced

This ticket is docs-only; the enforcement below names what exists now and what the prototype
and build tickets must add. No prototype result is claimed until measured.

- **Documentation contract (now):** `scripts/check-docs.sh` verifies this ADR's index row, title
  form `# ADR NNNN — ...`, status line, relative links, no placeholders, and that ceiling
  statements in current docs agree with `release.toml`/ADR 0006. `docs/adr/README.md` lists this
  ADR; `0014` is reserved for Stage Host on `main` and the next free number is `0016`.
- **Architecture contract (with the crates):** `scripts/check-architecture.sh` (to be added by
  the architecture/build tickets; audit 13 §7.1) asserts the dependency matrix above
  (`glance-design` std-only; `glance-core` depends only on `glance-design`; `glance-ui-native`
  depends only on `glance-design`/`glance-core`/platform UI frameworks; `glance-core` and
  `glance-ui-native` import no Rune/gate/QA code; no view creation outside
  `glance-ui-native`; `glance-ui` cannot be imported by the foundation; public-item budgets and
  facades), plus `cargo tree` checks in CI/gate.
- **Pure foundation tests (added before product use):**
  - `glance-design`: `tokens.rs` (one palette, contrast pairs, drift values gone),
    `motion.rs` (`SpringPhysics::ca()` matches `MotionSpec`; reduced motion resolution),
    `shape.rs` (`Shape::notch` containment: inside, shoulder outside, rounded corner outside,
    bounding outside).
  - `glance-core`: `ui_layout.rs` (Taffy rects for General page and Notch compact/expanded
    dimensions; single layout owner; no frame/copy constants), `ui_reconcile.rs` (keyed
    insert/remove/move/update minimality, stable keys, no-op revision -> empty `PatchList`),
    `ui_hit.rs` (hit-test matrix independent of paint/occlusion, concave shape, overlap),
    `ui_a11y.rs` (every interactive node has role/label; constructors make unlabeled controls
    unrepresentable; focus order = tree order), `ui_live_binding.rs` (1 Hz/30 Hz leaf updates
    produce zero view rebuilds/diffs; live leaves restricted to values), `ui_invariants.rs`
    (every §8 violation is detected and clean trees pass), `theme_tokens.rs`.
  - `glance-ui-native`: `recording_backend.rs` on Linux (patch application, handle reuse,
    Settings rows from registry, page visibility toggle only, Notch compact/expanded diffs,
    live handle updates, invariants on handle table); macOS backend tests for AppKit property
    mapping and CALayer/CGPath construction.
- **Live and prototype gates:** the prototype harness above runs the measurements in the table
  and fails on any violation; `scripts/gate-settings.sh`/new prototype gate reads ceilings from
  `release.toml` (`scripts/release_ceilings.py`), refuses environment override, and records
  results outside the checkout. Existing Mac live suites (`crates/glance-macos/tests/
  settings_interaction_live.rs` and other `*_live.rs`) stay green where applicable; they
  require explicit user approval and are never run off-screen by this plan.
- **Named invariants in review:** any new native surface must be a `View` declaration over the
  foundation; a design review rejects any new `NSView`/`CALayer` subclass outside
  `glance-ui-native` backends and any second layout/animation/token/hit-test path.

## Consequences

- **Positive:** one view description, one Taffy layout owner, one `MotionSpec` → Core
  Animation model, one render-tree hit test (including concave shoulders), mandatory
  accessibility on constructors, one token table, and one `invariants()` gate. The two-renderer
  handoff and native sibling layers are removed; Settings and the Notch share the same kernel;
  Linux tests cover layout, hit testing, accessibility, reconciliation and invariants without a
  Mac; no Metal device, so 0.00 MB graphics and the memory ranges are achievable; `LiveBinding`
  keeps 1 Hz/30 Hz media off the revision/diff path and idle stays at zero wakes.
- **Negative:** per-revision view/tree allocation and diff cost replace Design A's zero
  allocation; backend handle tables and a keyed reconciler are real code and need their own
  tests; Taffy text measurement and AppKit first-paint cost must be measured against the
  17 ms/1 drop and 9 ms/0 drop budgets; removing the existing constraint/frame/pre-display
  machinery is a careful migration; accessibility for the layer-backed Notch needs virtual
  elements and a real VoiceOver pass.
- **Rollback:** every migration step is flag-selected (`GLANCE_NOTCH` for the Notch path per
  surface, Settings General behind a prototype/dev switch until parity); the Rune `glance-ui`
  crate and old Settings module stay in the tree until cutover, so a failed prototype changes
  no product default. This ADR is Proposal until the prototype passes and the user approves;
  it is amended or superseded if the prototype fails.
