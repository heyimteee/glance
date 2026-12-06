# 02 — Application composition root and runtime wiring audit

Auditor scope: `crates/glance-app/src/main.rs` (7,279), `crates/glance-app/src/live_e2e.rs` (1,393), `crates/glance-app/src/hover_log.rs` (182), `crates/glance-app/Cargo.toml`, `crates/glance-app/tests/*.rs` (headless_e2e 2,027, hotkey_live 293, wake_live 337, notch_contrast_live 259, live_window_contrast 157, cold_open_live 72), workspace `Cargo.toml`, `git log -- crates/glance-app`.  Commit: `02629e6` (v1.3.3).

All line references are repo-relative and from `02629e6`. References beginning `rune/…` are the pinned Rune checkout at `~/.cargo/git/checkouts/rune-bbfe5f2e091d7bf2/81a4765/`, not this repo. Numbers labelled MEASURED come from a command shown in-line; READ means I read the code; INFERRED is a conclusion from read code; SPECULATIVE is flagged.

---

## 0. Executive summary

The composition root is not a composition root. It is a 7,279-line binary that contains a ~1,670-line product assembly path and **5,609 lines (77%) of harness, gate, QA, probe and scene-fixture code that ships in the same binary and is selected at runtime by 55 distinct `GLANCE_*` variables and 16 `--glance-harness=` names**. The product path itself is recognisable and mostly sensible — one Rune event loop, one `NotchMachine`, one command sink, adapters behind `glance-macos` — but it is assembled by a 1,170-line function with nine `thread_local!` slots, eleven global evidence atomics and one 574-line closure that mixes seventeen concerns. The `PlatformBridge` trait that `glance-core` documents as "the primary OS seam" is implemented only by `FakePlatform` and one test double; production never implements it (MEASURED: `grep -rn 'impl PlatformBridge for' crates/` returns only `platform.rs:627` and a test). The gate that certifies memory, focus and latency is ~4,550 lines spread over three crates and two shell scripts, and it drives the shipped binary through stdout strings and fixed sleeps.

The result is the property the user is feeling: **the tested app is not the shipped app, in both directions.** Headless tests run a *different* `AppSpec` (`notch_app_spec`, 40 scenes) and never execute `attach_native_notch_overlay`; the live parity suite runs the real composition but with four subsystems switched off by `GLANCE_LIVE_E2E` (media monitor, battery monitor, passive edge monitor, shelf persistence loader) plus the calendar and hover-paste paths disabled by dispatch and by `BackgroundMode`; the release gate runs the shipped binary but with every key request suppressed, so the keyboard path is only ever proven *not* to run. Nothing in the product checks that the overlay, tray, edge monitor or display observer actually came up, and there is no sleep/wake observer anywhere in the repository. A user whose notch fails to appear, or whose calendar is a week stale after a lid close, has no log to send: `Glance.log` receives calendar lines only, and the one Settings log is disabled for the production bundle id.

### Top 10 findings

| # | Finding | Severity |
|---|---|---|
| F1 | 5,609 of 7,279 lines (77%) in the shipping composition root are harness/gate/QA/scene code; 18 of 19 thread-spawn sites are harness; 232 `thread::sleep` calls orchestrate it | **P1** |
| F2 | Subsystem install failure is silent and unbounded: `overlay.availability()/failure()`, `window_error()`, tray `None`, edge-monitor `None`, display-observer `None` are never checked or logged; the app runs fully inert with no diagnosis | **P1** |
| F3 | No system sleep/wake or wake-from-lid lifecycle exists anywhere (`grep -rni 'didwake\|willsleep'` = 0 hits); timers, calendar midnight rollover, media position and the retained GPU surface are not revalidated after sleep | **P1** |
| F4 | Effect execution is one 574-line closure over 40 `PlatformCommand` variants mixing 17 concerns, fed by 9 thread-local adapters and 5 `Arc<Mutex<Option<…>>>` slots; `PlatformBridge` is declared but never implemented in production, and two commands are silently swallowed | **P1** |
| F5 | The Settings window lifecycle is a hand-maintained two-phase handshake across four closures and five statics; the notch phase is mirrored into `live_phase: AtomicU8` and is stale half the time (the only reader's value is overwritten) | **P1** |
| F6 | Certification is ~4,550 lines across `main.rs`, `glance-macos/settings_window/gate.rs`, `glance-core/telemetry.rs` and two scripts, driven by 132 sleeps and stdout string scraping; the thresholds, the staging and the assertions have no single owner | **P1** |
| F7 | `NSApplicationDidChangeScreenParametersNotification` is observed twice (display observer + fullscreen monitor) and panel creation is installed twice (`on_created` + a duplicated post-`overlay()` path) with different steps | P2 |
| F8 | Every subsystem is installed synchronously on the app-factory critical path (tray, displays, SkyLight query, MediaRemote `dlopen`, an AppleScript media probe, Settings text prewarm, first GPU surface); the 66.58 MB startup peak is this first-surface/device pool plus text prewarm | P2 |
| F9 | The test seam changes the composition it claims to certify: 4 subsystems off under `GLANCE_LIVE_E2E`, background mode drops 2 command classes, `record_action`→`construct_actions` is a hand-maintained 29→25 mapping that silently drops new commands, and the observation schema is duplicated field-for-field between app and test crate | P2 |
| F10 | Four log sinks, zero `diag::log` calls in `glance-app`, six product-path `eprintln!`s that go nowhere in a bundled `.app`; a user report about Settings, dormancy or a failed open cannot be diagnosed | P2 |

(P2/P3 findings F11–F15 are in §2: env-var config with argv-only guards, fixtures in the product binary, the startup shelf-loader race, dead phase codec and `args()` panic, and destructive shutdown under a "trim caches" command.)

### The single highest-leverage change

**Make `glance-app` a library with one `Host` that assembles explicit `Ports` and `Subsystem`s, and move every harness except the two certification gates into a separate `glance-harness` binary that links that same library.** This one move: takes ~4,400 lines of non-certification harness and scene code out of the shipped binary and moves a further 1,393 (`live_e2e`) into the harness crate; gives the product one exhaustive effect dispatcher (instead of a closure plus nine thread-locals); makes "did the subsystem start?" answerable (health check + one log line per port); turns the parity suite into a test of the same assembly the user runs; and shrinks `main.rs` from 7,279 lines to ~90 with no user-visible behaviour change. It is the enabling change for fixing F2–F5 and F7–F10; F6 is a policy decision (§9 Q1).

---

## 1. Map of the area

### 1.1 What the crate is

`crates/glance-app` has **no library target**: `Cargo.toml` declares no `[lib]`, and `main.rs` is the only source file plus two modules (`hover_log`, `live_e2e`). Everything the app knows how to do is reachable only by executing the binary. This is the structural fact behind almost every finding: there is no way to construct the application in a test without `exec`ing it, no way to substitute a port, and no way to compile the harness out without also compiling out the only entry point.

Two build facts matter:

- `default = []`; `dev-tooling = ["rune/tooling"]` (`crates/glance-app/Cargo.toml:9-11`). `scripts/bundle-macos.sh:60` builds `cargo build --release --locked -p glance-app` with **no feature**, so the shipped binary has no Rune tooling and cannot parse `--scene/--snap/--tree/--script`. `rune::is_headless()` returns `false` in release (`rune/crates/rune/src/tooling/args.rs:342`, and the `WITHOUT_TOOLING` const at `tooling.rs:268`).
- Consequently the 337-line scene table and 535 lines of synthetic fixtures (`main.rs:183-1054`) are **unreachable in the shipped binary but still compiled into it**. The `dev-tooling` feature is not used by CI or any script (MEASURED: `grep -rn 'dev-tooling'` finds only `Cargo.toml`, `README.md:193`, `implementation_plan.md:302`).

`main.rs` is `#![forbid(unsafe_code)]` (line 1). All FFI is behind `glance-macos`. That is a genuine architectural asset and should be preserved: the composition root is safe Rust, and its untrustworthiness is structural, not memory-unsafe.

### 1.2 Complete item map of `main.rs`

Every top-level item, its line range, its concern, and where it belongs in a properly designed root. "Harness" means it never executes on a normal launch; "Scene" means test-only fixture/table; "Dead" means nothing reads it.

| Lines | Item | Concern | Belongs in |
|---|---|---|---|
| 1-5 | `#![forbid(unsafe_code)]`, `#[global_allocator]` | process setup / telemetry | unchanged |
| 7-13 | imports, `mod hover_log`, `mod live_e2e` | wiring | `lib.rs` |
| 15-33 | 5 evidence atomics + `SHELF_PASTE_SHORTCUT_REGISTERED` | gate evidence | `Diagnostics` port / harness |
| 35-73 | imports | wiring | — |
| 76-81 | `OpenSettingsWindow`, `SettingsWindowSlot` | Settings host | `app/settings_host.rs` |
| 82-104 | `settings_visible/status/displayed_mb` | Settings host | `app/settings_host.rs` |
| 105-120 | `SETTINGS_HOST_CLOSED`, `SETTINGS_HOST_CLOSE_COUNT`, `SETTINGS_WINDOW_GENERATION`, `CALENDAR_RECHECKS`, `SETTINGS_REQUEST_MS` | gate evidence + Settings host | split: host state vs `Evidence` |
| 121-125 | `gate_peer_bundle` | gate | `gate/` |
| 126-131 | `unix_ms_now` | gate timing | `gate/` |
| 134-159 | `CalendarSlot`, `ShelfSlot`, 9 `thread_local!` adapters | ports / lifecycle | `app/ports.rs` + `app/lifecycle.rs` |
| 160-175 | `notch_config_with_env_overrides` | config | `HostOptions` |
| 179-182 | `SCENE_*` constants | scene | `scenes.rs` (feature) |
| 183-341 | `scene_week_bounds`, `sample_calendar_*_snapshot` ×4 | scene | `scenes.rs` |
| 342-435 | `sample_shelf_photo_thumbnail`, `sample_shelf_pdf_thumbnail`, `rounded_*_alpha` | scene | `scenes.rs` |
| 436-467 | `sample_populated_shelf_scene` | scene | `scenes.rs` |
| 468-585 | `sample_horizon_artwork`, `sample_amber_artwork`, `sample_soak_artwork` | scene / soak | `scenes.rs` |
| 588-632 | `sample_soak_shelf_scene` | soak | harness |
| 634-717 | `sample_playing/paused/system/unknown_system_track` | scene / soak / probes | `scenes.rs` |
| 718-1054 | `notch_app_spec` + 40-scene table | scene host | `scenes.rs` (feature) |
| 1055-1063 | `encode_phase` | dead mirror | delete |
| 1064-1072 | `decode_phase` | dead mirror | delete |
| 1073-1091 | `load_runtime_config` | startup | `app/host.rs` |
| 1092-1118 | `resolve_initial_display_target` | startup | `app/host.rs` |
| 1119-1134 | `native_root_app_spec` | startup | `app/host.rs` |
| 1135-1140 | `trim_ephemeral_caches` | memory policy | port |
| 1141-1146 | `close_open_settings` | Settings host | `app/settings_host.rs` |
| 1147-1168 | `sync_open_settings_from_overlay` | Settings host | `app/settings_host.rs` |
| 1169-1186 | `harness_active`, `harness_name` | harness selection | `HostOptions::from_args` |
| 1187-1223 | `enforce_harness_data_isolation` | harness safety | harness binary |
| 1224-1242 | `pacing_probe_enabled`, `background_mode`, `settings_open_mode` | policy | `HostOptions` |
| 1243-1457 | `open_or_focus_settings_from_overlay` | Settings open | `app/settings_host.rs` |
| 1458-1487 | `load_runtime_shelf_store`, `spawn_startup_shelf_loader` | shelf port | `app/ports/shelf.rs` |
| 1488-1495 | `StartupEnvironment` | startup | `app/host.rs` |
| 1496-2069 | `wire_overlay_command_sink` (40 arms) | effect executor | `app/ports/*` (6 files) |
| 2070-2088 | `with_lazy_calendar` | calendar port | `app/ports/calendar.rs` |
| 2089-2111 | `with_lazy_shelf` | shelf port | `app/ports/shelf.rs` |
| 2112-2137 | `with_lazy_airdrop` | airdrop port | `app/ports/airdrop.rs` |
| 2138-2174 | `EdgeMonitorState`, `edge_monitor_state`, `inject_edge_pointer_now` | harness seam into a product port | harness test hook on the port |
| 2175-2234 | `on_quit` | lifecycle teardown | `Ports::shutdown()` / `Subsystem::stop` |
| 2235-2249 | `install_overlay_drop_target` | port (drop) | `app/ports/overlay.rs` |
| 2250-2375 | `attach_native_notch_overlay` assembly half | host | `app/host.rs` |
| 2377-2419 | `--open-settings` manual QA thread | harness | harness binary |
| 2421-2434 | QA placement (`qa_set_bottom_left`) | harness | harness |
| 2436-2472 | `real-input` harness | harness | harness |
| 2477-2499 | gate/close-memory/shell-probe/focus-ab dispatch | harness | harness |
| 2501-2581 | `cold-open` harness (81 lines inline) | harness | harness |
| 2583-2708 | `settings-soak` harness (126 lines inline) | harness | harness |
| 2710-3191 | `settings-qa` harness (482 lines, 32 child launches) | harness | harness |
| 3193-3369 | subsystem installs (edge, tray, display, fullscreen, media, battery) | lifecycle | `app/lifecycle.rs` |
| 3370-3413 | `wire_overlay_command_sink` call, live-e2e, shelf loader, harness dispatch | host | `app/host.rs` |
| 3420-3434 | `latest_wake_sample` (push a closure, sleep 6 ms, read a mutex) | gate | `gate/` |
| 3436-3447 | `latency_percentile` | gate / probes | `gate/` |
| 3448-3596 | `spawn_pacing_probe` | harness | harness |
| 3597-3659 | `wake_autopilot_trials`, `spawn_wake_autopilot` | harness | harness |
| 3660-3854 | `spawn_dormant_probe` | harness | harness |
| 3855-3946 | `spawn_compact_live_probe` | harness | harness |
| 3947-4166 | `spawn_media_time_probe` | harness | harness |
| 4167-4221 | `gate_host_label`, `capture_focus_on_ui_thread`, `gate_key_label` | gate | `gate/` |
| 4222-4319 | `GateFocusProbe` | gate | `gate/` |
| 4320-4391 | `StagePeakSampler` | gate | `gate/` |
| 4392-4433 | `spawn_startup_peak_sampler` | gate | `gate/` |
| 4434-4721 | `spawn_soak` | harness | harness |
| 4722-4764 | `sample_calendar_scene_for_week` | scene / soak | `scenes.rs` |
| 4765-5820 | `spawn_release_gate` (1,056 lines) | certification gate | `gate/release.rs` |
| 5821-5849 | `vmmap_graphics_mb` | gate | `gate/` |
| 5850-5940 | `spawn_close_memory_harness` | harness | harness |
| 5941-5991 | `spawn_shell_probe` | harness | harness |
| 5992-7023 | `spawn_gate_settings_harness` (1,032 lines) | certification gate | `gate/settings.rs` |
| 7024-7215 | `spawn_focus_ab_harness` | harness | harness |
| 7216-7219 | `settings_bundle_id` | gate | `gate/` |
| 7220-7279 | `main` | entry point | `main.rs` |

### 1.3 Concern ownership today

Ten concerns live in one file with no module boundary between them:

1. **Process identity / data root / logging** — `main.rs:7221-7232`.
2. **Configuration** — load (`1073`), env override (`160`), save (`1942`), sync to Settings (`1147`).
3. **Display selection** — `1092`, `2262-2277`, observer `3244`.
4. **Overlay lifetime** — spec `2280-2316`, show/hide/prewarm arms `1572-1616`, on-created `2321`.
5. **Effect execution** — `1496-2067`.
6. **Settings host** — slots/statics `76-120`, open `1243`, close `1141`, sync `1147`, evidence `1291-1294`, samplers `1332-1376`.
7. **Lazy adapters** — calendar/shelf/airdrop `2070-2137`, media `3285-3348`, battery `3350`.
8. **Global input policy** — background mode `1228`, counters `2021-2045`, paste shortcut `1672`.
9. **Gate / evidence** — 11 atomics, `3420-4391`, `4765-5820`, `5992-7023`.
10. **Harness hosting** — 16 argv-gated programs inside the product.

The only concern with a real module boundary is `hover_log` (182 lines, product, well designed: bounded channel, one writer thread, rotation, drop-on-full, unit tests). It is also the only product observability that is safe to call from a callback. That is the quality bar the rest of the file should have met.

### 1.4 Real data and control flow

```
                       ┌──────────────────────────── main thread (NSApp run loop) ───────────────────────────┐
 AppKit / CG callbacks │  tray action · display change · fullscreen Space · passive edge · drop view ·        │
 (main queue)          │  Settings controls/close/focus · EventKit callbacks · media notifications           │
                       └───────────────┬──────────────────────────────────────────────────────────────────────┘
                                       │ overlay.update(closure)  [queue + wake, documented in rune overlay.rs:519]
                                       ▼
                       ┌──────────────────────────── OverlayHandle queue (mutex, FIFO) ──────────────────────┐
  worker threads ─────▶│  NotchShellState::dispatch(event, tx)                                            │
  media / calendar /   │    → NotchMachine::handle(event) -> Effects<PlatformCommand>                      │
  gate / probes        │    → NotchShellState::apply_command                                               │
                       │        · Rune-local: ScheduleTimer/CancelTimer, key blur, settle, deferred        │
                       │        · everything else → command_sink(cmd)                                      │
                       └───────────────┬───────────────────────────────────────────────────────────────────────┘
                                       ▼
                       app sink (main.rs:2021)  → BackgroundMode filter + 5 counters + live_e2e::record_action
                                       ▼
                       raw_sink (main.rs:1546)  → 40-arm match
                         ├─ overlay control  (show/hide/resize/input/keys/prewarm/set_display)
                         ├─ Settings host    (hide, SettingsOpened/Closed, open_or_focus)
                         ├─ glance-macos     (calendar, shelf, airdrop, quicklook, pasteboard, media, tray, memory)
                         └─ re-enter overlay.update(…) with a follow-up PlatformEvent
                                       ▼
                       view(): notch_shell::view(state)    poll(): notch_shell::poll(state, now, tx)
                                       ▼                              ▼
                       Rune El tree → Metal (one device per overlay lifetime)   tx.wake_at(next deadline)
```

The machine is the single owner of product decisions. That is correct and is the design ADR 0003 states ("the pure state machine owns the decision; the macOS adapter only forwards the resulting `PlatformCommand`"). What the file does not have is a type that represents "the macOS adapter". Instead the adapter is a closure that captures nine thread-locals, five slots, two `Arc<AtomicU8/U64>` handles, an `AppHandle` and a `BackgroundMode` value. The port exists conceptually (`glance-core/src/platform.rs:455`) but not as a production type.

### 1.5 Threads and run loops

MEASURED (`grep -n 'thread::Builder::new\|thread::spawn'`): 19 spawn sites in `main.rs`, of which **one is product** (`glance-shelf-init`, 1473). `hover_log.rs:59` adds one product thread; `glance-macos` adds 14 named threads (media ×4, malloc-trim, settings ×4, shelf, paste-image, drop-image, EventKit recheck, SW frame), several of which are coalescing workers rather than resident threads.

| Owner | Thread / loop | Lifetime | State it may touch |
|---|---|---|---|
| Rune | main run loop, `view`, `poll`, `on_key`, update queue | process | `NotchShellState`, `NotchMachine`, Rune window/panel |
| AppKit | main queue blocks (Settings, tray menu, observers, drop view) | process | Settings controller (main-only), `overlay.update` producers |
| `glance-macos` media | `glance-media`, `glance-media-adapter`, `-reader`, `-probe-drain` | on demand | adapter internals; delivers via `Arc<dyn Fn>` → `overlay.update` |
| `glance-macos` calendar | `glance-eventkit-recheck` + EventKit main callbacks | on demand | adapter; delivers via callback → `overlay.update` |
| `glance-macos` memory | `glance-malloc-trim` | coalesced, short-lived | malloc zones only |
| `hover_log` | `glance-hover-log` | process | one file |
| shelf startup | `glance-shelf-init` | startup, short-lived | reads `ShelfStore`; delivers `ShelfItemsLoaded` |
| Settings prep | `glance-settings-prewarm`, `-delay`, `-fallback`, `-activate-retry` | short-lived | main-queue blocks |
| harness | 18 named threads + one per gate stage (`StagePeakSampler`, 4339) | until quit | everything, via `overlay.update` and `qa_schedule_main` |

The concurrency *discipline* is better than the file suggests: `OverlayHandle::update` is documented as "runs on the UI thread, in call order" (`rune/crates/rune/src/overlay.rs:519`), every adapter callback hops through it, `glance-macos` enforces main-thread work with `MainThreadMarker` and `schedule_main` (`settings_window.rs:4245-4284`), and `schedule_injected_pointer` hops to the main queue before it calls the app's thread-local seam (`hover.rs:576-581`). I found no cross-thread access to `NotchShellState` that bypasses the queue. The weakness is not a race in the product; it is that **the root has no token or type that proves this**, so every new callback is one `overlay.update` omission away from an AppKit-on-worker-thread crash, and the harness code demonstrates 106 examples of reaching into the state from a worker without any type saying "this is only legal because the queue serialises it".

### 1.6 Implicit ordering catalogue

These are the places where moving one call changes behaviour and nothing in the type system says so.

| # | Ordering | Why it matters | Evidence |
|---|---|---|---|
| O1 | bundle id → data root → `diag::init` → gate peak sampler → `run_windows_with` | every data path keys off the bundle id; the log path keys off the root | `7221-7237` |
| O2 | config → shelf store → displays → active UUID → display target → notch config override → initial state → `set_config` → `app.overlay` | the env override is applied to the machine *after* `from_app_config` only if it differs | `2259-2354` |
| O3 | subsystem installs (edge, tray, display, fullscreen, media, battery) **before** `wire_overlay_command_sink` | a worker that delivers a `MediaUpdate` before the sink exists has its commands dropped (`apply_command` → `command_sink: None`) | `3193-3382`, sink at `1496` |
| O4 | within the wiring closure: `set_command_sink` → `ActiveDisplayChanged` → `FullscreenStateChanged` → `set_displays` → `start_dormant` | `start_dormant` decides warm/compact/suspended from geometry and fullscreen state; a different order enters the wrong phase then corrects it | `2048-2066` |
| O5 | `SettingsOpened` is dispatched **before** the window exists; a failed open must dispatch `SettingsClosed` to unwind | two-phase handshake with a manual rollback; no token represents "Settings is logically open" | `1950-1966`, `1441-1453` |
| O6 | `sync_open_settings_from_overlay` must follow every phase-changing command | eight call sites were added one at a time in commit `07d4598` ("relay every real phase change to Settings"); a ninth is forgotten silently | `1560,1584,1597,1608,1662,1670,1948,3338` |
| O7 | `SETTINGS_REQUEST_MS` must be stamped in the tray callback, not in the overlay update | the gate's target-1 latency origin includes the Rune queue hop if stamped late | `3226-3231` |
| O8 | `reset_tick_window_if_armed()` before the window build | otherwise pre-open ticks count as dropped frames | `1294` |
| O9 | `SETTINGS_WINDOW_GENERATION` advances only when `settings_status().is_none()` | the gate's rapid close→reopen proof distinguishes windows by generation; a reopen during `pending` does not advance it | `1411-1415`, `4894-4908` |
| O10 | `on_created` installs drop view + media-time layer + first-mouse pin; the post-`overlay()` path repeats three of the four | a launch-time panel may be created before the first `on_created`, so both paths must stay in sync, and they already differ (`note_overlay_surface_ready` is missing from the second) | `2321-2339` vs `2361-2366` |
| O11 | `on_quit` teardown order: Settings → drop cache → edge → tray → display → fullscreen → calendar → shelf → airdrop → media → battery | observers must stop before the adapters they can call; dropping an adapter from the wrong thread would trip `MainThreadMarker` | `2175-2231` |
| O12 | gate stage checkpoints are chained: the after-state of stage N is the before-state of N+1 | a stage added without `focus_probe.check` silently narrows the focus contract | `4217-4221`, 40 `check()` calls |
| O13 | `live_e2e` records actions *before* BackgroundMode suppression | the recorded action proves what the machine asked for, not what reached the platform | `2023-2025` |

### 1.7 What each host actually composes

| Host | Entry | AppSpec | Overlay | Services installed | Windows |
|---|---|---|---|---|---|
| Shipped | `main.rs:7253` | `native_root_app_spec` | yes, `on_created`, prewarm | all | 1 root + overlay |
| Headless scenes | `main.rs:7238` | `notch_app_spec` (40 scenes) | **no** | none (`attach…` not called) | 1 plain window |
| Live E2E | `--glance-harness=live-e2e GLANCE_LIVE_E2E=1` | shipped | shipped | media ✗, battery ✗, edge ✗ (unless `GLANCE_LIVE_EDGE_MONITOR=1`), shelf loader ✗, calendar ✗ (disabled by dispatch at `1374`), keys/paste suppressed | shipped |
| Release gate | `--glance-harness=release-gate GLANCE_RELEASE_GATE=1` | shipped | shipped | all, keys/paste suppressed | shipped |
| Settings gate | `--glance-harness=gate-settings` | shipped | shipped | all | shipped |
| 12 other harnesses | `--glance-harness=<name>` | shipped | shipped | all | shipped |

Table evidence: `7238-7250` (headless), `3197-3201` and `3287,3351,3388` (live-E2E exclusions), `2021-2045` (background filter).

### 1.8 Harness entry and probe inventory

All entries are argv-gated by `harness_active(name)` except `--open-settings`; the env column is an additional trigger that, without the argv name, does nothing (`1166-1180`). "Thread" is the thread spawned by the entry.

| Entry (`--glance-harness=`) | Env | Thread | What it does | Exit |
|---|---|---|---|---|
| `release-gate` | `GLANCE_RELEASE_GATE=1` | `glance-release-gate` | full memory/CPU/focus/churn certification (`4765-5820`) | `app.quit()`; exit 1 if failed |
| `settings-soak` | — | `glance-settings-soak` | open → 3 panes → stress → close, N cycles (`2583-2708`) | quit |
| `settings-qa` | `GLANCE_SETTINGS_QA_DIR` | `glance-settings-qa` | one state capture, or 32 `open -W` child launches (`2710-3191`) | quit / `exit(0)` |
| `gate-settings` | — | `glance-gate-settings` | real menu open, activation, cadence, layout audit, idle CPU (`5992-7023`) | quit |
| `focus-ab` | — | `glance-focus-ab` | N cold opens per activation mode (`7024-7215`) | quit |
| `cold-open` | `GLANCE_COLD_ACTIVE` optional | `glance-cold-open` | menu open, click probes, Preview phase label (`2501-2581`) | quit / `exit(3)` |
| `close-memory` | — | `glance-close-memory` | one cold open/close, 30 s settle (`5850-5940`) | quit |
| `shell-probe` | — | `glance-shell-probe` | precreate Settings shell, sample at 0/0.1/30 s (`5941-5991`) | quit |
| `real-input` | — | `glance-real-input` | arm real HID monitors, write target rects (`2436-2472`) | none |
| `pacing` | `GLANCE_PACING_PROBE=1` | `glance-pacing-probe` | warm and post-release present cadence (`3448-3596`) | quit |
| `compact-live` | `GLANCE_COMPACT_LIVE_PROBE=1` | `glance-compact-live-probe` | wait for real compact playback, 5 s idle window (`3855-3946`) | none |
| `media-time` | `GLANCE_MEDIA_TIME_PROBE=1` | `glance-media-time-probe` | expand, 20 s, pause/seek/tab/collapse (`3947-4166`) | quit |
| `dormant` | `GLANCE_DORMANT_PROBE=1` | `glance-dormant-probe` | warm/expanded/warm/deep/wake probe (`3660-3854`) | quit |
| `wake-autopilot` | `GLANCE_WAKE_AUTOPILOT=<n>` | `glance-wake-autopilot` | N real wake cycles (`3604-3659`) | quit |
| `soak` | `GLANCE_SOAK=1` | `glance-soak` | hover/tab/calendar/media/Settings cycles with malloc stats (`4434-4721`) | quit |
| `live-e2e` | `GLANCE_LIVE_E2E=1` | `glance-live-e2e` | stdin JSON protocol, 50 command variants (`live_e2e.rs:202-348`) | `exit(0)` / deferred quit |
| `--open-settings` (arg only) | — | `glance-open-settings` | wait 2 s, open Settings, optional capture (`2377-2419`) | none |

Additional gate threads: `glance-startup-peak` (`4392`, one 6.2 s window) and `glance-stage-peak` (one per stage, `4327-4387`). Product threads: `glance-shelf-init` (`1469`), `glance-hover-log` (`hover_log.rs:59`).

`live_e2e` has four paths beyond the command loop: `maybe_spawn` (argv + env, resets config and calendar, captures baseline focus, `1354-1390`), `defer_quit`/`take_deferred_quit` (defers the product quit until the final observation is flushed, `1341-1352`), the `Wait` path (sleep then a fresh `Snapshot`, `1281-1304`), and `observe` (reads machine, window, focus, media-time, edge monitor, timers and footprint into one 40-field JSON line, `478-653`).

---

## 2. Findings

### 02-F1 — The shipping composition root is 77% harness, gate and scene code; the tested app is not the shipped app

**Severity: P1** (major maintenance cost, false confidence in certification; no immediate user breakage)

**Evidence — MEASURED.** `main.rs` is 7,279 lines. I classified every top-level item by line range (§1.2) and summed the ranges that cannot execute on a normal launch:

| Category | Lines | Where |
|---|---|---|
| Harness entry points and bodies (16 named harnesses + `--open-settings`) | 3,231 | `2377-3191`, `3448-4166`, `4434-4764`, `5850-7215` |
| Release gate + gate helpers | 1,380 | `3420-3447`, `4167-4433`, `4765-5849` |
| Scene fixtures and the 40-scene table | 872 | `183-717`, `718-1054` |
| Harness detection/policy/seams | 108 | `1169-1242`, `2141-2174` |
| Dead phase codec | 18 | `1055-1072` |
| **Total non-product** | **5,609 (77.1%)** | |
| Product assembly + adapters | **1,670 (22.9%)** | remainder |

Supporting counts, all MEASURED with the command shown:

- `grep -c 'thread::Builder::new\|thread::spawn' crates/glance-app/src/main.rs` → 19 sites, 1 product (`glance-shelf-init`, 1473).
- `grep -c 'thread::sleep' crates/glance-app/src/main.rs` → 232; 132 of them after line 4434 (gate/soak). The product path has essentially none (`latest_wake_sample:3432` is gate; `2389-2402` is the `--open-settings` QA thread).
- `grep -c '\.update(' crates/glance-app/src/main.rs` → 128 closures that mutate product state; 106 are in harness ranges.
- `grep -c '\.dispatch(' crates/glance-app/src/main.rs` → 110 event-injection sites.
- `grep -c 'GLANCE_'` → 89 references, 55 distinct names in this one file (96 distinct repo-wide).
- `grep -c '#\[test\]' crates/glance-app/src/main.rs` → 0. The 1,170-line `attach_native_notch_overlay` has no unit test of any kind.
- `live_e2e.rs` is a further 1,393 lines of harness that is compiled into the shipped binary unconditionally (`mod live_e2e;` at line 13, no `cfg`).

History confirms this is append-only, not settled: `git show <rev>:crates/glance-app/src/main.rs | wc -l` gives **178 → 2,265 → 4,512 → 5,336 → 6,057 → 7,279** at `46a59fd` (11-23), `92b992d` (11-25), `7263529` (11-28), `22e271e` (11-28), `ff9659f` (11-29), `02629e6` (12-05). 152 of the repo's 513 commits touch this one file. The sink alone grew 301 → 574 lines (`92b992d` → now). Nothing was ever extracted.

**Bug class it produces.** *Certification of a different artefact.* A change can pass every automated check while breaking the shipped path, because:

| Check | What it actually executes | What it cannot see |
|---|---|---|
| `headless_e2e` (22 tests over 49 `run_glance` call sites) | `notch_app_spec` + `notch_shell::view` + Rune scripted input | `attach_native_notch_overlay`, any adapter, any lifecycle, the command sink |
| Live parity suite (45 tests, `glance-e2e`) | shipped spec but media/battery/edge/shelf-loader disabled (`3197-3201`, `3287`, `3351`, `3388`) and keys suppressed (`2021-2045`) | the real media/battery/edge services and the real key/paste path |
| Release gate | shipped binary, all services, keys suppressed | user key path; and it measures stage timing through 132 `sleep`s |

Known bugs that belong to this class: `ccd2a22` "ship the allocator flag via LSEnvironment and gate harness entry" (the binary could be turned into a harness by a stray environment variable until argv gating was added); `4e655a7` "use real bundle identity and refuse unisolated harnesses" (harnesses had been reading/writing the user's data root); `1afb799` / `840e862` (the harness quit path and the product quit path were entangled and the final observation was lost); `d453be0` (a harness-only placement rule shipped in the product file).

**Root design cause.** No library target. Because nothing can link the app, every test must either `exec` it (and then must choose a host inside `main`) or duplicate its fixtures. Once the host lives inside `main`, the next harness is one more `if harness_active(...)` in the assembly function, and the path of least resistance is to put the harness *next to the wiring it needs*. There is no boundary to cross, so none forms.

**Blast radius.** Every file in the crate; the release scripts (`verify-release-gate.sh`, `gate-settings.sh`); CI time (49 `run_glance` call sites, ~53 Metal process launches); binary size; and the credibility of the gate. It is also why `main.rs` is where a new feature goes to die: adding a subsystem means adding an install block, a sink arm, a thread-local, a quit branch, an evidence counter and possibly a harness.

**Target design.** `glance-app` becomes a library plus a thin binary; harnesses move to a second binary that links the library. See §7 for the full shape. The key interface:

```rust
// crates/glance-app/src/lib.rs
pub struct HostOptions { pub data_root: DataRoot, pub isolation: Isolation, pub background: bool,
                         pub harness: Option<Harness>, pub timing: TimingOverrides }
pub fn run(options: HostOptions) -> Result<(), HostError>;   // one composition, one loop

// crates/glance-app/src/main.rs  (target: ~90 lines)
fn main() -> std::process::ExitCode {
    let options = HostOptions::from_args(std::env::args_os())?;   // the ONLY env/argv reader
    glance_app::run(options).map_or_else(report_and_fail, |_| ExitCode::SUCCESS)
}

// crates/glance-harness/src/main.rs
fn main() { let h = Harness::from_args(std::env::args_os()); glance_app::run(h.options()) }
```

`Harness` carries the scene table, the probes and the soak; none of it is reachable from the product binary.

**Estimated effect.** −4,393 lines leave the shipped path (3,521 non-certification harness + 872 scene fixtures); `live_e2e.rs` (1,393) moves to the harness crate; the two certification gates stay but move into one `gate/` module; `main.rs` 7,279 → ~90. Binary text shrinks by an amount to be measured (INFERRED: 0.5–1.5 MB; the plan already recorded −3.48 MB for stripping Rune tooling, `implementation_plan.md:302`). The headless scene suite keeps working because it runs a debug build (Rune tooling is on via `debug_assertions`). Migration risk is **low for behaviour** because the harnesses keep their exact code paths; the risk is in the build/packaging (a second binary must be signed and must not be LS-launchable).

**How to verify.** (1) `cargo build --release -p glance-app` produces a binary with no `harness_active`, `spawn_release_gate` or scene strings (`strings dist/Glance.app/Contents/MacOS/Glance | grep -c 'glance-harness\|GATE_STAGE'` → 0). (2) The parity suite runs against `glance-harness` and the shipped composition (assert `MediaMonitor`/`BatteryMonitor` present in the harness log). (3) Gate still passes on the shipped binary.

---

### 02-F2 — Subsystem install failure is silent and unbounded: the app can run fully inert with no log

**Severity: P1** (a user-facing "app does nothing" state with zero diagnosis; the same shape as the Settings bug that started this audit)

**Evidence — READ + MEASURED.**
- The overlay's own health is never queried. `grep -rn 'availability()\|\.failure()\|window_error' crates/ --include=*.rs` (excluding Rune) returns **no hits** in `glance-app` or `glance-ui`. Rune exposes `OverlayHandle::availability()` (`rune/crates/rune/src/overlay.rs:531`), `failure()` (`533`) and `AppHandle::window_error()` (`app.rs:1470`) precisely for this; the app ignores all three.
- Four installs return `Option` and are ignored on `None`:
  - passive edge monitor `if (!quiet_probe || live_edge_monitor) && let Some(monitor) = install…` — `3203-3218`; if it is `None` there is no hover wake at all, and no line says so.
  - tray status item `if let Some(controller) = install_status_item(...)` — `3221-3241`; without it there is no menu, no Settings, no Quit.
  - display observer `if let Some(observer) = install_screen_change_observer(...)` — `3244-3268`; without it multi-display and hot-plug are dead.
  - fullscreen monitor `if let Some(monitor) = install_fullscreen_monitor(...)` — `3271-3283`; without it full-screen auto-hide is dead.
- The product-path failures that *are* checked go to `eprintln!`, which in a LaunchServices-launched `.app` goes to the unified log at best and is not in `Glance.log`: config recovered/disabled `1078,1086`; Settings open failed `1442`; shelf loader spawn failed `1484`; paste hotkey unavailable `1687`; drop target failed `2246`. `grep -c 'eprintln!'` → 40, of which 6 are product.
- `spawn_startup_shelf_loader` (1469) returns early if the store file does not exist and logs nothing on a failed spawn beyond stderr (1484); a corrupt shelf silently loads zero items.
- The only startup fatal is Rune's own `run_windows_with`, which prints and `std::process::exit(1)` (`rune/crates/rune/src/tooling.rs:268-275`); the app never uses `try_run_windows_with`, so it cannot report which subsystem failed.

**Bug class it produces.** *Silent degradation.* Any OS resource acquisition failure — Metal device, panel creation, status item, CGEvent tap for the edge monitor, launch of the SkyLight query — is indistinguishable from "the user did nothing". Known instances of the same shape: `c1fca7d` "keep a released reveal at full refresh" (a reveal after GPU release depended on a device recreation that could fail with no signal); `19be4e1` "pin first-mouse on the prewarmed overlay panel too" (a second install path was missing one step, and the only symptom was a dead first click). REG-154's cold-open dead button is the same pattern one layer down.

**Root design cause.** The root treats installs as infallible expressions (`if let Some`) rather than as fallible lifecycle transitions. There is no `Result`, no health state, no "degraded" phase in the machine, and no single place that enumerates "what must be running". `NotchMachine` has four phases (warm/deep/compact/expanded) and no `Unavailable`.

**Blast radius.** Whole app. Every subsystem. Diagnosis time for every future bug report of the form "it just doesn't show up".

**Target design.** Every subsystem is a `Subsystem` with an explicit lifecycle and a health probe:

```rust
pub trait Subsystem {
    fn name(&self) -> &'static str;
    fn start(&mut self, cx: &mut HostCx) -> Result<(), StartError>;
    fn stop(&mut self);                       // idempotent, main-thread only
    fn health(&self) -> Health;               // Ready | Degraded(reason) | Failed(reason)
    fn suspend(&mut self) {} fn resume(&mut self) {}   // power/display events
}
```

`Host::start()` collects `Vec<(name, Result<(), StartError>)>`, logs one `diag::log("host", …)` line per subsystem at startup and one per transition, and passes the degraded set to the machine so it can render an honest state (or at minimum so the tray tooltip / Settings status says "hover unavailable: event tap denied"). `OverlayPort` checks `overlay.failure()` on `on_availability` and on every failed show; `SettingsHost::open` already returns `Result` and is the model to copy.

**Estimated effect.** ~150 lines of host/lifecycle plumbing; deletes the four silent `if let Some` blocks and the six `eprintln!`s (replaced by one logging path). Turns the most expensive class of support bug ("nothing happens") into a log line. Migration risk low.

**How to verify.** A unit test with a fake `Subsystem` that returns `Err` asserts the host still starts, reports `Degraded`, and writes exactly one log line. On a Mac, a manual test that denies Input Monitoring (so the edge monitor fails) must produce a log line and a visible degraded state, not a silent app.

---

### 02-F3 — There is no sleep/wake lifecycle, and no display-loss or GPU-loss revalidation

**Severity: P1** (a laptop that sleeps daily will show stale calendar/media/dormancy state; no code path notices)

**Evidence — MEASURED.** `grep -rni 'didwake\|willsleep\|sleepnotification\|system sleep\|after sleep' crates/ scripts/ docs/ --include=*.rs --include=*.sh --include=*.md` → **no output**. There is no `NSWorkspaceWillSleepNotification`, no `NSWorkspaceDidWakeNotification`, no `NSWorkspaceScreensDidSleepNotification`, no `IORegisterForSystemPower`, and no `pmset` observer anywhere in the repository. The only power-adjacent observer is the battery IOKit notifier (`glance-macos/src/battery.rs`), which does not fire on sleep.

What depends on wall-clock continuity and is therefore wrong after sleep (READ, with the consequence labelled):

- The machine's one-shot timers are absolute deadlines on the Rune clock (`NotchShellState::poll_timers` compares `now` to `timer.due`, `notch_shell.rs:1278-1360`). A `DeepDormant` or `HoverEnter` deadline that elapses during sleep fires on the first frame after wake — at best late, at worst in a burst of every overdue timer at once (INFERRED).
- `CalendarMidnightRollover` is a one-shot (`glance-core/src/platform.rs:29`); sleep across a day boundary means the Calendar strip keeps the old week until the user opens it (INFERRED).
- `PlaybackClock` extrapolates from `position_timestamp_secs`; after sleep it will show a position that is hours behind until a new media event arrives, and no wake trigger asks for one (READ clock; INFERRED effect).
- The retained overlay surface / `CAMetalLayer` is not revalidated. The app never forces a re-make after wake; it relies on a screen-parameter notification that may not be posted for a lid-open on the same display topology (SPECULATIVE for the notification gap; READ that no wake path exists).
- Nothing re-validates the status item, the Carbon hotkey registration or the CGEvent taps after sleep. They usually survive, but there is no code that checks, and a failed re-registration would be silent (F2).

There is also no *display loss* handling beyond the notification: if the target display disappears and the machine falls back to `DisplayTarget::Primary` (`resolve_initial_display_target:1103-1116`), the overlay is never explicitly moved back when the display returns; the display observer's `set_displays` only updates the machine, and `SetOverlayDisplay` is only emitted when the machine decides to.

**Bug class it produces.** *Stale state after a lifecycle event that the app does not model.* This is the same class as `#56` (calendar grant required a relaunch, fixed by `0ed5894`) but for power and displays: the world changed and the app did not re-derive. History has no report only because the class is invisible in a quick manual test (you have to close the lid).

**Root design cause.** Lifecycle is not a first-class concept in the root. `attach_native_notch_overlay` installs *sources* of events, not *lifecycles*. The only lifecycle hook is `on_quit`. `Subsystem::suspend/resume` does not exist, so there is nowhere to put the code even if someone wrote it.

**Blast radius.** Calendar, media, dormancy, GPU memory (a retained surface across sleep can hold tens of MB), hotkey, edge monitor, tray. A MacBook is the primary target device.

**Target design.** Add a `PowerPort` subsystem in `app/lifecycle.rs`:

```rust
struct PowerPort { observers: Vec<Retained<ProtocolObject<dyn NSObjectProtocol>>>, on_change: Box<dyn Fn(PowerEvent)> }
enum PowerEvent { WillSleep, DidWake, DisplaysDidSleep, DisplaysDidWake, DidChangeScreenParameters }
// on DidWake:  machine.resync(ResyncReason::Wake)  -> emits
//   RequestCalendarAccess/RefreshCalendar(0), ProbeMediaNowPlaying, SetOverlayDisplay(target),
//   re-register paste shortcut if it was registered, re-arm edge monitor,
//   force a fresh surface on the next reveal (ReleaseGpuSurface + PrewarmOverlay)
```

`ResyncReason` is the missing interface: one machine entry point that says "everything you cached about the world may be wrong; re-derive it" and returns the commands that do so. Use the same entry point for display change and for Settings close (today each is bespoke).

**Estimated effect.** ~200 lines; removes the stale-week/stale-track class; makes the MacBook daily-use path correct. Migration risk medium-low (new observer, new machine entry point) but it can ship in one release behind no flag because it only adds re-derivation.

**How to verify.** A live harness stage: dispatch `PowerEvent::DidWake` (or call `machine.resync(Wake)`), assert `RefreshCalendar` + `ProbeMediaNowPlaying` + `SetOverlayDisplay` are emitted and that `pending_timers` contains no overdue deadline. Manual: sleep the Mac 2 minutes on the Calendar tab and confirm the week/now marker re-derive on wake.

---

### 02-F4 — Effect execution is one 574-line closure over 40 commands, fed by nine thread-locals; the declared port is never implemented

**Severity: P1** (the central seam of the product has no interface, no test, and two silent holes)

**Evidence — READ + MEASURED.**
- `wire_overlay_command_sink` (`1496-2069`) is a single `Arc<dyn Fn(PlatformCommand)>` with a 40-arm match. The arms mix: overlay control (8), edge monitor (2), cache trim (1), overlay keys (2), hover paste (1), calendar lifecycle (6), pasteboard (2), QuickLook (1), shelf (4), AirDrop (2), tray/capture (2), config (1), Settings open (1), quit (1), media (3), hover trace (1), timers (2). Seventeen concerns, one lexical scope.
- Its inputs are 9 thread-locals (`139-158`): `DISPLAY_OBSERVER`, `FULLSCREEN_MONITOR`, `EDGE_MONITOR`, `STATUS_ITEM`, `CALENDAR_ADAPTER`, `SHELF_ADAPTER`, `AIRDROP_CONTROLLER`, `MEDIA_MONITOR`, `BATTERY_MONITOR`; plus 4 `Arc<Mutex<Option<…>>>` port slots (`SettingsWindowSlot`, `CalendarSlot`, `ShelfSlot`, `drop_overlay_slot`), a shared `prev_cpu` sample slot and 2 `Arc<AtomicU8/U64>`. Which ports exist is encoded in which `thread_local!` was populated, so "is the calendar adapter up?" is only answerable by reading a thread-local from the UI thread.
- `PlatformBridge` (`glance-core/src/platform.rs:455`) is documented as "Primary OS seam between pure Glance state logic and native macOS platform adapters" and `glance-macos/src/lib.rs:1` says it contains "Thin macOS native FFI adapters implementing Glance's PlatformBridge seam". MEASURED: `grep -rn 'impl PlatformBridge for' crates/` → only `platform.rs:627` (`FakePlatform`) and `glance-core/tests/tray_and_config_session.rs:276` (a test double). Production does not implement it.
- **Two commands are silently swallowed**: `PlatformCommand::ScheduleTimer | CancelTimer => {}` (`2014`). They are intercepted by `NotchShellState::apply_command` before the sink, so today the arm is dead — but it is the only arm in the match that claims to handle a command and does nothing. A new timer routed straight to the sink disappears; `FakePlatform` *does* implement them (`platform.rs:1090-1108`), so the fake and the real adapter disagree about the contract.
- `TrimEphemeralCaches` does more than its name: it calls `adapter.shutdown()` on the shelf adapter (`1620-1624`) and drops the AirDrop controller (`1625-1631`). A "trim caches" command can therefore cancel a thumbnail request and tear down a share controller. That is a destructive side effect hidden in a garbage-collection command (also F15).
- The `raw_sink` always releases the keyboard via `quicklook::close_preview()` on `ReleaseOverlayKeys` (`1667-1668`) — a QuickLook lifetime rule encoded in the middle of the keyboard arm.
- The 40-arm match *is* exhaustive with no `_` arm, which is a genuine protection: adding a `PlatformCommand` variant fails to compile. The cost is that every new command also forces an edit in the 574-line closure and, separately, in `live_e2e::record_action` and `glance-e2e::construct_actions` (F9).

**Bug class it produces.** *Effect-execution drift and invisible coupling.* Adding a command or changing a subsystem means editing a closure that already has 17 reasons to change; two of the three mirrors of the command set are hand-maintained. Known bugs from this shape: `07d4598` (five arms had to grow a Settings sync call), `5e08451` / `c61039e` (Settings open had to grow a "release the notch device" behaviour, implemented by expanding the `OpenSettings` arm), `0891f4d` (malloc trim added to Park/Release/Enter arms), `9f9ed8a` (media receipt semantics changed inside the `MediaUpdate` callback that constructs the sink), `dbf6ae4` / `714f204` (paste registration added to the sink and to the background filter). Every one of those is a different concern edited through the same closure.

**Root design cause.** No adapter type. The sink is a closure because a closure was the shortest path in the original scaffold (`46a59fd`); once adapters became lazy (`with_lazy_*`), their lifetimes went into thread-locals because the closure could not own them.

**Blast radius.** Every platform effect. Any new subsystem. Any test that wants to assert "the calendar command reached the adapter" (it cannot, without the real adapter).

**Target design.** Implement the port the code already declares, split by concern, with each group owning its lifecycle:

```rust
pub struct Ports {
    pub overlay: OverlayPort,        // show/hide/resize/input/keys/prewarm/display/capture
    pub settings: SettingsHost,      // open/close/sync/status/evidence
    pub calendar: LazyPort<CalendarPort>,
    pub shelf: LazyPort<ShelfPort>,  // + pasteboard + quicklook
    pub airdrop: LazyPort<AirdropPort>,
    pub media: MediaPort,
    pub tray: TrayPort,
    pub config: ConfigPort,
    pub power: PowerPort,
    pub trace: HoverTrace,
}
impl PlatformBridge for Ports {
    fn displays(&self) -> Vec<DisplayGeometry> { self.overlay.displays() }
    fn execute(&mut self, cmd: PlatformCommand) {
        // exactly one exhaustive match in the crate; each arm delegates to one field
        match cmd { PlatformCommand::ShowOverlay => self.overlay.show(), … }
    }
}
```

Rules that make it structural: (1) each port exposes `start/stop/health` (F2); (2) a port returns `Handled` only if it actually did something, and `ScheduleTimer/CancelTimer` move to a port that really stores them (or the variant is removed from the platform enum and kept internal to the UI — the honest fix); (3) `Ports` is passed by `&mut` on the UI thread and never cloned, so "only the UI thread mutates adapters" becomes a borrow rule rather than a convention; (4) `on_quit` becomes `ports.shutdown()` and therefore cannot miss an adapter again (today `on_quit` duplicates the list of nine thread-locals by hand, `2175-2231`).

**Estimated effect.** `wire_overlay_command_sink` 574 lines → ~120 (dispatcher) + ~430 across six port files; the 9 thread-locals and 5 slots → fields of one struct; `on_quit` 60 → ~15; the two swallowed commands become a compile error (or a real implementation). Deletes ~120 lines net, but the real win is locality: a calendar bug opens `ports/calendar.rs` (~90 lines) instead of a 574-line closure. Migration risk medium: the port split is mechanical, but the borrow checker will force the lazy ports into one owner, which is the point.

**How to verify.** A `ports::contract` test that iterates every `PlatformCommand` variant (a `const ALL: &[PlatformCommand]` fixture) and asserts each is accepted by exactly one port group; a `FakePorts` for the parity suite; `assert!(matches!(ports.execute(ScheduleTimer{..}), Handled))` once the contract is fixed.

---

### 02-F5 — Settings is a two-phase handshake with five statics and eight manual sync sites; the phase is mirrored into a dead atomic

**Severity: P1** (the exact class of bug that motivated the audit: Settings showing a state that is not the notch's state)

**Evidence — READ.**
- Opening Settings is: `cmd_overlay.hide()` → dispatch `SettingsOpened` → *then* create the window (`1950-1966`). The machine has already set `settings_open = true` and (unless a compact pill is live) forced `WarmDormant` (`machine.rs:1878-1913`) before the window exists. Failure must be unwound by hand (`1441-1453`), and a close callback, a focus-loss callback and an open failure can each dispatch `SettingsClosed` (`1380-1395`, `1397-1409`, `1450-1452`). There is no token or state machine for "open requested but not built", only `SETTINGS_HOST_CLOSED` (`105`), `SETTINGS_HOST_CLOSE_COUNT` (`108`), `SETTINGS_WINDOW_GENERATION` (`111`) and `settings_status(...)`.
- `sync_open_settings_from_overlay` is called from exactly eight arms (`1560,1584,1597,1608,1662,1670,1948,3338`). It was retrofitted one arm at a time in commit `07d4598` ("relay every real phase change to Settings"). Any new phase-changing command that forgets it leaves the Settings status label stale — the same bug that commit fixed, one command away.
- The notch phase is duplicated into `live_phase: Arc<AtomicU8>` (`2257`), written in five arms (`1580,1587,1600,1660`, initial `2257`), encoded/decoded by `encode_phase`/`decode_phase` (`1055-1072`). It is passed to `open_or_focus_settings_from_overlay` (`1247`, `1283`) and read inside the telemetry sampler (`1337`). **The sampler ignores the authoritative phase argument (`_fallback_phase`, `1336`) and uses the mirror**; and the value it produces is immediately overwritten by the Settings model's own phase (`settings_window.rs:1051`, `settings.rs:525-528`). Net: `live_phase`, `encode_phase`, `decode_phase` and five stores are **dead state that looks load-bearing**. Deleting them changes nothing. Worse, the mirror is *wrong* after `SettingsOpened` (which sets the machine to `WarmDormant` and emits `ReleaseGpuSurface`, but never stores into `live_phase`), so any future reader inherits a stale phase.
- The Settings request is built inside an `overlay.update` closure (`1289`), so the window is constructed on a later UI turn than the command that asked for it. The gate compensates with `SETTINGS_REQUEST_MS` stamped in the tray callback (`3226-3231`) and `reset_tick_window_if_armed` at the top of the open update (`1294`). Both are implicit ordering contracts (O7, O8).
- The open path also parses `--settings-qa-state` on **every** open to override the requested tab (`1250-1271`) — QA logic in the production open path.

**Bug class it produces.** *Two booleans for one modal state, and a mirror of the state machine that no one owns.* Known bugs: `07d4598` (phase relay), `d9f23e0` "arm one Settings settle per open and ignore duplicate shows", `42d92a0` / `01fdcb2` "one Settings-modal hover invariant" (the hover wake was stranded behind a Settings window that had failed to appear — the exact failure mode of the two-phase handshake), `986dcc5` "re-key after Preview". The Settings label drift class is *not* removed; it is one new command away from returning.

**Root design cause.** Settings is a subsystem with a lifecycle (closed → pending → open → ready → closing) but is modelled as `Option<Handle>` plus five atomics plus callbacks. The notch machine's `settings_open: bool` is a second model of the same lifecycle.

**Blast radius.** Settings, hover wake, GPU release, key ownership, tray menu, preview, and every user-visible "Status: Notch …" line. It is also the only place where a failed open can strand the notch in a state where hover does nothing.

**Target design.** One `SettingsHost` owning both models and exposing a *level*, not events:

```rust
pub struct SettingsHost {
    slot: Option<OpenWindow>,          // one owner
    generation: u64, close_count: u64, request_ms: Option<u64>,   // evidence lives with the host
    mode: SettingsOpenMode,
}
impl SettingsHost {
    pub fn open(&mut self, req: SettingsRequest) -> Result<(), SettingsError>;  // sets Pending
    pub fn poll(&mut self, machine: &NotchMachine) -> Option<SettingsTransition>; // Ready/Closed/Failed
    pub fn close(&mut self);
    pub fn view(&self) -> SettingsView { … }   // config, displays, auth, phase — ONE source
}
```

The machine consumes `SettingsTransition` (a level change), not `SettingsOpened`/`SettingsClosed` events dispatched from three callbacks. `SettingsView.phase` is read from `machine.phase()` at the moment of sync; the atomic mirror and the codec are deleted. The eight `sync` calls disappear because the host polls the machine in one place (e.g. in `poll`, at most once per frame; `sync` is already a cheap no-op if nothing changed — `settings.rs:506-523`).

**Estimated effect.** ~60 lines deleted (`live_phase`, codec, 5 stores, 8 call sites), ~120 lines moved into `settings_host.rs`, one state owner. Removes the phase-drift and stranded-hover classes structurally. Migration risk medium: the transition from events to a level must be done in one release with the gate's Settings stages re-run.

**How to verify.** A headless test that drives the machine through `OpenSettings → failure` and asserts the machine is not `settings_open` and hover is armed; a live gate stage that opens Settings from an expanded notch and reads the label (the existing `cold-open` phase assertion at `2557-2561` is the template); `grep -c live_phase` → 0.

---

### 02-F6 — Certification is ~4,550 lines across three crates and two scripts, driven by sleeps and stdout scraping; it has no single owner

**Severity: P1** (the gate is the only thing standing between a regression and a release; it is also the least structured code in the repo)

**Evidence — MEASURED.**

| Part | Lines | Location |
|---|---|---|
| Release gate staging + assertions | 1,056 | `main.rs:4765-5820` |
| Settings gate staging + assertions | 1,032 | `main.rs:5992-7023` |
| Gate helpers (focus probe, peak sampler, vmmap, startup peak) | 272 | `main.rs:4167-4433`, `5821-5849` |
| Settings gate instrumentation | 740 | `glance-macos/src/settings_window/gate.rs` |
| CA trace | 141 | `glance-macos/src/settings_window/ca_trace.rs` |
| Thresholds + settle/peak math | ~200 | `glance-core/src/telemetry.rs:50-92,175-178,498-700` |
| Release gate script | 851 | `scripts/verify-release-gate.sh` |
| Settings gate script | 255 | `scripts/gate-settings.sh` |
| **Total** | **~4,550** | |

- 132 of the file's 232 `thread::sleep` calls are in gate/soak code; the gate's stage boundaries are fixed delays (`10500 ms` at `4969`, `6000` at `5023`, `8500` at `5100`, `3200/400` after every trim at `5177-5179`, …). A slower host does not fail the gate by measuring later; it measures a *different point on the curve*, which is why "settled" had to be retrofitted (`GATE_SETTLE`, `telemetry.rs:92`).
- Assertions are stdout lines (`GATE_*`, `GATE_fail=…`, `GATE SUMMARY`) scraped by bash, plus `std::process::exit(1)` from `main` if `RELEASE_GATE_FAILED` (`7276-7278`). The gate's verdict is therefore a string protocol between Rust and bash with no schema.
- The gate's own evidence counters live in product scope: 11 `static` atomics (`15-33`, `105-120`) with 68 references, all in `main.rs` (MEASURED: `grep -rn 'SHELF_PASTE_SHORTCUT_REGISTERED|…' crates/` → only `main.rs`). `RELEASE_GATE_FAILED` is the only product-visible one and its only effect is the exit code.
- `GLANCE_GATE_*` variables control what is measured: `GLANCE_GATE_MODE` (certifying vs functional), `GLANCE_GATE_OPEN_MB`, `GLANCE_GATE_CLOSE_MB`, `GLANCE_GATE_HOLD_MS`, `GLANCE_GATE_FAST`, `GLANCE_GATE_SWITCH_DELAY_MS`, `GLANCE_GATE_SWITCH_SAMPLE`, `GLANCE_GATE_PANE_SAMPLE`, `GLANCE_GATE_HIDDEN`, `GLANCE_VHIDDEN`, `GLANCE_FOCUS_PROBE`, `GLANCE_FOCUS_CAPTURE_DIR`. The approved ceilings can be overridden from the environment at run time (`6960-6967`) — a certification that can be talked out of its ceiling is not a certification.

**Bug class it produces.** *Gate drift*: the gate measures a synthetic sequence that no user performs, with fixed waits that encode a particular machine's speed, and asserts through strings. Evidence of drift as a recurring maintenance cost: `a261bb7` "trim before the initial deep parked sample", `8d73dab` / `8d796dd` "measure expanded/Settings on the settled plateau", `8dad14`? (not present), `4f718ab` "request-origin latency, accepted media exception, built-binary real input (REG-146/147/148)", `5f48cde` "restore approved gate ceilings; peer-only gate; perf plan", `cae7e17` "keep functional memory evidence non-certifying". Each is a fix to the certifier, not the product.

**Root design cause.** The gate was written as a script with Rust escapes rather than as a program with a domain model. Stage = `sleep` + dispatch + sample + `println`; there is no `Stage` type, no `Fixture`, no `Assertion` type, and no way to run a stage in a unit test.

**Blast radius.** Release integrity, developer time (every gate change is a Mac-only, 40-minute run), and the meaning of the numbers the user approved.

**Target design.** A `gate` module in the app (or `glance-certify` binary, §9 Q1) built from three types:

```rust
struct Stage { name: &'static str, setup: Vec<Action>, settle: Settle, measure: Vec<Metric>, assert: Vec<Assertion> }
enum Metric { Footprint, Peak, Fds, Presents, Wakes, GraphicsMb, OpenMs, FocusUnchanged, KeyRequests }
struct GateReport { stages: Vec<StageReport>, passed: bool, certifying: bool }
// one printer, one JSON sidecar, one exit code; bash only launches and archives.
```

`Stage` is data, so the sequence is reviewable, diffable and testable with a fake clock/`procwatch` source. Fixed sleeps become `Settle { until: Plateau { min_ms, tolerance_mb, step_ms } }` — the thing `GATE_SETTLE` already computes, promoted to the only way to wait.

**Estimated effect.** 1,056 + 1,032 lines → ~700 (data) + ~350 (engine), and the 132 sleeps → ~10 plateau waits. The bash scripts shrink by roughly half (they lose the line parsing). Ceilings move out of env into a committed `gate/ceilings.rs` with a `--functional` flag for the non-certifying mode. Migration risk medium-high (the gate is the safety net); do it last, after F1/F4 give it a real interface to test.

**How to verify.** Run the new gate and the old gate on the same binary and diff every `GATE_*` line (the old gate's output is the oracle for one release); then delete the old path.

---

### 02-F7 — The same OS notification is observed twice, and panel creation is installed twice with different steps

**Severity: P2** (contained today; undefined order between two handlers is a latent state-divergence bug)

**Evidence — READ.**
- `NSApplicationDidChangeScreenParametersNotification` is registered by `glance_macos::display::DisplayObserver` (`display.rs:187-207`, installed at `main.rs:3244`) **and** by `FullscreenMonitor` (`fullscreen.rs:684-699,725-730`, installed at `main.rs:3271`). On a display change both fire, each calls `overlay.update`, and the two closures dispatch different event sequences: the display observer sends `ActiveDisplayChanged` then `set_displays` (`3254-3262`); the fullscreen monitor sends `ActiveDisplayChanged` and `FullscreenStateChanged` (`fullscreen.rs:707-720`). AppKit delivers observers in registration order, so the order is an accident of assembly.
- `FullscreenMonitor::new` also queries SkyLight synchronously (`fullscreen.rs:673-675`) on the app-factory thread, and `DisplayObserver::new` calls `connected_displays` synchronously in its callback. Two independent display snapshots can be in flight.
- Panel creation is handled in two places: `configured.on_created(...)` (`2321-2339`) installs the drop view, notes surface-ready on the wake trace, installs the media-time layer and pins first mouse; the post-`overlay()` block (`2361-2366`) repeats drop view + media-time + first-mouse but **not** `note_overlay_surface_ready`. A panel that exists before the first `on_created` therefore skips one evidence step; a future step added to one path will be missing from the other.
- `on_created` also captures `drop_overlay_slot` (a `Arc<Mutex<Option<OverlayHandle>>>`, `2291-2293`) to break a self-reference; the second path does not use it.

**Bug class it produces.** *N handlers for one event with hand-maintained parity.* `19be4e1` ("pin first-mouse on the prewarmed overlay panel too") is exactly this class: the second creation path was missing a step, and the symptom was a dead first click only on a prewarmed panel.

**Root design cause.** Event sources are installed ad hoc in `attach_native_notch_overlay`; there is no "display subsystem" that owns the one observer and fans out to the machine and the edge monitor.

**Blast radius.** Multi-display, full-screen auto-hide, edge monitor geometry, drop target, media-time layer, first click. Only users with external displays / full-screen apps / fast launch hover see it.

**Target design.** A `DisplaySubsystem` that owns the single `NSApplicationDidChangeScreenParametersNotification` observer and produces one `DisplaySnapshot { displays, active_uuid, fullscreen }` per change; the machine gets one `PlatformEvent::DisplaySnapshotChanged`, and the edge monitor gets `set_displays` from the same handler. `FullscreenMonitor` keeps only the Space/activation observers (which are genuinely different events) and loses its screen-parameter observer. Panel creation becomes one function `on_panel_created(overlay, window_number)` called from both paths (or better, only from `on_created`, with the prewarmed case forced through the same callback by Rune).

**Estimated effect.** ~40 lines deleted, one observer, one snapshot type, one creation function. Removes the "two handlers disagree" class. Migration risk low.

**How to verify.** A `DisplaySnapshot` unit test; a live test that unplugs/replugs a display and asserts exactly one `set_displays` and one `ActiveDisplayChanged` per change (log the count).

---

### 02-F8 — Startup runs every subsystem on the app-factory critical path; the 66.58 MB peak is the first surface plus text prewarm

**Severity: P2** (a 5.5× transient over the settled 12.16 MB, and a launch that does OS work before the loop can draw)

**Evidence — READ + INFERRED.**
The factory passed to `rune::run_windows_with` (`7237`) runs synchronously before the event loop starts and does, in order: identity + data root + `diag::init` (`7221-7232`) → `App::new(native_root_app_spec())` → `attach_native_notch_overlay` (`7263`) which loads config and shelf store, enumerates displays (`2263`), reads the active display UUID (`2268`), resolves the target, builds the overlay spec, installs `on_created`, builds the initial state, calls `app.overlay(...)` (`2355`), installs the media-time sink (`2370`), scans argv for `--open-settings` and every harness (`2377-3191`), installs the edge monitor (`3204`, a CGEvent tap), the status item (`3222`, creates `NSStatusItem`), the display observer (`3245`), the fullscreen monitor (`3271`, which synchronously queries SkyLight and registers three observers), the media monitor (`3288`, which `dlopen`s `MediaRemote.framework` because `universal_media_remote` defaults true, `config.rs:114`, installs distributed-notification observers and CoreAudio listeners, and **runs `probe_running_players()`** = AppleScript to Music/Spotify with artwork fetch, `3344`), the battery monitor (`3352`), then wires the sink and dispatches `start_dormant`.

`start_dormant` → `EnterWarmDormant` → if no panel exists, `cmd_overlay.show()` (`1593-1595`); the overlay was configured with `prewarm: true` (`2311`) and `.release_gpu_when_hidden()` (`2314`). Either the prewarm or that first show creates the `NSPanel`, `CAMetalLayer`, `Gpu`, `Renderer`, pipelines and shader cache. Rune documents the trade: "a prewarmed overlay makes its surface at startup and keeps it, so it shows at once" (`overlay/options.rs:466-467`), and warns that hidden swapchains hold "tens of megabytes" (`461-464`). The gate itself quantifies the first-surface pool: "compact reveal pays the same first-surface graphics pool as Settings (43–82 MB transient vs the 23.6–27.8 MB clean plateau)" (`5006-5009`) and calls the startup transient "the first Metal device/pipeline/surface pool" (`4389-4391`).

Additionally `schedule_prewarm` spawns `glance-settings-prewarm`, sleeps 2 s, then calls `views::prewarm_text_system()` on main (`settings_window.rs:4166-4180`) — inside the 6.2 s startup-peak window that produced 66.58 MB.

So the peak is (INFERRED, in decreasing confidence): (a) first Metal surface + device + pipelines + drawables; (b) AppKit/CoreText text-system prewarm at +2 s; (c) WindowServer/IOGPU accounting for the hidden panel; (d) the AppleScript media probe's osascript child and decoded artwork; (e) a transient from `run_windows_with` display discovery. The 66.58 MB is not product retention (settles to 12.16 MB) but it is **the number the user sees as "startup cost"**, and it is paid by every launch, including a login-item launch.

`implementation_plan.md:403` promised "defers `NSStatusItem` + OS observers to `on_ready` for sub-300 ms launch". No `on_ready` exists; everything is in the factory. There is also no launch-to-first-frame measurement anywhere in the gate (the gate sleeps 10.5 s before its first sample, `4969`).

**Bug class it produces.** *Launch-time work is unbounded and unmeasured.* Any new subsystem installed in the factory adds to every launch. Slow-disk / first-launch / low-battery launches get slower, and nothing fails.

**Root design cause.** No startup phases. The factory is a single straight-line function, so "defer until after first frame" has nowhere to live; the only deferral mechanism in use is a sleeping thread (`glance-settings-prewarm`).

**Blast radius.** Every launch; login-item users; the certified memory story; battery at wake.

**Target design.** `Host::start()` in three phases, measured:

```rust
enum Startup { Identity, Minimal, Deferred }
// Minimal (before first frame): data root, config, display target, overlay spec + first surface,
//   machine, sink. Nothing that can block on TCC, AppleScript, AX, or SkyLight.
// Deferred (after first presented frame, one at a time, budgeted):
//   tray, display/fullscreen observers, edge monitor, media monitor probe, battery, Settings prewarm.
```

Emit one `diag` line `startup phase=<p> ms=<n> footprint_mb=<n>` per phase and add `GATE_STARTUP` with `first_frame_ms` and `deferred_done_ms`. Move `probe_running_players()` out of `Host::start` (it is a *wake* probe — `media.rs:434-438` says so) and let the first hover/`InitCalendar` trigger it.

**Estimated effect.** Same settled memory; likely −15 to −30 MB off the startup peak (a large part of the graphics pool is the renderer's first-frame allocation, which cannot be avoided, but the text prewarm and media probe can move after first frame). Launch-to-first-frame should drop measurably; needs measurement first. Migration risk medium (ordering matters; O3/O4 must be preserved).

**How to verify.** `GATE_STARTUP` reports first-frame ms and peak; compare with and without the deferred set. A cold-launch trace (`sample`/Signposts) shows no AppleScript/AX/SkyLight on the main thread before first frame.

---

### 02-F9 — The test seam changes the composition it claims to certify, and its action/observation schema is hand-duplicated

**Severity: P2** (tests can pass while the shipped composition is broken; new commands silently vanish from parity)

**Evidence — READ + MEASURED.**
- `GLANCE_LIVE_E2E` is used as a *composition switch*, not just a mode: `quiet_probe = pacing_probe_enabled() || GLANCE_LIVE_E2E.is_some()` (`3197`) disables the passive edge monitor (`3203`), the media monitor (`3287`), and the shelf loader (`3388`); the battery monitor is skipped separately (`3351`). The parity suite's own doc says it "drives the real notch (Rune renderer + AppKit) inside the app process" (`live_e2e.rs:1`) — true, but with four services absent. A media or battery regression cannot be caught by it, and an edge-monitor regression needs the separate `GLANCE_LIVE_EDGE_MONITOR=1` opt-in (`3201`, used by `LiveAppDriver::with_edge_monitor`).
- `BackgroundMode` (`background.rs`) drops `RequestOverlayKeys` and `SetShelfPasteShortcut { enabled: true }` before the platform (`2025-2035`). Every parity test therefore runs with the keyboard disabled; the real key path is only exercised by `hotkey_live` (a standalone backend test) and the gate's *suppression* proof. The shipped key path has no end-to-end test.
- The action log is a hand-maintained bidirectional map:
  - app side `live_e2e::record_action` (`74-200`) maps 29 of 40 `PlatformCommand` variants to a `kind` string plus optional JSON detail; everything else becomes `"other"` with no detail (`197`), which the client silently drops.
  - test side `glance-e2e/src/live.rs::construct_actions` (`469-555`) reverses 25 of those 29 kinds and `_ => return None` (`551`).
  - Neither list is derived from the enum, so a new command compiles, is recorded as `"other"`, and the parity suite simply does not see it. Missing today: `CancelShare`, `SendMediaCommand`, `SetUniversalMediaRemote`, `SaveShelf`, `PrepareShelfItem`, `RequestShelfThumbnail`, `RevealShelfItem`, `ShutdownCalendar`, `SetPassiveEdgeFocus`, `HoverTrace`. Several are covered by other assertions, but the mechanism is lossy by construction.
- The observation schema is duplicated field-for-field between `live_e2e.rs:350-460` (Serialize) and `glance-e2e/src/live.rs:30-150` (Deserialize): ~40 fields × 8 structs in two crates with no shared type. Add a field on one side and the other side either fails to parse or (with `#[serde(default)]`, which several fields have) silently reads a default.
- `live_e2e::maybe_spawn` also resets the config to `NotchConfig::default()` and dispatches `SetCalendarEnabled(false)` (`1363-1381`), so the parity suite never runs with the user's config or calendar.

**Bug class it produces.** *Test-product divergence.* Known: `cae7e17` "keep functional memory evidence non-certifying" (the functional mode's numbers looked like certification); `0d894b8` "expose cursor-only live contract when HID events are unavailable" (the harness silently measured nothing and had to grow a skip contract); `f6f6dbc` / `840e862` (the seam had to be rebuilt once already).

**Root design cause.** The seam is a text protocol between two independently written crates, and the "mode" doubles as a composition switch because there is no way to construct the product composition with a substituted port (F4).

**Blast radius.** All 45 parity tests; the gate's keyboard proof; any future command.

**Target design.** Three changes, in order of value:
1. One shared schema crate (`glance-e2e-protocol`) with `#[derive(Serialize, Deserialize)]` on both sides, or better: the harness binary links `glance-app` and the test drives it *in process* through `Ports` (a `RecordingPorts` decorator) rather than over stdin. In-process removes the protocol entirely.
2. A `CommandCoverage` test: `const ALL_COMMANDS` fixture, `record_action` × `construct_actions` round-trip must be identity for every variant; `"other"` must be `unreachable!` in a debug assertion.
3. `LiveComposition::full()` for the parity suite: install media/battery/edge/shelf exactly as the product does, with fakes for the *outside world* (a fake Music app / a fake EventKit) rather than removing the subsystem. Background mode stays, but key suppression is proven by a *dedicated* test that asserts both the forwarded and the suppressed path (the gate's `HoverPasteStageEvidence` already models this: `background.rs:118-140`).

**Estimated effect.** Deletes ~120 lines of duplicated schema and ~80 lines of the action mapping; adds ~40 lines of coverage test. The parity suite's value goes from "the machine + UI" to "the composition". Migration risk medium (moving the suite in-process is a rewrite of `LiveAppDriver`'s transport, but its assertions stay).

**How to verify.** The coverage test above; a parity test that asserts `media_monitor.is_some()` in the harness log; a parity test that performs a real Shelf Cmd+V with keys enabled.

---

### 02-F10 — Four log sinks, zero composition-root diagnostics, and product failures that write only to stderr

**Severity: P2** (a user bug report in this area is undiagnosable; the Settings clipping report is the proof)

**Evidence — MEASURED.**
- `glance_core::diag::init` is called exactly once, from `main.rs:7231`, and `grep -rn 'diag::log' crates/*/src` shows the only producers are `glance-core/src/machine.rs` (5) and `glance-core/src/calendar_worker.rs` (16). Both are Calendar. `grep -c 'diag::log' crates/glance-app/src/*.rs` → **0**. The app's own log is, in practice, a calendar log.
- The Settings session log (`glance-macos/src/settings_window/session_log.rs`) is **opt-in**: enabled only when the bundle id contains `.dev` or `GLANCE_DEV_DIAG` is set (`session_log.rs:11-21`). "Nothing is written by the production bundle." So the one file that records Settings build/open/close steps does not exist for the user who reported the clipped General page.
- `hover_log` is product-safe and bounded (`hover_log.rs:25-28`, rotate at 256 KiB, 5 000 lines, drop on full), but it records only hover decisions (`PlatformCommand::HoverTrace`, `2013`).
- Product failures use `eprintln!`: 6 product-path sites (`1078,1086,1442,1484,1687,2246`) plus one in `glance-macos/shelf.rs:245`. A bundled app launched by LaunchServices has no terminal; these lines are lost unless Console is open.
- There is no `diag` line for: host start, subsystem start/failure, overlay show/hide/prewarm failure, Settings open/close/failed, dormancy transition, display change, media helper start/stop, gate stage begin/end, or command dispatch. There are no counters for "commands executed by variant", "overlays recreated", "device recreations", "settings windows created", "malloc trims", "calendar rechecks" in product scope (the existing counters are gate-only, F6).
- `grep -c 'println!'` → 133, all gate/harness protocol. So the *only* high-volume channel is stdout, and it is off in a bundled app.

**Bug class it produces.** *Undiagnosable field failures.* The user's own report — "nothing in Glance.log records Settings at all" — is the demonstration. Any bug whose cause is a missed command, a failed install, a stale phase or a recreated panel leaves no trace. The `REG-` ledger compensates with tests, but a test cannot explain a user's machine.

**Root design cause.** Logging is per-subsystem and opt-in: Calendar has `diag`, Settings has a dev-only log, hover has its own file, the gate has stdout. There is no single facility with scopes and levels, and no rule that lifecycle transitions are logged.

**Blast radius.** Every support interaction; every intermittent bug (the entire reason this audit exists).

**Target design.** One sink, scopes, levels, and a small fixed set of lifecycle events:

```rust
// glance-core::diag  (already exists, 78 lines — extend, don't replace)
diag::event(Scope::Host,   "start",   &[("phase", "minimal")]);
diag::event(Scope::Port,   "settings.open.failed", &[("reason", &err.to_string())]);
diag::warn(Scope::Overlay,"failure", &[("detail", &failure)]);
diag::counter(Scope::Port, "commands.executed", 1);
```

Rules: (1) every `Subsystem::start` returns `Result` and the host logs exactly one line per subsystem, success or failure; (2) every `SettingsHost` transition logs; (3) every `Ports::execute` arm that returns `Failed` logs; (4) `main` logs identity, data root, build, and exit reason; (5) `eprintln!` in product code becomes `diag::warn` (the six sites); (6) `session_log` becomes a `Scope::Settings` that is always on at info level for open/close/build-stage boundaries only (bounded: ~10 lines per open). Keep the existing 512 KiB rotation (`diag.rs:15`) and the bounded writers.

**Estimated effect.** ~120 lines; six `eprintln!` → one path; Glance.log becomes the file a user can attach. `hover.log` and `session_log` can then be folded in as scopes (one sink instead of four). Migration risk low.

**How to verify.** A test that sets a temp log path and asserts one line per `open/close/failed` transition and one per failed port command; a manual run with Settings opened and closed leaves 10–20 lines, not zero.

---

### 02-F11 — 55 environment variables in the composition root, three of them product-affecting, guarded by argv only at one entry

**Severity: P2** (a stray environment variable or argument silently changes product behaviour; the isolation guard has a hole)

**Evidence — MEASURED.**
- `grep -oE 'GLANCE_[A-Z0-9_]+' main.rs | sort -u | wc -l` → **55 distinct** names (96 repo-wide). Of those, 4 are output labels, so ~50 are read. The reads are scattered across 30 functions; several are re-read per call (`background_mode()` at `1228` reads `GLANCE_BACKGROUND`, `GLANCE_RELEASE_GATE`, `GLANCE_GATE_MODE`, `GLANCE_SOAK` and scans argv every time a Settings window opens via `settings_open_mode()` at `1288`).
- Three are read unconditionally on every launch and change product behaviour: `GLANCE_DEEP_DORMANT_MS` and `GLANCE_HOVER_DELAY_MS` (`162-173`, overriding persisted config) and `GLANCE_BACKGROUND` (`1231`, which disables keys and the paste chord for the whole process). `GLANCE_LIVE_E2E` additionally removes four subsystems (`3197,3287,3351,3388`). A user with any of these in their environment — a leftover from a test script, a shell profile — gets a different app with no log line.
- Harness entry requires `--glance-harness=<name>` on argv (`1169-1180`), which is the right design and was added in `ccd2a22`. But the guard is not universal: `--open-settings` (`2380`) is a full manual-QA program (spawns a thread, sleeps 2 s, opens Settings, optionally captures a screenshot, prints status) that needs no harness name and therefore **skips `enforce_harness_data_isolation`** (`7225-7227`) and can run inside the release binary against the user's real data root. It is not destructive, but it is an undocumented second entry point.
- `harness_active`/`harness_name`/`--open-settings`/`--settings-qa-*` all use `std::env::args()`, which **panics on a non-UTF-8 argument** (`std::env::args` documents this). `main` calls `harness_name()` before anything else (`7225`), so a malformed argv aborts the app before `diag` is initialised. `args_os` is used only for `GLANCE_DATA_DIR` (`1189`).
- The gate's ceilings can be overridden from the environment (`6960-6967`), and `GLANCE_GATE_FAST` changes what is measured (`6071-6072`).

**Bug class it produces.** *Configuration by ambient state.* Known: `ccd2a22` (harness by env alone), `4e655a7` (unisolated harness), `b4cf03f` / `ccd2a22` (allocator flag had to move to `LSEnvironment` because env injection via re-exec was worse). The class is "the binary's behaviour depends on a namespace nobody owns".

**Root design cause.** No options type. Every consumer reads `std::env` where it happens to need the value, so the set of inputs is discoverable only by grep, and there is no single place to validate, log or document them.

**Blast radius.** Every launch; every harness; support ("please run `env | grep GLANCE`").

**Target design.** Exactly as F1: `HostOptions` parsed once in `main` from `args_os` + a whitelist of variables, with `TimingOverrides` only constructible by the harness crate:

```rust
pub struct HostOptions { identity: Identity, data_root: DataRoot, isolation: Isolation,
                         background: bool, timing: TimingOverrides, harness: Option<Harness> }
impl HostOptions {
    pub fn from_args(args: impl Iterator<Item = OsString>) -> Result<Self, OptionsError>;
}
```

Product `main` never reads env again. `GLANCE_HOVER_DELAY_MS`/`GLANCE_DEEP_DORMANT_MS` either become supported config fields (Settings already has both controls) or move to `TimingOverrides`. Argv scanning happens once; `args_os` throughout; a non-UTF-8 arg is a typed error, not a panic.

**Estimated effect.** 55 reads → ~8 (3 in the host, 5 in the harness crate); ~40 lines of scattered parsing → ~120 in one file; removes the `--open-settings` hole and the non-UTF-8 panic. Migration risk low.

**How to verify.** A test table of argv/env → `HostOptions` (product, each harness, malformed, non-UTF-8); `grep -c 'std::env::var' crates/glance-app/src` after migration ≤ 3.

**Complete `GLANCE_*` inventory for `crates/glance-app` (55 names; reads are `main.rs:` unless stated).** "Label" means the name appears only in printed output; "doc" means only in a comment.

| Name | Read at | Effect | Who |
|---|---|---|---|
| `GLANCE_DATA_DIR` | `data_root.rs:29` via `1184` | data root; harnesses refuse production/unset | product + harness |
| `GLANCE_BACKGROUND` | 1231 | `BackgroundMode`: drops key requests + hover paste for the process | harness / stray user env |
| `GLANCE_DEEP_DORMANT_MS` | 162 | overrides `deep_dormant_timeout` | dev/test |
| `GLANCE_HOVER_DELAY_MS` | 168, 3454 | overrides hover delay; pacing probe timing | dev/test |
| `GLANCE_RELEASE_GATE` | 1233, 2430, 3394, 7233 | enables gate background policy + startup peak sampler | release gate |
| `GLANCE_GATE_MODE` | 1234, 2431, 4783 | certifying vs functional; implies background | release gate |
| `GLANCE_GATE_HOLD_MS` | 4775 | pause at each checkpoint | release gate |
| `GLANCE_GATE_PEER_BUNDLE` | 122 | bundle id of the "other app" | both gates |
| `GLANCE_LIVE_E2E` | 3197, 3351, 3388 | composition switch (media/battery/edge/shelf-loader off) | parity suite |
| `GLANCE_LIVE_EDGE_MONITOR` | 3201 | keep the real edge monitor in live E2E | parity suite |
| `GLANCE_COLD_ACTIVE` | 2513 | cold-open active-app path | cold-open |
| `GLANCE_PACING_PROBE` | 1225 | enable pacing probe | harness |
| `GLANCE_PACING_PROBE_TRIALS` | 3450 | trial count | harness |
| `GLANCE_DORMANT_PROBE` | 3407 | enable dormant probe | harness |
| `GLANCE_COMPACT_LIVE_PROBE` | 3401 | enable compact live probe | harness |
| `GLANCE_MEDIA_TIME_PROBE` | 3404 | enable media-time probe | harness |
| `GLANCE_WAKE_AUTOPILOT` | 3598 | trial count | harness |
| `GLANCE_WAKE_AUTOPILOT_WARM` | 3612 | warm instead of deep cycles | harness |
| `GLANCE_SOAK` | 1235, 3396 | soak mode | soak |
| `GLANCE_SOAK_MINUTES` | 4443 | duration | soak |
| `GLANCE_SOAK_CYCLE_MS` | 4448 | cycle length | soak |
| `GLANCE_SOAK_PARKED_MS` | 4453 | parked time per cycle | soak |
| `GLANCE_SOAK_FINAL_MS` | 4666 | final quiet settle | soak |
| `GLANCE_SOAK_SETTINGS_EVERY` | 4573 | Settings cadence | soak |
| `GLANCE_SOAK_NO_CALENDAR` | 4493 | skip calendar stage | soak |
| `GLANCE_SOAK_NO_SHELF` | 4520 | skip shelf stage | soak |
| `GLANCE_SOAK_NO_ARTWORK` | 4547 | skip artwork | soak |
| `GLANCE_SOAK_ARTWORK` | 4549 | colon-separated PNGs to decode | soak |
| `GLANCE_SETTINGS_SOAK_SECS` | 2589 | total duration | settings soak |
| `GLANCE_SETTINGS_SOAK_CYCLES` | 2624 | cycles | settings soak |
| `GLANCE_SETTINGS_SOAK_GAP_SECS` | 2629 | gap | settings soak |
| `GLANCE_SETTINGS_SOAK_SEGMENT_SECS` | 2633 | stress segment | settings soak |
| `GLANCE_SETTINGS_SOAK_SKIP_STRESS` | 2664 | skip stress | settings soak |
| `GLANCE_SETTINGS_QA_DIR` | 2429, 2718 | capture dir; also enables placement | settings QA |
| `GLANCE_SETTINGS_QA_STATE` | 2731 | per-child state | settings QA |
| `GLANCE_SETTINGS_QA_SEQUENCE` | 2747 | 60 s pane walk | settings QA |
| `GLANCE_SETTINGS_MEASURE` | 2727 | measure mode | settings QA |
| `GLANCE_SETTINGS_CAPTURE_ONCE` | 3024 | one capture, then idle | settings QA |
| `GLANCE_GATE_OUT` | 5855, 5946 | log path for close-memory/shell-probe | harness |
| `GLANCE_GATE_FAST` | 6071 | shorten waits to 2 s | settings gate |
| `GLANCE_VHIDDEN` | 6073 | hidden (virtual-focus) mode | settings gate |
| `GLANCE_GATE_HIDDEN` | 6074 | hidden mode alias | settings gate |
| `GLANCE_GATE_OPEN_MB` | 6960 | open ceiling override | settings gate |
| `GLANCE_GATE_CLOSE_MB` | 6964 | close ceiling override | settings gate |
| `GLANCE_GATE_PANE_SAMPLE` | 6366 | `sample(1)` the pane | settings gate |
| `GLANCE_GATE_SWITCH_DELAY_MS` | 6424 | pre-switch delay | settings gate |
| `GLANCE_GATE_SWITCH_SAMPLE` | 6432 | `sample(1)` the switch | settings gate |
| `GLANCE_SETTINGS_SHELL` | 6132 | hover/launch shell mode | settings gate |
| `GLANCE_FOCUS_PROBE` | 6179 | capture focus screenshots | settings gate |
| `GLANCE_FOCUS_CAPTURE_DIR` | 6180 | screenshot dir | settings gate |
| `GLANCE_WAKE_TRACE` | doc 3595; read in `glance-ui/notch_shell.rs:161` | one line per settled wake | product diagnostics (UI) |
| `GLANCE_CAPTURE_ONCE` | label 3026, 3028 | — | output only |
| `GLANCE_SETTINGS_QA` | label 2866 | — | output only |
| `GLANCE_WAKE_AUTOPILOT_MEM` | label 3636 | — | output only |
| `GLANCE_WAKE_AUTOPILOT_DONE` | label 3649 | — | output only |

Reads on the **product** path: `GLANCE_DATA_DIR`, `GLANCE_BACKGROUND`, `GLANCE_DEEP_DORMANT_MS`, `GLANCE_HOVER_DELAY_MS`, `GLANCE_LIVE_E2E` (and `GLANCE_RELEASE_GATE` for the startup sampler). Everything else requires `--glance-harness=<name>` (16 names) or a `--settings-qa-*` argument, except `--open-settings` which needs neither.

---

### 02-F12 — Scene fixtures and the 40-scene table live in the product binary, duplicated five times across crates

**Severity: P2** (dead weight in the shipped binary; five copies of the same fixture drift independently)

**Evidence — READ + MEASURED.**
- `notch_app_spec` (`718-1054`, 337 lines) declares 40 scenes as closures over `NotchShellState`, each constructing synthetic calendars, shelves, artwork and tracks. `sample_*` (`183-717`, 535 lines) builds them procedurally (a 176×176 cover drawn pixel by pixel, a 96×96 PDF thumbnail, rounded-rect coverage). None of it is reachable in release (no `rune/tooling`, §1.1).
- The same fixture data is written out at least five more times: `live_e2e.rs:709-755` (`live_calendar_snapshot` with its own `WEEK = 1_795_392_000`), `glance-e2e/tests/notch_e2e.rs:890-891`, `glance-e2e/tests/notch_stress.rs:28`, `glance-core/tests/calendar*.rs:11-15`, `glance-ui/tests/*:22-34`. "Midnight City" appears in `main.rs`, `live_e2e.rs`, `glance-e2e/tests/notch_e2e.rs`, `glance-core/tests/media_truth.rs` and `media_coverage.rs` (MEASURED: `grep -rn 'Midnight City'`).
- The scene table is a `&'static [(&str, fn)]` inside `AppSpec` (`718,725-1043`), so it cannot be feature-gated per entry; it must be an empty slice in release.

**Bug class it produces.** *Fixture drift*: a change to `ShelfEntry::from_path_with_meta` or `CalendarWeekSnapshot` must be applied in five places, and the "same" scene in two crates can disagree. It also means the shipped binary's `.rodata` carries 872 lines of test data and the closures that build it.

**Root design cause.** No shared test-data crate, and no build boundary between "the app" and "the scenes the app can render".

**Blast radius.** Binary size, test maintenance, and the temptation to add one more scene to the product file.

**Target design.** `crates/glance-scenes` (or `glance-ui/src/scenes.rs` behind `#[cfg(any(debug_assertions, feature = "scenes"))]`) exporting `pub fn scenes() -> &'static [(&'static str, fn(&mut NotchShellState))]` and the fixtures. `glance-app` uses it only when Rune tooling is compiled in; the harness crate uses it always. `glance-e2e` imports the fixtures from it instead of redefining them.

**Estimated effect.** 872 lines leave the shipped binary; 5 fixture copies → 1. Migration risk low (move code, keep names).

**How to verify.** `strings dist/Glance.app/Contents/MacOS/Glance | grep -c 'expanded-calendar-busy'` → 0; the scene suite still renders all 40.

---

### 02-F13 — The startup shelf loader and the shelf adapter can rewrite the same store concurrently

**Severity: P3** (narrow window, latent data loss)

**Evidence — READ.** `spawn_startup_shelf_loader` (`1469-1486`) spawns `glance-shelf-init`, which calls `load_and_validate_shelf_store` (`glance-macos/shelf.rs:240-248`). That function **rewrites `shelf.json`** when validation finds dirty entries (`shelf.rs:242-246`). The items are then dispatched as `ShelfItemsLoaded`, which is append-only and deduplicated (`glance-core/src/shelf.rs:1605-1627`), so a new item cannot be lost on *that* path. But the rewrite uses the loader's snapshot; if a `ShelfAdapter::save_items` (from a drop or paste in the first moments) lands between the read and the rewrite, the rewrite can drop the new item. The window is the startup load only, and the rewrite only happens when the store is dirty, so probability is low.

**Bug class it produces.** *Two writers to one file without a lock.* The same class as any future second store writer. History: none recorded (latent — the window is milliseconds and the rewrite only happens on a dirty store).

**Root design cause.** Persistence is owned by `ShelfAdapter` except for one startup special case that bypasses it.

**Target design.** The loader returns validated items and a `needs_rewrite: bool`; the rewrite happens through the same `ShelfAdapter` (or a `ShelfStore` with an exclusive open) after the adapter is created, on the same queue as saves. Or simpler: never rewrite at startup; mark invalid entries and let the first save clean them.

**Estimated effect.** ~20 lines. Migration risk low.

**How to verify.** A unit test: store with one invalid entry + one concurrent save → both the valid old items and the new item survive.

---

### 02-F14 — Dead state, a non-UTF-8 argv panic, and process exits that skip teardown

**Severity: P3** (cleanup; each is small but they teach the wrong pattern)

**Evidence — READ.**
- **Dead phase mirror.** `live_phase`/`encode_phase`/`decode_phase` (`1055-1072`, `2257`, `1580,1587,1600,1660`, `1247,1283,1337`) is written but its only reader's value is discarded: the sampler ignores `_fallback_phase` (`1336`) and the Settings model overwrites the phase (`settings_window.rs:1051`). Deleting it is behaviour-preserving. Proof: `grep -n 'decode_phase\|encode_phase\|live_phase'` shows no other consumers.
- **Non-UTF-8 argv panic.** `std::env::args()` in `harness_name` (`1175`), `harness_active` (`1170`), `background_mode` (`1229`), `settings_open_mode`, `--open-settings` (`2380-2386`), `--settings-qa-*` (`2719-2736`), `spawn_gate_settings_harness` (`6004`), `spawn_focus_ab_harness` (`7029`). `main` calls `harness_name()` first, so a non-UTF-8 argument aborts before logging is initialised.
- **`exit` before teardown.** `enforce_harness_data_isolation` uses `std::process::exit(64)` (`1196,1210,1214`), the QA child uses `exit(0)` to avoid an NSMenu dealloc (`2995`), live E2E `Quit` uses `exit(0)` (`1279`), and `cold_open` uses `exit(3)` (`2565`). Each skips `on_quit`, the drop-cache shutdown and observer removal. Harness-only except the isolation guard (which runs before anything is allocated, so it is fine).
- **`expect` in the composition root.** `live_e2e.rs:1389` `.expect("spawn live E2E harness thread")` — a panic in a harness path, but inside the shipped binary. The only `expect`s in `main.rs` are in scene fixtures (`453,845`). Credit: no `unwrap()` on product paths.
- **Dead parameter.** `sample_soak_shelf_scene` computes `tone` then `let _ = tone` (`605,625`).
- **`SETTINGS_HOST_CLOSED` doc contradiction** (`103-104`): the comment says "`true` until a window is created" while the initialiser is `true` and the semantics are "closed"; three readers treat it as "closed" (`1443,4600,5448`). A future reader following the comment will invert the logic.
- **`initial_target_id`** is consumed only on macOS and discarded on other platforms with `let _ = initial_target_id;` (`3368`).

**Bug class it produces.** *Reader/writer confusion and premature exits.* Each is small; together they make the file harder to reason about than it needs to be. History: the phase mirror was added with the Settings telemetry (`92b992d`) and never removed; `07d4598` fixed the *consumer* (sync) instead of the mirror.

**Target design.** Delete the mirror and codec; one `HostOptions::from_args(args_os)`; a `Shutdown` guard that runs teardown on every exit path (or `main` returns `ExitCode` and lets `Host` drop); fix the comment.

**Estimated effect.** ~40 lines deleted. Risk low.

**How to verify.** `grep -c 'live_phase\|encode_phase\|decode_phase'` → 0; a test that passes an `OsString` with invalid UTF-8 to `HostOptions::from_args` returns `Err`.

---

### 02-F15 — A "trim caches" command tears down the shelf adapter and the AirDrop controller

**Severity: P3** (surprising destructive effect under a GC-sounding name; can cancel in-flight user work)

**Evidence — READ.** `PlatformCommand::TrimEphemeralCaches` (`1617-1634`) calls `adapter.shutdown()` on the shelf adapter and drops the AirDrop controller if it has no active session. The machine emits this command for cache trimming, and `NotchShellState` also flushes thumbnails on it (the `shelf_pixels` field doc says "flushed 100% on `TrimEphemeralCaches` / `DeepDormant`", `notch_shell.rs:97-99`). A dormancy transition can therefore shut down a thumbnail pipeline mid-request. The AirDrop drop is bounded by `has_active_session()`, so an active share survives; a just-finished one is dropped.

**Bug class it produces.** *Hidden coupling between memory policy and adapter lifetime.* If `shutdown()` grows a new side effect, every trim inherits it. History: none recorded (latent).

**Root design cause.** The command enum mixes "release memory" with "destroy adapter". `TrimEphemeralCaches` should not be the only way to release an idle adapter; that should be the port's own idle policy.

**Target design.** `ShelfPort::trim()` releases pixels/thumbnails but keeps the adapter; `ShelfPort::shutdown()` is called only from `Subsystem::stop` (quit, and optionally after a long idle). `AirdropPort::trim()` cancels nothing; `shutdown()` when idle.

**Estimated effect.** ~15 lines; removes a class of "my thumbnails stopped after the notch went dormant" reports.

**How to verify.** A test that trims while a thumbnail request is in flight and asserts the request still completes.

---

## 3. Hand-maintained invariants inventory

Every row is a place where two or more definitions must agree and nothing in the compiler enforces it. "Sync points" counts the distinct sites that must be edited together.

| # | Invariant | Places that must agree | What breaks when they don't | How to make it structural |
|---|---|---|---|---|
| I1 | The set of platform effects | `PlatformCommand` (40 variants, `platform.rs:303-445`) · sink match (40 arms, `main.rs:1547-2014`) · `record_action` kinds (25, `live_e2e.rs:86-198`) · `construct_actions` kinds (25, `glance-e2e/live.rs:471-551`) · `FakePlatform` (40, `platform.rs:1090+`) — **5 sync points** | A new command is handled but invisible to parity; or handled by the fake and not the real adapter (timers already diverge) | One `impl PlatformBridge for Ports` with the exhaustive match; a `const ALL_COMMANDS` coverage test; derive the action log from the enum |
| I2 | Notch phase encoding | `NotchPhase` (4) · `encode_phase` · `decode_phase` · `live_phase` stores (5) · Settings model `notch_phase` · Settings label | Status label disagrees with the notch; telemetry reports the wrong phase | Delete the u8 mirror; read `machine.phase()` at the one sync site (F5) |
| I3 | Timer registry | `TimerKind` (9, `platform.rs:19-40`) · shell fields (9, `notch_shell.rs:82-96`) · `timer_slot_mut` (9) · `poll_timers` array (9) · `pending_timers` array (9) · machine `pending_*` attempts (6, `machine.rs:161-171`) · `cancel_all_timers` | A new timer kind is armed in one place and never fires or never cancels | One `[Option<PendingTimer>; TimerKind::COUNT]` indexed by `kind as usize`, plus one `const ALL: [TimerKind; N]` |
| I4 | Settings lifecycle | `machine.settings_open` · `settings_status()` · `SETTINGS_HOST_CLOSED` · `SETTINGS_HOST_CLOSE_COUNT` · `SETTINGS_WINDOW_GENERATION` · window existence · frontmost/key state — **7 sync points** | Stranded hover, stale "open", rapid reopen waiting on a stale generation, double settle (`d9f23e0`, `42d92a0`) | One `SettingsHost` with a `SettingsTransition` level (F5) |
| I5 | Settings snapshot fields | `SettingsRequest` 5 fields (`settings_window.rs:180-190`) · `SettingsSync` 5 fields (`:170-178`) · `sync_from_notch` 4 + `sync_media_helper` · every construction site | A new field is synced on open but not on change, or vice versa | One `SettingsView` struct passed by value; `Request = View + callbacks` |
| I6 | Panel creation steps | `on_created` 4 steps (`2321-2339`) · post-`overlay()` 3 steps (`2361-2366`) | A prewarmed panel misses a step (already: wake trace) → dead click / no drop | One `on_panel_created()` called from both, or force one callback |
| I7 | Display snapshot | `DisplayObserver` (`display.rs:187`) · `FullscreenMonitor` screen observer (`fullscreen.rs:684`) · edge monitor `set_displays` · `machine.set_displays` · overlay display target | Two handlers disagree; hot-plug order changes the target | One `DisplaySubsystem` producing one snapshot (F7) |
| I8 | Background policy | env signals · `BackgroundMode::from_signals` · 5 counters · gate assertions (`background.rs`) · `settings_open_mode` recomputation | A new key-request command is forwarded in gate mode; or a user env disables keys | One `HostOptions.background`; commands declare `fn requires_keys(&self) -> bool` |
| I9 | Data isolation | `GLANCE_DATA_DIR` · `DataRoot::resolve` · `--glance-harness` argv · every script · `is_production_data_dir` assertions in tests — **5 sync points** | A harness writes the user's config/shelf (`4e655a7`) | Isolation is a required field of `HostOptions`; product main cannot construct a harness option |
| I10 | Gate stage contract | stage sequence (`4765-5820`) · `focus_probe.check` (40 calls) · `GATE_*` lines · bash parser (`verify-release-gate.sh`) · thresholds (`telemetry.rs:50-92`) — **5 sync points, 2 languages** | A new stage is added without a focus check, or a line rename silently stops asserting | `Stage` data + `GateReport` (F6) |
| I11 | Shelf persistence | `ShelfStore` path · startup loader rewrite (`shelf.rs:242`) · `ShelfAdapter::save_items` · `ShelfItemsLoaded` append-only | A startup rewrite can drop a concurrent save | One writer (F13) |
| I12 | Paste shortcut mirror | Carbon registration · `SHELF_PASTE_SHORTCUT_REGISTERED` · `machine.shelf_paste_shortcut_registered` · Settings row | Gate proves "not registered" from a mirror that can be stale after `Failed` (`1685-1690` sets nothing) | Mirror is returned by the adapter call; one owner |
| I13 | Scenes ↔ tests | 40 scene names (`718-1053`) · element keys used by 22 tests · 32 contrast cases | A scene rename breaks tests at runtime, not compile time | Typed scene enum + `ElementKey` constants (UI crate) |
| I14 | Fixture calendar | 5 copies of `1_795_392_000` / `1_795_478_400` and the 5-event week (F12) | Different tests assert different "same" weeks | One fixture crate |
| I15 | Startup order | O2, O3, O4 (§1.6) | Media delivered before the sink drops commands; start_dormant with stale geometry | `Host::start` phases with one documented order and a test |

---

## 4. State inventory

| State | Owner (truth) | Duplicated / derived | Invalidation story | Risk |
|---|---|---|---|---|
| Notch phase | `NotchMachine.phase` | `live_phase: AtomicU8` (stale, dead); Settings `model.notch_phase`; Settings label; `decode_phase` | `sync_open_settings_from_overlay` on 8 commands; `SettingsOpened` never updates the atomic | Label drift; telemetry drift (F5) |
| Settings open | `machine.settings_open` | `settings_status()`; `SETTINGS_HOST_CLOSED`; close count; generation; frontmost/key | Three callbacks + failure unwind; no token | Stranded hover; double settle; generation mismatch (F5) |
| Overlay surface | Rune native (`window_number`, `surface_description`, availability) | `machine.prewarmed_surface` / `gpu_released`; `live_e2e` `SURFACE_WARM` + logical flags; app `cmd_phase` | Commands; live-E2E derives its own logical state | Observation can disagree with reality; no ground truth for availability (F2, F9) |
| Settings window status | `SettingsWindowStatus` (Arc of atomics) | `OpenSettingsWindow.status` clone; `WINDOW` slot | Live atomics; slot cleared on close | None found; this one is well designed |
| Config | `ConfigStore` file | `machine.app_config`; Settings `model.config`; `initial_config` captured at start | `SaveConfig` → store + sync; Settings edits → action sink | A missed sync leaves a stale Settings page (I5) |
| Displays | OS | `initial_displays`; `machine.connected_displays`; `machine.active_display`; overlay target; edge monitor displays; Settings `model.displays` | `DisplayObserver` + fullscreen observer (two sources) | Divergence on hot-plug/sleep (F3, F7) |
| Calendar auth | EventKit | `machine.calendar().auth_status`; adapter; Settings model; `CALENDAR_RECHECKS` | `RecheckCalendarAuth`, grant flow, focus recheck | Grant applied without relaunch was a bug (`0ed5894`); now rechecked, but evidence is a counter |
| Shelf items | `shelf.json` | `machine.shelf().items`; `ShelfAdapter` copy; `shelf_pixels` map; startup loader | Save on every mutation; startup load appends | Concurrent rewrite window (F13); thumbnail cache vs items |
| Media track | adapter / `machine.media` | native media-time layer; `live_e2e` observation; clock | Every `MediaUpdate`; sleep does not invalidate | Stale after sleep (F3) |
| Paste shortcut | Carbon registration | `SHELF_PASTE_SHORTCUT_REGISTERED`; `machine.shelf_paste_shortcut_registered` | Register/release commands; `Failed` leaves the mirror untouched | Gate can read a stale mirror (I12) |
| Evidence counters | 11 statics in `main.rs` | gate local variables; `ReleaseGateMetrics` | Never reset; per-process | Numbers are only meaningful inside one gate run (F6) |
| Background mode | `background_mode()` | recomputed per Settings open; `settings_open_mode()` | Env never changes at runtime | Two computations can disagree if argv/env mutate (they can't today) (F11) |
| Hover log | `hover.log` | none | Bounded writer, drop on full | None; this is the model to copy |
| Gate stage progress | gate thread locals (`last_settings_close_count`, `churn_baseline_mb`, …) | `GATE_*` stdout | Sleeps and string parsing | Fixed delays encode host speed (F6) |

---

## 5. Performance & memory notes for this area

### 5.1 The startup high-water (66.58 MB → 12.16 MB)

MEASURED context from the brief and gate comments; the breakdown is INFERRED and stated as such.

| Startup step | Line | Expected cost | Confidence |
|---|---|---|---|
| Identity, data root, `diag::init`, gate sampler thread (gate only) | `7221-7235` | <1 MB | high |
| `native_root_app_spec` + `App::new` (windowless, no GPU by itself) | `7256-7260` | ~0 | high |
| Config load, shelf store open, display enumeration, active UUID | `2259-2277` | <1 MB | high |
| Overlay spec + initial `NotchShellState` (40-scene table not built in product) | `2280-2354` | a few hundred KB | high |
| First panel + `CAMetalLayer` + `Gpu` + `Renderer` + pipelines + shader cache (prewarm at `2311`, or first `show` from `EnterWarmDormant` at `1593`) | `2355`, `1593-1595` | **the dominant term**; Rune itself calls hidden swapchains "tens of megabytes" (`overlay/options.rs:461-467`); the gate measures 43–82 MB first-surface transients for compact/Settings (`5006-5009`) | high that it dominates; medium on the exact split |
| CoreText text-system prewarm, 2 s after launch, on main (`schedule_prewarm`) | `3240`, `settings_window.rs:4166-4180` | several MB of font caches; unknown split | medium |
| MediaRemote `dlopen` because `universal_media_remote` defaults true | `3288`, `config.rs:114` | mapped pages, mostly not dirty | medium |
| `probe_running_players()` → AppleScript to Music/Spotify with artwork decode | `3344` | 0 if neither runs; a few MB + 100 ms+ if one does | medium |
| Edge monitor (CGEvent tap), tray, display/fullscreen observers (SkyLight query) | `3204-3283` | <1 MB, but tens of ms | medium |
| WindowServer/IOGPU accounting for the hidden panel | — | counted in phys_footprint; releases on deep dormant | speculative |

The 66.58 MB number is measured by `spawn_startup_peak_sampler` (`4392-4425`) over a 6.2 s window, which is started **only in release-gate mode** (`7233-7235`) and therefore includes the gate's own startup work. So the certified startup peak is "the shipped app plus a peak sampler". That is worth stating explicitly next to the number: the transient is real, but the measurement is not the product alone.

### 5.2 The certifier is inside the measurement

The release gate executes 1,056 lines of staging code, allocates `Vec<PeakSample>` every 40 ms (`4327-4387`), formats ~50 `println!` lines per stage, and spawns/joins one sampler thread per stage (`4339`). All of that runs **while the process footprint is being certified** (the gate samples itself). The `StagePeakSampler` deliberately subtracts a baseline and reports a transient (`4373-4385`), but the *settled* reading still includes the gate's own live allocations. There is no `gate_self_mb` diagnostic. INFERRED: the bias is probably 1–3 MB (formatting buffers, sample vectors, thread stacks), but it is not measured, and it moves whenever the gate gains a stage. Fix: one `GATE_SELF` line (footprint before stage 1 vs after stage 1 with no product action) so the bias is known, and keep the gate's steady-state allocations near zero (preallocated sample buffers, one writer).

### 5.3 Hot paths in the product

- `NotchShellState::poll` runs per frame and iterates 9 timer slots, calls `tx.wake_at` for each pending deadline, advances the presentation spring, and (while playing and compact) ticks the spectrum. It allocates nothing on the idle path (READ, `notch_shell.rs:1278-1440`). At idle the loop should have no deadline; `DeepDormant`/`GpuRelease` are the only ones armed.
- Each `PlatformCommand` costs one `settings_status` mutex lock (`1151`) plus, when Settings is open, one `app_config().clone()` + `connected_displays().to_vec()` + `SettingsSync` construction (`1156-1162`). That is 3+ allocations per phase change, negligible at hover frequency, and only while Settings is open.
- `record_action` costs one relaxed atomic load per command in product (`live_e2e.rs:75`); zero allocations unless active.
- `hover_log::trace` costs one atomic increment and a `try_send` (allocation-free) per hover decision (`hover_log.rs:37-49`); bounded and non-blocking. Good.
- `trim_ephemeral_caches` is coalesced onto one short-lived thread with a minimum-delay rule (`memory.rs:315-365`); good. The gate calls `trim_malloc_zones()` synchronously (~µs) at stage boundaries.
- The scene table and fixtures are `__TEXT`/`__DATA` in the binary; they cost disk and page-in, not steady RSS. The 5,000 lines of harness code do **not** explain the 66 MB.

### 5.4 Threads and stacks

21 spawn sites in the crate (19 in `main.rs`, 1 in `hover_log`, 1 in `live_e2e`). Default 2 MB virtual stack each, ~16–64 KB resident when used. In the gate, `StagePeakSampler` creates and joins ~20 threads over a run; `spawn_release_gate` itself is one thread; the soak adds one. None of this is a leak, but it is churn that the certification includes. In the product, the steady thread set is main + Rune render/GPU + media worker(s) + hover-log + malloc-trim (transient) + Settings prep (transient) + EventKit recheck (transient). That matches the certified 12–18 MB dormancy.

### 5.5 ObjC / CF lifetimes

- Nine `thread_local!` observers/adapters are `Retained`/RAII and dropped in `on_quit` (`2175-2231`). `DisplayObserver::drop` and `FullscreenMonitor` remove their tokens (`display.rs:207-218`, `fullscreen.rs` tokens). No leak found by inspection; the risk is ordering (O11) and the fact that `on_quit` is the *only* teardown path.
- `RcBlock` observers are copied by AppKit; the blocks capture `Rc<RefCell<…>>` (`fullscreen.rs:692-704`) and catch panics. Good.
- `schedule_main_unsend` / `schedule_main` (`settings_window.rs:4257-4284`) copy blocks onto the main queue; a block that outlives the controller can touch freed state if the controller is dropped first. The `RefCell<Option<F>>` take-once pattern prevents double-run but not use-after-free; the controller is kept alive by the window slot until close, and `on_quit` closes first. This is the settings auditor's area; flag it (cross-area).

### 5.6 Milliseconds this area owns

- Request → Settings window creation is measured from `SETTINGS_REQUEST_MS` (tray callback) and the gate's target-1 is <150 ms (`6872-6874`). The composition root adds one `overlay.update` hop between the tray callback and the open closure (`1956-1965`), which the comment at `3227-3229` explicitly accounts for.
- Hover reveal is machine + presentation (core/UI), not this file; the file's contribution is `PrewarmOverlay` (one command) and `ShowOverlay` (one call).
- `latest_wake_sample` sleeps 6 ms (`3432`) and is called twice per reveal trial (`5614,5621`) — gate-only, but it is the pattern I would remove: it should be a synchronous `overlay.query(|state| …)`.

---

## 6. Testability & observability

### 6.1 What can be tested without the real OS today

| Layer | How | Coverage |
|---|---|---|
| `NotchMachine` decisions | `FakePlatform` (`platform.rs:465-700`), `NotchSession` | strong; core tests are extensive |
| `NotchShellState` timers/presentation | unit tests in `glance-ui` | good |
| View + layout + input routing | `headless_e2e` (22 tests, 49 `run_glance` call sites) + `notch_contrast_live` (32 cases) | good for the UI crate |
| Hover log | unit tests (`hover_log.rs:126-181`) | good |
| Settings model | `glance-core/tests/settings.rs` | good |
| Composition root | **nothing** | 0 tests in `main.rs`; `attach_native_notch_overlay` (1,170 lines) is only reached by a live harness |

### 6.2 What cannot be reached

- `attach_native_notch_overlay` in any deterministic test (no library target; the headless branch never calls it).
- Any port: calendar adapter creation, shelf adapter creation, AirDrop controller, media monitor, battery monitor, tray, edge monitor, display/fullscreen observers.
- The 40-arm command dispatch (only observable indirectly through live-E2E actions, which cover 25 kinds).
- Subsystem start failure (no way to make an install fail).
- Dormancy transitions end-to-end (headless scenes set phase directly via `set_phase_for_scene`, bypassing the machine's timers and commands).
- Settings open/close failure, focus loss, rapid reopen (only via the real Settings gate).
- Sleep/wake (does not exist).
- The gate itself (only a 40-minute Mac run).

### 6.3 What a user bug report gives us today

| Question | Answer today |
|---|---|
| Did the overlay ever appear? | no log; only the user's eyes |
| Did a subsystem fail to install? | no log |
| Which Settings window generation was open? | no log (dev-only) |
| Did a command reach the adapter? | no log |
| What phase was the machine in? | no log; `hover.log` only records hover decisions |
| Was the calendar a week stale? | `Glance.log` "calendar" lines (the only producer) |
| Did the app sleep/wake? | nothing |

`Glance.log` is a calendar log. `GlanceDev.log` is off in production. `hover.log` is the only product-grade breadcrumb, and it covers one subsystem.

### 6.4 The seam that is missing

A test host. Concretely:

```rust
// glance-app/src/lib.rs
pub fn build(options: HostOptions) -> Result<App<()>, HostError>;   // no event loop
pub fn run(options: HostOptions) -> Result<(), HostError>;         // build + loop
pub struct HostHandle { overlay: OverlayHandle<NotchShellState>, ports: Arc<Mutex<Ports>>, settings: SettingsHost }
pub fn host_handle(app: &App<()>) -> HostHandle;
```

With `build` + `host_handle`, a test can construct the real composition, install `RecordingPorts`/`FakeAdapters` through `HostOptions`, drive `PlatformEvent`s, and assert command sequences without a window. That is the single seam that unlocks every row in §6.2.

---

## 7. Target architecture for this area

### 7.1 The shape

```
crates/glance-app/
  src/main.rs                  ~90    argv/env → HostOptions → run() → ExitCode
  src/lib.rs                   ~40    pub use host::run; pub struct HostOptions
  src/options.rs               ~120   HostOptions, Harness enum, TimingOverrides, isolation
  src/host.rs                  ~330   assemble(): identity, config, display, overlay, ports,
                                      lifecycle, initial events, start_dormant; on_quit → shutdown
  src/lifecycle.rs             ~250   Subsystem trait, DisplaySubsystem, PowerSubsystem,
                                      TraySubsystem, MediaSubsystem, BatterySubsystem, EdgeSubsystem
  src/settings_host.rs         ~240   slot, transitions, open/close/sync/view, evidence
  src/ports/mod.rs             ~120   Ports struct + the one exhaustive PlatformBridge impl
  src/ports/overlay.rs         ~150   show/hide/prewarm/resize/input/keys/display/capture/drop view
  src/ports/keys.rs            ~120   overlay keys + hover paste shortcut + background filter
  src/ports/calendar.rs        ~90    lazy EventKit
  src/ports/shelf.rs           ~180   lazy shelf + pasteboard + QuickLook
  src/ports/airdrop.rs         ~80
  src/ports/media.rs           ~90
  src/ports/tray.rs            ~90
  src/ports/config.rs          ~60
  src/scenes.rs                ~800   #[cfg(any(debug_assertions, feature="scenes"))] fixtures + table
  src/gate/mod.rs              ~350   Stage/Assertion/GateReport engine
  src/gate/release.rs          ~700   stage data (moved from spawn_release_gate)
  src/gate/settings.rs         ~650   stage data (moved from spawn_gate_settings_harness)

crates/glance-harness/       ~4,600  moved, not rewritten
  src/main.rs                  harness argv → HostOptions → run()
  src/live_e2e.rs              1,393
  src/soak.rs                  288
  src/settings_qa.rs           482
  src/focus_ab.rs              192
  src/cold_open.rs              81
  src/settings_soak.rs         126
  src/close_memory.rs           91
  src/shell_probe.rs            51
  src/probes/{pacing,dormant,compact_live,media_time,wake_autopilot}.rs  712
  src/real_input.rs             37
```

### 7.2 Before / after

| Metric | Today | Target | Delta |
|---|---|---|---|
| Shipped binary source (crate) | 8,854 (main + live_e2e + hover_log) | ~3,900 (product + gate + hover_log; scenes feature-off) | **−4,950** |
| `main.rs` | 7,279 | ~90 | **−7,189** |
| Files in the composition root | 1 (`main.rs`) | 6 product + 3 gate | +8, each < 350 |
| Non-certification harness in the shipped path | 3,521 | 0 | −3,521 |
| Gate lines in the shipped path | ~2,100 (release + settings) | ~1,700 (data + engine, one module) | −400, now testable |
| Global evidence atomics | 11 | 0 in product | −11 |
| `thread_local!` adapter slots | 9 | 0 (fields of `Ports`) | −9 |
| `Arc<Mutex<Option<…>>>` slots | 5 | 1 (`SettingsHost` internals) | −4 |
| Manual Settings sync sites | 8 | 1 (host poll) | −7 |
| `GLANCE_*` reads in the app | 55 | ~8 | −47 |
| Thread-spawn sites in the app | 19 | 2 (shelf loader, hover log) | −17 |
| `thread::sleep` in the app | 232 | ~2 (gate settles, if any) | −230 |
| `overlay.update` sites | 128 | ~20 | −108 |
| Tests of the composition root | 0 | ~15 unit + the parity suite in-process | +15 |
| Env/argv reading functions | 12 | 1 | −11 |

### 7.3 What moves where, specifically

| From `main.rs` | To | Reason |
|---|---|---|
| `attach_native_notch_overlay` assembly half (`2250-2375`) + `StartupEnvironment` + initial events (`2048-2066`) | `host.rs` | one assembly function, one order |
| subsystem installs (`3193-3369`) + `on_quit` (`2175-2234`) | `lifecycle.rs` | explicit `start/stop/suspend/resume/health` |
| `wire_overlay_command_sink` (`1496-2069`) | `ports/*` | one dispatcher, 6 ports |
| `with_lazy_*` (`2070-2137`) | `ports/{calendar,shelf,airdrop}.rs` | the lazy port owns its adapter |
| settings slot/statics/open/close/sync (`76-120`, `1141-1168`, `1243-1457`) | `settings_host.rs` | one lifecycle, one phase source |
| 16 harnesses + `--open-settings` (`2377-3191`, `3448-4166`, `4434-4764`, `5850-7215`) | `glance-harness` | not product |
| gate staging (`4167-4433`, `4765-5849`, `5992-7023`) | `gate/*` (same binary) | certification fidelity |
| scenes + fixtures (`183-1054`, `4722-4764`) | `scenes.rs` (feature) | test data |
| `hover_log.rs` | unchanged | already a deep module |

### 7.4 Incremental migration that keeps the app shippable

Each step is independently releasable and verified by an existing gate stage.

**Step 0 — library split (no behaviour change).** Add `src/lib.rs` with `pub fn run()` containing today's `main` body; `main.rs` becomes the argv pass-through. Add `HostOptions` but have it carry exactly the values the current code reads. *Verify:* release gate + parity suite unchanged. *Risk:* none (mechanical).

**Step 1 — scenes behind a feature.** Move `notch_app_spec` + fixtures to `scenes.rs`, `#[cfg(any(debug_assertions, feature = "scenes"))]`; in release, `scenes: &[]` and `view` unused. Enable `scenes` in `dev-tooling`. *Verify:* `headless_e2e` (debug) still 22/22; release `strings` check. *Risk:* low; the only trap is `AppSpec.scenes` being a `&'static` slice.

**Step 2 — SettingsHost.** Move the slot/statics/open/close/sync/samplers into `settings_host.rs`, keep the same events at first, then replace `live_phase` with `machine.phase()` and delete the codec. *Verify:* `gate-settings.sh`, `cold_open_live`, parity settings tests. *Risk:* medium; this is the buggiest area, do it with the gate green before and after.

**Step 3 — Ports.** Extract group by group in this order: overlay → keys → tray/config → calendar → shelf/pasteboard/quicklook → airdrop → media. Keep the exhaustive match as the dispatcher; each extraction replaces thread-local access with a field. *Verify:* parity suite after each group (it records 25 command kinds; add the missing kinds first, F9). *Risk:* medium; borrow-checker churn but no semantic change.

**Step 4 — Lifecycle + health + power.** Add `Subsystem` with `start/stop/suspend/resume/health`; convert the four silent `Option` installs into `Result`; add the `PowerSubsystem` and `machine.resync(Wake)`. *Verify:* new unit test for degraded start; manual sleep/wake. *Risk:* medium (new behaviour).

**Step 5 — Harness binary.** Add `crates/glance-harness`, move `live_e2e.rs`, the probes, soak, settings QA/soak, focus-ab, cold-open, close-memory, shell-probe, real-input. Point scripts at it. *Verify:* every script runs; the gate still uses the shipped binary. *Risk:* medium (packaging/signing; two binaries in the bundle or the harness outside it).

**Step 6 — Gate module.** Move `spawn_release_gate`/`spawn_gate_settings_harness` into `gate/*` as `Stage` data; keep them in the shipped binary; delete the bash line parsing. *Verify:* old vs new gate output diff on one release. *Risk:* medium-high; last.

### 7.5 What this deletes, structurally

- The "add a command and forget three mirrors" class (I1): one exhaustive dispatcher + a coverage test.
- The "add a phase change and forget Settings" class (I2, I5): one phase source and one host poll.
- The "install failed silently" class (F2): `Result` + health + a log line.
- The "harness changes the composition" class (F9): the harness runs the same `Host::assemble` with substituted ports.
- The "gate changed, re-certify by hand" class (F6): `Stage` data with a diffable report.
- The stale-after-sleep class (F3): `resync(Wake)`.
- The "four log files, none of them about this bug" class (F10): one diag with scopes.

It does **not** by itself fix the 66.58 MB startup peak (F8 is a separate ordering change), nor the settings-window layout bugs (another auditor), nor the timer registry in `glance-ui` (cross-area).

---

## 8. Cross-area observations

One line each, for the auditor who owns it.

1. `crates/glance-ui/src/notch_shell.rs:82-96,1265-1275,1320-1360,1443-1460` — the timer registry is repeated in four places (fields, `timer_slot_mut`, `poll_timers` array, `pending_timers` array), and the machine tracks only 6 of the 9 kinds (`machine.rs:161-171`). Adding a timer is an 8-point edit.
2. `crates/glance-core/src/machine.rs:1878-1913` — `SettingsOpened` sets phase `WarmDormant` and emits `ReleaseGpuSurface` but the app's `live_phase` mirror is not updated; the mirror is dead but looks authoritative (see F5).
3. `crates/glance-macos/src/lib.rs:1` — the crate doc claims it implements the `PlatformBridge` seam; no `impl` exists (F4).
4. `crates/glance-macos/src/settings_window.rs:4166-4180` — `schedule_prewarm` spawns a sleeping thread at every launch to prewarm CoreText; this is inside the certified startup peak (F8).
5. `crates/glance-macos/src/media.rs:416-432` — `probe_running_players()` runs AppleScript at launch because `config.rs:114` defaults `universal_media_remote` to true (F8).
6. `crates/glance-macos/src/fullscreen.rs:684-730` + `display.rs:187-207` — two screen-parameter observers (F7).
7. `crates/glance-macos/src/settings_window/gate.rs` (740) + `ca_trace.rs` (141) — gate instrumentation lives in the Settings product crate; the same "test code in product" pattern as this area.
8. `crates/glance-e2e/src/live.rs:30-150,469-551` — the observation schema and action map are the mirror of `live_e2e.rs`; any protocol change must be made twice (F9).
9. `crates/glance-core/src/telemetry.rs:50-92,498-700` — gate thresholds and settle math live in core; they are coupled to the staging code in `main.rs` (F6).
10. `tools/vsession` (≈49k lines) — a second, independent input/focus stack; consider whether the in-process `live_e2e` seam should be the only one, or whether vsession should own all of it.
11. `crates/glance-app/tests/headless_e2e.rs:60-66` — every scene test `exec`s the binary; 49 `run_glance` call sites, ~53 launches with loops. With a library target these could be one process rendering every scene.
12. `docs/regressions.md` — REG-146/147/148 are gate-behaviour regressions, not product ones; the ledger does not distinguish "the product broke" from "the certifier broke" (F6).
13. `scripts/verify-release-gate.sh:25` / `scripts/gate-settings.sh:79` — both gates run `dist/Glance.app/Contents/MacOS/Glance`, i.e. harness code must be in the shipped binary. That constrains the fix for F1/F6 (§9 Q1).
14. `crates/glance-core/src/diag.rs` — a good, tiny sink (78 lines) that the app never calls (F10).

---

## 9. Open questions for the user / lead

1. **Should the two certification gates stay inside the shipped binary?** Both scripts run `dist/Glance.app/Contents/MacOS/Glance` (`verify-release-gate.sh:25`, `gate-settings.sh:79`), so moving the gate out means certifying a different binary. My recommendation: keep the release gate and Settings gate in the shipped binary, moved into `gate/*` with a `Stage` engine; move everything else out. The alternative — a second signed binary in the bundle — is cleaner but changes what "certified" means. This is a release-policy decision, not a code one.
2. **Is `GLANCE_HOVER_DELAY_MS` / `GLANCE_DEEP_DORMANT_MS` a supported user knob or a test override?** Both are already Settings controls. If they are overrides, they belong in `TimingOverrides` (harness-only); if users may set them, they need documentation and a log line.
3. **Is sleep/wake in scope for v1.3.x or v1.4.0?** There is no code today. A MacBook user closes the lid daily; I would put `resync(Wake)` in v1.4.0 ahead of the native-notch cutover, because the cutover will otherwise inherit the same gap.
4. **Is `--open-settings` a supported developer feature of the shipped app?** It currently bypasses the harness isolation guard (F11). Either give it a harness name (and isolation) or move it to the harness binary.
5. **Do you accept a second executable in `Glance.app/Contents/MacOS/`?** It affects signing, notarization, `LSUIElement`, and the "one binary" mental model. If not, the harness lives outside the bundle and is built from the same library.
6. **What is the launch-to-first-frame budget?** There is no measurement today, and `implementation_plan.md:403` promised a deferred `on_ready` that was never built. To fix F8 we need a number to hold it to.
7. **Who owns the gate's approved ceilings?** They are currently overridable by `GLANCE_GATE_OPEN_MB` / `GLANCE_GATE_CLOSE_MB` (`6960-6967`) and duplicated between `telemetry.rs` and the scripts. The user-approved numbers should live in one committed file and not be overridable in `--final` mode.

---

## 10. Coverage table

| File | Lines | Read fully? |
|---|---|---|
| `crates/glance-app/src/main.rs` | 7,279 | **yes** — read in 10 contiguous chunks covering 1-7279 |
| `crates/glance-app/src/live_e2e.rs` | 1,393 | **yes** (1-700, 701-1393) |
| `crates/glance-app/src/hover_log.rs` | 182 | **yes** |
| `crates/glance-app/Cargo.toml` | 48 | **yes** |
| `Cargo.toml` (workspace) | 73 | **yes** |
| `crates/glance-app/tests/headless_e2e.rs` | 2,027 | **yes** (1-1000, 1001-2027) |
| `crates/glance-app/tests/wake_live.rs` | 337 | **yes** |
| `crates/glance-app/tests/hotkey_live.rs` | 293 | **yes** |
| `crates/glance-app/tests/notch_contrast_live.rs` | 259 | **yes** |
| `crates/glance-app/tests/live_window_contrast.rs` | 157 | **yes** |
| `crates/glance-app/tests/cold_open_live.rs` | 72 | **yes** |
| `git log --format='%h %ad %s' --date=short -- crates/glance-app` | 185 commits | reviewed (full output, first 120 + tail) |
| `git log … -- crates/glance-app/src/main.rs` | 152 commits | reviewed (fix/gate/harness subset + tail) |
| `git show <rev>:crates/glance-app/src/main.rs \| wc -l` at 6 revisions | — | measured |

Supporting files read for evidence (not in scope, not fully audited): `crates/glance-core/src/platform.rs` (455-700), `machine.rs` (1-60, 542-580, 1878-1930, 2520-2540), `background.rs` (all), `diag.rs` (all), `telemetry.rs` (50-200, 498-700), `glance-ui/src/notch_shell.rs` (1-140, 225-270, 880-960, 1120-1460, 1540-1560), `glance-macos/src/{display,fullscreen,hover,media,memory,settings_window,shelf}.rs` (cited ranges), `glance-macos/src/settings_window/{gate,session_log}.rs` (all), `glance-e2e/src/live.rs` (1-560), `scripts/{verify-release-gate,gate-settings,bundle-macos}.sh` (cited ranges), `docs/adr/0001-0005`, `docs/regressions.md` (header + cited rows), `implementation_plan.md` (390-440), and the Rune checkout at `~/.cargo/git/checkouts/rune-bbfe5f2e091d7bf2/81a4765` (`overlay.rs`, `overlay/options.rs`, `app.rs`, `tooling.rs`, `tooling/args.rs`).
