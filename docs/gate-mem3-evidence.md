# Settings memory evidence (#84, ticket/84-settings-redesign)

> **Superseded attribution.** The CA pool described below was traced further in
> `docs/gate-ca-evidence.md`: it is Core Animation's accelerated-CG renderer for the
> `GlanceSettingsPanel` `drawRect:` backgrounds, not the 1 Hz Memory labels. Moving every panel
> to layer properties takes `owned unmapped (graphics)` to 0.00 MB at the first frame and at
> every later sample. The close/growth numbers here remain valid.

Measured on `com.heyimteee.glance.dev.gate` (release, ad-hoc), opened through the real status
menu with the repo-owned peer frontmost, all panes visited, idle CPU measured, then 10 s settled on
General before the open reading. Three open/close cycles, 12 s settle per closed cycle.
Host: MacBook Pro (macOS 27.2.1, 26B131). Gate: `scripts/gate-settings.sh`.

## Before / after

| Metric | 5e08451 (before) | after | Check |
|---|---|---|---|
| Pre-open baseline | 12.28 MB | 12.38 MB | — |
| First-frame open (peak) | 91.61 MB | 91.95 MB | evidence only |
| Settings open, settled (all panes, General visible) | 57.14 MB | **36.72 MB** | ≤ 40 |
| `owned unmapped (graphics)` at settle | 49.9 MB | **1.88 MB** | ≤ 4 |
| Settings open, Memory pane live (worst case) | 49.9 MB pool | 21.9 MB pool (CA, see below) | evidence only |
| Close, settled (30 s) | 26.36 MB | 26.75 MB | ≤ baseline + 15 |
| Close retained controllers | 1 (leaked) | **0** | = 0 |
| Close retained telemetry workers | 1 (never joined) | **0** | = 0 |
| Cycle 2 closed | 29.25 MB (+2.89) | 26.74 MB (−0.01) | ≤ first + 1 |
| Cycle 3 closed | — | 26.74 MB (−0.01) | ≤ first + 1 |
| 3-cycle growth | +2.89 MB | **−0.01 MB** | ≤ +2 |

Raw gate output: `docs/gate-mem3.txt`.

## What the 49.9 MB pool actually was

The premise that the pool is the notch's Rune Metal device does not match the measurements:

1. **Activation alone allocates nothing.** A probe that only calls
   `activateIgnoringOtherApps(true)` stays at 18.1 MB with no graphics category.
2. **The Settings window allocates it even with Rune's prewarm disabled.** With
   `prewarm: false` (diagnostic build) the gate still showed `open_first_mb=91.61` and
   `owned unmapped (graphics) 49.9M` while `overlay.window_number()` was `None` and no
   `PrewarmOverlay`/`ShowOverlay` command ran. Hiding the Settings detail panel removed the
   pool; hiding the page scroll or the sidebar table did not.
3. **The allocator is QuartzCore, not Rune.** `sample` during the first draw shows
   `CA::CG::Queue::batch_render_callback` → `CA::CG::AccelRenderer::acquire` →
   `CA::OGL::new_metal_context` → `-[AGXG16GFamilyDevice newCommandQueueWithDescriptor:]`
   (24 × 2 MB AGX pages). It is Core Animation's accelerated-CG renderer for the window's
   layer contents. It self-releases after the window stops drawing: `vmmap` goes
   `49.9M → 27.9M → 15.9M → 1.9M` over ~10 s.
4. **The Rune device was already released.** In the real notch-then-Settings path
   (`ToggleNotch`, 600 ms, then Settings) the trace showed `window=None` and
   `owned unmapped (graphics)` 54.4M dirty before the open (Rune), then 48.9M dirty
   (CA pool) 0.9 s after the open: the 54 MB Rune device was gone, replaced by the CA
   pool. The stale `SettingsVisibilityChanged` release pause was already removed in
   c99e830 ("Settings no longer shares the overlay Gpu after #62").

So the pool is Apple's transient CA renderer, not a Glance leak. It is kept alive only while
a pane redraws: the Memory pane's 1 Hz live labels keep it at 15–36 MB; switching to General
releases it to 1.88 MB in ≤ 10 s.

## Retained allocations (MallocStackLogging=lite, close #1 vs #2)

`heap -addresses all -sortBySize` (type names derived from allocation backtraces):

- live malloc at close #1: 17.26 MB; close #2: 17.46 MB (+0.20 MB).
- top retained, identical set across cycles: `Class.methodCache._buckets` 1.84 MB,
  `Swift Metadata` 1.64 MB, `MTLArchiveLinkResolverImpl::decodeAIRNTSections` 0.48 MB,
  `CGGlyphBuilderLockBitmaps` 0.41 MB, `MTLResourceList` 4 × 48 KB,
  `_CFXNotificationRegistrarAddObserver` 48 KB, `NSBlockOperation` 0.42 MB.
- No Settings view, controller, pane, timer or telemetry allocation appears in the retained
  set; `live_controllers()` and `live_telemetry_workers()` are both 0 after the close.

The earlier +2.9 MB between the old gate's cycle 1 and 2 was a settle artifact: it measured
2.5 s after close, while the Core Animation pool and AppKit's first-window caches need ~10 s.
Measured after 12 s, cycles 2/3 are flat (-0.01 MB).

## Why the close is +14 MB over the pre-open baseline

The first native window permanently warms AppKit/SwiftUI/CoreUI caches on macOS 27. Measured
with an empty Settings window (no content) on the same gate: baseline 12.28, settled open
25.77, close 23.16 (+10.9). A plain Swift accessory app showing one empty `NSWindow` keeps
+8.2 MB after close even with the window released. That is the platform floor; Glance's
content adds ~3.5 MB. The gate therefore asserts `baseline + 15` for the first close and
`+1 MB` per further cycle.

## Product fixes in this change

- `PlatformEvent::SettingsOpened` / `SettingsClosed`: opening Settings cancels hover timers,
  leaves an expanded phase for WarmDormant without re-showing, disables the passive edge
  monitor, releases the overlay GPU (`ReleaseGpuSurface`) and clears Shelf/drop state. A
  compact pill with live activity keeps drawing. Closing Settings re-arms the monitor (and
  the wider pill focus) and re-arms the deep-dormant deadline. `prewarm_for_wake` is
  suppressed while Settings is open, so a hover wake cannot recreate the device behind it.
- `CURRENT_CONTROLLER` is cleared on teardown (it retained the controller, its session and
  its samplers across every open), the telemetry worker is joined and the samplers dropped.
- Gate: settled open + graphics assertions, retained-controller/worker assertions, and a
  three-cycle settled growth check.

The remaining gate failures (target2/3/5: staged build > 4 ms, tab-switch tick gaps, idle
CPU) are the pre-existing latency slice of #84 and are unchanged by this memory work.
