# 11 — Cross-cutting performance and efficiency audit

Auditor scope: all crates' `src/` (systematically grepped, performance-relevant regions read in full), `Cargo.toml`, every crate `Cargo.toml`, `Cargo.lock`, `rust-toolchain.toml`, `scripts/bundle-macos.sh`, `README.md` certified numbers, `docs/gate-mem3-evidence.md`, `docs/memory-switch-attribution.txt`, `docs/gate-ca-evidence.md`, `docs/v133-perf-residuals.md`, `docs/settings-redesign-status.md`, issues #63 #64 #65 #67 #86, and the memory/perf commit history. Commit: `02629e6` (v1.3.3).

---

## 0. Executive summary

**Verdict.** The *event-driven* parts of Glance are genuinely good: media, audio activity, battery, display, full-screen and hover are push-based; Rune's timer model is one-shot deadlines, not polling; steady-state Rune frames allocate nothing; artwork and Shelf caches are explicitly byte-bounded; the Rune overlay is freed three seconds after collapse. But the product is **not efficient by construction**. Three structural choices dominate every number the user sees: (1) a Metal device and full Rune renderer are created **at launch**, before the user has ever hovered, driving the 66.6 MB startup spike; (2) a global **counting allocator and ~530 gate/QA hooks are compiled into and run inside the shipping binary**, taxing every allocation and freezing measurement artifacts into product behaviour; (3) the Settings window reaches its millisecond ceilings with **one OS thread per staged UI step** and a 24 ms delayed value apply, because a gate timer that no longer exists shaped the design; (4) while the notch is expanded, Rune **polls the pointer at 120 Hz** because a transparent full-canvas panel cannot hit-test per pixel. v1.4's native notch removes causes (1), (4) and most of the dependency weight; causes (2) and (3) will survive the port unless they are explicitly deleted.

- **Top finding:** Rune calls `prewarm_gpu()` unconditionally when the event loop starts (`rune/src/window/event_loop.rs:136`), Glance's overlay also asks to prewarm (`crates/glance-app/src/main.rs:2311`), and there is no opt-out. The 66.58 MB startup high-water is mostly a device the app does not need until first hover.
- **Second:** the global allocator is `procwatch::alloc::Counting::system()` in the shipped app (`main.rs:5`). Every `alloc`/`dealloc`/`realloc` performs 4–5 atomic read-modify-writes on shared cache lines (`procwatch/src/alloc.rs:85-155`). This exists only to populate one Settings readout.
- **Third:** 63 distinct `GLANCE_*` env reads and 531 `gate::`/`qa_`/`trace_mark`/`live_e2e` references live in product source; one of them (`gate::note_build_stage`) locks a mutex and appends to a process-lifetime `Vec` on every Settings stage even when the gate is off (`settings_window/gate.rs:397-401`).
- **Fourth:** every hover (throttled to 1/s) can spawn **two Perl processes** plus two drain threads and a 20 ms `try_wait` poll loop to ask "is browser media playing?" (`media_adapter.rs:258-345, 383-405, 937-969`). The "zero idle helper" claim is true; "zero helper work per hover" is not.
- **Fifth:** the long-session 50 MB floor is Metal-lifecycle malloc fragmentation, not Glance heap: DefaultMallocZone 77.7% fragmented, Malloc Small 33→39 MB in 20 min (#64). No allocator swap beat it; removing Metal (v1.4) is the only structural fix.
- **Sixth:** Settings' own idle-CPU budget is not met. The v1.3.3 release log reads General 0.014%, Media 0.064% (main 0.060%), Memory 0.117% (`tools/vsession/evidence/v133-release/gate.log:43-45`); the release note admits 0.18% on Memory (`CHANGELOG.md:60`). Gate-ca's stated per-pane ceiling is 0.1% (`docs/gate-ca-evidence.md:89`), and README's notch ceiling is 0.05%. The last quiet-host final gate was v1.3.2; v1.3.3 certified a different "hidden gate" tier that does not assert these numbers.
- **Seventh:** per-commit allocation churn is large and avoidable: `text()` takes `impl Into<String>` and allocates a `String` per text element per view rebuild (`rune/src/el.rs:102`); keys are `format!`-built per Shelf item and per calendar day (`glance-ui/src/shelf.rs:120-136`, `calendar_strip.rs:414,578-580`); `ThemedLabel::set_text` allocates a `String` just to compare (`views.rs:385-388`).
- **Eighth:** the app never observes system sleep/wake. `display_suspended` only means "no eligible display" (`glance-core/src/display.rs:387-411`); there is no `NSWorkspaceWillSleep`/`DidWake` handler anywhere. Timers, media clock and full-screen state simply survive across sleep and are re-evaluated late.
- **Ninth:** the binary is 26,234,320 B (`docs/settings-redesign-status.md:22`) — +3.95 MB (+17.7%) versus v1.3.2 solely because `panic = "unwind"` is required for `catch_unwind` around ObjC callbacks (`Cargo.toml:53-62`). Two complete generations of objc2 (0.5 from winit, 0.6 from Glance/Rune) are linked, plus 371 packages / 347 unique crates (24 duplicate copies).
- **Tenth:** while the notch is **expanded**, Rune runs a **120 Hz pointer poll** to flip `ignoresMouseEvents` as the cursor crosses hit regions (`rune/src/platform/macos/pointer.rs:126-157`, `overlay/any_host.rs:490-493`; `machine.rs:2197` sets `OverlayInput::Regions`). That is 120 main-thread wakes/s for as long as the notch is open, static or not. Issue #67 calls this out: "No pointer polling (the v1.3.0 final gate found Rune's 120 Hz poll)." The gate never measures expanded idle CPU. (Docs/code drift is F21.)

**The single highest-leverage change for this area is the v1.4 native notch.** It deletes the Metal device, wgpu/naga, winit, Rune's UI runtime and Rust text shaping from the process. That removes the startup spike, the hover 124–133 MB peak, the long-session malloc floor, ~67 of 347 crates, ~14–18 MB of binary and most of the clean-build time in one architectural move. Before v1.4 ships, four cheap changes recover most of the *avoidable* cost without an architecture rewrite: lazy GPU prewarm, no counting allocator in release, no thread-per-Settings-step, and no child-process probe per hover.

---

## 1. Map of the area

### 1.1 Process and control flow

```
AppKit / winit event loop (main thread)
│
├─ Rune runtime (overlay host + "rune present" worker thread)
│   ├─ view(): pure fn of NotchShellState → El tree, only on commit
│   ├─ poll(): NotchShellState::poll_timers, every frame + timer wake
│   ├─ spring/presentation: retained tree animates without view rebuild
│   └─ wgpu/Metal: device, surface, renderer, glyph/image atlases
│
├─ NotchMachine (glance-core, pure): platform events → Effects<PlatformCommand>
│   └─ PlatformCommand sink (main.rs:1546): overlay, calendar, shelf, media,
│      settings, pasteboard, share, config persistence
│
├─ Native observers (all push-based)
│   ├─ Global NSEvent mouse monitor (hover.rs)         — every mouse move
│   ├─ NSWorkspace active-space/app activation (fullscreen.rs)
│   ├─ NSApplicationDidChangeScreenParameters (display.rs)
│   ├─ IOPS power source + low-power-mode (battery.rs)
│   ├─ NSDistributedNotificationCenter Music/Spotify (media.rs)
│   ├─ CoreAudio HAL process list/IsRunningOutput (audio_activity.rs)
│   ├─ NSWorkspace … (no sleep/wake observer)
│   └─ Settings window: NSTimers + NSNotificationCenter (settings_window.rs)
│
├─ Lazy workers (blocking I/O only)
│   ├─ glance-media          AppleScript refresh / Spotify art
│   ├─ glance-media-adapter  browser/system helper supervisor
│   ├─ glance-telemetry      procwatch sample (Settings Memory only)
│   ├─ glance-shelf          QuickLook/bookmark work
│   ├─ glance-eventkit       EventKit store + week fetch
│   └─ transient: shelf-init, malloc-trim, paste/drop-image, recheck,
│      settings-prewarm, settings-delay (one per staged step), hover-log
│
└─ Child processes (only with browser/system media)
    ├─ perl mediaremote-adapter.pl (probe/stream)
    └─ perl parent-death watchdog
```

### 1.2 Threads (every one, with lifetime and idle behaviour)

| Thread | Created at | Lifetime | Idle cost | Evidence |
|---|---|---|---|---|
| main | process start | process | event loop `ControlFlow::Wait`; 0 timer wakes at rest | `rune/src/window/event_loop.rs:183` |
| `rune-gpu-prewarm` | **every launch**, unconditionally | until device+renderer warm; then slot waits | blocks on condvar; device retained by overlay | `rune/src/render/prewarm.rs:33-83`, `event_loop.rs:136` |
| `rune present` | per overlay host (prewarm/show) | until panel/surface dropped | condvar wait; wakes per presented frame only | `rune/src/frame/present_worker.rs:68` |
| `glance-media` | first Music/Spotify probe or notification | until shutdown; recreated after `shutdown()` | blocking `recv` | `media.rs:496-505` |
| `glance-media-adapter` | launch when Browser & System Media enabled | until shutdown | blocking `recv` | `media_adapter.rs:653-665` |
| adapter child + watchdog (2 `perl` processes) | each probe or helper start | probe ≤1.5 s; helper while audio | — (external) | `media_adapter.rs:258-345, 383-405` |
| `glance-telemetry` | Settings Memory open/first sample | until pane switch or close (joined) | blocking `recv` | `settings_window/telemetry.rs:43-73` |
| `glance-settings-prewarm` | **launch + 2 s** | ~one main-queue turn | sleep 2 s then exits | `settings_window.rs:4166-4179` |
| `glance-settings-fallback` | Settings open (AfterMenu) | 300 ms | sleep then exits | `settings_window.rs:3498-3510` |
| `glance-settings-activate-retry` | Settings open | 150 ms | sleep then exits | `settings_window.rs:2586-2600` |
| `glance-settings-delay` | **one per staged UI step** | 2–250 ms | sleep then exits | `settings_window.rs:1803-1831`; calls at 1019, 1202, 1309, 1322, 1380, 1382, 1429, 3273 |
| `glance-malloc-trim` | each trim burst | delay + one pressure-relief pass | sleep then exits | `memory.rs:322-362` |
| `glance-shelf-init` | launch if `shelf.json` exists | one read/validate | exits | `main.rs:1469-1486` |
| `glance-shelf` | first Shelf command | until adapter shutdown/close | blocking `recv` | `shelf.rs:511-523` |
| `glance-eventkit` | first Calendar use | until calendar shutdown | blocking `recv` | `calendar_worker.rs:643-655` |
| `glance-eventkit-recheck` | each trusted grant | one delay + message | exits | `calendar.rs:335-345` |
| `glance-drop-image` / `glance-paste-image` | per image | decode + cache write | exits | `drop.rs:248, 731` |
| `glance-hover-log` | first hover trace | process (bounded writes) | blocking `recv` | `hover_log.rs:53-66` |
| gate/QA/live-e2e threads | only with explicit flags | varies | not in product | `main.rs`, `live_e2e.rs` |

**Expected count at idle (no Settings, no media; INFERRED from the creation sites):** main + `rune present` (if overlay ever prewarmed; v1.3.3 prewarms at launch) + `glance-media-adapter` (default Browser & System Media on) + `rune-gpu-prewarm` transient. After a Settings open: plus nothing (worker joined), but AppKit caches remain. **At Settings open:** up to ~35–45 short-lived `glance-settings-delay` threads, one at a time, plus `glance-telemetry` while Memory is visible. **At hover with browser media enabled:** 2 child processes + 2 drain threads for each probe.

### 1.3 Timers, display links and periodic work

| Source | Period | State where armed | What it does | Idle? |
|---|---|---|---|---|
| `TimerKind::DeepDormant` | 60 s one-shot | WarmDormant | park GPU, trim | one wake |
| `TimerKind::GpuRelease` | 3 s one-shot | WarmDormant | drop overlay device | one wake |
| `HoverEnter` / `SyntheticHoverEnter` | 100/120 ms one-shot | pointer in band | expand | only on pointer |
| `HoverLeave` | 300 ms one-shot | expanded | collapse grace | only on pointer |
| `MediaPauseIdleGrace` | 5 s one-shot | paused media | back to dormant | one wake |
| `BatteryAlertDismiss` | 3 s one-shot | battery alert | dismiss | one wake |
| `CalendarMidnightRollover` | next midnight, one-shot | calendar loaded | refresh week | 1/day |
| `PreviewToggle` | preview duration, one-shot | Settings Preview | collapse notch | user-triggered |
| Rune spectrum tick | 1/30 s, 1.8 s burst | compact playing, **Rune fallback only** | 3 live uniform writes | 54 wakes per track change; native compact suppresses it (`notch_shell.rs:1027-1043`) |
| Native compact label | 1 s one-shot, self-rearming | compact media visible | swap pre-rendered glyph slots | **1 wake/s while playing** (`media_time.rs:922-951`) |
| Native expanded seek | 1 s one-shot via `poll_timers` | expanded, playing | AppKit label update | 1 wake/s while expanded |
| Settings heartbeat | 5 s one-shot | Settings Memory visible **and active** | light procwatch sample + changed labels | 0.2 wake/s (`settings.rs:89,1258`) |
| Settings `memoryRefresh` | 0.2 s one-shot | after specific Memory actions | one apply | one wake |
| Preview timers | duration / +0.25 s | Preview | stop animation, re-key | user-triggered |
| Helper memory refresh | 5 s | helper active (audio playing) | `proc_pid_rusage` on helper | only while playing (`media_adapter.rs:46`) |
| Full-screen monitor | event only | always | full window-list/space scan per app activation | per activation |
| Global mouse monitor | event only | dormant/compact | filter one mouse sample | **per mouse move system-wide** |
| **Rune `Regions` pointer poll** | **8.33 ms (120 Hz)** | **expanded** (hit regions non-empty) | sample `NSEvent::mouseLocation`, hit-test, toggle `ignoresMouseEvents` | **yes — 120 wakes/s while expanded** (`rune/pointer.rs:129-157`) |
| Rune `poll` | every frame while visible/animating | shown | traverse 9 timer slots, presentation | no view rebuild unless changed |

**Idle wake budget (stationary pointer, no media):** 0 timer wakes/s in Deep/Warm Dormant, because `enter_deep_dormant` calls `cancel_all_timers` (`machine.rs:2329-2350`). Warm has exactly two one-shots (3 s GPU release, 60 s deep park), then zero. Compact static has zero. Compact playing has 1/s (native label). **Expanded has 120/s: Rune's `Regions` pointer poll** (`rune/pointer.rs:129-157`), independent of media; the native seek adds 1/s while playing. Settings General/Media has zero after the open settles; Settings Memory has 0.2/s. So the honest budget is 0 dormant, 1 compact playing, **120 expanded**. **Second caveat:** "0 wakes/s" is only true with a stationary cursor; the global `NSEvent` monitor is a process wake for every `MouseMoved` anywhere in the session (`hover.rs:546-551`), and every such wake is counted by the kernel as an idle wakeup.

### 1.4 Measurement code in the product

- `#[global_allocator] static ALLOC: procwatch::alloc::Counting = Counting::system()` — `main.rs:5`; no feature gate.
- 63 distinct `GLANCE_*` environment reads in product source (`rg -o 'var(?:_os)?\("GLANCE_[A-Z0-9_]+"\)' crates/*/src | sort -u | wc -l` → 62 literals + `GLANCE_DATA_DIR` via `DATA_DIR_ENV`), e.g. gate names, soak knobs, Settings QA, wake trace, hidden-tier switches.
- 531 references to `gate::`, `qa_`, `trace_mark`, `live_e2e`, `harness_active`, `GLANCE_RELEASE_GATE`, `GateMode` (246 app + 285 macOS + 7 core via `rg -c`).
- Entire modules that are measurement, not product: `settings_window/gate.rs` 740 lines, `glance-app/src/live_e2e.rs` 1393, `glance-core/src/telemetry.rs` 850 (gate models), `settings_window/telemetry.rs` 109. Harness-only functions in `main.rs` (probes, soak, release gate, gate-settings, focus A/B, close-memory, shell probe) are ~3,500 lines.
- `gate::note_build_stage` runs unconditionally on every Settings build/layout/display step: `if let Ok(mut stages) = BUILD_STAGES.lock() { stages.push(..) }` (`gate.rs:397-401`), called from `settings_window.rs:992, 1073, 1146, 1165, 1169, 1289, 1364, 1515`.
- `BUILD_STAGES`, `TRACE_MARKS`, `TICK_EVENTS`, `MOVE_SAMPLES` are process-lifetime `Mutex<Vec<…>>` (`gate.rs:33-40`) with no product-path clearing.

---

## 2. Findings

Evidence labels: **MEASURED** = a command/count or a quoted repo measurement shown here; **READ** = the cited code says so; **INFERRED** = a reasoned conclusion from read code plus measurements; **SPECULATIVE** = plausible but unverified. Rune paths are from the pinned checkout `81a4765` (`~/.cargo/git/checkouts/rune-bbfe5f2e091d7bf2/81a4765/`).

### 11-F1 — A Metal device and full Rune renderer are created at every launch, before the first hover. **P1**

**Evidence.**
- `rune/src/window/event_loop.rs:136` calls `crate::render::prewarm_gpu()` unconditionally in `run_configured`, on every platform launch, before the factory/window exists.
- `rune/src/render/device.rs:654-656` starts a `rune-gpu-prewarm` thread that creates `Gpu::try_for_display` + `Renderer::try_new_warm`, loading the precompiled metallib and compiling pipelines (`prewarm.rs:33-83`).
- Glance additionally asks the overlay to prewarm: `OverlayOptions { prewarm: !initially_suspended, .. }` (`crates/glance-app/src/main.rs:2311`), so the prewarmed device is retained, not discarded.
- There is no `App`/`RunOptions`/env opt-out. `prewarm_gpu()` is the only entry point; `discard_prewarm()` only drops a device nobody took.
- Certified startup high-water 66.58 MB settling to 12.16 MB (`README.md:62`); README itself attributes it to "one-time Metal/AGX shader, archive and drawable pools" (`README.md:262`); issue #67 attributes the 71 MB peak to "the same first-device cost."
- `docs/gate-mem3-evidence.md:34-48` proves the *Settings* first open's 49.9 MB pool is CA, not Rune, but the notch's startup pool is a separate, earlier cost.

**Bug class / history.** Eager initialization at process start; user-visible memory spike in Activity Monitor on login/launch. #63 fixed the *post-collapse* device lifetime but deliberately left the launch device; #67 lists the startup peak as a v1.4 driver.

**Root design cause.** GPU lifetime is owned by the runtime's process lifecycle, not by the visible surface. `prewarm_gpu` assumes "a window will open"; Glance's product is a hidden overlay that may not open for hours. The API has no lazy mode.

**Blast radius.** Every launch: ~40–55 MB transient footprint, tens to hundreds of ms of CPU on the prewarm thread, Metal archive parse (~23k small allocations, per #64), and first-window AppKit caches. It is the largest single avoidable number in the product and it recurs at every login.

**Target design.**
```rust
// Rune fork: make prewarm a policy, not a fact.
pub enum GpuPrewarm { Eager, OnFirstShow, Off }
RunOptions { gpu_prewarm: GpuPrewarm::OnFirstShow, .. }
```
`run_configured` starts the prewarm thread only for `Eager`; `OverlayHandle::prewarm()`/`show()` starts it for `OnFirstShow` and the first frame waits on the same slot. Glance passes `OnFirstShow` and leaves the overlay `prewarm(false)` at startup; the existing `PrewarmOverlay` command during the 100 ms hover delay already creates the device on first hover (#63 measured 118 fps with this path).

Do **not** simply set `prewarm:false` today: Rune's unconditional thread would still create and discard a device, so the spike remains. This needs the Rune fork change (or an env `RUNE_NO_PREWARM` that skips the thread).

**Estimated effect.** Startup high-water 66.6 → ~22–26 MB (base 12 MB + first AppKit window caches 8–10 MB + overlay shell), i.e. **−40 to −44 MB**. Deep dormant unchanged. First-ever hover adds one-time device/shader creation behind the 100 ms delay; #63 already shows the released path pacing at p50 8.34 ms/p95 9.42 ms once warm. The second and later hovers are unchanged.

**Migration risk.** Low. One Rune API addition and one Glance option. Rollback is setting `GpuPrewarm::Eager`. The gate must add a "no hover" startup peak assertion and a first-hover latency floor.

**Verify.** `GATE_STARTUP_PEAK` sampled from launch with no pointer movement; target ≤28 MB. `GATE_REVEAL_LATENCY` first hover (cold) vs subsequent; accept a one-time ≤250 ms cold reveal if p95 warm stays ≤16 ms extra.

---

### 11-F2 — The shipped binary runs a counting allocator and ~530 measurement hooks; test instrumentation is product architecture. **P1**

**Evidence.**
- `main.rs:5`: `#[global_allocator] static ALLOC: procwatch::alloc::Counting = procwatch::alloc::Counting::system();` — no `cfg`.
- `procwatch/src/alloc.rs:85-155`: every `alloc`/`alloc_zeroed`/`dealloc`/`realloc` does `ALLOCS.fetch_add`, thread-local `Cell` writes, `LIVE.fetch_add`, a relaxed `PEAK` load and possible `fetch_max`, `LARGEST`, and `TAG_NET[tag].fetch_add`. That is 4–5 atomic RMWs per allocation on shared cache lines, from every thread (main, Rune prewarm/present, media, telemetry).
- `procwatch`'s own docs show the allocator under `#[cfg(debug_assertions)]` (`alloc.rs:4-8`), i.e. the intended use is a measuring build.
- 531 gate/QA references and 63 `GLANCE_*` env reads in product source (see §1.4).
- `gate::note_build_stage` locks and pushes on every Settings stage even when `ARMED == false` (`gate.rs:397-401`), unlike `trace_mark`, which early-returns (`gate.rs:416-419`).
- Issue #86: "Hidden-mode harness cost: the hidden-level enforcer and in-process hooks add ~14 MB and measurable CPU to the test app (memory is certified visibly for this reason)." The measurement apparatus is itself a major memory consumer.
- v1.3.3 could not run the quiet-host final gate; certification moved to a hidden-gate tier with "expected canaries only" (`README.md:64`).

**Bug class / history.** Mixed test and product code; measurement-driven design. REG-138 already records a related failure: Settings memory was certified in background mode while real use measured 33–35 MB (`docs/regressions.md:132`). The deeper cause is that the same binary contains both the product and the apparatus, so "the tested code is the shipped code" is true only by accident and at full runtime cost.

**Root design cause.** `procwatch` gauges and gate models live in `glance-core`, the allocator lives in `glance-app`, and the gate lives in `glance-macos::settings_window`. There is no `qa` feature and no separate harness crate, so every hook is linked and every input branch is evaluated in production.

**Blast radius.** Every allocation in the process; every Settings stage; binary size; clean build time; and the ability to certify memory honestly (the harness itself changes the number).

**Target design.**
```toml
[features]
qa = ["procwatch/release-gauges", "dep:glance-qa"]
```
- Product build: `System` allocator; no `gate` module; no `live_e2e`; no `GLANCE_*` reads; no `qa_*` entry points. Unaccounted memory is computed from `malloc_zone_statistics` (already available in `glance-macos/src/memory.rs:298-313`) instead of a global counter.
- QA build: `glance-qa` crate (or a `cfg(feature="qa")` module) owns the allocator, the trace ring, the peak sampler, the synthetic input and the harness threads. It exposes a small `Probe` trait the product calls at *named* boundaries (open, switch, first frame) — compile-time erased in product.
- Trace marks become `os_signpost` events (near-zero when not sampled) rather than a `Mutex<Vec>` behind an atomic.

**Estimated effect.** Remove 4–5 atomics per allocation (startup, artwork, Rune commits, Settings builds). Reduce binary by an estimated 0.3–0.8 MB (strings, panic formatting, gate code) and build time by one small crate's worth. Eliminate the unbounded `BUILD_STAGES` growth and the hidden-harness +14 MB distortion. This does not change product behaviour, which is the point.

**Migration risk.** Medium: the Settings Memory page currently shows "heap live" and "unaccounted" from the counter. Replace with malloc-zone `size_in_use`/`size_allocated` (the gate already reads them) and keep the same labels. The QA build must remain byte-identical to product for all non-QA code; add an object-code hash check to the gate.

**Verify.** `thread_allocations()` is unavailable in product; the QA build asserts steady-state Rune frames allocate 0 and per-reveal allocations stay under a budget. Product gate asserts binary size and absence of `GLANCE_` strings (`strings Glance | grep GLANCE_` → 0). Startup/reveal timings unchanged or better.

---

### 11-F3 — Settings reaches its latency ceilings with one OS thread per staged step and a 24 ms delayed value apply; the gate timer that justified it is gone. **P1**

**Evidence.**
- `schedule_selector_after` sleeps on a **new thread** and then posts the selector to the main queue (`settings_window.rs:1803-1831`). Its comment says: "A main-run-loop `afterDelay:` timer coalesces with the gate's 1 ms tick and looks like a 20 ms main-thread block."
- The 1 ms gate tick no longer exists: `gate.rs:88-90` says "The former 1 ms NSTimer tick is gone: its 8/9 ms 'gaps' were timer phase, not main-thread work. Frame cadence comes from the CADisplayLink."
- Call sites and delays: prebuild pane 20 ms (1019), layout pane 5 ms (1202), predisplay card 2 ms (1309), input-yield retry 250 ms (1322), predisplay finish 2 ms (1380/1382), next pane 20 ms (1429), post-switch apply **24 ms** (3273). A full open runs roughly 3 prebuild + 15 layout + 3 predisplay + 14–18 card/finish + 1 post-switch steps, i.e. **~35–45 thread spawns**, each with a default 512 KiB stack reservation.
- `post_switch_apply` (1546-1594) is the only place the new pane's values are applied; until it runs, the newly visible pane shows the previous values. The gate accepts "visible" before the values are current.
- The docs confirm the rationale: "stages are scheduled with `performSelector:` timers, not back-to-back main-queue blocks, so the 1 ms tick is not starved" (`docs/settings-redesign-status.md:392-394`) — written when the tick existed.

**Bug class / history.** Measurement artifact frozen into product architecture; hand-maintained timing chain. Every Settings latency fix in the log (`a709d32`, `39a1d59`, `cf6cba8`, `33e56a6`, `a4172c8`, `fa3fb6e`, `dc040c7`) touches this staged machine.

**Root design cause.** The gate measured main-thread blocks with a periodic tick; a timer that fired during the tick looked like a product stall. Instead of fixing the measurement (which was later done — the tick was removed and replaced by CADisplayLink), the product was changed to pace itself on background threads. Nobody removed the workaround.

**Blast radius.** Every Settings open: ~35–45 threads created/destroyed, ~35–45 sleeps, as many main-queue hops, scheduling jitter, and a visible 24 ms stale-value window. The approach also makes the open path impossible to reason about: the order of stages is implicit in sleep durations.

**Target design.** One `SettingsBuild` state machine on the main run loop, with **one** `NSTimer`/`CFRunLoopTimer` armed at the next due step (or a `CADisplayLink` for display-synchronised stages). Each step returns the next delay; no thread, no sleep, no cross-thread hop. For values:
- Keep each hidden pane's labels current on model changes in idle turns (they are already built), with a per-pane dirty bit; the switch is then a visibility change with **already-current** values.
- If the first display of a pane is genuinely expensive, show a skeleton for one frame (structural) rather than stale values (incorrect).
- Delete `schedule_selector_after` entirely; delete `postSwitchApply`/`pending_switch`; keep `PREDISPLAY_INPUT` input-yield by checking before each queued step.

**Estimated effect.** ~35–45 thread creations → 0 per open. Thread creation + join/scheduling ~50–150 µs each, so ~2–7 ms of CPU and ~40 × 512 KiB of virtual address space churn per open; more importantly, jitter and a class of ordering bugs disappears. The 24 ms stale window goes to 0. Latency should be equal or better because a main-queue timer no longer competes with a background thread wake.

**Migration risk.** Medium: this is the Settings latency path that took dozens of commits to tune. Keep the same stage boundaries and gate numbers; replace only the scheduling primitive. Roll back by re-enabling the thread helper behind a debug flag for one release.

**Verify.** Gate logs `thread_count` before/after open (expect +0 beyond AppKit/Rune); `GATE switch` values are current at first visible frame; existing 4/8 ms stage ceilings still pass; no `glance-settings-delay` thread names in `sample`.

---

### 11-F4 — Settings idle CPU exceeds the written ceiling, and v1.3.3 stopped certifying the ceiling. **P1**

**Evidence.**
- `tools/vsession/evidence/v133-release/gate.log:43-45`:
  - `pane=0 cpu_pct=0.014` (main 0.009)
  - `pane=1 cpu_pct=0.064` (main 0.060)
  - `pane=2 cpu_pct=0.117` (main 0.091, `glance-telemetry` 0.020)
- `CHANGELOG.md:60`: "the Memory page idles at 0.18 % CPU. Tracked in #86."
- `docs/gate-ca-evidence.md:73-75` measures 0.009 / 0.005 / 0.030% after the layer-only redesign, and line 89 sets "Idle CPU ≤ 0.1% per pane over 30 s."
- README's notch ceiling is `< 0.05%` (`README.md:48-49`), and the release line says "Ceilings are unchanged from v1.3.2" (`README.md:64`).
- v1.3.3's "final gate" is `hidden gate PASS (expected canaries only)` with no quiet-host `--final` run; the evidence directory says `verify-release-gate.sh --final --hidden` exited 65 ("calibration required") (`tools/vsession/evidence/v133-final/README.md`).
- The Memory page runs a 5 s heartbeat (`settings.rs:89`) that was 15 s in v1.3.2 (`docs/settings-redesign-status.md:456`); each sample that changes a displayed value commits an AppKit transaction (~1–2 ms minimum, per `docs/gate-ca-evidence.md:57-58`).
- `docs/memory-switch-attribution.txt:29-37`: handler 0–1 ms, commit 2–16 ms, but two signposts show `delta_us=63343` (63 ms) when `presampled=false`, i.e. a first switch that lands before the pre-display chain finishes. The cost is the commit/layout, not the handler.

**Bug class / history.** Performance regression hidden by a change in certification method; a live readout whose cost was traded for freshness without renegotiating the budget. REG-075 already records the 1 Hz full-snapshot variant costing ~1.2% (`docs/regressions.md:81`).

**Root design cause.** The idle-CPU budget is per *pane* and per *state*, but the product has no runtime notion of "this pane is allowed to do periodic work". The 5 s heartbeat is a product decision (freshness) and the ceiling is a marketing number; they were never reconciled. The certification harness then changed tiers rather than fail.

**Blast radius.** ~0.06–0.18% of one core while Settings sits open on Memory (and 0.06% on Media, likely a hidden native media tick — see F19). Tiny in absolute terms, but it is 2–3.6× the stated ceiling and it means the "zero-tick idle CPU" claim is not true with Settings open.

**Target design.**
- A per-state efficiency budget table in code (see §7.1) with separate entries for "notch dormant/compact/expanded", "Settings General/Media", "Settings Memory live". The Memory live readout gets its own explicit budget (e.g. 0.15%) instead of inheriting the notch's 0.05%.
- Update only values that changed (already done) **and** avoid a CA transaction when only the "Sampled just now" note changes; that note can be a layer property, not a text redraw.
- Default the heartbeat to 10 s, and sample immediately on entry/Refresh; 5 s buys little perceived freshness for a memory number.
- Gate the idle measurement per pane with a fixed 30 s window and fail the release if the approved number is exceeded; never silently switch tiers.

**Estimated effect.** Memory pane 0.117 → 0.04–0.06% at 10 s; Media 0.064 → ~0.005% by stopping the hidden native tick (F19). Settings memory unchanged.

**Migration risk.** Low. The gate must keep the 30 s idle stage; the user may prefer 5 s freshness (open question).

**Verify.** `GATE idle pane=N` for all three panes with media paused and playing; compare against the budget table, not a single global number.

---

### 11-F5 — Browser/System Media probing spawns two child processes and a 20 ms poll loop on hover. **P1**

**Evidence.**
- `Machine` emits `ProbeMediaNowPlaying` on pointer-wake arm (`machine.rs:1103`) and on expand (`machine.rs:2204`).
- `SystemMediaSupervisor::probe_now_playing` sends `Msg::ProbeNowPlaying` (`media_adapter.rs:735-740`); the supervisor handles it in Idle by calling `probe_session` (`829-832`), which runs `probe_now_playing_with_timeout` synchronously on the supervisor thread (`937-969`).
- `probe_now_playing_with_timeout` → `run_with_timeout` spawns `/usr/bin/perl mediaremote-adapter.pl` (`258-275`) **and** `spawn_parent_death_watchdog` spawns a second `/usr/bin/perl` (`383-405`), then polls `child.try_wait()` every 20 ms until the 1.5 s timeout (`320-335`).
- Throttled only to 1 s (`PROBE_THROTTLE`, `media_adapter.rs:60`); a hover every few seconds therefore spawns 2–4 processes every few seconds when Browser & System Media is on (default).
- README claims the helper "never exists at launch or at idle" (`README.md:38`) — true for the long-lived helper, false for the short-lived probe, which is not mentioned.

**Bug class / history.** A polling process used where an in-process push/callback API exists; the "no helper" claim counts only the long-lived helper. Related: #64's allocation churn and the media adapter startup probe (REG-096: idle CPU sampled during the adapter startup probe, `docs/regressions.md:94`).

**Root design cause.** The MediaRemote private API is already `dlopen`ed for transport (`media.rs:230-312`) but not for `MRMediaRemoteGetNowPlayingInfo`; the adapter is used for all reads because it was the first working path. The supervisor has no notion of "probe on expand only, reuse the last result".

**Blast radius.** Every hover/wake with no active helper: two `perl` process spawns, two framework loads, 2 drain threads, up to 75 `try_wait` wakes, and short-lived RSS in the helper. On a hover-heavy day this is hundreds of processes and a noticeable energy cost that no Glance metric captures.

**Target design.**
- Add an in-process `MRMediaRemoteGetNowPlayingInfo` callback path in `glance-macos` (the framework is already loaded). Use it for the hover probe and for position refresh; keep the helper only for the stream that provides browser-specific fields the private API does not.
- Probe on **expand**, not on pointer-wake/arm; the notch is not visible during hover delay, so the probe has no user-visible deadline.
- Reuse the last snapshot for 5 s; only probe on expand if the last snapshot is older than 5 s and no stream is active.
- If the helper must stay, replace the 20 ms `try_wait` loop with a blocking `wait` guarded by the hard timeout (a helper thread per probe is already spawned for drains; one more condition variable is cheaper than 75 wakes).

**Estimated effect.** 2 child processes + 2 threads + ~75 wakes per hover → 0 in the common case; one process only when audio is actually playing. Hover expand latency unchanged (probe is off the UI thread). Energy down proportionally to hover count.

**Migration risk.** Medium: the private MediaRemote read path must be validated against the adapter for browser titles/positions; keep the adapter as fallback behind a flag for one release.

**Verify.** Gate counts child PIDs during a 60 s hover loop (`proc_listchildpids`), asserts 0 while no audio, ≤1 while audio; `GATE idle media=` CPU unchanged; a matrix comparing in-process vs adapter snapshots for Music/Spotify/Chrome/Safari.

---

### 11-F6 — Long-session memory is a Metal-lifecycle malloc fragmentation floor, not Glance heap. **P1**

**Evidence.**
- README: "Malloc Small grows 33 → 39 MB in 20 minutes and the process settles at 50.05 MB with 77.7% DefaultMallocZone fragmentation. No allocator change was kept (mimalloc, GPU retention, extra pressure relief)." (`README.md:68`, `264`).
- Issue #64: user's live v1.3.0 settled 56 MB with Malloc Small 43 MB dirty; DefaultMallocZone 74.7 MB virtual / 39.1 MB dirty / 17.3 MB allocated / 24.5 MB free (59% fragmentation); earlier sessions 20 → 30 → 39 MB dirty.
- Issue #67: "Recreating the Metal device after each collapse (#63) re-parses Metal's binary archive (~23k small allocations), fragmenting the default malloc zone."
- `MallocSpaceEfficient=1` is shipped via `LSEnvironment` (`scripts/bundle-macos.sh:38-40`), and `request_malloc_trim` calls `malloc_zone_pressure_relief` (`memory.rs:286-292`), but the floor remains.
- `docs/gate-mem3-evidence.md:64-70` shows the *retained* set is Metal/AppKit type metadata, not Settings views/controllers.

**Bug class / history.** Allocator/free-list fragmentation caused by a create/destroy cycle of a large native subsystem; the measured "leak" is free-but-unreturnable pages. It is deterministic and structural, not a Glance object leak.

**Root design cause.** The app owns a Metal device in-process and destroys it on a 3 s timer, then recreates it on the next hover. Apple's Metal archive/pipeline loader allocates tens of thousands of small objects per device; the default zone cannot coalesce them back to the OS. Every allocator swap moves the fragmentation rather than removing the churn.

**Blast radius.** All users after ~20 minutes of realistic use: idle 45–76 MB instead of 12–22 MB, growing with use. This is the number the user sees and complains about; it dwarfs the 12 vs 14 MB deep-dormant difference the team optimizes.

**Target design.** The only structural fix is to stop creating/destroying a Metal device in-process: v1.4's Core Animation notch. Interim options, in order:
1. **Keep the device warm for the session** after first use (drop only on Force Deep Dormant/quit). It owns the ~26 MB AGX pool again, so idle footprint returns to the pre-#63 18.7 MB (not ~40 MB), but the device churn stops; likely a net win over a 50–76 MB drifting floor. Measure 1 h.
2. **Drop the device only on real memory pressure** (`DISPATCH_SOURCE_TYPE_MEMORYPRESSURE`) rather than a 3 s timer.
3. Do not re-parse the archive on every device: ask Metal to cache the binary archive to disk once, if the fork's API allows it; this is speculative and must be measured.
No global allocator can fix (1)–(3); it only relocates the free lists.

**Estimated effect.** Remove Metal: long-session floor 50 → 25–30 MB, no drift. Keep-device interim: idle 14.8 → ~18.7 MB but flat, replacing a 50–76 MB drifting floor; this is a memory-vs-churn trade the user should decide.

**Migration risk.** v1.4 is the clean path. The interim changes the "idle compact" promise; gate ceilings must be renegotiated with the user.

**Verify.** 20-minute soak with 10 cycles, per-cycle `malloc_zone_statistics` (allocated vs dirty) and `footprint`; assert no upward slope after cycle 3, not just an absolute ceiling.

---

### 11-F7 — Dependency and binary weight: 371 packages, two objc2 generations, and a 26.2 MB binary that is mostly framework. **P2**

**Evidence (MEASURED).**
- `Cargo.lock`: 371 package entries, 347 unique names, 21 duplicated names / 24 extra copies. `hashbrown` ×3, `redox_syscall` ×3, `windows-sys` ×3, `syn` ×2, `bitflags` ×2, **`objc2` 0.5.3 + 0.6.5**, `objc2-app-kit` 0.2.2 + 0.3.2, `objc2-foundation` 0.2.2 + 0.3.2, `objc2-metal` 0.2.2 + 0.3.2, `objc2-quartz-core` 0.2.2 + 0.3.2, `block2` 0.5.1 + 0.6.2.
- The 0.5 side comes from `winit 0.30.13` (`Cargo.lock` dependency edges); Glance and Rune use 0.6. Two full Objective-C binding generations are linked and compiled.
- Dependency clusters by unique name: Rune 13, GPU (`wgpu*`, `naga*`, `ash`, `spirv`, `gpu-allocator`, `renderdoc-sys`) 14, windowing (`winit`, `wayland*`, `x11*`, `sctk*`, `calloop`, `smithay*`, `raw-window-handle`) 26, text (`parley*`, `fontique`, `harfrust`, `swash`, `skrifa`, `read-fonts`, `font-types`, ICU segmenter) 14, Apple FFI 35, image/codec 20, Windows/Android 29. Most Windows/Android/windowing crates are target-gated and not compiled on macOS, but they remain in the lock and in `cargo fetch`/audit surface.
- Source weight: Rune `rune` 380,020 lines, `rune-text` 37,186, `rune-media` 22,129, `rune-image` 11,763, `rune-gpu` 11,019, plus vendored `naga` 119,064, `winit` 60,736, `wgpu-hal` 56,573. Glance product is 59,580 lines total. The clean build compiles ~2× more foreign code than Glance's own.
- Binary: 26,234,320 B (v1.3.3) vs 22,287,856 B (v1.3.2) — **+3,946,464 B (+3.76 MiB, +17.71%) solely from `panic = "unwind"`** (`docs/settings-redesign-status.md:22`, `Cargo.toml:58-62`).
- Release profile: `opt-level=3`, `lto="thin"`, `codegen-units=1`, `strip="symbols"`, `panic="unwind"` (`Cargo.toml:53-62`). `rune` is built with `default-features = false, features = ["metal-backend"]`, so embedded fonts (1.25 MB), accessibility, D-Bus, Ogg, SVG and Rune tooling are excluded — good.
- The DMG is 11 MB, so download size is fine; the installed binary is the cost.

**Bug class / history.** Dependency drag and duplicated runtime generations; build-time cost. The objc2 split is a direct consequence of keeping winit for a notch app that needs one borderless panel.

**Root design cause.** The product ships an entire cross-platform UI framework (wgpu + winit + Taffy + Parley + Rune) to draw a 680×220 panel. v1.4 removes it; until then, every build pays for portability Glance never uses.

**Blast radius.** ~14–18 MB of binary, most of the clean-build time, two ObjC binding generations, and a large unsafe/FFI surface (609 `unsafe` occurrences in `glance-macos` alone).

**Target design.**
- v1.4: delete `glance-ui`, `rune*`, `wgpu*`, `naga*`, `winit`, `parley*`, `harfrust`, `swash`, `skrifa`, `taffy`; keep `glance-core`, `glance-macos`, `procwatch` (telemetry only). Estimate **347 → ~90–120 unique crates**, binary 26.2 → **8–12 MB**, clean build −60 to −75%.
- Interim 1.3.x: update the Rune `winit` fork to objc2 0.6, or vendor a minimal macOS-only winit feature set, to remove the duplicate 0.5 family. This is a fork-sized change; weigh against v1.4 timing.
- Reconsider `lto="fat"` and `panic=abort`: fat LTO may shave 5–10% at the cost of build time; abort saves 3.95 MB but makes every `catch_unwind` guard inert (`Cargo.toml:58-61`). If panic freedom can be made structural (no `unwrap`/indexing panics in product paths), abort is a 15% binary win. Do not do this casually; it trades a safety net for size.

**Estimated effect.** v1.4: −14 to −18 MB binary, −60 to −75% clean build, −67 crates. Interim objc2 unification: −0.5 to −1.5 MB, −1–2 min build (estimate).

**Migration risk.** v1.4 is already planned with rollback. The objc2 bump in winit is risky (winit's macOS backend is large); do it only if v1.4 slips.

**Verify.** `cargo tree --offline -e normal -p glance-app | wc -l`, `stat -f%z` on the binary, and a clean-build stopwatch in CI; assert a budget, not just record it.

---

### 11-F8 — Per-commit view rebuilds allocate thousands of objects; static text and keys are rebuilt as `String`s. **P2**

**Evidence.**
- `rune/src/el.rs:102`: `pub fn text(content: impl Into<String>)` — every `text("literal")` allocates a `String` (plus a `SharedBox<TextSpec>`). Glance's UI has 64 `text(` call sites; the expanded Home/Shelf paths mount 50–80 text elements, many inside per-day/per-item loops (`glance-ui/src/calendar_strip.rs`, `shelf.rs`).
- Keys are `format!`-built per commit: `shelf-item-{id}`, `shelf-thumb-{id}`, `shelf-item-name-{id}`, `shelf-item-detail-{id}` (`glance-ui/src/shelf.rs:120-136`); `calendar-day-{index}`, `calendar-item-{}`, `calendar-time-{}`, `calendar-title-{}` (`calendar_strip.rs:414, 578-580`); `music-spectrum-bar-{idx}` (`music.rs:576`). A 16-item Shelf page plus 7 calendar days is >100 formatted keys per commit.
- `ThemedLabel::set_text` allocates `self.stringValue().to_string()` on every call just to compare, then `NSString::from_str(value)` if changed (`settings_window/views.rs:385-388`).
- `apply_snapshot` clones display labels into a `Vec<String>` on every call (`settings_window.rs:2862-2866`), and is called from every resize, appearance change, reduce-motion change and key-become (`2908, 2954, 3394-3434`).
- Rune's own benchmarks show the scale: 45,657 allocator calls / 30 MB for a `stack` commit, 21,198 / 12 MB for `md-resize`, 2,641 view allocations for `md-same` (`rune/research/31-layout-text-cost.md:127-142`). Glance's notch is simpler, but the same `flatten`/`El::child`/key/text allocation pattern applies per commit.
- The `Counting` allocator (F2) multiplies each allocation by 4–5 atomics.

**Bug class / history.** Per-reveal allocation churn; part of #64's approach 3 ("reduce per-frame/per-reveal allocation churn in Rune/Glance (reuse buffers, avoid rebuilding text layout/vectors)"), never completed.

**Root design cause.** Immediate-mode `view()` with owned strings and formatted keys; no static-text path and no key interning. Rune caches shaped layouts by hash, but the `String` must be allocated to compute the hash. The Settings side uses AppKit objects but still allocates for comparisons.

**Blast radius.** Every hover/expand/tab switch/Shelf selection: 1,000–3,000 allocations per commit, 10–50k per interaction sequence. At 120 Hz animation the view is not rebuilt (Rune animates the retained tree), so this is per *commit*, not per frame — but it is still the churn that seeds malloc fragmentation and makes each interaction more expensive than it needs to be.

**Target design.**
- `text_static(&'static str)` / `El::set_content_static` that stores a `Cow<'static, str>` in `TextSpec` and hashes without allocating. Glance's literals become zero-alloc.
- Key interning: `Key::Static(&'static str)` and `Key::Parts(&'static str, u64)`; item/day keys use the numeric id, not `format!`.
- `ThemedLabel::set_text` compares with `isEqualToString:` against a cached `NSString` (or compares the `&str` to the existing `stringValue().UTF8String` without allocating).
- `apply_snapshot` borrows `&[String]` or iterates the options directly; no `Vec<String>` per call.
- For the 1.4 native view, layout is retained: a label owns one `CATextLayer`; changing text is one property write.

**Estimated effect.** Per-commit allocations −50 to −80%; per-reveal malloc churn down by a similar factor; Settings resize apply from ~100+ allocations to near zero. Combined with F2, removes the largest avoidable malloc traffic outside Metal.

**Migration risk.** Low for Glance call sites; medium for Rune's text API (must keep `Into<String>` for dynamic content). Add a `Counting`-based QA assertion: a static-text scene allocates 0 text strings per commit.

**Verify.** QA build counts allocations for a fixed scene (open, switch, Shelf page, calendar week) and asserts a budget; `thread_allocated_bytes` per interaction. Rune's existing `tests/alloc.rs` pattern is the model.

---

### 11-F9 — The global `NSEvent` mouse monitor wakes the process for every mouse move anywhere; "0 wakes/s" is only true with a stationary cursor. **P2**

**Evidence.**
- `hover.rs:546-551`: `NSEvent::addGlobalMonitorForEventsMatchingMask(MouseMoved | LeftMouseDown | LeftMouseDragged | LeftMouseUp, handler)`.
- The module doc claims "Generates zero polling wakeups when the cursor is stationary or outside the top-center notch region" (`hover.rs:5-7`) — true; it does not claim zero wakeups when the cursor moves.
- README: "hides its overlay (`0` wakes/s, `~0.002%` CPU)" (`README.md:36`). The gate measures idle with the pointer outside; it does not count kernel wakeups.
- The handler is cheap and allocation-free (a `RefCell` borrow, one rect test, `NSEvent::mouseLocation`), but each event is a main-thread wake.
- No `NSTrackingArea` on a tiny notch window exists; the overlay is hidden/empty in dormant, so there is no native tracking surface.

**Bug class / history.** A push API used globally where a scoped push surface would do; the headline metric defines idle as "cursor still".

**Root design cause.** Hover must be detected while the app has no visible interactive window. The global monitor is the simplest way; it is also the widest.

**Blast radius.** Any user who moves the mouse: tens to hundreds of wakes/s, each ~1–5 µs of AppKit dispatch + filter. Energy impact is small but nonzero and invisible to the gate. On a laptop this is the difference between "0 wakes" and "hundreds of wakes while working".

**Target design.** Keep a tiny (48×8 pt) borderless, non-activating, click-through window over the notch band that owns an `NSTrackingArea` (`MouseEntered`/`MouseExited`/`MouseMoved` only over that rect). AppKit then delivers events only when the cursor is over the band; the rest of the screen does not wake Glance. Keep the global monitor only as a fallback for the "cursor already parked on the notch at launch" case, disabled after the first successful tracking area. In v1.4 the notch panel itself is always present (CA), so a tracking area on the pill/shell shape is the natural implementation.

**Estimated effect.** Wakes proportional to time-over-notch instead of time-moving-mouse; likely 10–100× fewer hover-monitor wakes in normal use. No change to reveal latency (tracking areas are delivered on the same run loop).

**Migration risk.** Medium: click-through/`ignoresMouseEvents` and tracking areas interact; the parked-cursor synthetic-wake path (REG-154) must be preserved. Test with the existing hover parity suite.

**Verify.** Count `ri_pkg_idle_wkups` / `ri_interrupt_wkups` over a 60 s scripted mouse-move pattern; assert a large reduction. Hover enter/leave parity unchanged.

---

### 11-F10 — Full `procwatch` sampling still runs synchronously on the main thread on Settings key/Refresh. **P2**

**Evidence.**
- `window_became_key` calls `session.refresh_telemetry()` directly when the Memory pane is active (`settings_window.rs:3431-3434`), then `apply_snapshot()` and `publish_status()`.
- `SettingsSession::refresh_telemetry` calls `sample_now()` → the full `SettingsTelemetrySampler` (`glance-core/src/settings.rs:1160-1168, 1016-1035`), which is `procwatch::snapshot()`: `proc_pidinfo(PROC_PIDLISTTHREADS)` over up to 512 threads, per-thread name strings, FD list, malloc-zone stats, gauges (`procwatch/src/lib.rs:150-185`).
- `refresh_session` (the Refresh button) does the same (`settings_window.rs:3734-3746`).
- The docs measured this exact full sample at **~8.5 ms on the main thread** and moved it off the switch turn (`docs/settings-redesign-status.md:640-646`); the key/Refresh paths were not moved.
- The worker queue exists and is used for timers (`telemetry.rs:43-73`); this is a second, synchronous path — a mixed paradigm.

**Bug class / history.** Two telemetry paths; a measurement operation on the UI thread; the same class as the fixed first-switch stall.

**Root cause.** The controller calls the core session's synchronous API for "immediate" actions instead of enqueuing a sample on the `TelemetryQueue`.

**Blast radius.** ~8.5 ms main-thread block every time the Settings window becomes key on Memory, and on every Refresh. That is ~1 dropped frame at 120 Hz, and it lands exactly when the user clicks into the window. It also contends with the worker's own sampler if one is in flight.

**Target design.** A single `TelemetryQueue` API: `request_full()` / `request_light()`; the main thread only marks intent and schedules the apply. `window_became_key` requests a light sample (or a full one if the last is older than 30 s) and updates on response. Delete the synchronous `refresh_telemetry` from the controller path; keep it only for headless tests.

**Estimated effect.** 8.5 ms main block → 0 on key/Refresh; the sample still happens, off-thread. Idle CPU unchanged.

**Migration risk.** Low. The "Sampled just now" note must be set on response, not request.

**Verify.** Main-queue round-trip probe during key/Refresh; `GATE main_block_ms=0`; telemetry log shows `thread=glance-telemetry main=false` for both.

---

### 11-F11 — A launch-time Settings text/font prewarm runs even if Settings is never opened. **P2**

**Evidence.**
- `settings_window::schedule_prewarm()` spawns a thread, sleeps 2 s, then calls `views::prewarm_text_system()` on the main queue (`settings_window.rs:4166-4179`); it is called unconditionally at startup (`main.rs:3240`).
- `prewarm_text_system` creates 21 `NSTextField`s across 7 sizes × 3 weights, 3 mono fields, loads `music.note` from the system symbol catalog, builds a `page_header` at 450 pt, and exercises popup/segmented/slider/scroll templates (`views.rs:436-509`). It then drops the registered labels (`clear_prewarm_labels`, line 509).
- The docs call it "Launch-time prewarm (one idle turn, then dropped)" and credit it for keeping `sidebar_header` at 3.4 ms (`docs/settings-redesign-status.md:454`).

**Bug class / history.** Eager warm-up of an optional window; memory and CPU paid by every user, including those who never open Settings. This is the same eager-init pattern as F1 but much smaller.

**Root cause.** First-open latency was optimized at launch instead of at first intent (menu open, gear hover, `Cmd+,`). The prewarm is cheap enough that nobody measured its idle cost.

**Blast radius.** One thread + one main-queue turn 2 s after launch; AppKit font/text caches (a few MB) retained for the process lifetime; contributes to the 22.7 MB "closed after Settings" floor even before the window opens. It also runs while the user may be in a full-screen app, competing for the main thread.

**Target design.** Move the prewarm to the first Settings *intent*: status-menu `menuWillOpen`, gear hover, or `Cmd+,` key-down, with the build starting on the next turn. Keep a small "prewarm once" latch. The measured 3.4 ms header gain is then hidden behind the menu-open animation, which is already ~100+ ms.

**Estimated effect.** Launch CPU −one turn, ~2–5 MB of font caches not allocated for users who never open Settings; first open unchanged or better (prewarm overlaps the menu).

**Migration risk.** Low; measure first-open `sidebar_header` after the move.

**Verify.** Startup footprint with/without Settings open; `GATE open` stage timings; a 2 h session with Settings never opened shows no font-cache growth.

---

### 11-F12 — `request_malloc_trim` spawns a thread per burst and sleeps up to 200 ms. **P2**

**Evidence.** `memory.rs:322-362` uses `AtomicBool WORKER` + `AtomicU64 REQUESTS`/`MIN_DELAY_MS`, spawns `glance-malloc-trim`, and `sleep`s `delay_ms` before one pressure-relief pass; subsequent requests coalesce into at most one extra pass. Call sites: `main.rs:1138` (trim helper), `1394` (deep), `1596` (warm), `1607` (park), `1615` (release), `3330` (artwork), plus gate-only 5916/6775/6850.

**Bug class / history.** Thread-per-event where a persistent maintenance queue would do; the 200 ms delay exists to let Rune's hide/park turn free pages first. The sleep is off-main, so the product cost is thread creation + a wake, not a block.

**Root cause.** No long-lived maintenance worker; the allocator-pressure relief is a one-shot.

**Blast radius.** One thread per artwork change / hide / park burst, plus a 200 ms delayed wake. During a media session with frequent covers, that is a thread every few seconds. Small, but it adds to the "many short-lived threads" pattern (F3, F11).

**Target design.** A single `glance-maintenance` thread with a request counter/condvar, or `dispatch_async` to a serial queue; it performs pressure relief at the earliest requested deadline, no sleep-per-thread. Coalesce artwork and lifecycle trims into one pass per 200 ms window.

**Estimated effect.** Thread creations per session from O(artwork changes) to 1; same pressure-relief behaviour.

**Migration risk.** Low.

**Verify.** Count threads named `glance-malloc-trim` over a 10-minute media session (expect 0 after the queue lands); `malloc_zone_statistics` unchanged.

---

### 11-F13 — The app does not observe system sleep/wake. **P2**

**Evidence.**
- `rg 'WillSleep|DidWake|NSWorkspaceWillSleep|screensDidSleep' crates` → no matches.
- `display_suspended` is set only by `DisplaySelection::Suspended`, i.e. no eligible display (`glance-core/src/display.rs:387-411`, `machine.rs:982-1006`); it is not a sleep state.
- On lid close, the Rune display link and `NSTimer`s stop with the run loop, but the machine's deadlines remain armed; on wake, the first `poll_timers` fires every overdue one-shot at once (deep dormant, GPU release, media pause grace, calendar midnight) against a media clock that has jumped by the sleep duration.
- `media_clock` handles large gaps with playing-time rules (ADR 0002), but a wake after 8 h can still produce a burst of work and a stale full-screen/active-display state.

**Bug class / history.** Missing platform lifecycle state; timers treat wall-clock gaps as ordinary elapsed time.

**Root cause.** The state machine models "display gone" but not "system asleep". `PlatformEvent` has no `SystemWillSleep`/`SystemDidWake`.

**Blast radius.** A burst of one-shot work on every wake (deep park, GPU release, calendar rollover, media grace), stale full-screen auto-hide, and a media position jump. It does not run while asleep, so the energy cost is the wake burst, not idle.

**Target design.** `NSWorkspaceWillSleepNotification` → `PlatformEvent::SystemWillSleep` (cancel timers, release GPU, mark suspended, freeze the media clock); `NSWorkspaceDidWakeNotification` → `SystemDidWake` (re-enumerate displays/fullscreen, re-probe media, arm deep-dormant from now). Add both to `PlatformBridge` and the state machine; gate with a synthetic event pair.

**Estimated effect.** Removes the post-wake work burst and stale state; one observer pair, no timer.

**Migration risk.** Low.

**Verify.** Headless machine test for the event pair; live: sleep/wake script, assert no `GATE` timer burst and the phase is warm/deep after wake.

---

### 11-F14 — Full-screen detection rescans every on-screen window and managed space on each app activation. **P2**

**Evidence.** `FullscreenMonitor` observes `NSWorkspaceDidActivateApplicationNotification`, `ActiveSpaceDidChange` and screen parameters (`fullscreen.rs:721-741`). Each callback calls `collect_updates` → `query_with_skylight` (`637-649`), which calls `CGWindowListCopyWindowInfo` over all on-screen windows (`494-573`), `CGSCopyManagedDisplaySpaces` (`319-418`), and `NSRunningApplication` per PID (`473-490`), allocating `RawWindowInfo`, `RawDisplaySpaces`, `String`s and `Vec`s.

**Bug class / history.** Push notification with an O(all windows) handler; activation is frequent (every app switch), so the handler is much hotter than the state it computes.

**Root cause.** No debounce/coalescing and no cheap pre-check; every activation is assumed to potentially change full-screen state.

**Blast radius.** ~5–20 ms main-thread work per app activation/space change, plus allocation churn. If the user activates an app while the notch is hovered, this can delay the reveal.

**Target design.** Coalesce notifications over ~150 ms; on activation, first compare the frontmost app's window bounds against the display (one `CGWindowList` call already gives it) and only do the full managed-space scan on a space change. Cache bundle IDs by PID for the session. In v1.4, full-screen auto-hide can use `NSWindow` visibility/`CGWindowList` diff only.

**Estimated effect.** Most activations avoid the managed-space + per-PID bundle lookups; ~3–10 ms and hundreds of allocations saved per switch.

**Migration risk.** Low; keep the pure parser tests.

**Verify.** Time `query_fullscreen_states` on 100 activations before/after; assert the full-screen state transitions still match the existing live test.

---

### 11-F15 — Settings prebuilds every pane and pre-displays up to 14 cards at open; docs call this "on demand". **P2**

**Evidence.**
- `PREDISPLAY_CARDS = 4`, `PREDISPLAY_MEMORY_CARDS = 6` (`settings_window.rs:65-66`).
- `prebuildNextPane` walks all three panes in 20 ms steps (`968-1035`); `layoutNextPane` lays out each card in a 5 ms step (`1083-1219`); `predisplayNextPane`/`predisplayCard` unhide, `displayIfNeeded`, flush and re-hide one card per 2 ms step (`1222-1432`), then `predisplayFinish` reveals all cards and schedules the next pane (`1387-1432`).
- Each pre-displayed card is rasterized (text/layers) and retained with alpha 0, then revealed. This is why the first switch is 4–8 ms instead of 16–24 ms.
- README: "its panes are built on demand and released on close" (`README.md:38`). The code builds all three panes at open.
- Docs: pre-displaying *all* cards raised settled memory by ~2.5 MB and did not help Media, so they cap at 4/6 (`settings_window.rs:1371-1378`).
- The 10-run attribution shows the failure mode: when `presampled=false`, the first Memory switch still takes **63 ms** to the next frame (`docs/memory-switch-attribution.txt:33,37`), despite the handler being 0–1 ms. Prebuilding more does not make the path structural; the switch can still land mid-chain.

**Bug class / history.** Eager work to meet a first-interaction ceiling; docs/product drift. Related: the shell experiment (+1.6 MB for 15 ms) was correctly rejected (`docs/settings-redesign-status.md:460-466`), but the all-pane prebuild was not measured with the same rigor.

**Root cause.** The gate's first-switch ceiling (≤17 ms visible) is tight enough that building the target pane on click fails; instead of relaxing the ceiling or using a skeleton, the product builds everything early.

**Blast radius.** Settings open CPU and CA work; ~14 retained card backing stores; 22.7 MB closed floor (though most is AppKit). The first switch is fast, but the open does work the user did not ask for.

**Target design.** Build the active pane + the first card of each other pane; mark panes dirty and let an idle turn build the next card only when the user hovers the sidebar row. If the first switch then exceeds 17 ms, show a one-frame skeleton and let the gate measure "visible with content" separately. Alternatively, use a single `NSStackView` per pane built lazily and rely on AppKit's own layout cache; the current one-card-at-a-time dance is a symptom of no retained layout model.

**Estimated effect.** Open work −40 to −60%; retained Settings memory −1 to −2 MB; first switch +5–10 ms for a never-visited pane (budget must be renegotiated) or unchanged with a skeleton.

**Migration risk.** Medium; the gate's latency contract is the product's most defended number. Measure both variants for 10 runs.

**Verify.** `GATE pane_mb`, open `GATE build_stages`, first-switch 10-run distribution; a "never visited pane" scenario.

---

### 11-F16 — Gate static vectors grow for the process lifetime. **P3**

**Evidence.** `BUILD_STAGES: Mutex<Vec<(&'static str,u64)>>`, `TRACE_MARKS`, `TICK_EVENTS`, `MOVE_SAMPLES` (`gate.rs:33-40`). `note_build_stage` pushes on every stage with no `armed()` check and no cap (`397-401`). `trace_mark` caps at 512 but is only active when armed (`416-425`). `BUILD_STAGES` is read by the gate via `take`? Search shows no clear; even if the gate drains it, product runs accumulate.

**Bug class.** Unbounded diagnostic state in a long-lived process; small but structural.

**Target design.** Gate-only; a fixed ring buffer (e.g. 256 entries) or `atomic` counters by stage id. Product build has no module.

**Estimated effect.** A few KB per Settings open; eliminates a slow leak over days.

**Verify.** `BUILD_STAGES.len()` after 100 opens (expect ≤ cap). P3.

---

### 11-F17 — `diag::log` opens/closes the file per line on the caller thread. **P3**

**Evidence.** `diag.rs:69-79`: `OpenOptions::new().create(true).append(true).open(path)` per call; `format!` line; `WRITE_LOCK`. Calendar logs "send …" per refresh (`calendar_worker.rs:624`) and the sink runs on the UI thread (`with_lazy_calendar`/`main.rs`), so an expand can do a synchronous file open + write on main. `hover_log` already demonstrates the better pattern (bounded channel + writer thread, `hover_log.rs:53-103`).

**Bug class.** Synchronous I/O on the UI thread; log volume is low, so risk is small.

**Target design.** Reuse the hover-log writer pattern (one `glance-log` thread, bounded channel, rotation at 512 KiB). Or keep diagnostics but make `send` logging dev-only.

**Estimated effect.** Removes per-refresh file open/write from main; one writer thread. P3.

---

### 11-F18 — `glance-core` depends on `rune-core` and `procwatch` for one type and two gauges. **P3**

**Evidence.** `glance-core/Cargo.toml` depends on `rune-core`, `rune-motion`, `procwatch`; `platform.rs:4` imports `rune_core::machine::Attempt` (a timer attempt token). `telemetry.rs` uses `procwatch::Gauge` for artwork/thumbnail bytes.

**Bug class.** Shallow coupling: the pure state machine cannot be compiled without the UI framework and the instrumentation library, which blocks the v1.4 "core stops importing Rune" milestone and makes headless tests heavier.

**Target design.** Define `pub struct Attempt(u32)` in `glance-core`; replace the two gauges with a `CacheBytes` trait/atomic pair owned by the app. Remove both dependencies from `glance-core`.

**Estimated effect.** `glance-core` builds on Linux with no Rune/procwatch; compile time and dependency count down; the v1.4 cutover is smaller. P3.

---

### 11-F19 — Native media-time view may keep ticking while the panel is hidden by Settings. **P2 (INFERRED; verify)**

**Evidence.**
- `OpenSettings` calls `cmd_overlay.hide()` and dispatches `SettingsOpened` (`main.rs:1950-1965`).
- `on_settings_opened` returns early for an active compact pill **without** clearing native media time or sending `MediaTimeUpdate::Hide` (`machine.rs:1878-1913`).
- The native compact label arms a 1 s self-rearming `NSTimer` (`media_time.rs:922-951`); `stop_compact_timer` is called from `set_hidden`/`stop_compact`, but the panel hide is a Rune overlay operation, not necessarily a call into `glance_macos::media_time`.
- The v1.3.3 gate shows Media pane main-thread CPU 0.060% while idle, ~6× the General pane's 0.009% (`tools/vsession/evidence/v133-release/gate.log:43-44`); a 1 Hz label tick with glyph/layout work is ~0.5–1 ms/s = 0.05–0.1%. This matches.
- v1.3.3 residuals already hypothesize "a hidden notch overlay still running its 120 Hz media timeline" (`docs/v133-perf-residuals.md:94-97`) but do not test the 1 Hz native label.

**Root cause.** Native media-time ownership is separate from the machine phase and overlay visibility; hiding the panel does not notify the native view.

**Target design.** On `SettingsOpened` (active pill or not), send `MediaTimeUpdate::Hide` and stop the compact/expanded timers; on `SettingsClosed`, re-send the current frame. Add a gate assertion: `COMPACT_TIMER_ARMED == false` while Settings is key.

**Estimated effect.** ~0.05% main CPU on Settings Media; zero work on a hidden panel. **Verify first**: log the timer armed state and call count during the gate's Media idle window.

---

### 11-F20 — `panic = "unwind"` costs 3.95 MB (17.7%) and `codegen-units=1` makes clean builds slow; neither has a measured build-time budget. **P3**

**Evidence.** `docs/settings-redesign-status.md:22`: v1.3.2 22,287,856 B → v1.3.3 26,234,320 B (+3.95 MB) with `panic = "unwind"`. `Cargo.toml:53-62` explains the choice: `catch_unwind` guards around every ObjC callback would be inert under `abort`. `codegen-units = 1` + `lto = "thin"` maximize runtime/size at the cost of build parallelism. No file in the repo records a clean-build time (search: only "clean build" identity notes).

**Bug class.** A safety/size tradeoff made without a build-time or size budget; the cost is invisible because the gate measures the installed binary, not the build.

**Target design.** Keep unwind (reliability), but:
- Measure clean release build time in CI on the reference Mac and set a budget (e.g. ≤12 min); `codegen-units=16` for dependencies would cut it but Cargo has no per-package CGU, so this is an all-or-nothing experiment.
- Try `lto="fat"` and record size/time; keep only if the size win justifies it.
- If a no-panic discipline is adopted (already `unwrap_used=deny`), trial `panic=abort` in a branch and measure; 3.95 MB is 15% of the binary.

**Estimated effect.** Measured, not assumed; potentially −3.95 MB or −2 to −4 min build, but only with a verified panic audit.

**Verify.** `cargo build --release --locked -p glance-app` stopwatch on a cold `CARGO_TARGET_DIR`; `stat` binary; `nm`/`otool` for panic symbols.

---

### 11-F21 — Published numbers and code drift; the efficiency claims are not structural. **P3**

**Evidence.**
- README state table says deep 16–18 MB, Settings 39–45 MB (`README.md:45-50`); certified v1.3.2/1.3.3 are 11.91 MB and 26.3 MB (`README.md:62,64`).
- README says "lazy 256 KiB glyph atlas" (`README.md:36`); `telemetry.rs:57-59` still explains the expanded ceiling with an "immutable 2048×2048" 4 MB page. Rune's atlas does start at 256 KiB and grows to 4 MiB (`rune-text/src/atlas.rs:16-23`), so both statements are true at different times, but the docs read as contradictory.
- README says panes are "built on demand" (`README.md:38`); code prebuilds all panes (F15).
- README says "0 wakes/s" (`README.md:36`); the global monitor wakes on mouse movement (F9), compact playing has a 1 Hz label timer (F19), and expanded has a 120 Hz pointer poll (F22).
- README says "no periodic repaint loop" (`README.md:39`); Settings Memory runs a 5 s sample/apply loop (`settings.rs:89`).

**Root cause.** Marketing copy and architecture docs were written at different times from different builds; the gate only asserts a subset.

**Target design.** A single `docs/performance-contract.md` generated from the same constants the gate uses (state → wake budget, CPU, memory, latency), with each number marked `measured <commit>` or `target`. The README links to it instead of restating numbers. Gate fails if a published number has no matching assertion.

**Estimated effect.** Prevents the next "ceiling unchanged" claim from being false; no runtime change. P3.

### 11-F22 — Rune polls the pointer at 120 Hz for as long as the notch is expanded. **P1**

**Evidence.**
- `machine.rs:2197` sets `OverlayInputMode::Regions` on expand; the expanded view gives the silhouette `.hit()` (`glance-ui/src/notch_shell.rs:1657-1673`), so Rune has hit regions.
- Rune's macOS overlay needs a poll only in `Regions` mode with non-empty regions: `needs_poll()` is `input == Regions && (!regions.is_empty() || captured || cursor)` and `rearm_poll` schedules `now + 1/120 s` (`rune/src/platform/macos/pointer.rs:126-157`).
- The host calls `panel.observe_pointer(now, !occluded)` every turn and `poll_pointer` every 8.33 ms (`rune/src/overlay/any_host.rs:490-493`, `pointer.rs:207-222`); the poll samples `NSEvent::mouseLocation`, hit-tests and may call `panel.setIgnoresMouseEvents(ignore)` (`pointer.rs:158-173`).
- The overlay is `interactive: true` with `OverlayInput::Regions` (`main.rs:2299-2321`); exit to WarmDormant sets `OverlayInput::None` (`machine.rs:2318`), which is why dormant is quiet.
- Issue #67 explicitly records the finding: "No pointer polling (the v1.3.0 final gate found Rune's 120 Hz poll)." The v1.4 design replaces it with `hitTest` limiting click capture to visible pixels.
- The gate measures compact-playing idle (`0.0242%` v1.3.2) and Settings idle, but **not expanded idle CPU**; the 120 Hz poll therefore has no ceiling and no regression guard.

**Bug class / history.** A polling loop where the OS offers per-view hit testing; invisible because the gate does not measure the state. It is the same class as the hover global monitor (F9), but worse: 120/s rather than per mouse move.

**Root design cause.** A transparent full-canvas `NSPanel` cannot be click-through per region; Rune toggles the whole window's `ignoresMouseEvents` from a cursor poll. A custom `hitTest:` on the content view (or a window-server shape) can return `nil` outside visible pixels without polling, which is what issue #67 proposes.

**Blast radius.** 120 main-thread wakes/s and 120 `mouseLocation`/hit-test/`setIgnoresMouseEvents` checks for every second the expanded notch is open. At ~2–5 µs each this is 0.02–0.06% CPU, plus 120 kernel wakeups/s; with the display link also running during animations, the main thread never idles while the notch is open. It defeats the "zero-tick idle CPU" claim in the most-used interactive state.

**Target design.** In v1.4, `hitTest:` returns nil outside the visible shell/pill pixels and the panel's `ignoresMouseEvents` stays false; AppKit routes clicks only to hit views, so no poll is needed. For 1.3.x, if a Rune fork change is acceptable, add an `OverlayInput::HitTest` mode that installs a custom content-view `hitTest:` and disables the 120 Hz poll; otherwise measure and disclose the cost.

**Estimated effect.** Expanded static 120 wakes/s → 0; expanded CPU 0.02–0.06% → ~0.002%; no change to click-through behaviour if `hitTest:` covers the same pixels. This is one of the largest honest improvements available before v1.4.

**Migration risk.** Medium: `hitTest:` must match the rendered silhouette exactly (including the native media-time overlay, which already returns nil), and keyboard/first-mouse behaviour must be preserved. Test with the existing mouse/click parity suite.

**Verify.** `ri_pkg_idle_wkups` over 30 s with the notch expanded and the cursor stationary: target ~0 (currently ~3,600). Click-through parity at 20 points inside/outside the shell, plus first-click-opens behaviour.

---

## 3. Hand-maintained invariants inventory

| Invariant | Places that must agree | What breaks when they don't | Make it structural |
|---|---|---|---|
| Overlay phase ↔ native media-time visibility | `machine.phase`, `presentation.mode`, `media_time` view hidden/armed, `SettingsOpened` | Hidden panel keeps a 1 Hz timer; Settings idle CPU (F19) | One `MediaTimeOwner` that observes phase changes; no separate timer state |
| Overlay GPU lifetime ↔ visible surface | `machine.gpu_released`, `PrewarmOverlay`, `ReleaseGpuSurface`, `ParkGpuSurface`, Rune `release_gpu_when_hidden`, `SettingsOpened` | 26 MB pool retained or device churn (F6) | Single `GpuState` enum in the app; commands are effects of state transitions only |
| Settings pane content ↔ current model | prebuilt panes, `pending_switch`, `postSwitchApply`, `apply_snapshot`, telemetry apply | New pane shows stale values for 24 ms (F3) | Per-pane dirty bit + apply-on-model-change; switch never applies |
| Gate stage names ↔ timing budgets ↔ code spans | `gate::note_build_stage` call sites, `scripts/gate-settings.sh`, docs | A stage silently unbudgeted; stale thread workaround (F3) | Budget table generated from one enum; every stage has an id and a ceiling |
| Published memory/CPU numbers ↔ gate assertions | README table, `V1MemoryCeilings`, gate thresholds, release notes | v1.3.3 certified 0.18% against a 0.05% claim (F4) | One `PerformanceContract` constant set consumed by README generation and gate |
| Thread names ↔ worker lifetimes ↔ gate leak checks | `glance-telemetry`, `glance-media`, `glance-settings-delay`, `LIVE_WORKERS`/`LIVE_CONTROLLERS` | A new worker is not asserted joined; hidden threads persist | A `Worker` RAII type that registers/unregisters and asserts on drop |
| Cache byte bounds ↔ telemetry gauges ↔ gate ceilings | `ARTWORK_MAX_BYTES`, `THUMBNAIL_MAX_TOTAL_BYTES`, `procwatch` gauges, `V1MemoryCeilings` | Cache grows or the reported value is wrong | One `Budget` object per cache; gauge derived from it |
| Allocation accounting ↔ Settings display | `Counting` allocator, `heap_live_bytes`, `unaccounted_bytes`, Memory labels | Removing the allocator silently changes the displayed number (F2) | Allocator behind `qa`; product reads malloc zones |
| Timer deadlines ↔ one-shot arming | `PendingTimer` slots, `tx.wake_at`, `next_media_time_due`, `next_spectrum_due` | A missed wake hangs the notch; an extra wake burns CPU | One deadline heap with a `next_deadline` accessor (Rune already has this internally; Glance duplicates it per feature) |
| Harness entry ↔ product isolation | 63 env vars, `harness_active`, `enforce_harness_data_isolation`, `GLANCE_DATA_DIR` | A stray env turns the product into a harness, or a gate writes user data | Compile-time `qa` feature; no `GLANCE_*` in product |

---

## 4. State inventory

| State | Owner | Where duplicated/derived | Invalidation story | Risk |
|---|---|---|---|---|
| Notch phase | `NotchMachine.phase` | `OverlayHandle` visibility, `live_phase` atomic, Settings `sync` phase label, presentation mode | Events only; `SettingsOpened` can force WarmDormant | Phase diverges from native media-time visibility (F19) |
| GPU released/parked | `machine.gpu_released`, `prewarmed_surface` | Rune overlay host, `release_gpu_when_hidden`, app sink commands | Effects; `PrewarmOverlay` resets | Double release / retained device / churn (F1, F6) |
| Settings open | `machine.settings_open` | `SETTINGS_HOST_CLOSED`, window status, `WINDOW`, `CURRENT_CONTROLLER` | Close callback + `SETTINGS_WINDOW_GENERATION` | Hover re-arm depends on a callback; a missed close latches suspension |
| Settings pane values | `SettingsSession` model | prebuilt views, `pending_switch`, `last_memory_presentation`, status labels | `apply_snapshot` / `postSwitchApply` | Stale for 24 ms on switch (F3) |
| Telemetry sample | `SettingsSession.telemetry` | `last_memory_presentation`, `SETTINGS_DISPLAYED_MB` atomic, status | Worker response applies; sync path also samples | Two paths; sync 8.5 ms on main (F10) |
| Media track/clock | `MediaState` | `NativeMediaTime` frame copy, compact glyph text, Settings helper status | `MediaPlaybackUpdated`/`Observed`; clock interpolation | Hidden native timer keeps its own copy (F19) |
| Hover pointer | `PassiveEdgeTracker.pointer_inside` | `machine.pointer_inside`, `hovered`, `dismissed`, focus re-arm | Every mouse sample + `Armed` event | Stale fence (fixed by REG-154) but three booleans must agree |
| Fullscreen state | `FullscreenMonitor.last_states` | `machine.connected_displays`/fullscreen events | Every activation/space change | Expensive recompute (F14) |
| Shelf thumbnails | `ThumbnailCache` (core) | `shelf_pixels` HashMap (UI), Rune image atlas | LRU + `clear()` on deep; epoch fence | Duplicate CPU copies (bounded) |
| Artwork | `MediaState` + `MusicLiveVisuals` `Pixels` | `DecodedArtwork` in worker, gauge | Identity/fingerprint dedupe; trim on deep | Encoded bytes transient up to 16 MB |
| `BUILD_STAGES`/trace vectors | gate statics | none | only gate read | Unbounded growth (F16) |
| Wake trace | `WakeTrace` | `timer_fires`, diagnostics env | Per wake / cancel | Bounded; low risk |

---

## 5. Performance & memory notes for this area

### 5.1 Startup: what runs before the first frame

`main()` (`main.rs:7220-7274`) does very little itself; the cost is in `rune::run_windows_with` and `attach_native_notch_overlay` (`main.rs:2250-3419`).

| Order | Work | Thread | Cost class | Evidence |
|---|---|---|---|---|
| 1 | Bundle identity, data root, log init (creates/rotates `Glance.log`) | main | <1 ms, disk | `main.rs:7221-7232` |
| 2 | AppKit launch begin; **`prewarm_gpu()` starts `rune-gpu-prewarm`** | main + prewarm | device + metallib + pipelines, tens–hundreds ms CPU | `rune/event_loop.rs:134-136` |
| 3 | Config TOML load, shelf store path, display enumeration (`NSScreen` per display, ColorSync UUID), active display UUID | main | 1–5 ms, allocations | `main.rs:2262-2272`, `display.rs:51-114` |
| 4 | Overlay spec + `prewarm: !suspended` creates/uses the GPU panel | main waits on prewarm | 26 MB AGX pool + surface | `main.rs:2299-2321`, `rune/prewarm.rs:80-120` |
| 5 | Native observers: global edge monitor, status item, screen observer, full-screen monitor (initial full window-list scan), battery monitor | main | 5–20 ms, full-screen scan | `main.rs:3110-3250`, `fullscreen.rs:669-741` |
| 6 | `MediaMonitor::new`: `dlopen` MediaRemote, register 2 distributed observers, spawn `glance-media-adapter`, install CoreAudio listeners | main + adapter | ~1–3 MB mappings, one thread | `media.rs:350-386`, `media_adapter.rs:626-635`, `audio_activity.rs:135-189` |
| 7 | `probe_running_players` only if Music/Spotify already running → spawn `glance-media` + AppleScript | worker | 10–50 ms off-main | `media.rs:416-432` |
| 8 | `settings_window::schedule_prewarm()` spawns a thread that sleeps 2 s | worker | one thread + later main turn | `main.rs:3240`, `settings_window.rs:4166-4179` |
| 9 | Initial shelf load if `shelf.json` exists | worker | disk + bookmark validation | `main.rs:1469-1486` |
| 10 | Overlay first frame, Rune tree build, first present | main | 10–30 ms | gate evidence |

The **only** step that needs to be on the first-frame path is 10 (and the data needed to draw it). Steps 2, 4, 5 (full-screen scan), 6 (thread + framework), 8 and 9 are eager. The 66.58 MB high-water is the superposition of step 2/4 (Metal), AppKit's first-window caches (~8–10 MB, per the empty-window experiment in `docs/gate-mem3-evidence.md:76-83`) and the Rune surface/atlas.

### 5.2 Memory by state: what the numbers are made of

All certified numbers are `ri_phys_footprint` on the reference M4; categories are INFERRED from the quoted docs/evidence, not measured by this audit.

| State | Certified | Composition (estimate) | What would lower it |
|---|---:|---|---|
| Deep Dormant | 11.91 MB | AppKit/Rust text+data pages 7–9 MB; config/shelf/calendar models 0.3–0.8 MB; media observers + adapter supervisor thread stacks 0.2–0.4 MB; malloc live ~1–2 MB | Remove Rune/wgpu/winit text pages (v1.4): −2 to −4 MB |
| Warm Dormant | 11.91 MB (v1.3.2) | same as deep after the 3 s GPU release; within 3 s it is deep + 26 MB AGX + surface | Keep-device policy would raise idle to ~18.7 MB (the pre-#63 compact idle; F6 trade) |
| Compact | 18.72 MB | deep + Rune surface 680×52, renderer, glyph atlas 256 KiB–?, image atlas, one retained text tree | Native CA compact (prototype 16.4 MB peak with content) |
| Expanded | 28.24 MB | compact + larger surface/drawables, two window layers (32 MiB cap), more text/layout, calendar 128 KiB, artwork 126 KiB, shelf thumbs 576 KiB | Native CA expanded (prototype 16.4 MB); lazy layer budget |
| Settings open | 26.33 MB | closed floor 22.7 MB + 3 panes + pre-displayed cards + telemetry ~3.5 MB | Lazy panes (F15) −1 to −2 MB |
| Settings closed | 22.72 MB | deep 11.9 + AppKit/CoreUI first-window caches ~8–10 MB + content ~1–3 MB | Platform floor; only a separate process would avoid it |
| Startup high-water | 66.58 MB | deep + Metal device/AGX 26 MB + archive/pipeline 15–20 MB + drawables ~3–4 MB + Rune atlas/rerenderer 4–6 MB + AppKit first window 5–8 MB | No launch GPU (F1): target 22–26 MB |
| Live hover peak | 124–133 MB | expanded + AGX 45–55 MB + IOAccelerator + layer backing stores + drawables | Native CA: target 25–35 MB (#67) |
| Long-session floor | ~50 MB (soak) | 12 MB live + ~38 MB Malloc Small dirty, 77.7% default-zone fragmentation; Metal archive churn is the seed | Remove Metal; no allocator swap fixes it (F6) |

Two distinctions matter:
- The **startup spike is transient** (settles to 12.16 MB) but it is repeated at every launch and is visible in Activity Monitor. The **hover peak is transient** per reveal. The **long-session floor is retained** and is the one the user experiences as "Glance uses 60–76 MB".
- The **Settings closed floor (22.7 MB)** is mostly platform cache, not a leak; `docs/gate-mem3-evidence.md:76-83` shows an empty `NSWindow` leaves +8.2 MB. Do not chase it with app code.

### 5.3 Caches: where they live, bounds, eviction

| Cache | Owner | Bound | Eviction | Evidence |
|---|---|---|---|---|
| Album artwork RGBA | `MusicLiveVisuals` `Pixels` + worker `DecodedArtwork` | 176×176×4 = 123,904 B (`ARTWORK_MAX_BYTES` 126 KiB); encoded input ≤16 MiB; decode alloc ≤64 MiB | identity/fingerprint dedupe; `clear_artwork()` on Deep Dormant; trim after decode | `glance-core/src/media.rs:30-46`, `music.rs:220-240` |
| Shelf thumbnails | `ThumbnailCache` (core) + `shelf_pixels` (UI) | 16 × 96×96×4 = 576 KiB core + GPU mirror | LRU, `clear()` on deep/trim, epoch fence | `shelf.rs:59-70, 1208-1325` |
| Shelf text | `ShelfText` | 64 KiB/text, 256 KiB total | oldest tail evicted | `shelf.rs:31-40, 807` |
| Calendar week | `CalendarWeekSnapshot` | 512 items, 96/day, 128 KiB heap | replaced per fetch; estimate function | `calendar.rs:19-28, 333-420` |
| Text layouts | Rune `TextSystem` | 3 MiB stale budget; at rest only current commit | LRU + `rest()` | `rune-text/src/layout/cache.rs:52-175` |
| Glyph atlas | Rune `TextSystem` | 256 KiB initial CPU rows, grows to 4 MiB/page; 2 steady pages, hard page cap | shelf eviction/aging | `rune-text/src/atlas.rs:16-23, 67-69` |
| Image atlas / window layers | Rune renderer | window-scaled layer budget, 32 MiB isolated-group cap | per-frame/at-rest | README:68, #52 |
| Settings panes/cards | `SettingsWindowController` | 3 panes + 14 cards, released on close | `clear_theme_registry`, `ui=None` | `settings_window.rs:3655-3730` |
| Fonts/CoreUI | AppKit | process caches, not app-bounded | only process exit | `prewarm_text_system` |
| Drop cache | `glance-macos::drop` | file cache, size/count bounds; content-addressed | retention policy + `shutdown_drop_cache` | `drop.rs` |

The cache discipline is one of the strongest parts of the codebase: all app-owned pixel caches have a byte constant, a gauge and a deep-dormant release. The two weak spots are (a) Rune's atlas/docs mismatch (F21) and (b) the `BUILD_STAGES`/trace vectors, which are not caches but unbounded diagnostics (F16).

### 5.4 Allocation hot paths

Ranked by allocations per interaction (estimates based on call counts and Rune's own benchmark ratios):

1. **Rune view commit on hover/expand/tab/shelf change.** 50–80 text strings (each `String` + `SharedBox`), 100–200 element `Vec` children, 50–150 `format!` keys, font/color structs. Estimate **1,000–3,000 allocations per commit**, 2–4 commits per hover, plus one commit on collapse. Rune's benchmark shows 2,641 view allocations even for a no-change Markdown commit and 6,290 for a stack (`rune/research/31-layout-text-cost.md:127-142`). The view is **not** rebuilt during spring animation (Rune animates the retained tree), so this is per commit, not per frame — an important positive.
2. **Settings open/switch/resize.** `apply_snapshot` formats ~20–40 strings, `set_text` allocates a comparison string per label, display options clone a `Vec<String>`, `update_memory` builds a `MemoryPresentation` (≈20 formatted strings) every sample. Estimate **300–800 allocations per apply**, and an apply on every resize event, appearance change, reduce-motion change and key-become (`settings_window.rs:2857-2946, 3431-3434`).
3. **Artwork change.** ImageIO creates 3 `CFString`s + `CFNumber` + `CFDictionary` + `CGImage` + RGBA buffer + `bound_rgba` copy/resize + accent sample; then `Vec<u8>` upload. ~10–30 allocations and ~250 KB traffic per track. Bounded by track changes.
4. **Shelf thumbnail upload.** `thumb.rgba.clone()` (up to 36 KB) + `Pixels` mirror + GPU upload; 16 items → ~576 KB duplicate CPU + 576 KB GPU (`notch_shell.rs:975-982`).
5. **Calendar refresh.** `CalendarWeekSnapshot` clones item strings into 7 day buckets, bounded 128 KiB; each `format!` time label per item in the view (`calendar.rs:130-153`, `calendar_strip.rs:255-268`).
6. **Full-screen notification.** Vectors of `RawDisplaySpaces`/`RawWindowInfo`, per-PID bundle `String`s; no reuse (F14).
7. **Media adapter probe.** `Command`, pipe buffers, two drain `Vec`s, parsed strings, `MediaSnapshot`; plus two process address spaces (F5).

The **counting allocator** makes every one of these more expensive: 4–5 atomics per allocation, all threads contending on `LIVE`/`ALLOCS`/`TAG_NET[0]`. The `TAG_NET` array is 16 cache lines but untagged threads all hit index 0, so main, Rune prewarm/present, media and telemetry contend on the same line. This is the classic false-sharing pattern; it is invisible in `sample` because it is spread across every allocation.

**Measurement needed:** the QA build should record `thread_allocations()`/`thread_allocated_bytes()` for a fixed scenario (cold open, first hover, tab switch, Shelf page, 10 s media) and assert a budget. Rune already has `tests/alloc.rs` asserting steady-state zero; Glance has no equivalent for its own commits.

### 5.5 Measurement code: runtime and size cost

- **Allocator:** always on; 4–5 atomics per allocation/deallocation; affects startup, media, Rune commits and Settings. Estimated 1–5% of allocation-heavy phases, plus false sharing; unmeasured.
- **`gate::note_build_stage`:** unconditional mutex + `Vec` push per Settings stage; ~50 pushes per open; the Vec is never cleared in product.
- **`trace_mark`:** atomic load + early return when not armed; ~20 per Settings stage; cheap.
- **`session_log`:** dev-only (`GLANCE_DEV_DIAG` or `.dev` bundle), so product cost is an env check at open.
- **`diag::log`:** file open/write per calendar transition on the caller thread (F17).
- **`hover_log`:** one line per hover decision, bounded 5,000 lines/256 KiB, writer thread lazily created; product-visible disk writes on hover.
- **Harness code size:** ~6,300–7,500 lines in product crates; ~531 gate references. Binary cost estimated 0.3–0.8 MB (strings, formatting, code) — small versus 26 MB, but it is code that runs in production and shapes the architecture (F3).
- **40 ms peak sampler / `StagePeakSampler` / `spawn_startup_peak_sampler`:** compiled into the binary (`main.rs:4320-4433`) but started only under `--glance-harness=release-gate` plus `GLANCE_RELEASE_GATE`; the product cost is binary size and dead branches, not sampling. The **product** sampling is the Settings telemetry (F10) and the always-on allocator (F2).
- **Hidden harness:** issue #86 reports +14 MB and measurable CPU when active. This is why hidden-tier memory cannot certify the product; the apparatus is bigger than the thing it measures.

### 5.6 Build and binary size

| Item | Value | Source |
|---|---:|---|
| Packages / unique / duplicate names | 371 / 347 / 21 (24 extra copies) | `Cargo.lock`, parsed |
| Binary v1.3.3 | 26,234,320 B | `docs/settings-redesign-status.md:22` |
| Binary v1.3.2 | 22,287,856 B | same |
| Unwind cost | +3,946,464 B (+17.71%) | same |
| DMG | 11 MB | `README.md:62` |
| Profile | opt3, thin LTO, CGU 1, strip symbols, panic unwind | `Cargo.toml:53-62` |
| Rune features | default off; only `metal-backend` | `glance-ui/Cargo.toml`, `glance-app/Cargo.toml` |
| Embedded fonts | off (system fonts) — saves ~1.25 MB | Rune `Cargo.toml:14-16` |
| Tooling | off (`dev-tooling` opt-in) — saves ~3.48 MB | Rune `Cargo.toml:18-24` |
| Metallic resources | `uber_native.metallib` 34 KB, `builtin_native.metallib` 561 KB, smoothing masks 381 KB | Rune checkout |
| App assets | 228 KB (icon 100 KB + logos) | `assets/` |
| App source | 59,580 lines | `wc -l` |
| Foreign source present (not all compiled on macOS) | Rune 380k + rune-text 37k + rune-media 22k + naga 119k + winit 61k + wgpu-hal 57k | `wc -l` in Rune checkout |

**Binary attribution (estimate, SPECULATIVE):** Rune + wgpu/naga + winit + parley ≈ 12–16 MB; objc2 0.5+0.6 + AppKit bindings ≈ 3–4 MB; Rust std + unwind tables ≈ 4–5 MB; image codecs/ICU/serde/toml ≈ 1.5–2.5 MB; Glance code/strings ≈ 1.5–2.5 MB. The v1.4 removal of Rune/wgpu/winit/parley should land at **8–12 MB**.

**Compile-time hotspots (estimate):** `naga` (119k lines, parser/validator), `wgpu-hal` (57k), `winit` (61k), `rune` (380k, macro-heavy element/typing modules), `settings_window.rs` 5,834 lines with a single `define_class!` carrying dozens of ObjC methods, `main.rs` 7,279 lines with three ~1,000-line harness functions. `codegen-units=1` removes intra-crate parallelism for all of them. A clean release build on an M4 is plausibly 8–15 minutes; there is **no recorded measurement** in the repo. This should be a gate budget, not folklore.

**A cheap build win:** add a `[profile.release]` `lto="fat"` A/B and a `panic="abort"` branch measurement; both are one-line experiments with a stopwatch. Do not change the default until the panic audit is done.

### 5.7 Settings performance hacks: list and judgment

| # | Hack | What it buys | Correctness/robustness cost | Judgment |
|---|---|---|---|---|
| H1 | `schedule_selector_after` spawns a thread per staged step (`settings_window.rs:1803-1831`) | avoids main-run-loop timer coalescing with a **gate timer that no longer exists** (`gate.rs:88`) | ~35–45 threads/open, ordering implicit in sleeps, stale values for 24 ms (F3) | **Delete.** Replace with one main-loop timer; keep stage boundaries. |
| H2 | Prebuild all panes + pre-display 4/6 cards at open (`968-1432`) | first switch 4–8 ms instead of 16–24 ms | open CPU/CA work, ~14 retained cards, contradicts "on demand" (F15) | **Reduce** to active pane + first card, or accept a skeleton. |
| H3 | `postSwitchApply` 24 ms after the click (`3273`, `1546-1594`) | switch turn is visibility-only | new pane shows stale values until the apply | **Delete** by keeping hidden panes current; apply on model change. |
| H4 | `PREDISPLAY_INPUT` yields and retries in 250 ms (`1319-1323`) | a real click is never blocked by pre-display | a 250 ms deferred card draw; extra thread | **Keep the intent, implement with a cancellable main-loop step.** |
| H5 | `makeKey` deferred to the next turn (`1056-1081, 3540-3570`) | removes a 5–6.5 ms WindowServer round-trip from the visible frame | window is visible before key; activation ordering is subtle | **Keep.** This is a correct trade: the window is already visible. |
| H6 | `window.displayIfNeeded` + `CATransaction::flush` per card (`1353-1362`) | one card's text/layers rasterized per turn, avoiding a 37–39 ms final flush | draws each card twice (hidden alpha 0, then visible) | **Keep** for now; fold into H2 if lazy panes land. |
| H7 | `MEMORY_REFRESH_SECS` 15 → 5 (`settings.rs:89`) | fresher memory number | 3× the commit/idle CPU; Memory pane 0.117–0.18% (F4) | **Reconsider**: 10 s + immediate entry/Refresh. |
| H8 | `last_memory_prewarm` 10 s window / `select_tab_presampled` (`settings.rs:1090-1105`, `settings_window.rs:3225-3235`) | skips a duplicate sample on the switch turn | a Memory value up to 10 s old is treated as fresh | **Acceptable** with an explicit "sampled Xs ago" label (already present). |
| H9 | `ThemedLabel::set_text` no-op on equal string (`views.rs:385-388`) | avoids a window transaction on unchanged values | allocates a `String` to compare | **Keep the semantic, remove the allocation** (F8). |
| H10 | `GLANCE_SETTINGS_SHELL=launch` or `=hover` pre-creates an empty panel (`4111-4180`) | 15 ms faster open | +1.6 MB footprint / +2.6 MB resident | **Correctly not adopted**; delete the dead experiment code from product. |
| H11 | Forced `layoutSubtreeIfNeeded` (~15 sites) | makes each stage's cost measurable and bounded | hides the mixed frame/Auto Layout model; repeated layout | Symptom, not a fix; the proper layout pass is the Settings module rewrite (another auditor's area). |
| H12 | `copy anchor_scroll.frame()` at build (`3046`) | preserves scroll offset through autoresizing | stale offset if the content view changes | Another auditor's area; performance-neutral. |
| H13 | `view().instant_changes()` during grow (`notch_shell.rs:1770-1776`) | avoids per-node offscreen opacity layers during the grow | content appears without staggered fades | **Good trade**; keeps the 120 Hz grow allocation/GPU-cheap. |
| H14 | `park_settle_frames` one settled frame before hide (`notch_shell.rs:1294-1304`) | last committed tree is empty, so the surface releases cleanly | adds 16 ms before the panel hides | **Good trade**; not user-visible (empty shell). |
| H15 | `request_malloc_trim(200)` after hide/artwork (`main.rs:1138-1615`) | returns freed pages promptly | one thread + 200 ms sleep per burst (F12) | **Replace** with a maintenance queue. |

### 5.8 What is already efficient (do not regress these)

- **One-shot deadline scheduling, no polling loops** in the notch state machine: `PendingTimer` slots + `tx.wake_at` (`notch_shell.rs:1147-1160, 1278-1435`). Idle Deep Dormant cancels all timers (`machine.rs:2329-2350`).
- **Media position is interpolated locally** (`PlaybackClock`), so a 1 s UI label does not poll the player; AppleScript only runs on distributed notifications or transport commands (`media.rs:701-750`).
- **Audio activity is a CoreAudio property listener**, not a poll (`audio_activity.rs`), and the helper starts only on sustained non-system output (`media_adapter.rs:40-46`).
- **Battery, display, full-screen, focus are notification-based** (`battery.rs:271-330`, `display.rs:194-201`, `fullscreen.rs:721-741`, `focus.rs:64-75`).
- **Bounded caches with gauges** (artwork 126 KiB, thumbs 576 KiB, calendar 128 KiB, shelf text 256 KiB).
- **Rune steady-state frames allocate nothing** and the view is not rebuilt during spring animation; `live_only` updates avoid commits for the spectrum (`rune/tests/alloc.rs`, `notch_shell.rs:1405-1432`).
- **GPU release after 3 s** (#63) returns 26 MB; **Settings is native AppKit** with 0 MB graphics (`gate-ca-evidence.md`).
- **ImageIO decodes artwork at display size**, avoiding a 5.5 MB full-frame RGBA intermediate (`artwork.rs:1-12`).
- **`rune` default features are off**, fonts not embedded, tooling not built.

These are the reasons the product can honestly sit at ~12 MB deep and ~0.002% idle. The audit's criticism is that the *spikes* and the *instrumentation* are not held to the same standard.

---

## 6. Testability & observability

**What can be tested without the real OS today.** `glance-core` is a pure state machine with 325+ tests; `glance-e2e` has a `CoreNotchDriver` and a `LiveAppDriver`; `glance-ui` has headless scene tests; Rune has deterministic clocks and allocation tests. The timer/scheduling logic is testable headlessly today.

**What cannot.**
- **Memory and wakes.** The gate can measure them only on a Mac, and the measurement apparatus itself adds ~14 MB (issue #86). There is no in-product wake counter (`ri_pkg_idle_wkups`/`ri_interrupt_wkups` are already available in `rusage_info_v4` at `memory.rs:79-118` but not exposed).
- **Allocations in production.** `Counting` exists, but it is always on and cannot be turned off to compare; there is no per-scenario allocation budget.
- **Thread counts.** `per_thread_cpu` exists but no thread-count/creation-rate metric; the gate only sees names in `sample` output.
- **Child processes.** No metric; the media probe's two `perl` processes are invisible.
- **Build time and binary size.** Not measured or budgeted anywhere.

**What a user bug report in this area would let us diagnose today.** Very little: `Glance.log` records Calendar transitions only; Settings has no product log; the hover log records hover decisions but not CPU/wakes; the Memory pane shows live numbers only while open. A user saying "Glance used 300 MB and my battery drained" cannot attach a timeline.

**Missing seams.**
1. A `RuntimeMetrics` seam: `wakeups`, `threads`, `allocations`, `footprint`, `gpu_bytes`, sampled on demand and logged on state transitions.
2. A `PerformanceContract` seam: per-state budgets in code, consumed by the gate and by a user-visible "Diagnostics" export.
3. A `GpuLifecycle` seam: explicit `Absent/Prewarming/Live/Parked` state with counters, so "why is 26 MB retained?" is answerable from a log line.
4. A `MediaProbe` seam: in-process vs adapter, with a counter for child processes and probes.

---

## 7. Target architecture for this area

### 7.1 The efficiency budget per state (the contract)

| State | Timer wakes/s | CPU % (idle) | Footprint MB | GPU MB | Threads (steady) | Notes |
|---|---:|---:|---:|---:|---:|---|
| Deep Dormant | 0 | ≤0.01 | ≤12 (pre-Settings), ≤22 (post-Settings) | 0 | main + media-adapter | stationary pointer; no GPU |
| Warm Dormant (first 3 s) | 2 one-shots | ≤0.01 | ≤16 | 0–26 until release | + present worker until release | release is a one-shot |
| Compact static | 0 | ≤0.01 | ≤19 | surface only | + present | no media |
| Compact playing | 1 (label) + notifications | ≤0.03 | ≤22 | surface only | + present + media worker | CA synth bars, no app frames |
| Expanded static | 0 (current 120) | ≤0.03 | ≤28 | surface + layers | + present | poll removed by hitTest |
| Expanded animating (≤0.5 s) | 120 frames (display link) + poll | ≤8 for the duration | ≤46 peak | ≤55 AGX | + present | target CA: ≤2% and ≤35 MB, no poll |
| Settings General/Media | 0 | ≤0.02 | ≤24 | 0 | + AppKit | no sample loop |
| Settings Memory live | 0.1 (10 s) | ≤0.10 | ≤26 | 0 | + telemetry while visible | sample off-main |
| Startup high-water | — | — | ≤28 | 0 until first hover | prewarm only on intent | no launch GPU |
| Long session (2 h soak) | same as state | same | no upward slope; ≤30 | 0 at rest | no thread growth | malloc zones flat |

These are targets, not measurements; the current certified numbers and the gaps are in §5.2. The budget becomes code:

```rust
pub struct Budget { pub wake_hz: f32, pub cpu_pct: f32, pub rss_mb: f32, pub gpu_mb: f32 }
pub const fn budget(state: NotchPhase, settings: Pane, media: bool) -> Budget { … }
```

and the gate asserts `measured <= budget` per stage. The README is generated from the same table, so a number cannot be published without an assertion (F21).

### 7.2 The architecture that achieves it by construction

1. **One runtime, one deadline heap.** The main run loop owns a `BinaryHeap<Deadline>`; each subsystem arms a deadline, the loop sets one `CFRunLoopTimer`/`NSTimer` at `min()`. No subsystem owns a timer, thread or polling loop. Rune already implements this for the overlay (`Tx::wake_at`, `poll`); v1.4's native runtime should reuse the idea, not reinvent per feature.
2. **GPU as a state machine tied to visibility, not process life.** `Absent → Prewarming → Live → Parked`; `Prewarming` starts only on first intent (hover delay/menu), never at launch; `Parked` drops the device after 3 s. No unconditional `prewarm_gpu`.
3. **No measurement in the product build.** `qa` feature; `glance-qa` crate; `os_signpost` for trace; malloc zones for memory; a separate QA binary/feature with a product object-code hash. Product has zero `GLANCE_*` reads.
4. **Bounded memory by type, not by discipline.** Every cache is a `Cache<T>` with a `Budget` and a `clear()`; a debug assertion runs on insert; the gate reads the same budgets. No `Vec` in a static without a cap.
5. **Retained UI, zero per-frame app work.** CA layers + `CASpringAnimation` for motion; text is a property write, not a layout rebuild; a 1 s label is a glyph-slot swap; no `view()` per frame; a custom `hitTest:` instead of a 120 Hz cursor poll. This is Rune's retained model generalized, then moved to the window server in v1.4.
6. **Blocking I/O only on workers; no worker per interaction.** One maintenance queue for trims; one media worker; one telemetry worker while visible; one Settings build state machine on main. A `Worker` RAII type registers/unregisters and asserts zero after close.
7. **Media truth from one in-process source.** `MRMediaRemoteGetNowPlayingInfo` callback for probe/position; the helper only for the browser stream that needs it; no child process on hover.
8. **System lifecycle is a first-class event.** `SystemWillSleep`/`SystemDidWake` cancel timers, release GPU, freeze the clock, re-enumerate on wake.

### 7.3 Interfaces / data shapes

```rust
// One deadline scheduler, owned by the runtime.
pub struct Scheduler { due: BinaryHeap<Reverse<Deadline>>, next: Option<Instant> }
impl Scheduler {
    pub fn arm(&mut self, at: Instant, kind: DeadlineKind);
    pub fn cancel(&mut self, kind: DeadlineKind);
    pub fn next(&self) -> Option<Instant>;
    pub fn fire_due(&mut self, now: Instant) -> SmallVec<[DeadlineKind; 8]>;
}

// GPU lifetime is a state machine, not a boolean.
pub enum Gpu { Absent, Prewarming, Live(LiveGpu), Parked }
impl Gpu {
    pub fn on_intent(&mut self, now: Instant);   // first hover/menu
    pub fn on_visible(&mut self);
    pub fn on_hidden(&mut self, now: Instant);   // arms Parked at +3 s
    pub fn on_park_due(&mut self, now: Instant);
}

// Every cache is bounded and reports itself.
pub trait BoundedCache { fn bytes(&self) -> usize; fn budget(&self) -> usize; fn clear(&mut self); }

// Measurement is a feature, not an if.
#[cfg(feature = "qa")]
pub struct Probe { alloc: Counting, trace: TraceRing, wakes: WakeCounter }
#[cfg(not(feature = "qa"))]
pub struct Probe; // zero-sized, all methods inline to nothing

// One contract consumed by gate + docs + diagnostics.
pub struct PerformanceContract { states: &'static [StateBudget], build: BuildBudget }
```

### 7.4 Before / after (estimates)

| Metric | v1.3.3 (certified/measured) | Quick wins (1.3.x) | v1.4 native |
|---|---:|---:|---:|
| Startup high-water | 66.58 MB | 22–28 MB | 20–24 MB |
| Deep Dormant | 11.91 MB | 11.5–12 MB | 9–11 MB |
| Compact | 18.72 MB | 18.5 MB | 16–18 MB |
| Expanded | 28.24 MB | 28 MB | 18–22 MB |
| Settings open / closed | 26.33 / 22.72 MB | 24–25 / 22.7 MB | 22–24 / 20–22 MB |
| Hover peak | 124–133 MB | 120 MB | 25–35 MB |
| Long-session floor | ~50 MB, drifting | ~45–50 MB | 25–30 MB, flat |
| Binary | 26.23 MB | 25.5–26 MB | 8–12 MB |
| Unique crates | 347 | 347 | ~90–120 |
| Clean build | unmeasured (~8–15 min est.) | ~8–15 min | 2–4 min |
| Settings idle (Memory) | 0.117–0.18% | 0.04–0.06% | ≤0.03% |
| Threads per Settings open | ~35–45 transient | 0 | 0 |
| Child processes per hover | 2 (no audio) | 0 | 0 |
| Wakes/s Deep | 0 timer / mouse-move wakes | 0 timer / scoped tracking | 0 timer / scoped tracking |
| Wakes/s Compact playing | 1 label | 1 label | 1 label (or CA text) |
| Wakes/s Expanded static | **120 (Rune poll)** | 120 | 0 (hitTest) |

Quick-win bundle = F1 (lazy GPU) + F2 (no counting allocator in release) + F3 (no thread-per-step) + F5 (no per-hover process) + F10/F11/F12 (telemetry/prewarm/trim) + F19 (stop hidden label). It does not require v1.4 and is independently shippable.

### 7.5 Migration path (shippable at every step)

1. **Baseline (1 week).** Add `wakeups`, `thread_count`, `child_count`, `allocations` to the QA build; record per-state budgets; make the gate assert them. No product change. This makes every later claim measurable.
2. **Rune fork: lazy prewarm (1 week).** Add `GpuPrewarm::OnFirstShow`, stop `prewarm_gpu()` at launch, keep the 3 s park. Gate startup peak + first-hover latency. Rollback: `Eager`.
3. **QA separation (1–2 weeks).** `qa` feature/`glance-qa` crate; product allocator `System`; `os_signpost`; remove `GLANCE_*` from product; keep a product identity hash. Gate visible + hidden memory on the same product code.
4. **Settings scheduling (1–2 weeks).** Replace `schedule_selector_after` with one main-loop timer; keep panes current; remove `postSwitchApply`; reduce prebuild to active + first card; 10 s heartbeat. Ten-run latency gate.
5. **Media probe (1 week).** In-process `MRMediaRemoteGetNowPlayingInfo`; probe on expand only, 5 s reuse; keep adapter fallback. Child-process gate.
6. **Lifecycle (1 week).** Sleep/wake events, maintenance queue, scoped hover tracking (if it survives measurement), `objc2` unification only if v1.4 slips.
7. **v1.4 native notch (weeks).** Core Animation runtime, CA springs, CoreText labels, one panel per display; remove `glance-ui`, Rune, wgpu, winit, parley. Re-run the full budget. Rollback `GLANCE_NOTCH=rune`.
8. **Post-cutover (1 week).** Delete dead gate experiments, `settings_shell`, `qa_*` branches from the native path; regenerate docs from the contract; add a build-time/size CI budget.

Each step has a rollback flag and a gate assertion; no step depends on a later one except 7.

---

## 8. Cross-area observations

- `crates/glance-macos/src/settings_window.rs:3466` admits staged layout "can leave the window at the content view's fitting height" — Settings layout auditor; the forced `layoutSubtreeIfNeeded` sites are the performance symptom.
- `crates/glance-macos/src/settings_window.rs:3046` copies `anchor_scroll.frame()` at build — Settings scroll/layout auditor.
- `crates/glance-app/src/main.rs:2250-3419` is a single 1,170-line function that mixes startup, observer installation, and six harness branches — app architecture auditor.
- `crates/glance-app/src/main.rs:718-1053` embeds 30 QA scenes and sample artwork in the product spec — test/product separation auditor.
- `crates/glance-core/src/platform.rs:4` imports `rune_core::machine::Attempt`; `glance-core` depends on Rune just for a timer token — core/UI seam auditor.
- `crates/glance-macos/src/media_adapter.rs:258-345` polls a child every 20 ms — media auditor; the same process model is used by the release gate.
- `docs/regressions.md:132` (REG-138) records that Settings was certified in background mode while real use measured 33–35 MB — gate/observability auditor.
- `tools/vsession/evidence/v133-final/README.md` and `tools/vsession/evidence/v133-release/README.md` show the final gate blocked on calibration/scroll, not run clean — release-process auditor.
- `crates/glance-macos/src/settings_window/views.rs:385-388` allocates a string per label comparison — Settings UI auditor (micro-alloc).
- `README.md:45-50` state table does not match certified numbers; `README.md:36` "0 wakes/s" excludes mouse-move wakes — docs/claims auditor.

---

## 9. Open questions for the user / lead

1. **Startup vs first-hover.** Is a slower *first ever* hover acceptable to remove the 66 MB launch spike? (Subsequent hovers are unchanged.) If not, the spike is the price of instant first reveal.
2. **Idle compact vs fragmentation.** If v1.4 slips, would you accept ~18.7 MB idle compact (device kept warm) to eliminate the 50–76 MB long-session drift? This is a direct memory-vs-churn trade.
3. **Settings freshness.** Is a 10 s Memory heartbeat acceptable versus 5 s, for ~3× lower Settings idle CPU?
4. **First-switch budget.** Is a 20–30 ms first switch to a never-visited pane (with a skeleton) acceptable to stop prebuilding all panes? Or is the current 4–8 ms worth the eager work?
5. **Binary size vs panic safety.** Is 3.95 MB (+17.7%) worth keeping `panic=unwind` for ObjC callback containment, or should a no-panic audit enable `abort`?
6. **Hover detection.** Is a tiny tracking window over the notch acceptable (instead of the global mouse monitor), given the click-through/focus constraints?
7. **Measurement visibility.** Should the product expose a user-exportable diagnostics bundle (wakes, footprint timeline, GPU state) so bug reports like "it used 300 MB" are diagnosable?
8. **Certification tier.** Should the release gate require the quiet-host `--final` run again, or is the hidden-tier + calibration sufficient? The v1.3.3 numbers (0.18% Memory) suggest the former.

---

## 10. Coverage table

Method: `rg` over every file for threads, timers, observers, `Duration`, `spawn`, `env`, `format!`, `clone`, `Vec`, `cache`, `sleep`, `poll`, `wake_at`, `prewarm`; full reads of the performance-relevant files; partial reads of large UI/gate files. This is a cross-cutting audit, not a line-by-line ownership review; the table states exactly what was read.

### 10.1 `crates/glance-app/src`

| File | Lines | Read |
|---|---:|---|
| `hover_log.rs` | 182 | **full** |
| `live_e2e.rs` | 1393 | partial: 1-80, 1240-1393; grep for threads/env |
| `main.rs` | 7279 | partial: 1-180, 718-1137, 1135-2087, 2250-3420, 3420-3670, 4314-4433, 4765-4850, 5850-6050, 7024-7279; grep for all timers/env/gate |

### 10.2 `crates/glance-core/src`

| File | Lines | Read |
|---|---:|---|
| `background.rs` | 157 | partial: grep + env/forwarding |
| `battery.rs` | 374 | partial: constants + alert lifecycle |
| `calendar.rs` | 948 | partial: 1-200, 300-430, 525-850 |
| `calendar_worker.rs` | 697 | partial: 1-120, 560-697, 630-697 |
| `config.rs` | 314 | partial: constants/defaults |
| `contrast.rs` | 728 | not read (grep only; no hot path) |
| `data_root.rs` | 350 | partial: 1-200 |
| `diag.rs` | 78 | **full** |
| `display.rs` | 512 | partial: 380-465 + grep |
| `drop.rs` | 277 | partial: grep |
| `drop_payload.rs` | 845 | not read (grep only) |
| `focus.rs` | 242 | partial: grep |
| `hotkey.rs` | 266 | not read (grep only) |
| `lib.rs` | 30 | **full** |
| `machine.rs` | 2609 | partial: 1-180, 300-700, 900-1120, 1200-1500, 1800-1950, 2100-2450, 2480-2520; grep for every effect/timer |
| `media_adapter.rs` | 667 | partial: constants + session timings |
| `media_artwork.rs` | 332 | partial: grep |
| `media_clock.rs` | 557 | partial: constants + grep |
| `media.rs` | 1377 | partial: 1-180, 380-470, 640-720, 860-920, 1060-1200, 1240-1250 |
| `media_session.rs` | 498 | partial: constants |
| `media_time.rs` | 599 | partial: geometry/`next_update_due` |
| `motion.rs` | 323 | partial: constants |
| `platform.rs` | 733 | partial: 1-120, 360-480 |
| `presentation.rs` | 294 | **full** |
| `settings.rs` | 1421 | partial: 60-140, 900-1330 |
| `share.rs` | 259 | not read (grep only) |
| `shelf.rs` | 2392 | partial: 1-110, 540-640, 760-820, 1060-1330, 1360-1430, 1560-1700 |
| `telemetry.rs` | 850 | **full** |
| `wake.rs` | 269 | partial: grep |

### 10.3 `crates/glance-e2e/src`

| File | Lines | Read |
|---|---:|---|
| `lib.rs` | 394 | partial: grep |
| `live.rs` | 921 | partial: grep (test harness; sleeps not product) |

### 10.4 `crates/glance-macos/src`

| File | Lines | Read |
|---|---:|---|
| `airdrop.rs` | 843 | not read (grep only) |
| `app_identity.rs` | 19 | **full** |
| `artwork.rs` | 224 | **full** |
| `audio_activity.rs` | 583 | **full** |
| `battery.rs` | 397 | partial: 1-120, 230-330 |
| `calendar_auth.rs` | 6 | **full** |
| `calendar.rs` | 841 | partial: 280-380 + grep |
| `display.rs` | 224 | **full** |
| `drop.rs` | 833 | partial: 200-290, 700-760 + grep |
| `focus.rs` | 224 | partial: 1-100 |
| `fullscreen.rs` | 788 | **full** |
| `hover.rs` | 614 | **full** |
| `lib.rs` | 26 | **full** |
| `media_adapter.rs` | 1583 | partial: 1-120, 220-420, 560-980, 1070-1265, 1460-1490 |
| `media.rs` | 1345 | partial: 1-1340 (tests skimmed) |
| `media_time.rs` | 1740 | partial: 250-400, 900-1100, 1120-1370, 1460-1560 |
| `memory.rs` | 475 | **full** |
| `objc_guard.rs` | 79 | **full** |
| `pasteboard.rs` | 598 | not read (grep only) |
| `quicklook.rs` | 641 | partial: 1-220, 440-620 |
| `settings_window.rs` | 5834 | partial: 560-680, 940-1810, 2560-3000, 3180-3300, 3400-3770, 3880-3940, 4080-4250, 4400-4460, 4680-4830, 5000-5060, 5750-5810; grep for all timers/threads/env |
| `settings_window/ca_trace.rs` | 141 | partial: grep |
| `settings_window/gate.rs` | 740 | partial: 1-130, 380-530, 640-700; grep for every note/trace |
| `settings_window/pages.rs` | 1104 | partial: 488-680, 1034-1115 |
| `settings_window/session_log.rs` | 43 | **full** |
| `settings_window/telemetry.rs` | 109 | **full** |
| `settings_window/theme.rs` | 90 | partial: grep |
| `settings_window/views.rs` | 2732 | partial: 44-120, 300-415, 1370-1450, 1490-1600, 1810-2250; grep for draw/timer |
| `shelf.rs` | 614 | partial: 480-540 + grep |
| `tray_icon_mask.rs` | 47 | not read (grep only) |
| `tray.rs` | 484 | partial: 140-240, 440-480 |
| `window.rs` | 586 | partial: grep |

### 10.5 `crates/glance-ui/src`

| File | Lines | Read |
|---|---:|---|
| `battery.rs` | 201 | partial: grep |
| `calendar_strip.rs` | 702 | partial: 240-280, 400-430, 560-700 |
| `contrast.rs` | 25 | **full** |
| `hotkey.rs` | 67 | partial: grep |
| `icons.rs` | 350 | partial: grep |
| `lib.rs` | 11 | **full** |
| `music.rs` | 1016 | partial: 90-380, 440-470, 520-660 |
| `notch_shell.rs` | 1921 | partial: 1-540, 840-1540, 1546-1921 |
| `shelf.rs` | 1106 | partial: 100-280, 440-480, 650-820, 980-1060 |
| `theme.rs` | 407 | partial: 1-160, 250-360 |

### 10.6 Build / docs / scripts / history

| File | Lines | Read |
|---|---:|---|
| `Cargo.toml` | 73 | **full** |
| `crates/*/Cargo.toml` (5) | 384 | **full** |
| `Cargo.lock` | 3843 | parsed programmatically (371 packages, dependency graph) |
| `rust-toolchain.toml` | 4 | **full** |
| `scripts/bundle-macos.sh` | 178 | **full** |
| `README.md` (memory/perf/roadmap sections) | 325 | lines 31-70, 95-130, 198-265; grep for all MB/ms/CPU/fps |
| `docs/gate-mem3-evidence.md` | 99 | **full** |
| `docs/memory-switch-attribution.txt` | 50 | **full** |
| `docs/gate-ca-evidence.md` | 134 | **full** |
| `docs/v133-perf-residuals.md` | 102 | **full** |
| `docs/settings-redesign-status.md` | 663 | lines 1-40, 50-90, 363-470, 480-625, 640-700 |
| issues #63 #64 #65 #67 #86 | — | **full** |
| `git log` memory/perf/wake/alloc/latency/fps/frame | ~70 commits | **full** (subjects reviewed; key commits checked) |
| `tools/vsession/evidence/v133-release/gate.log` | — | lines 13-15, 43-45 |
| `tools/vsession/evidence/v133-final/README.md` | — | **full** |
| `tools/vsession/evidence/v133-release/README.md` | — | **full** |

### 10.7 What this audit could not measure

- No `cargo build/test/check` (brief rule; no Mac; `cargo` is not installed in this Linux audit container).
- No live Mac, no `powermetrics`, no `vmmap`, no `heap`, no process sampling. All Mac numbers are quoted from the repo's evidence, labeled MEASURED-by-repo; all attributions beyond those quotes are labeled INFERRED/SPECULATIVE.
- `cargo tree`/`cargo metadata` were unavailable (`cargo: No such file or directory`); the dependency graph was reconstructed from `Cargo.lock` with a Python TOML parser.
- No `target/` or `dist/` directory exists in this checkout, so no binary/rlib sizes could be inspected directly; the 26.2 MB figure is from the repo's own measurement.

