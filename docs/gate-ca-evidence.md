# Settings Core Animation pool and idle CPU (#84)

Measured on the MacBook Pro (macOS 27.2.1, 26B131) with a fresh
`com.heyimteee.glance.dev.gate` release bundle opened through the real status menu with
Repo-owned peer frontmost. Gate: `scripts/gate-settings.sh` (plus `--ca-trace` for the layer/draw
report). Pixel captures: `settings-qa` one process per state, `capture_window_png`.

## What the 49.9 MB pool was

The pool is Core Animation's accelerated-CG renderer, not a Glance leak:

```
CA::CG::Queue::batch_render_callback
  -> CA::CG::AccelQueue::flush_all_renderers
  -> CA::CG::AccelRenderer::acquire
  -> CA::OGL::new_metal_context
  -> -[AGXG16GFamilyDevice newCommandQueueWithDescriptor:]   (24 x 2 MB AGX pages)
```

`--ca-trace` reports every view in the window as layer-backed with an `NSViewBackingLayer`,
including all 82 `GlanceSettingsLabel`s and 35 `GlanceSettingsPanel`s. The decisive experiment
was to skip one custom drawing path at a time on the same release bundle and re-measure
`owned unmapped (graphics)` from `vmmap -summary` after the Memory pane had been open:

| variant (`--ca-exp=`) | first open | after 12 s on Memory | redraw |
|---|---:|---:|---:|
| baseline | 41.90 MB | 1.88 MB | 1.88 MB |
| `no-label-draw` (labels do not draw) | 41.90 MB | 1.88 MB | 1.88 MB |
| `no-bars` (bars do not draw) | 41.90 MB | 1.88 MB | 1.88 MB |
| `no-panels` (Panel `drawRect:` returns) | **0.00 MB** | **0.00 MB** | **0.00 MB** |

Labels and bars were still being redrawn in the `no-panels` run (draw counters: `Bar=66`,
`Label=36`), so the pool is specifically the **large `drawRect:` background fills** of the
`GlanceSettingsPanel` views: Core Animation rasterizes those layer contents through its
accelerated-CG Metal renderer. It self-releases about 10 s after the last such draw; a pane
switch or a 1 Hz text/value redraw re-arms it. The earlier "1 Hz labels keep the pool alive"
reading was a sampling artifact: the gate sampled ~4 s after the pane switch, before the
transient had released.

## Drawing re-architecture

- `GlanceSettingsPanel` (canvas, sidebar, cards, pills, tiles, chip fills, hairlines, the
  accent button background) no longer implements `drawRect:`. `wantsUpdateLayer` +
  `updateLayer` set `backgroundColor`, `cornerRadius`, `borderWidth` and `borderColor`; the
  sidebar's 1 pt trailing hairline is a separate layer-backed `Hairline` panel. The panel
  layers keep AppKit's own `NSViewBackingLayer` (no `setWantsLayer(true)`) so text keeps the
  audited subpixel-antialiasing path.
- `GlanceSettingsBar` (the footprint meter and five subsystem meters) is a track and a fill
  `CALayer` with `frame`/`cornerRadius`/`backgroundColor`; `set_fraction` and `set_role` are
  layer property updates and no-op when unchanged.
- `ThemedLabel::set_text`/`set_ink`, chip tone, ledger active row, bar role/fraction and the
  Memory refresh path all no-op on unchanged values.
- The telemetry response compares the **formatted** `MemoryPresentation` (0.1 MB, 0.01 %,
  file count, 0.1 % bar fraction) instead of raw bytes, and updates only the Memory pane. The
  `timerFired:` path no longer re-applies the whole window on every sample.
- The visible refresh cadence is **5 s** (`MEMORY_REFRESH_SECS`, #84 latency slice; it was 15 s).
A single displayed label change
  commits an AppKit window transaction measured at ~1–2 ms even in a minimal window, so a 1 Hz
  live readout costs ~0.7 % of a core before any panel draws. Switching to the Memory pane
  requests a full sample immediately (on the telemetry worker) and keeps the 2.5 s settle
  sample, so the number is fresh whenever the user looks at it; Refresh remains immediate.

## After (same gate, same Mac)

| metric | before (`7b2d1ba`) | after |
|---|---:|---:|
| First frame, whole-process footprint | 91.61 MB | **27.38 MB** |
| First frame, `owned unmapped (graphics)` | 49.9 MB (gate-mem3) | **0.00 MB** |
| Every post-first-frame `vmmap` sample (pane switches, Memory live, settled, close, warm cycles) | 1.88–49.9 MB | **0.00 MB** |
| Idle General, 30 s | 0.303–0.322 % | **0.009 %** |
| Idle Media, 30 s | 0.028–0.042 % | **0.005 %** |
| Idle Memory, 30 s (15 s heartbeat) | 0.918–1.259 % | **0.030 %** |
| Idle Memory, 30 s (5 s heartbeat) | — | **0.060 %** (main 0.043, telemetry 0.012) |
| — main thread | not measured | 0.021 % |
| — `glance-telemetry` | not measured | 0.006 % |
| Settings open, settled | 35.8–36.6 MB | **27.8 MB** |
| Close, 30 s | 26.8 MB | **23.4 MB** |
| Retained controllers / telemetry workers after close | 0 / 0 | 0 / 0 |

Raw gate log: `docs/gate-ca-final.txt`. A second run through `scripts/gate-settings.sh`
(no `--ca-trace`, same build) measured first frame 27.47 MB / 0.00 MB graphics, idle General
0.010 %, Media 0.004 %, Memory 0.027 %, open 28.08 MB, close 23.36 MB, graphics 0.00 MB at
every sample; only the pre-existing target 2/3 latency failures remained.

The gate now asserts:

- `graphics_checks` ≤ **2.0 MB** at every post-first-frame vmmap sample; `open_first_graphics_mb`
  is reported as evidence (0.00 MB here).
- Idle CPU ≤ **0.1 %** per pane over **30 s**, with the per-thread delta logged
  (`GATE idle ... threads=[...]`).

Remaining gate failures are the pre-existing latency slice (`target2/target3`: staged
`window`/`sidebar_header`/`order_front` over 4 ms, tab-switch visible 23 ms, open tick gap
39 ms). Target 5 and target 7 pass.

## Pixel identity

`settings-qa` captures (light/dark, 720×500 and 1100×760; Memory uses the deterministic
`evidence-memory-overbudget-720` 173.0 MB state) were captured from the baseline worktree and
the final build, then compared pixel by pixel:

| state | mean absolute diff (0–1) | changed pixels |
|---|---:|---:|
| light General 720×500 | 0.003161 | 3.05 % |
| light Media 720×500 | 0.002862 | 2.85 % |
| memory overbudget 720 | 0.004112 | 3.39 % |
| dark General 720×500 | 0.002993 | 3.01 % |
| dark Media 720×500 | 0.002753 | 2.82 % |
| dark Memory 720×500 | 0.006395 | 3.66 % |
| light General 1100×760 | 0.001896 | 1.85 % |
| light Memory 1100×760 | 0.004142 | 2.03 % |

All means are below the 0.01 contract. The residual differences are sub-pixel antialiasing on
glyph and 1 px panel/bar edges (the same build captured twice is bit-identical, 0.000000); 8×
crops of the title, body copy and card corners are visually identical, and no text, colour,
layout or control size moved. The Memory-pane rows also differ where live values or the
"Sampled just now" note changed between captures; the deterministic overbudget state removes
the footprint/peak difference but still samples CPU/open-files live.

## Reproduce

```bash
# gate numbers (release .dev.gate bundle, no real input)
./scripts/gate-settings.sh

# layer/draw report in the gate log (harnesses must use an isolated data root)
open -W -n --env "GLANCE_DATA_DIR=$(mktemp -d)" dist/GlanceGate.app \
  --args --glance-harness=gate-settings \
  --gate-out /tmp/glance-gate-settings.log --ca-trace
```

The `ca-probe` development harness used for the `--ca-exp` attribution table was removed with
the experiments; the shipped gate retains the layer/draw report and the graphics/CPU
assertions.
