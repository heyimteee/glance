# Native UI foundation — design it twice (#131)

- **Status:** Proposed comparison for ADR 0015; awaiting user approval and prototype measurement
- **Date:** 2026-12-19
- **Ticket:** #131 (parent spec #88)
- **Decision record:** [ADR 0015](../adr/0015-native-ui-foundation.md)
- **Ceilings source:** [`release.toml`](../../release.toml) (read directly for every number below)

This note compares two radically different interfaces for one shared declarative native UI
foundation covering **both** the Notch (Core Animation layers) and Settings (AppKit controls).
It is grounded in the December 2026 audit at commit `02629e6`
([notch/UI](../audit/2026-12/08-notch-ui-rune.md) §7,
[Settings](../audit/2026-12/01-settings-window.md) §7,
[project/process](../audit/2026-12/13-project-process.md) §7) and in the current worktree
(`cd99b58`, after the core decoupling and harness extraction). The audit describes the tree at
its own commit; where the renewal has moved past an audit finding, that is noted.

## 1. Why the foundation exists

### 1.1 What the audit measured

- **Two renderers owned one window.** The Notch was a declarative Rune view tree over a retained
  Metal runtime (`glance-ui`, 5,806 source lines) hosted beside native Core Animation siblings
  (`media_time.rs`, 1,740 lines) and AppKit views for drop/Quick Look/Settings. Ownership was
  decided by a chain of boolean flags and layout callbacks; the audit attributes at least eight
  regressions (REG-001, 007, 008, 009, 010, 118, 122, 131) to this split
  ([08-notch-ui-rune.md](../audit/2026-12/08-notch-ui-rune.md), §0 and 08-F1).
- **In-process Metal is a structural memory dead end.** Each live Rune/Metal device cost
  **45–55 MB** of private AGX/IOGPU driver memory; v1.3.2 hover peaks were **124–133 MB**, and
  startup high-water was **66.58 MB** (§0 and 08-F2). The native Core Animation prototype
  reached **16.4 MB peak**, 120 fps and 0–1 dropped frames in 1,863 frames (§0 and §5.1). The
  v1.3.3 native Settings measured **26.3–26.6 MB open / 22.7–24.2 MB closed** with
  **0.00 MB graphics** (01-settings-window.md, §5.1; §7.2 calls the memory ceiling the binding
  constraint). The v1.3.3 20-minute soak settled at 21.02 MB with drift −3.33 MB and owned
  graphics ≤3.86 MB (08-notch-ui-rune.md §5.1), correcting the older "~50 MB settled floor"
  claim; the remaining well-evidenced problem is the draw-time driver pool and hover/startup
  peak.
- **Bare native UI repeated the bug class.** Settings was **10,793 lines / 3 pages / 16
  controls** (~670 lines per control), with 278 `unsafe` occurrences, 87 `msg_send`, 95
  `Cell`/`RefCell` state cells, three layout systems, 21 `layoutSubtreeIfNeeded` and 14
  `displayIfNeeded` calls, and 35 commits whose subject contains "fix"
  (08-notch-ui-rune.md §0, §2 08-F4; 01-settings-window.md §2 01-F6). The user's clipped
  General page is traced to a pane frame copied once from another view and to a multi-turn
  hide/unhide state machine over `NSStackView` arranged subviews (01-settings-window.md §0,
  §1.3, 01-F1, 01-F2). The audit's conclusion is architectural: the bug class is "the view and
  the model disagree about what exists / where it is / what it is called", and a declarative
  description prevents it (08-F4, §7).
- **Duplicated tokens and motion drifted.** `glance-ui::theme` and
  `glance-core::contrast::Palette` disagreed on dark tertiary ink (138 vs 143), light sage
  (59,116,81 vs 52,107,74) and light sand (138,100,40 vs 128,92,36); a third dark ink value
  (126) existed in the notch palette, and `MediaTimeStyle` defaults (3.0/8.0/1.5) differed from
  the shipping style (2.0/6.0/1.0) (08-F5, 08-F13). Reduce Motion was ignored on Shelf and
  Calendar because they called a non-reduced spec (08-F6). Spring physics was implemented
  twice, and the Settings preview halved the duration (`/2.0`), making it 2× stiffer for the
  same `MotionSpec` (08-F13; 01-settings-window.md §7).
- **Accessibility was unused.** Rune exposed roles/labels/focus/AccessKit, but Glance set only
  **3 labels** across ~**18 press handlers**, with **0 roles**; native Settings custom views
  exposed no custom role/label/action; the notch had no keyboard focus chain (08-F7).
- **Hit testing was a paint by-product and rectangular.** Hit regions were published from the
  last painted frame as `(x0,y0,x1,y1)` rectangles; the concave notch shoulders and bottom
  corners were outside the hit shape, and occlusion stopped drawing and left stale regions
  (REG-157). Rune documented `x0,y0,x1,y1` while tests treated it as `(x,y,w,h)` (08-F8).
- **Tests were runtime-bound.** 110 of 123 UI tests constructed a Rune `Runtime`; 13 were pure
  (08-F9). A headless layout/ui model is the only way to keep the intent of those tests when
  the renderer changes.
- **Crate responsibility was mixed.** `glance-macos` ("thin FFI adapters") owned 10,793 lines
  of Settings UI, the 1,740-line media-time overlay and the tray; `glance-app` owned the
  release gate; `glance-core` depended on Rune state-machine/spring types and `procwatch`
  (13-project-process.md §0, §1.3, 13-F1, 13-F3). The renewal has already extracted the harness
  and removed Rune/`procwatch` from `glance-core` (`Cargo.toml`; current `glance-core`
  manifest), but native views still live in `glance-macos`.

### 1.2 The contract the foundation must satisfy

From audit 08 §7.1, 01 §7.1 and 13 §7.1–7.2, adapted to the crate names fixed for this
design:

| Requirement | Contract |
|---|---|
| One view description | Plain Rust data, no platform types; a region renders from one tree, not a renderer-specific sibling. |
| One layout owner | `taffy` (pure Rust; 0.15.1 is already in `Cargo.lock`) computes every node rectangle. No Auto Layout constraints, manual frames, autoresizing masks, or forced layout calls in view code. |
| One animation model | `MotionSpec` resolves once per frame context into `SpringPhysics::ca()` → `CASpringAnimation` inside one `CATransaction`. No view-declared durations, no second spring mapping, no per-frame Rust animation loop. |
| Hit testing from the tree | `UiTree::hit_test(point) -> Option<Key>` in pure code, independent of paint/draw/occlusion, testing the node's real `Shape` including the concave notch silhouette. |
| Mandatory accessibility | Interactive constructors require a `Role` and non-empty label; the accessibility tree derives from the same view/tree. Unnamed controls do not compile. |
| One token table | Plain sRGB tokens, typography and icons in the pure design crate; renderers only convert. No second palette. |
| Built-in invariants | One `invariants()` function checks geometry, visibility, focus order, ids/labels, token usage, key uniqueness, hit shape and LiveBinding rules; callers log and fail gates on violations. |
| Memory / graphics | No Metal device, no `CAMetalLayer`: **0.00 MB graphics** after the first frame, `release.toml` memory ranges met. |
| Idle / latency | Zero idle wakes (no polling timers); event-driven runtime; Settings ceilings met. |
| Linux testability | Layout, reconciliation, hit testing, accessibility, invariants and tokens test headlessly on Linux; only handle tables and AppKit/CALayer application require macOS. |
| Incremental migration | `glance-ui` (Rune) and the current `settings_window.rs` stay shippable until each ported surface proves itself behind a flag. |

### 1.3 Ceilings read from `release.toml`

Every number below is copied from [`release.toml`](../../release.toml) on 2026-12-19; the file
is the only authority (`[approval] adr = "docs/adr/0006-ceilings-policy.md"`, date 2026-12-08):

| Key | Value | Meaning |
|---|---:|---|
| `settings.memory.open_mb` | **33.0 MB** | enforced maximum, Settings visible/real-display tier |
| `settings.memory.open_floor_mb` | **28.0 MB** | development goal (below is good) |
| `settings.memory.closed_mb` | **29.4 MB** | enforced maximum |
| `settings.memory.closed_floor_mb` | **24.4 MB** | development goal |
| `settings.memory.graphics_mb` | **0.0 MB** | not a range: 0 means no GPU device |
| `settings.latency.first_switch_ms` | **17 ms** | first Settings Media switch, visible |
| `settings.latency.first_switch_drops` | **1** | dropped frames allowed on that switch |
| `settings.latency.preview_ms` | **28 ms** | temporary exception (ADR 0006, #120) |
| `settings.latency.preview_drops` | **3** | dropped frames allowed on Preview |
| `settings.latency.first_switch_commit_ms` | **10 ms** | stricter stage commit budget |
| `settings.latency.standard_switch_ms` | **9 ms** | standard switch visible budget |
| `settings.latency.standard_switch_commit_ms` | **9 ms** | standard switch commit budget |
| `settings.latency.standard_switch_drops` | **0** | standard switch dropped frames |
| `notch.memory.deep_dormant_mb` / `_floor_mb` | **23.0 / 18.0 MB** | Deep Dormant range |
| `notch.memory.warm_dormant_mb` / `_floor_mb` | **27.0 / 22.0 MB** | Warm Dormant range |
| `notch.memory.compact_mb` / `_floor_mb` | **35.0 / 30.0 MB** | Compact Pill range |
| `notch.memory.expanded_mb` / `_floor_mb` | **51.0 / 46.0 MB** | Expanded Notch range |
| `notch.memory.warmed_deep_dormant_mb` / `_floor_mb` | **35.0 / 30.0 MB** | warmed Deep Dormant range |

`release.toml` does **not** define a Settings open-milliseconds key or an idle-CPU key. The
prototype plan (ADR 0015) therefore records open ms against the current baseline and uses the
#131 bar `idle CPU <= 0.01 %` with zero idle wakes, without pretending those are `release.toml`
ceilings.

## 2. Shared ground for both designs

Both designs render the same product surfaces through the same three-part seam, and both must
satisfy the same observable contract. Their differences are in how a view description becomes
native handles and how state reaches those handles.

### 2.1 Seam and crate direction

The target chain, written foundation → consumer, is:

```text
glance-design  ->  glance-core  ->  glance-ui-native
```

Equivalently, dependencies point toward the foundation: `glance-ui-native` depends on
`glance-core`, which depends on `glance-design`; `glance-design` depends on `std` only.

| Crate | Owns | Does not own |
|---|---|---|
| `glance-design` | Pure leaf: one sRGB token table (`Rgb`/`Rgba`, semantic roles, alpha constants), typography, contrast math, `MotionSpec` + `SpringPhysics::ca()`, geometry primitives (`Rect`, `Insets`, `Point`), `Shape` including the concave notch silhouette, shared icon table. | Domain state, layout engine, AppKit/Core Animation, Rune. |
| `glance-core` | Domain state machines **and** the pure UI kernel: `View` (mandatory accessibility constructors), `LayoutEngine` owning `taffy`, `UiTree`, keyed `Reconciler`/`PatchList`, `hit_test`, `A11yTree`, `LiveBinding` leaf spec, `invariants()`, and renderer-independent `notch_view`/`settings_view` builders. | `objc2`, AppKit, Core Animation, Rune, `procwatch`, gate types, logging I/O. |
| `glance-ui-native` | macOS realization: `LayerBackend` (Notch: `CALayer`s, no `NSView` per element), `AppKitBackend` (Settings: real `NSButton`/`NSSlider`/`NSSegmentedControl`/`NSPopUpButton`), handle tables, `GlanceRuntime` event-driven timer/commit loop, `LiveBinding` writes, live `invariants()` adapter, bounded diagnostics. Pure backend-trait + recording backend compile and test on Linux; OS calls are target-gated. | Domain rules, EventKit/MediaRemote/IOKit services, gate/harness/QA code, product `GLANCE_*` environment branches. |

During migration: `glance-macos` stays the platform adapter crate (display, hover, media,
calendar, battery, drop, Quick Look, AirDrop, data root, app identity); `glance-ui` remains the
Rune view crate until cutover and is never imported by the three foundation crates;
`glance-app` composes adapters and views; `glance-gate` and `glance-harness` are dev-only and
never linked into the release binary.

### 2.2 Both designs share these fixed seams

- **Layout:** `View` → `taffy` → `UiTree { key, role, rect, ... }`. Text leaf sizes come from a
  injected measure function (CoreText in the macOS backend, deterministic fixture in Linux
  tests). The backend applies computed rects; it never solves layout.
- **Motion:** a node names a `MotionSpec`; the runtime converts it once with
  `SpringPhysics::ca()` (`ω = 2π/duration`, `k = ω²`, `ζ = 1 − bounce` for `bounce ≥ 0`,
  `c = 2ζω`, mass 1) to `CASpringAnimation` within one `CATransaction`. Reduce Motion is
  resolved once into the frame context (`cx.motion()`), replacing travel with instant or the
  0.12 s feedback constant; view code cannot request the unreduced spec.
- **Hit testing:** `UiTree::hit_test(point)` walks paint order and tests each node's shape.
  `Shape::notch(dims)` is the exact concave silhouette (top corners, concave shoulders and
  rounded bottom corners); it has a pure point-containment implementation for Linux tests and
  emits the same radial commands to a `CGPath` in `glance-ui-native`. Hit testing never reads
  paint output, occlusion state or a frame counter.
- **Accessibility:** `View::button(key, label, msg)`, `View::toggle(...)`, `View::text(...)`,
  `View::image(key, label, ...)` and similar constructors require a role and non-empty label;
  there is no public raw-node constructor. `A11yTree` is derived from the same `UiTree`.
- **Tokens:** `glance-design::tokens` is the only palette. `glance-ui` (while it exists) and
  `glance-ui-native` only convert `Rgb` to `Color`/`NSColor`/`CGColor`.
- **Invariants:** the same `invariants(&UiTree, &Tokens, &MotionContext) -> Vec<Violation>`
  runs after every revision and checks key uniqueness, mandatory labels/roles, finite and
  in-bounds rects, Settings page geometry/visibility/document height/spec coverage, focus order
  equal to tree order, notch dimension/clip consistency, hit-shape consistency, LiveBinding
  restrictions, one animation per property, and token usage.

## 3. Design A — Retained Scene Graph & Typed Spec Compiler

### 3.1 Shape

A static/typed specification is compiled **once** into a retained, keyed node arena whose nodes
are bound 1:1 to `CALayer` / `NSView` handles. A state change mutates typed slots on the graph
directly; no new view tree is allocated and no structural diff occurs for value changes.

```rust
// glance-core: retained graph and typed specs (illustrative)
pub struct SceneGraph {
    nodes: Vec<Node>,              // stable NodeId index; never rebuilt on value updates
    by_key: KeyMap<NodeId>,
}

pub struct Node {
    pub key: Key,
    pub role: Role,
    pub label: Cow<'static, str>,
    pub value: SlotId,             // typed slot for text/value updates
    pub layout: LayoutSlot,        // Taffy inputs, mutated in place
    pub style: StyleSlot,
    pub shape: ShapeSlot,          // e.g. Shape::notch(NotchDimensions)
    pub motion: MotionSlot,        // MotionSpec per property
    pub behavior: Behaviour,
    pub children: Vec<NodeId>,
    pub live: LiveBinding,         // leaf-only direct handle binding
}

pub trait Spec {
    fn compile(spec: &Self, cx: &CompileCx) -> SceneGraph;
}

// State updates are direct, typed slot writes; only changed properties reach the backend.
page.apply(&model);                // derived from spec bindings; no Vec<View> per revision
graph.set_text(SlotId::MotionValue, model.motion_label());
graph.set_segments(SlotId::MotionControl, model.motion_index());
graph.set_enabled(SlotId::MotionControl, model.motion_enabled());
graph.set_shape(Key::Shell, Shape::notch(dims));
graph.animate(Key::Shell, AnimProp::Bounds, cx.motion().notch_enter); // retargets CA animation
```

For a Settings page, the compiler consumes the existing single registry table (currently
`glance_core::settings_registry`: 13 typed `SettingId`s, labels, details, options, defaults and
page metadata) and produces one node per `SettingId` plus readout nodes. Each row binds its
control value, enabled predicate and labels by typed lens, so `apply()` writes every slot from
the model without a per-row update function. For the Notch, a compiled shell spec contains
stable nodes for root, silhouette, shoulders, compact content and expanded content with typed
slots for phase visibility, bounds/clip, text and LiveBinding leaves. Dynamic lists (Shelf
entries, calendar days, agenda) are compiled templates inside a `ListSlot`: updating a list
still needs keyed reconciliation at that slot boundary.

### 3.2 Strengths

- **Zero per-frame allocation.** Value updates, hover/expand pose changes and 1 Hz media ticks
  write slots; no `Vec<View>` or `UiTree` is built after initial compile.
- **Direct handle correspondence.** Every key has one stable handle from construction; CA
  animations retarget on that handle, AppKit controls keep first-responder/editing state.
- **Small runtime hot path.** Updates are typed writes plus backend property application; the
  diff/patch machinery exists only for list slots.
- **Static validation at compile time.** Duplicate keys, unknown slot kinds and missing labels
  are rejected while compiling the spec, before any window exists.

### 3.3 Costs and failure modes

- **Larger concept count.** Spec compiler, typed slot registry, graph arena, binding
  projections, list-slot mini-reconciler and backend slot appliers must all agree. That is
  foundation code (plus tests) well beyond the view/layout/reconcile kernel of Design B.
- **Imperative update locality is weaker.** Static rows and leaves are typed slots, but any
  conditional structure (battery alert vs media pill, Home vs Shelf vs Calendar tab content,
  Shelf empty/drop/populated, selection modes) needs explicit visibility/shape slots. Adding a
  new state combination means touching the spec and, unless the compiler derives it, an update
  path. This is the same "did all writers agree?" class as the audit's four native-media flags
  (08-F12) and stitched Settings update methods (01-F5), unless the binding system is
  exhaustive.
- **Dynamic surfaces need reconciliation anyway.** Shelf/calendar/agenda lists force a keyed
  list diff inside the scene graph; the compiler now owns two mechanisms (retained slots and
  keyed list diff).
- **Testing the graph is stateful.** Headless tests initialize a compiled graph, apply state
  changes in sequence, and inspect slots; reproducing an arbitrary revision requires replaying
  or cloning graph state. `view(&State) -> View` is not a pure function of state.

## 4. Design B — Pure Virtual View Tree & Keyed Reconciler

### 4.1 Shape

Every surface is a pure function of state, theme and a resolved motion context. A revision bump
runs `view`, maps it through Taffy to a laid-out `UiTree`, and keyed reconciliation against the
previous tree produces a `PatchList` applied to a `LayerBackend` (Notch) or `AppKitBackend`
(Settings). Stable keys preserve native handles. A `LiveBinding` leaf is an explicit escape
hatch: the backend holds its handle and applies high-frequency values directly, without
running `view`, laying out or diffing the tree.

```rust
// glance-core: pure view description (illustrative)
pub fn settings_view(model: &SettingsModel, cx: &ViewCx) -> View {
    page(cx, Key::GeneralPage, || [
        section(Key::Timing, "Timing & Dormancy", [
            row(SettingId::MotionSpeed, model, cx)
                .control(Control::segmented(
                    MotionSpeedTier::ALL.map(|tier| (tier.label(), tier)),
                    model.motion_speed().tier(),
                    Msg::SetMotionSpeed,
                ))
                .enabled(model.motion_editable()),
        ]),
    ])
}

// Runtime on a revision bump:
// let view = settings_view(&model, &cx);        // pure, headless
// let tree = layout(&view, viewport, &measure); // taffy is the only layout owner
// let patches = reconciler.diff(&tree);         // keyed: Insert/Remove/Move/Update/Animate
// backend.apply(&patches);                      // CALayer or AppKit handles

// Live leaf: updated at 1 Hz / 30 Hz with zero view rebuild and zero diff
pub struct LiveBinding {
    pub key: Key,
    pub kind: LiveKind, // Text { format }, SynthBars { .. }, Progress { .. }
}
// backend.update_live(LiveHandle, LiveValue) -> set_text / setProgress directly on handle
```

Notch silhouette sketch:

```rust
pub fn notch_view(state: &NotchShellState, cx: &ViewCx) -> View {
    let dims = cx.presentation.dimensions();
    let shell = view(Key::Shell)
        .role(Role::Group)
        .label("Glance")
        .fill()
        .shape(Shape::notch(dims))
        .motion(cx.motion().notch_enter)
        .behaviour(Behaviour::Hover(Msg::PointerEnteredNotch));

    match state.phase {
        NotchPhase::CompactPill => shell.child(
            row(Key::CompactPill)
                .role(Role::Group)
                .label("Now playing compact")
                .child(artwork_or_battery(state))
                .child(time_live_leaf(Key::CompactTime))  // LiveBinding, 1 Hz
                .child(synth_live_leaf(Key::CompactBars)), // LiveBinding, 30 Hz
        ),
        NotchPhase::ExpandedNotch => shell.child(
            col(Key::ExpandedBody)
                .shape(Shape::expanded_clip(dims))
                .child(tab_bar(state, cx))
                .child(active_tab_content(state, cx)),
        ),
        _ => shell,
    }
}
```

When `phase` changes, the diff sees the same `Key::Shell` and retargets its bounds/shape/motion
animation; compact children are removed and expanded children inserted by key. The time label
and synth bars stay at stable live handles, so a 1 Hz clock or 30 Hz bar update never calls
`view` and never schedules a frame. Concave shoulders and the expanded body clip are shapes on
nodes, not separate renderer siblings; hit testing is `tree.hit_test(point)`.

### 4.2 Strengths

- **One source of truth.** Labels, roles, focus order, geometry, visibility, hit shape and
  accessibility all derive from the same `view()` result; there are no separate update paths to
  forget (this is the direct structural fix for 01-F5, 08-F7 and 08-F12).
- **Best locality of change.** Adding a Settings row is one table/row entry; adding a tab,
  alert or dynamic list is ordinary `match`/iterator code in the same function. There is no
  slot registry to extend.
- **Highest headless test value.** `settings_view(&model, &cx)` and `notch_view(&state, &cx)`
  are pure values; Linux tests exercise exact layout, keys, labels, focus order, hit shapes and
  invariants with no window, AppKit or Rune. This is the seam that lets the intent of the 110
  Rune-runtime tests survive.
- **Dynamic surfaces are natural.** Shelf tiles, calendar days, agenda rows, page switches and
  alert states reconcile by key without bespoke slot templates.
- **Stable handles are retained.** Keys map to native handles in the backend; AppKit controls
  are updated by patches, not recreated.

### 4.3 Costs and failure modes

- **Per-revision allocation and diff.** Each revision allocates a fresh `View`/`UiTree` and
  computes a `PatchList`. At the Notch's scale (roughly 24 interactive controls and ~70 text
  nodes; audit 08 §1.1 and 08-F3) and Settings' scale (16 controls plus readouts), this is a
  few hundred small nodes. It is not free, and a careless runtime that calls `view` per frame
  (for spring pose or media ticks) would recreate Rune's allocation pattern.
- **Escapes must stay disciplined.** LiveBinding leaves must be structurally stable and
  restricted to value-bearing leaves; a bug that bumps the revision on every media tick would
  defeat the escape hatch. Tests must assert zero `view`/diff work on live updates and zero
  idle wakes.
- **Reconciler is real code.** Keyed move/insert/remove, animation retarget and focus
  preservation need their own tests; it is still much smaller than a compiler + slot system.
- **Handle mirror memory.** The backend must retain enough of the previous tree (keys, node
  kinds, handles) to reconcile, so retained memory is comparable to Design A's arena; only the
  transient `View`/`UiTree` is extra.

## 5. Locality of change — concrete side-by-side sketches

The sketches are illustrative Rust (not compiled in this docs-only ticket). Both use the same
token table, `Shape`, `MotionSpec`, layout engine and invariant set.

### 5.1 Settings row: Animation Speed

**Design A — compiled retained row + typed slots**

```rust
// glance-core: declared once; compiler wires slots to the SettingId descriptor.
static GENERAL_ROWS: &[RowSpec] = &[
    RowSpec::segmented(SettingId::MotionSpeed, Control::Segmented {
        options: &MotionSpeedTier::ALL, // labels from descriptor; index is the enum order
    }),
    RowSpec::button(Key::PreviewButton, "Preview", Msg::PreviewMotion),
];

// glance-core: compiled page owns typed slot handles; one apply from the model.
pub struct GeneralScene {
    graph: SceneGraph,
    motion: SegmentedSlot,
    motion_value: TextSlot,
    preview: ButtonSlot,
}

impl GeneralScene {
    pub fn apply(&mut self, model: &SettingsModel, motion: MotionContext) {
        let speed = model.motion_speed();
        self.motion.set_index(speed.tier() as usize);
        self.motion_value
            .set_text(format!("{:.2}×", speed.get()));
        self.graph.set_enabled(Key::MotionSpeed, model.motion_editable());
        self.preview.set_enabled(model.motion_editable());
        // The frame's resolved motion must be used; no raw unreduced spec is available.
        self.graph.motion_context(motion);
    }
}
```

To add a row: add a `RowSpec` entry and a typed slot field in `GeneralScene`, and write the
binding in `apply`. The compiler guarantees the node/slot kind match and the row's id/label;
the author still adds the update statement unless a higher-level binding table generates it.

**Design B — pure view function**

```rust
// glance-core: the row exists only here; values and enabled state are read from the model.
fn general_page(model: &SettingsModel, cx: &ViewCx) -> View {
    page(cx, Key::GeneralPage, [
        section(Key::Timing, "Timing & Dormancy", [
            row(SettingId::MotionSpeed, model, cx)
                .control(segmented(
                    MotionSpeedTier::ALL.map(|tier| (tier.label(), tier)),
                    model.motion_speed().tier(),
                    Msg::SetMotionSpeed,
                ))
                .enabled(model.motion_editable())
                .footer(Text::new(format!("{:.2}×", model.motion_speed().get()))),
            row(Key::MotionPreview, model, cx)
                .control(button("Preview", Msg::PreviewMotion))
                .enabled(model.motion_editable()),
        ]),
    ])
}
```

To add a row: add one `row(...)` entry. The `SettingId` descriptor supplies id, label and detail
(shared with `settings_registry` and persistence), the constructor supplies the role and
accessibility label, and the diff patches the existing AppKit control.

### 5.2 Notch compact / expanded silhouette

**Design A — compiled shell with mutable slots**

```rust
// Compile once per panel: stable nodes, stable CA/AppKit handles.
let mut shell = ShellScene::compile(&ShellSpec::default(), &mut layer_backend);
// Phase change mutates the retained silhouette and visibility slots.
shell.set_silhouette(dims);                    // ShapeSlot -> backend updates CGPath
shell.set_bounds(Key::Shell, shell_rect(dims));
shell.set_motion(Key::Shell, cx.motion().notch_enter);
match phase {
    NotchPhase::CompactPill => {
        shell.set_visible(Key::CompactContent, true);
        shell.set_visible(Key::ExpandedBody, false);
        shell.set_compact_width(dims.total_width());
        shell.set_visible(Key::CompactTime, true);
        shell.set_live(LiveHandle::CompactTime, elapsed_text);
    }
    NotchPhase::ExpandedNotch => {
        shell.set_visible(Key::CompactContent, false);
        shell.set_visible(Key::ExpandedBody, true);
        shell.set_clip(Key::ExpandedBody, Shape::expanded_clip(dims));
        shell.set_tab(cx.model().active_tab());
    }
    _ => shell.hide_all(),
}
```

Every visual consequence of a phase transition is an explicit slot write; the `match` is the
one place that must stay exhaustive, and each slot write must target the right retained node.

**Design B — one pure `notch_view` result, keyed diff**

```rust
fn notch_shell(state: &NotchShellState, cx: &ViewCx) -> View {
    let dims = cx.presentation().dimensions();
    let shell = view(Key::Shell)
        .role(Role::Group)
        .label("Glance")
        .shape(Shape::notch(dims))
        .motion(cx.motion().notch_enter)
        .behaviour(Behaviour::Hover(Msg::PointerEnteredNotch))
        .fill();

    match state.phase {
        NotchPhase::CompactPill => shell.child(compact_pill(state, cx)),
        NotchPhase::ExpandedNotch => shell.child(
            col(Key::ExpandedBody)
                .shape(Shape::expanded_clip(dims))
                .child(tab_bar(state, cx))
                .child(tab_content(state, cx)),
        ),
        NotchPhase::WarmDormant | NotchPhase::DeepDormant => shell,
    }
}

fn compact_pill(state: &NotchShellState, cx: &ViewCx) -> View {
    row(Key::CompactPill)
        .role(Role::Group)
        .label("Now playing compact")
        .child(compact_left(state, cx))
        .child(compact_time_live(Key::CompactTime)) // LiveBinding; no revision on ticks
        .child(compact_synth_live(Key::CompactBars))
}
```

The silhouette node is stable, so the reconciler retargets one CA animation and patches the
`CGPath` for the new dimensions; compact/expanded subtrees are inserted/removed by key. There is
no retained `set_visible` matrix to keep in sync.

## 6. Comparison

### (a) Module depth and API surface

| Dimension | Design A | Design B |
|---|---|---|
| Caller-facing API | `Spec`, `compile`, `SceneGraph`, typed slots (`set_text`, `set_segments`, `set_shape`, `animate`, `set_visible`, `set_live`), backend slot appliers | `view(&State, &ViewCx) -> View`, `View` constructors with mandatory role/label, `layout`, `reconciler.diff`, `PatchList`, `Backend` trait, `LiveHandle` update |
| Caller concept count | Higher: compiler + graph + slots + bindings + list-slot reconciler | Lower: one tree type + one pure function per surface + one patch model |
| Internal complexity | Higher: typed slot registry, compile-time binding validation, two update mechanisms (slots and list diff) | Moderate: keyed diff + layout + shape/hit/a11y/kernel; one mechanism for all structure and values |
| Public-item budget | Larger; typed handles per surface risk leaking concrete controls unless wrapped | Smaller; surface builders return `View`; backend trait is narrow (\(\sim\)10 methods) |
| Deletion test | Deleting it removes slot/update code but leaves the view logic embedded in imperative writers | Deleting it removes the declarative layer; complexity would reappear as bespoke AppKit/CALayer views in every surface |

Both designs put layout, hit testing, a11y and invariants behind a deep seam; Design B's
surface is smaller and repeats one concept (view → layout → patch), while Design A adds a
second programming model (compile then mutate slots) that every feature author must learn.

### (b) Locality of change

- **Static rows/leaves:** both are local if the spec registry drives labels/ids; Design B
  requires only one row expression, while Design A requires a row declaration *and* a typed
  update unless the compiler generates bindings.
- **Conditional surfaces and lists:** Design B wins decisively. Notch alerts/tabs, Shelf
  paging and calendar states are ordinary control flow in `view`; Design A needs slot visibility
  combinations or a list template/reconciler inside the graph, reopening the stale-state class
  the audit identified (08-F12, 01-F7).
- **High-frequency values:** Design A gives direct typed writes by construction; Design B needs
  the explicit `LiveBinding` leaf escape hatch. That is a small, testable rule (live leaves are
  value-bearing, never structural) and is already required for the 1 Hz media time/synth bars.
- **Animation changes:** both attach `MotionSpec` to a stable key. Design B's diff retargets
  animation only when the desired spec/property changes; Design A issues an explicit retarget
  call.

### (c) Seam placement and Linux testability

The shared seam is `glance-design` (pure tokens/motion/geometry) → `glance-core` (domain +
pure `View`/layout/reconcile/hit/a11y/invariants) → `glance-ui-native` (macOS backends/runtime).

- **Design A:** the graph arena, slots and layout can be pure in `glance-core`, but tests are
  stateful: build graph, mutate slots, assert nodes and handle mirror. Handle binding is 1:1
  and straightforward to test with a recording backend. Testing an arbitrary state snapshot
  means replaying updates; pure layout snapshots are possible but less direct.
- **Design B:** `view()` is pure; tests construct a `View` from a `SettingsModel`/state
  snapshot and run Taffy, hit-test, a11y extraction and `invariants()` entirely on Linux. A
  `RecordingBackend` applies `PatchList`s and asserts patch minimality, keyed reuse and
  LiveBinding handle updates without objc2. AppKit/CALayer handle code is the only macOS-only
  part, and its pure adapter logic (property conversion, patch ordering, frame assignment)
  can also be tested with `cfg`-free modules.
- The 110 runtime-bound Rune tests' intent (rects, hit regions, opacity/visibility, commands,
  focus, timers) ports to headless `view`/`UiTree` assertions in Design B with less setup; a
  small screenshot/live set remains for the backend.

### (d) Memory, latency, graphics and idle wakes

These are the product's hard constraints (`release.toml` in §1.3). At design time no prototype
has been run on the Mac; the comparison below is architectural plus audit evidence and must be
confirmed by the ADR 0015 prototype.

| Concern | Design A | Design B |
|---|---|---|
| Retained memory | Node arena + slot/binding tables + 1:1 native handles. | Backend handle/key mirror + property cache + native handles; previous `UiTree` retained for diff. Comparable retained footprint. |
| Transient allocation | Zero on slot updates; allocation only when compiling or changing list structure. | One `View`/`UiTree` per revision (hundreds of nodes) then dropped; zero on `LiveBinding` leaf ticks. |
| 0.00 MB graphics | Both are AppKit/Core Animation only: no `CAMetalLayer`, no Metal device, layer-only panels. Graphics must measure 0.00 MB after first frame. | Same. |
| Settings memory ranges | Both must stay within open **28–33 MB** (floor 28, max 33), closed **24.4–29.4 MB**, and not lose the ~1.5 MB floor headroom. Goaled by fewer views and visible-only drawing, not by tree representation. | Same; transient trees are tiny relative to AppKit/CALayer view backing stores. The audit's memory cost is ~80–120 `NSView`s per page plus retained pages (+6 MB when all three built; 01-settings-window.md §5.2). |
| Latency budgets | Slot updates avoid diff; AppKit control updates + text rasterisation still dominate ±17 ms switch / 9 ms standard switch / 10 ms commit gates. | Diff of a few hundred nodes is microseconds to low tens of microseconds; text rasterisation/AppKit commit dominates. LiveBinding leaves keep 1 Hz/30 Hz media off the commit path. |
| 120 Hz / spring motion | CA animations on retained handles; no rebuilds while animating. | CA animations retargeted on stable keys; revision bumps only on state structure/value changes, never per animation frame. |
| 0 idle wakes | Event-driven runtime; zero timers when dormant/idle. | Same; requires no revision bump on media time unless playing, LiveBinding updates only direct handle values, and no polling. |
| Notch ranges | Must stay within Deep Dormant 18–23, Warm 22–27, Compact 30–35, Expanded 46–51 MB; warmed Deep 30–35. CA-only removes the 45–55 MB Metal pool. | Same. |

The audit is explicit that Settings latency is dominated by "first paint of newly visible text,
not construction" and that the right levers are fewer views and visible-only drawing
(01-settings-window.md §5.4). Both designs use the same Taffy layout, AppKit controls and
visible-only drawing; the practical difference is Design A's zero transient allocation versus
Design B's per-revision tree, which is small at Glance's node counts. Both inherit the same
risks: Taffy/AppKit text measurement fidelity and first-visible-row realisation must be
measured, and neither may regress graphics above 0.00 MB or introduce polling.

### (e) Incremental migration path from Rune and the current Settings module

Current tree facts that the migration starts from:

- `glance-ui` still contains the Rune views (5,806 lines at audit; 6,092 lines now in the
  worktree) and `glance-core` no longer depends on Rune/`procwatch` (renewal already landed;
  audit 13-F3 prerequisite completed).
- Settings is now split across `settings_window.rs` and `settings_window/` (`views.rs`,
  `pages.rs`, `geometry.rs`, `gate.rs`, `telemetry.rs`, `theme.rs`, `harness.rs`; 12,723 lines
  in total including gate/harness modules), with `settings_registry.rs` already a single typed
  metadata table for persisted preferences and `settings_geometry.rs` already a pure
  Linux-tested geometry invariant.
  `WINDOW_DEFAULT_H` is now 620 pt so the General page (document ~559 pt) fits without scrolling
  while `WINDOW_MIN_H` stays 500 (settings_window.rs constants). Those improvements are inputs
  to the migration, not throwaway work.
- The native media-time layer (`media_time.rs`, 1,740 lines at audit) remains a Rune sibling
  with ownership flags until the Notch port replaces it.

Both designs can migrate behind flags and keep every step shippable. The practical order is:

| Step | Design A path | Design B path |
|---|---|---|
| 0. Foundations + prototype | Build compiler/graph/slots and backends; still need a spec + slot definition for General. | Build `View`/Taffy/reconciler/hit/a11y/invariants/backends and `general_page()`; prototype General against release ceilings. |
| 1. Settings General | Compile `GeneralScene` from the registry, apply slots, delete page build/update code, keep window chrome until parity. | Render `general_page()` through AppKitBackend, delete page build/update code, keep window chrome until parity. |
| 2. Media/Memory pages | Add specs/slots and readout slots; wire list/readout updates. | Add `view` branches and readout nodes; reuse diff and keyed rows. |
| 3. Notch compact + media | Compile shell slots; move media time/synth into LiveBinding leaves; remove sibling `media_time.rs` only once the tree owns pixels. | Render `notch_view` compact branch; move time/synth to LiveBinding leaves; remove sibling only once the tree owns pixels. |
| 4. Expanded shell + Home + Calendar | Add slots/visibility for tabs, header, calendar; write list-slot reconciler if not already built. | Add the same tabs/header/calendar as view branches and keyed lists; no new foundation mechanism. |
| 5. Shelf + drop | Add Shelf list template and drag/drop selection slots. | Add Shelf view + keyed tile list; reuse core drop/shelf models and native drag adapter. |
| 6. Cutover | Make native the default, delete `glance-ui`, Rune pins/patches and old Settings; measure clean build/binary. | Same. |

Design A requires the compiler/slot machinery to be proven before Settings General can ship;
Design B can ship Settings General as soon as the view kernel + AppKit backend + prototype meet
the gates, then extend surface by surface. Both keep Rune alive until step 6, with
`GLANCE_NOTCH` selecting the native path per surface during the transition.

## 7. Recommendation

**Choose Design B — the pure virtual view tree with a keyed reconciler and `LiveBinding` leaf
escape hatch.**

Reasons, in priority order:

1. **It fixes the actual bug class structurally.** Every visual fact (what exists, where, its
   label/role, focus order, hit shape, token) is derived from one pure view result. Design A's
   retained slots still require every state combination to update the right slot; the audit's
   worst bugs were hand-maintained discrepancies between state, geometry and labels (01-F1,
   01-F5, 01-F7, 08-F12), which a single `view()` eliminates by construction.
2. **It has the best locality for Glance's real surface mix.** Settings has 3 pages/16 controls
   plus readouts, and the Notch has conditional phases, alerts, tabs, Shelf pagination, calendar
   strips and agenda lists. One row entry or one `match` branch is the whole change; no slot
   registry or template compiler is needed.
3. **It gives the strongest Linux test seam.** `view()` is a pure function of state; layout,
   hit testing (including the concave notch silhouette), accessibility, invariants and
   patch application against a recording backend all run headlessly. This is what lets the
   intent of the 110 Rune-runtime tests survive, and it keeps the macOS-only code to thin
   backend handle operations.
4. **It meets the hard budgets with a smaller foundation.** Same Taffy layout, Taffy-owned
   geometry, one CA/AppKit backend, no Metal device (0.00 MB graphics), server-side
   `CASpringAnimation`, event-driven runtime (0 idle wakes), and keyed handles that preserve
   AppKit controls and retarget CA animations. The known allocation/diff cost is small at a few
   hundred nodes and is bounded by requiring revision-only rebuilds and LiveBinding leaves for
   1 Hz/30 Hz values. The audit explicitly calls Settings latency text-rasterisation-bound,
   not construction-bound (01-settings-window.md §5.4).
5. **It is the most credible incremental path.** The Settings General prototype can be built
   directly from the existing `settings_registry` table and `SettingsModel`, measured against
   `release.toml` ceilings, then extended page by page and to the Notch without inventing a
   second update mechanism.

**Accepted tradeoff:** Design B allocates a fresh `View`/`UiTree` and computes a diff on each
revision, whereas Design A can mutate slots with zero allocation. We accept that in exchange
for one description, smaller API surface and better locality, and bound it with:

- `LiveBinding` only on value-bearing leaves (1 Hz media time, 30 Hz synth bars, progress);
- no revision bump from animation frames; CA animates stable keyed handles;
- zero rebuilds/diffs on live ticks asserted by tests and benchmark counters;
- empty/no-op revisions (`view` equal to previous) produce an empty `PatchList` and no commits;
- if prototype profiling shows a hot diff/allocation path, memoize pure subtrees by
  `(state_revision, subtree_key)` or demote stable leaves to `LiveBinding` without changing the
  public interface — the escape hatch already exists.

### Open risks (all to be resolved by the ADR 0015 prototype and user approval)

1. **No prototype measurement yet.** This ticket is docs-only. Settings open/closed memory,
   first switch ms/drops, Preview, open ms and idle CPU are unmeasured on the proposed
   foundation; audit numbers are for the current Rune/native surfaces.
2. **Taffy ↔ AppKit text/layout fidelity.** Taffy needs deterministic text measure inputs from
   CoreText in the backend; existing pixel rect tests encode Rune/Taffy outputs and current
   tokens. Differences in font metrics, scroll viewport geometry and row heights must be
   reconciled before Settings parity.
3. **AppKit control creation / first paint cost.** The 17 ms / 1 drop and stricter 9 ms
   standard-switch budgets are tight; the 20 ms constrained-scroll solve that motivated the old
   frame copy must be re-measured with Taffy frames, especially while keeping Settings open
   memory at or below the 28 MB floor (headroom ~1.5 MB at the old 26.5 MB open reading).
4. **LiveBinding discipline.** The escape hatch can become a second renderer if it is allowed
   on non-leaf nodes or structural changes. Tests must enforce leaf-only/stable-key/no-rebuild
   rules; the invocation layer must never bump revisions for animation frames or idle ticks.
5. **Concave shape/path single source.** The exact notch silhouette, shoulder fillets and
   bottom corners must come from one pure `Shape::notch` definition used by layout/clip, CA
   `CGPath` and hit testing; any duplicate path/icon geometry can reintroduce shoulder
   click-through or visual mismatch.
6. **Accessibility of the layer backend.** AppKit controls expose native accessibility; the
   Notch `LayerBackend` needs virtual accessibility elements derived from the view tree and a
   real VoiceOver pass (not testable on Linux) to confirm roles/labels/actions are navigable
   and that focus/key policy remains compliant with ADR 0003.
7. **Window/scroll architecture.** One Taffy layout owner means removing the current AppKit
   constraint/frame machinery and pre-display/visibility protocol; deleting it safely requires
   keeping `settings_geometry`-equivalent invariants and the live interaction tests green
   (those live tests require explicit user approval per the brief; `settings_interaction_live`
   is not off-screen).
8. **Unverified platform behaviour.** Everything macOS-side (real WindowServer memory pool,
   `footprint` graphics 0.00 MB, 120 fps pacing, occlusion, VoiceOver, timer wake counting)
   remains unverified until the approved MacBook run; this design does not claim those numbers.
9. **Governance/process:** `scripts/check-architecture.sh` named in the audit does not exist in
   this tree yet; the prototype gate script and architecture checker must be created in the
   implementation tickets. ADR 0014 is reserved for Stage Host on `main`; this branch's ADR is
   0015 and the next free number is 0016.
10. **Pre-existing documentation check failures on this base:** `scripts/check-docs.sh` on
    `cd99b58` reports two unrelated stale facts (`docs/architecture.md` missing
    `glance-harness`, and README's six-crate count vs seven workspace members). This ticket's
    exclusive file list does not include those files; they must be fixed by their owning
    change without touching this ADR/design set.
