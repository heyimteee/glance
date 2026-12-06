# 12 — Cross-cutting reliability, correctness and safety audit

Auditor scope: `crates/*/src/**` (all crates), `crates/glance-macos/src/objc_guard.rs`, `docs/adr/0003-focus-safety.md`, `docs/adr/0004-data-root-isolation.md`, `scripts/bundle-macos.sh`, `assets/`, `vendor/mediaremote-adapter` invocation, and the crash/panic/leak fix history. Commit: 02629e6.

---

## 0. Executive summary

**Verdict.** The low-level Mac code is, in places, better than most shipping Rust/ObjC hybrids: every `unsafe` block is documented, there are **zero** `.unwrap()` and **zero** product `panic!` in `crates/*/src`, the media subprocess supervisor is genuinely hardened (bounded line reader, parent-death watchdog, timeouts, drain threads), the state machines are pure and well tested, and the `objc_guard` idea is right. The design failure is one level up: **reliability is a set of hand-maintained conventions, not a structure.** Panic containment is a text-scanning test over `#[unsafe(method`; thread shutdown has five different policies and one of them is correct; timers and deferred work are `performSelector:` strings resolved through a global "current controller" at fire time; logs are `eprintln!` into `/dev/null` plus a dev-only Settings log; persistence is four stores with four policies; and every subsystem owns its own copy of "the truth" in a `RefCell`/`Atomic`/TLS slot. The user's reported Settings clip is exactly what this architecture produces: an intermittent, unreproducible, undiagnosable half-drawn pane.

**Top 10 findings**

| # | Severity | Finding |
|---|---|---|
| F1 | **P0** | Deferred Settings work is a `performSelector:` string dispatched from **one OS thread per step**, resolved through the global `CURRENT_CONTROLLER` at fire time, with a single shared `predisplay_in_flight` cursor and no cancellation. A stale `predisplayFinish:` kills the live pre-display chain → cards stay hidden → clipped page. This is the strongest explanation of the reported General-page bug. |
| F2 | **P1** | Five worker lifecycles, five shutdown policies. The correct one (bounded 10 ms grace + detach, REG-149) exists only in the Calendar worker; `MediaMonitor` joins a thread blocked in timeout-less `NSAppleScript` from the main thread on quit. |
| F3 | **P1** | A corrupt `shelf.json` loads as an **empty** Shelf with the status discarded; the next save then garbage-collects the Drop Cache files that were the only copy of pasted images. Silent data loss. |
| F4 | **P1** | Panic containment covers `#[unsafe(method` callbacks only (enforced by a source-text test). 11 of 23 AppKit/URLSession blocks are unguarded (5 on product paths); a panic there unwinds across `extern "C"` and aborts with no log. |
| F5 | **P1** | There are two containment mechanisms; 16 raw `catch_unwind` sites throw the payload away. A contained panic becomes a silent wrong answer (Quick Look shows 0 items, a body does not draw) with no field evidence. |
| F6 | **P1** | Production logging is `eprintln!` (57 sites) → `/dev/null` for a Finder-launched app, plus `Glance.log`, which is **truncated wholesale** at >512 KiB on next launch. Settings writes only to `GlanceDev.log`, and only for `.dev`/`GLANCE_DEV_DIAG`. This is why the user's bug had no trace. |
| F7 | **P2** | `SaveConfig` does TOML serialize + `create_dir_all` + `fsync` + `rename` **synchronously on the main thread** on every settings change (every 50 ms slider detent), and every Shelf save runs two Drop Cache GC scans on the main thread. No coalescing, no debounce. |
| F8 | **P2** | `AppConfig` has no validation layer and no schema version. Clamping lives only in the Settings setters; a hand-edited `deep_dormant_secs = 0` reaches the state machine unclamped. |
| F9 | **P3** | `Machine::enter_warm_dormant` sets `self.hovered = false` and then tests `!self.hovered` (machine.rs:2303/2306): a dead condition introduced by a later edit, with no test. |
| F10 | **P2** | ~20 `try_borrow_mut().is_ok()` command filters in the platform sink silently drop `SetMenuBarIconVisible`, `SetExcludeFromCapture`, `SetOverlayDisplay`, `SetPassiveEdgeMonitor` when the TLS slot is momentarily borrowed. |

**Single highest-leverage change.** Replace the three ad-hoc deferral mechanisms (`performSelector:` + thread-sleep selector scheduler, AppKit `NSTimer`s, Rune `wake_after`) with **one owned, generation-fenced main-actor scheduler**, and route every callback, block and worker through **one FFI/worker module** whose containment and shutdown semantics are applied by construction. That deletes the P0 class (F1), the F2 class, the F4 class, and most of F10/F11 in one move, and is a prerequisite for the native-notch v1.4.0 rewrite staying reliable.

---

## 1. Map of the area

### 1.1 Crates and what they own

| Crate | src lines | Files | Role in reliability |
|---|---|---|---|
| `glance-core` | 18,998 | 29 | Pure state machines (`machine`, `media`, `shelf`, `calendar`, `share`, `drop`, `settings`, `media_session`), persistence (`config`, `shelf` store, `drop_payload`), logging (`diag`), data root, error types. **0 `unsafe`.** |
| `glance-macos` | 24,607 | 32 | Every OS touch: 609 `unsafe` occurrences, 24 `define_class!`, 23 blocks, 16 thread spawns, 9 TLS singleton blocks, 50 `Mutex`/`RwLock`, 131 atomics. |
| `glance-ui` | 5,806 | 10 | Rune views + `NotchShellState::dispatch` (the app's only real state owner). **0 `unsafe`, 0 `unwrap`.** |
| `glance-app` | 8,854 | 3 | `main.rs` (7,279): wiring, the platform command sink, 19 harness threads, 68 `GLANCE_*` env switches. |
| `glance-e2e` | 1,315 | 2 | Harness only. |

### 1.2 The real control and data flow

```
                          main thread (AppKit run loop + Rune event loop)
  ┌──────────────────────────────────────────────────────────────────────────────────────┐
  │  Rune OverlayHandle.update(queue)  ──► NotchShellState::dispatch(PlatformEvent)       │
  │        ▲   (Mutex<Vec<Box<dyn FnOnce>>>)         │                                   │
  │        │                                         ▼                                   │
  │  Mailbox-ish sinks                        NotchMachine::handle  (pure)               │
  │  (media, calendar, battery,                      │ Effects<PlatformCommand>           │
  │   shelf, airdrop, quicklook)                     ▼                                   │
  │        ▲                                  platform command sink (main.rs:1544..2240)  │
  │        │                                         │                                   │
  │  ┌─────┴───────────────┐        ┌────────────────┼───────────────┬────────────────┐   │
  │  │ AppKit callbacks    │        │ AppKit windows │ TLS singletons│ ConfigStore.save│   │
  │  │ (guarded / raw)     │        │ (settings)     │ (RefCell)     │  SYNC + fsync   │   │
  │  └─────────────────────┘        └───────┬────────┴───────┬───────┴────────────────┘   │
  │                                          │               │                            │
  │                          deferred by selector string     │                            │
  │                          + one thread per step           │                            │
  │                                          ▼               ▼                            │
  │                              CURRENT_CONTROLLER (TLS)   SettingsWindowStatus atomics   │
  └──────────────────────────────────────────────────────────────────────────────────────┘
        ▲                    ▲                      ▲                       ▲
        │ mpsc               │ mpsc / block         │ mpsc                  │ mpsc
  ┌─────┴──────┐   ┌─────────┴────────┐   ┌─────────┴─────────┐   ┌─────────┴──────────┐
  │ glance-    │   │ media-adapter    │   │ settings-telemetry│   │ shelf worker       │
  │ media      │   │ supervisor       │   │ (procwatch)       │   │ (bookmarks, save)  │
  │ (AppleScript)  │ + reader thread  │   │                   │   │                    │
  └────────────┘   └─────────┬────────┘   └───────────────────┘   └────────────────────┘
                             │ spawn
                    ┌────────┴─────────┐
                    │ /usr/bin/perl    │  script + framework from the app bundle
                    │ + watchdog perl  │  (env-overridable), stdout parsed line-bounded
                    └──────────────────┘
```

**Where the truth lives** (details in §4): `AppConfig` has ≥5 copies; notch phase has 2 (machine enum + `AtomicU8`); Settings lifecycle has 6 markers; media has 2 pure machines plus a helper status; the Shelf has 6 representations; calendar auth has 3 (TCC, `PublishedAuth.last`, `auth_trusted`).

### 1.3 Threading inventory (MEASURED)

- 38 spawn sites: 21 in `glance-app` (19 in `main.rs`), 16 in `glance-macos`, 1 in `glance-core`.
- Named long-lived workers: `glance-media`, `glance-media-adapter`, `glance-media-adapter-reader`, `glance-telemetry`, `glance-shelf`, `glance-hover-log`, plus per-need `glance-media-probe-drain`, `glance-malloc-trim`, `glance-drop-image`, `glance-paste-image`, `glance-settings-prewarm`, **`glance-settings-delay` (one per deferred Settings step)**.
- 50 `Mutex`/`RwLock`, 131 atomics, 123 `RefCell`/`Cell`/TLS items, 9 `thread_local!` blocks, 171 `borrow_mut()` in `glance-macos` (105 of them in `settings_window.rs`).
- Six channels are `mpsc`; exactly one (`hover_log`) is bounded (`sync_channel(256)`).

### 1.4 Unsafe inventory (MEASURED, `crates/*/src`)

| Category | Count | Invariant it relies on | Documented? | Enforced? |
|---|---|---|---|---|
| `unsafe { … }` blocks | 395 | call-specific | Yes: 389 have `// SAFETY` within 5 lines; 6 more have it just above | clippy `undocumented_unsafe_blocks = deny` |
| `msg_send!` | 136 | selector exists, signature matches | Yes, per site | objc2 debug signature checks in debug only |
| `unsafe extern "C"` decls | 31 | C ABI of Apple framework / private framework | Yes | none |
| `unsafe impl` (protocols) | 27 | `NSObjectProtocol` etc. conform | — | objc2 |
| `unsafe impl Send` | 2 | `MediaRemoteHandle` (dlopen handle), `SecurityScopedAccess` (NSURL) | Yes | hand proof only |
| `unsafe fn` | 12 | caller contract | Yes | none |
| `transmute` (private-API fn ptrs) | 5 | signature of `MRMediaRemote*`, `CGS*` | Yes | **none** (see F-unsafe) |
| `static mut` | **0** | — | — | — |
| `#[unsafe(method)]` / `define_class!` | 115 / 24 | ObjC selectors | — | REG-143 text scan |

Concentration: `settings_window/views.rs` 142, `settings_window.rs` 116, then `media_time` 31, `fullscreen` 28, `airdrop` 28, `drop` 26, `pasteboard` 25, `media` 25, `audio_activity` 25, `quicklook` 24, `calendar` 23. All 609 are in `glance-macos`; the other four crates have zero.

### 1.5 Panic surface (MEASURED)

| Construct | core | macos | ui | app | e2e |
|---|---|---|---|---|---|
| `.unwrap()` | 0 | 0 | 0 | 0 | 0 |
| `.expect()` product | 0 | 0 | 0 | **2** (`main.rs:453,845`, `--scene` only) | 0 |
| `panic!`/`unreachable!` product | 0 | 0 | 0 | 0 | 0 |
| `catch_unwind` sites | 0 | 20 (16 raw + guard internals/tests) | 0 | 0 | 0 |
| `let _ =` | 39 | 52 | 22 | **233** | 1 |
| `.ok()` drops | — | — | — | — | — (76 across all) |

The remaining panic risk is *invisible*: slice indexing with computed indices (55 sites), `Vec::remove`/`truncate`, arithmetic that wraps in release, allocation failure (abort), and panics inside blocks that the REG-143 test does not scan (F4).

### 1.6 Verification the repo already has (and where it stops)

- `workspace.lints`: `unsafe_op_in_unsafe_fn = deny`, `unused_must_use = deny`, `undocumented_unsafe_blocks = deny`, `unwrap_used = deny`, `let_underscore_must_use = deny`. Real, effective: zero unwraps is a *consequence*, not discipline.
- `panic = "unwind"` in `[profile.release]` with a comment and REG-143 (the shipped build once used `abort`, making every guard inert — a P1 that shipped in v1.3.2).
- REG-143 test scans source text for `#[unsafe(method` + `guarded`/`catch_unwind`.
- 157-entry `docs/regressions.md`; 17 rows are panic/leak/crash/join-class.
- No test asserts `schedule_selector_after` instance binding, no test asserts a bounded shutdown, no test asserts log content, no test asserts corrupt-config/shelf recovery behaviour end to end.

---

## 2. Findings

### 12-F1 — Deferred Settings work is unowned: selector strings, one thread per step, a global target lookup, and a single shared cursor

**Severity: P0.** This is the most likely cause of the user's reported "General page clipped after Deep Dormant Timeout, ~40% empty, intermittent, nothing in Glance.log".

**Evidence (READ/MEASURED).**
- `crates/glance-macos/src/settings_window.rs:1803-1826` — `schedule_selector_after`:
  ```rust
  std::thread::Builder::new().name("glance-settings-delay").spawn(move || {
      std::thread::sleep(Duration::from_millis(millis));
      schedule_main_unsend(move || {
          let controller = CURRENT_CONTROLLER.with(|slot| slot.borrow().clone()); // ← at FIRE time
          if let Some(controller) = controller {
              let _: *mut AnyObject = unsafe { msg_send![&*controller, performSelector: selector] };
          }
      });
  });
  ```
  Each call allocates an OS thread, sleeps, then resolves the *target by global slot*, not by the instance that scheduled the work. There is no cancellation and no generation token.
- 8 call sites: `settings_window.rs:1019` (`prebuildNextPane:`), `:1202` (`layoutNextPane:`), `:1309/1322/1382` (`predisplayCard:`), `:1380` (`predisplayFinish:`), `:1429` (`predisplayNextPane:`), `:3273` (`postSwitchApply:`). A full open runs the chain for three panes: `prebuild` per pane + `layout` per pane + 3/4/6 cards + `finish` per pane + `postSwitchApply` per switch ≈ **20-30 threads per Settings open**, each sleeping 2-250 ms.
- The pre-display chain hides **every** card at the start (`:1295-1305`), unhides one per turn (`:1354`), and unhides all remaining ones only in `predisplay_finish` (`:1412-1419`). The in-flight marker is a single shared `Option<usize>`: written at `:1280`, read at `:1330`, **consumed at `:1398`** (`ui.predisplay_in_flight.take()`), and `predisplayed[index] = true` is set only after that (`:1422`).
- `predisplayFinish` unhides `ui.pages[index]` for the index it *took*. If the marker is `None` (already consumed by another chain) it silently does nothing and does not reschedule. If the marker belongs to a *different* pane than the hovered/visible one, that pane's cards stay hidden while the visible pane is the one that got hidden at `:1300`.
- Intermittency is explained by the repair path: `postSwitchApply` unhides every card of the pane the user switches *to* (`:1565-1574`). So clicking away and back "fixes" it — matching the user's "intermittent" report.
- The only other way to stop mid-chain is a contained panic inside a guarded callback (silent, see F5), which produces the same half-drawn result.

**Bug class:** unowned, uncancellable, instance-unbound deferred work with shared mutable cursors. **Known bugs in this class:** REG-061 (RefCell re-entrancy during a pane swap, #79), REG-144 (failed/panicking build left the controller and restyle hook latched), REG-150 (Preview armed a sleeping thread that could not be cancelled — fixed by replacing it with a machine timer, which is exactly the pattern F1 still lacks for the build chain), REG-074 (controller retained forever through `CURRENT_CONTROLLER`).

**Root design cause:** there is no scheduler. Deferral is expressed as a *selector string* + a *global current object*, so the work has no owner, no lifetime, no cancellation and no ordering relative to pane state. Three timer mechanisms co-exist (this thread-sleep scheduler, AppKit `NSTimer` for settings/telemetry/preview, Rune `wake_after` for the machine). The repo already contains the correct pattern in `WaveTrace`/machine timers: a `Seq`/`Attempt` token fences stale completions (`machine.rs:128-131, 2058-2168`). It was never applied to Settings.

**Blast radius:** every Settings open, every pane switch, every close+reopen; the user-visible Settings surface; the gate's latency and drop-frame measurements (thread churn on the interaction path); and the trustworthiness of every Settings regression test (a race that depends on run-loop timing is not covered by a deterministic test).

**Target design (concrete):**
```rust
// glance-macos/src/main_queue.rs  — one scheduler, one implementation
pub struct MainQueue { next: Cell<u64>, tasks: RefCell<BTreeMap<TaskId, Task>> }
pub struct TaskId(u64);
pub struct Task { due: Instant, generation: u64, f: Box<dyn FnOnce(&MainActor)> }
impl MainQueue {
    pub fn after(&self, delay: Duration, f: impl FnOnce(&MainActor) + 'static) -> TaskId;
    pub fn cancel(&self, id: TaskId);
    pub fn pump(&self, now: Instant);      // called from the ONE main-queue wake
}
// Settings scheduling becomes:
self.tasks.after(Duration::from_millis(2), move |actor| controller.predisplay_card(actor, gen));
```
- One `NSTimer` (or one Rune `wake_after`) at the earliest deadline; **zero threads per timer**.
- Every task carries a `generation` owned by the Settings window; `teardown_and_close` bumps the generation and drops all tasks. No `CURRENT_CONTROLLER` indirection: the closure captures a `Weak<SettingsWindowController>`.
- `predisplay_in_flight` becomes `Option<(pane, generation)>` and `predisplayCard`/`predisplayFinish` are no-ops when the generation differs.
- The pre-display "hide all cards then unhide one per turn" state is replaced by a single declared list (`predisplay_plan: Vec<CardId>`), so "all cards ended visible" is checkable, not emergent. A debug assertion after `finish` (`every card visible`) would have caught this bug.

**Estimated effect:** deletes the thread-per-step scheduler (~30 lines) and the `CURRENT_CONTROLLER` lookup path; removes ~20-30 thread creations per Settings open (MEASURED call-site count × estimated steps); removes the P0 class; makes pane build deterministic and testable headlessly (pump the queue with a fake clock). Migration risk: low — the chain is already stepwise; replacing `schedule_selector_after` with `tasks.after` is mechanical, and `postSwitchApply` semantics are preserved.

**How to verify:** a headless test that builds a Settings window with a fake `MainQueue`, delivers `prebuild`/`predisplay`/`finish` in order, then asserts `all cards visible && predisplayed == [true;3]`; then a second test that interleaves a `finish` from generation N with a `card` from N+1 and asserts the N-finish is ignored.

---

### 12-F2 — Five worker lifecycles, five shutdown policies; the correct one exists at exactly one site

**Severity: P1.**

**Evidence (READ/MEASURED).**

| Worker | Shutdown implementation | Called from | Worst-case blocking |
|---|---|---|---|
| `CalendarService` (`calendar_worker.rs:600-620`) | bounded 10 ms grace, `exited` flag, **detaches** if not done; comment says "must not block the AppKit main thread" | main (quit, disable) | **≤10 ms** — the correct one (REG-149) |
| `SystemMediaSupervisor` (`media_adapter.rs:742-757`) | `stopping=true`, send Stop, `thread.join()` | `MediaMonitor::drop` → `on_quit` main thread (`main.rs:2221`) | up to ~2 s: the supervisor can be inside `health_check` (2 s) or `probe_session` (1.5 s) and cannot see Stop until it returns (`media_adapter.rs:1014-1018, 951`) |
| `MediaMonitor` worker (`media.rs:456-470`) | send Shutdown, `join.join()` | same `on_quit` | **unbounded**: the worker may be inside `NSAppleScript executeAndReturnError:` (`media.rs:752-760`), which has no timeout of its own and waits on the target app's Apple Event reply (macOS default timeout is tens of seconds) |
| `Settings TelemetryQueue` (`telemetry.rs:80-86`) | send Stop, `join.join()` | `teardown_and_close` (`settings_window.rs:3672-3677`) main thread | 1-10 ms typical, but `full` runs `procwatch::snapshot()` (thread walk + heap) and has no budget |
| `ShelfAdapter` (`shelf.rs:482-493`) | send Shutdown, `join.join()` | `TrimEphemeralCaches` (`main.rs:1620-1624`) main thread, on every Deep Dormant / "Trim & Park" | a `SaveShelf` fsync on a busy/external volume |
| `hover_log` writer (`hover_log.rs:59-62`) | detached; bounded `sync_channel` | — | 0 (the good pattern) |
| `malloc-trim` (`memory.rs:322-362`) | detached, coalesced | — | 0 (the good pattern) |

The repository already proved the class in REG-149 ("Quit blocked on the EventKit worker join, so a slow Calendar XPC fetch delayed app exit"), fixed it in one place, and left the identical pattern in four siblings. That is the definition of a hand-maintained invariant.

**Bug class:** unbounded cross-thread join on the main actor → quit/close/deep-dormant beachball; a hung third-party app (Music/Spotify) makes Glance unquittable. **Known bugs:** REG-149; REG-074 (telemetry worker never joined, then joined unconditionally — opposite failure).

**Root design cause:** every worker hand-rolls `tx: Sender<M>`, `join: Option<JoinHandle>`, `Drop`, and a policy. There is no `Worker` abstraction, so every new worker re-decides. The `stop` contract is not part of any interface.

**Blast radius:** every quit, every Settings close, every Deep Dormant/`Trim & Park`; worst for media users (a hung Music/Spotify process turns "Quit Glance" into a multi-second or unbounded beachball); the gate's quit and FD stages; and any future worker, because there is no template to copy.

**Target design:**
```rust
// glance-core/src/worker.rs  (pure, testable with a fake thread)
pub struct Worker<M> { tx: Sender<M>, join: Option<JoinHandle<()>>, exited: Arc<AtomicBool> }
pub enum StopOutcome { Joined, Detached }
impl<M> Worker<M> {
    /// Bounded: never blocks the caller longer than `grace`.
    pub fn stop(&mut self, msg: M, grace: Duration) -> StopOutcome;   // the Calendar algorithm, once
}
impl<M> Drop for Worker<M> { fn drop(&mut self) { let _ = self.stop(shutdown_msg(), Duration::from_millis(10)); } }
```
All five sites become `self.worker.stop(Msg::Stop, STOP_GRACE)`. For the AppleScript worker the real fix is additionally to bound the foreign call: run scripts through a helper process or add an explicit `with timeout` (AppleScript `with timeout of 2 seconds`), so the worker's worst case is known and the detach is safe.

**Estimated effect:** 5 implementations → 1 (~120 lines deleted, ~60 added); quit worst case from unbounded/tens-of-seconds to ≤10 ms + a detached thread that owns no UI; removes the "hang on quit" class. Migration risk: low for shelf/telemetry, medium for media (needs the AppleScript timeout to make detach genuinely safe).

**How to verify:** the existing `calendar_worker.rs` test (`shutdown_never_blocks_the_caller_on_an_in_flight_eventkit_fetch`) generalised to each worker with a 400 ms fake blocking call and an asserted ≤20 ms shutdown; plus a quit test that asserts `on_quit` returns while a fake worker is still inside its blocking call.

---

### 12-F3 — Corrupt `shelf.json` becomes an empty Shelf silently, then the Drop Cache GC deletes the only copies of pasted images

**Severity: P1 (data loss).**

**Evidence (READ).**
- `crates/glance-core/src/shelf.rs:856-881` — `load_or_empty` returns `RecoveredFromCorrupt { reason }` but the items are `Vec::new()`.
- `crates/glance-macos/src/shelf.rs:236-246` — `load_and_validate_shelf_store` calls `store.load_and_validate(...)` and **discards** `status`, `pruned_count`, `refreshed_count`; it only logs if the *rewrite* fails.
- `crates/glance-app/src/main.rs:1458-1484` — the startup loader only forwards non-empty items; nothing logs the corrupt status.
- `crates/glance-core/src/shelf.rs:563-570` — `retain_only` deletes every cache file not referenced by the persisted Shelf.
- `crates/glance-core/src/drop_payload.rs:460-499` — pasted images are content-addressed and, for clipboard content, the cache file **is the only copy**.
- Contrast: the config path *does* log corruption (`main.rs:1073-1088`), which shows the right behaviour was known.

Sequence: `shelf.json` corrupt (partial disk write is unlikely thanks to the atomic save, but an interrupted migration, a user edit, a schema change or filesystem corruption is enough) → empty Shelf → user pastes one item → `SaveShelf` overwrites → `retain_cached_paths` deletes every previously referenced Drop Cache file → pasted images are unrecoverable.

**Bug class:** silent recovery + destructive derivation. **Related history:** REG-046 (Quick Look leaked temp files on partial failure) shows partial-state cleanup is a known hazard; this is the inverse (over-cleanup).

**Root design cause:** `ShelfStore` distinguishes "clean" from "recovered" in its return type, but no caller is obliged to look, and the GC has no "the load was clean" precondition. The same shape exists in `DropCache::prepare` (it deletes untracked files on first use, `drop_payload.rs:683-745`), which is correct only if the Shelf really is authoritative.

**Blast radius:** any user whose `shelf.json` becomes corrupt or unreadable (truncated write on a failing disk, a sync-conflict copy, a future schema mismatch); pasted screenshots/images are unrecoverable because the cache file is the only copy; the loss is silent and unlogged.

**Target design:**
```rust
pub enum Loaded<T> { Clean(T), Missing, Recovered { data: T, quarantined: PathBuf } }
impl<T: Versioned> Store<T> {
    pub fn load(&self) -> Loaded<T>;             // always quarantines the bad file as shelf.json.corrupt-<ts>
    pub fn save(&self, v: &T) -> Result<(), StoreError>;
}
// The GC only runs on a clean load:
match shelf.load() {
    Loaded::Clean(items) => cache.retain_only(&items),
    Loaded::Missing => {}
    Loaded::Recovered { data, quarantined } => {
        log::warn(Field::Public, "shelf", &format!("recovered from corrupt {}: {} items kept", quarantined.display(), data.len()));
        // keep the cache; do NOT GC
    }
}
```
Plus: keep the corrupt file, never overwrite it; show a one-line "Shelf was reset" notice in the notch the first time.

**Estimated effect:** removes the only realistic path to permanent user-data loss in the product; ~80 lines; the quarantine file also becomes the first real diagnostic in this area. Migration risk: none (behaviour only changes on the corrupt path).

**How to verify:** write `{"version":1,"items":[` (truncated) → assert `Recovered`, a `shelf.json.corrupt-*` exists, the cache file survives, and `Glance.log` has one line. Then a second test: write a valid file, load clean, add one item, assert the GC runs.

---

### 12-F4 — Panic containment covers `#[unsafe(method` only; eleven AppKit/URLSession blocks are unguarded and the guard is a text scan

**Severity: P1.**

**Evidence (MEASURED/READ).**
- `crates/glance-core/tests/regression_guards.rs:827-921` (REG-143) walks `crates/glance-macos/src/**`, finds `#[unsafe(method`/`method_id(`, collects the function body up to the first closing brace and asserts `guarded`/`catch_unwind`, with an 11-entry `PURE_SELECTORS` allow-list. It **does not scan blocks**.
- 23 `RcBlock::new` sites. Guarded: `shelf.rs:363`, `focus.rs:53`, `battery.rs:292`, `fullscreen.rs:686`, `calendar.rs:202/356/392/674`, `quicklook.rs:486`, `media.rs:523`, `hover.rs:492`, `display.rs:179`. **Unguarded (11):**
  - `drop.rs:618-624` — the `NSFilePromiseReceiver` reader block calls `promise_file_ready` (`drop.rs:641-727`), which takes a `Mutex`, calls `cache()` (a second global mutex), does `fs::metadata`, `cache().materialize_file` (a file move) and `sink(...)`. Any panic there unwinds through AppKit's block trampoline on an `NSOperationQueue` thread → `panic_cannot_unwind` → abort with no log.
  - `media_adapter.rs:1415-1441` — URLSession completion: `data.to_vec()`, decode, `deliver(artwork)` → the app sink → `overlay.update` (which itself does `Mutex::lock().unwrap()` inside Rune). Runs on URLSession's queue.
  - `settings_window.rs:4261`, `:4274`, `:5067` — `schedule_main` / `schedule_main_unsend` blocks: the first-open `configure_and_show`, teardown-slot clearing, QA cold state.
  - `quicklook.rs:505` — the "user switched away" flag set; trivial, but still a trampoline.
  - `settings_window/gate.rs:227`, `:266`, `settings_window.rs:1774` — local event monitors that log/capture from AppKit callbacks (real-input harness paths).
  - `window.rs:289`, `hover.rs:577` — harness event injection.
- The guard is *text*, so a callback invoked via `performSelector:` (e.g. `advanceBuild:` historically) is covered only because its `#[unsafe(method]` body happens to be guarded. A new block or a new `performSelector` target is invisible to it.

**Bug class:** a contained-panic regime with holes. **Known bugs:** REG-060/061/062 (panics/unwinds through ObjC), REG-143 (the *shipped* build had `panic=abort`, making every guard inert), REG-144 (a panicking build stage latched the controller).

**Root design cause:** containment is applied at each callback by hand. There is no `callback()` constructor, so "is this trampoline safe?" is a review question, not a type.

**Blast radius:** the 11 unguarded blocks — 5 on product paths (promise materialisation, artwork fetch completion, three `schedule_main` closures), 1 trivial flag set, 5 harness-only — plus every future block. A panic in any of them aborts the whole app with no log and no Settings/notch state — the worst possible failure for a background utility.

**Target design:**
```rust
// glance-macos/src/ffi/guard.rs — the ONLY way to create an extern callback
pub fn block<A, R: Default>(label: &'static str, f: impl Fn(A) -> R + 'static) -> RcBlock<...>
pub fn method_body<R>(label: &'static str, fallback: R, f: impl FnOnce() -> R) -> R  // already exists as `guarded`
```
and make it structural: a `#[deny]`-style test that greps `RcBlock::new` and requires the argument to be `ffi::block(...)`; better, make the raw constructors `pub(crate)` in a module the rest of the crate cannot name except through the helper. `objc_guard::guarded` also becomes fallible-aware: log to `Glance.log` (F6) with a bounded ring of the last 8 panics, and expose them via Settings/`--diagnostics`.

**Estimated effect:** 11 unguarded blocks → 0; the REG-143 test becomes a lint over one constructor instead of a text heuristic. ~40 lines added, ~60 changed. Migration risk: low.

**How to verify:** a unit test that `ffi::block("x", |_| panic!())` does not unwind and logs once; a source test that every `RcBlock::new` call site's first argument is `ffi::block`/`objc_guard::guarded`-wrapped.

---

### 12-F5 — Two containment mechanisms, and 16 raw `catch_unwind` sites that throw the payload away

**Severity: P1 (observability + silent wrong answers).**

**Evidence (MEASURED/READ).** Raw `catch_unwind` with empty handlers: `tray.rs:70-76`, `shelf.rs:365-384`, `focus.rs:57`, `calendar.rs:203/357/393/675`, `battery.rs:201/293`, `fullscreen.rs:687`, `quicklook.rs:488`, `media.rs:524`, `airdrop.rs:297/348`, `hover.rs:493`, `display.rs:180`. They discard the payload and log nothing. `objc_guard::guarded` (`objc_guard.rs:12-35`) logs to `eprintln!` and increments a counter — and `eprintln!` is invisible in production (F6).

Concrete consequences of a contained panic:
- `quicklook.rs:238-245` — `numberOfPreviewItemsInPreviewPanel:` returns 0 → an empty Quick Look panel, no error.
- `views.rs:824-830` — a `layout` panic returns `()` → the view never lays out; the window shows stale frames.
- `settings_window.rs:1044-1053` — a build-stage panic calls `fail_build` and closes the window (correct), but the *cause* is only on stderr.
- `drop.rs:309-322` — a drag panic returns `NSDragOperation::None` → the drop silently does nothing.

**Bug class:** containment that converts a crash into an unexplained wrong state. **Known bugs:** every REG-06x/14x Settings symptom where the user saw "nothing happened" after a fix was supposed to make it safe.

**Root design cause:** the panic policy is "don't crash", with no second half ("and say so"). The `CONTAINED_PANICS` counter (`settings_window.rs:391-400`) exists but is read only by a QA harness; it is not in the log, not in Settings, and not in the user's bug-report path.

**Blast radius:** every contained panic in media, calendar, Quick Look, hover, display, tray, airdrop and Settings. Each one is a user-visible "nothing happened" or a wrong render that cannot be attributed, and each one is a bug that can never be fixed from a report.

**Target design:** one `guard::contained(label, fallback, f)` used by every callback and block; it (a) calls `log::panic(label, payload)` into the rotating product log with a redacted payload, (b) pushes into a fixed ring (`[Option<ContainedPanic>; 8]`), (c) increments a counter surfaced in Settings → Memory & Performance as "Recovered UI faults: N (last: draw_rect)". That single panel line would have told the user why their page was clipped.

**Estimated effect:** 16 ad-hoc sites → 1 helper; every contained panic becomes diagnosable. ~60 lines. Migration risk: none.

**How to verify:** a test that a guarded panic writes exactly one log line and increments the ring; a settings presentation test that the counter renders.

---

### 12-F6 — Production has no usable log: `eprintln!` → `/dev/null`, `Glance.log` truncated wholesale, Settings dev-only

**Severity: P1 (the audit's motivating symptom).**

**Evidence (READ/MEASURED).**
- `crates/glance-core/src/diag.rs:44-48` — at `init`, if the log is >512 KiB, `fs::write(path, b"")` **erases the whole file**. There is no rotation, no `.1`, no tail. A user who hits a bug after two weeks and relaunches loses all evidence before the app starts.
- `crates/glance-core/src/diag.rs:52-67` — the only product logger; called at 26 sites (`machine.rs`, `calendar_worker.rs`, `notch_shell.rs:962`). `init` is called once (`main.rs:7231`).
- `crates/glance-macos/src/settings_window/session_log.rs:12-17` — `enabled()` is true only for a `.dev` bundle or `GLANCE_DEV_DIAG`. **The production Settings window writes nothing.** It also opens/flushes the file per line (`:35-42`).
- 57 `eprintln!` in `crates/*/src` (43 `main.rs`, 8 `glance-macos`, 2 `glance-ui`, 4 harness) carry real failures: config save failure (`main.rs:1946`), contained panics (`objc_guard.rs:33`), shelf save (`shelf.rs:600`), Settings build failure (`settings_window.rs:1893`), adapter errors. For a Finder/launchd-launched `.app`, stdout/stderr are `/dev/null`; `Info.plist` has no `StandardOutPath` (not an app-bundle key anyway). So **none of these reach the user or a bug report**.
- Privacy: `machine.rs:1725-1752` writes the **song title** (`title={:?}`) to `Glance.log` on every media transition. Calendar titles are not logged (only counts and statuses — good), but media titles, source labels and playback state are.
- `hover_log.rs` (REG-153) is the *correct* implementation already in the repo: bounded `sync_channel(256)`, drop-on-full, single writer, rotate once at 256 KiB, 5,000 lines/process cap.

**Bug class:** observability gap + uncontrolled personal data in logs. This is why "if a bug is found that easily, there must be tons of hidden bugs" is currently unfalsifiable: the shipped product cannot tell you what happened.

**Root design cause:** logging is a global function with no level, no fields, no redaction, no rotation, and an out-of-band `eprintln!` channel. There is no policy for what may be logged.

**Blast radius:** every field bug report, including the Settings symptom that motivated this audit; the user's trust that "it just didn't draw" is diagnosable; and the privacy of the song titles/paths that *are* written to `Glance.log` today.

**Target design:**
```rust
// glance-core/src/log.rs
pub enum Level { Error, Warn, Info, Debug }
pub enum Field { Public, Identifying }              // Identifying is redacted by default
pub fn event(scope: &'static str, level: Level, fields: &[(&'static str, Value, Field)]);
// writer: hover_log's pattern (bounded sync_channel, one thread, rotate to .1, 2 MiB cap)
// redaction: Identifying values render as `‹title len=42›` unless GLANCE_DIAG_PII=1
```
- Route `objc_guard`, every raw `catch_unwind`, every `eprintln!`, and a Settings lifecycle line (`settings.open tab=general`, `settings.pane index=0 cards=3/3`, `settings.close`) through it.
- Replace the truncate-at-init with rotation; keep the previous file.
- The Settings clip would then appear as `predisplay index=0 card=2/3` with no `finish`, or as `contained panic draw_rect` — one line, diagnosable.

**Estimated effect:** 57 `eprintln!` + 1 `diag` + 1 dev log → 1 module; the next Settings bug becomes reproducible from the log. ~250 lines, deletes ~120. Migration risk: low. Privacy: song titles move behind a default-off flag (a deliberate product decision — see §9).

**How to verify:** a test that 600 KiB of log rotates to `.1` and keeps the last lines; a redaction test (`Identifying` never appears verbatim); a Settings open/close writes ≥4 lines to the product log with the pane/card counts.

---

### 12-F7 — Config persistence fsyncs on the main thread for every settings change; shelf persistence does not

**Severity: P2.**

**Evidence (READ/MEASURED).**
- `crates/glance-core/src/config.rs:264-313` — `save`: `create_dir_all` → `create_new` temp → `write_all` → `sync_all` → `rename`.
- `crates/glance-app/src/main.rs:1942-1947` — `PlatformCommand::SaveConfig` calls `store.save(&cfg)` **inline in the command sink**, i.e. on the main thread inside `state.dispatch`.
- `crates/glance-core/src/machine.rs:1978-2055` — `on_config_updated` always pushes `SaveConfig`, including for a single hover-delay change.
- `crates/glance-macos/src/settings_window.rs:800-812` — `hoverChanged:` snaps to 50 ms detents and emits on every detent; a drag emits ~10 saves.
- `crates/glance-app/src/main.rs:1826-1843` — the `SaveShelf` command, before queueing the save on the worker, runs **two Drop Cache GCs on the main thread**: `glance_macos::drop::retain_cached_paths` (takes the global `DROP_CACHE` mutex, `fs::remove_file` per evicted entry) and `retain_exported_paths` (`fs::read_dir` + `canonicalize` per export directory + `remove_dir_all`). Every Shelf mutation (paste, drop, remove, image materialise) pays this inline.
- The shelf, by contrast, **saves** on a worker (`shelf.rs:594-600`) — so one store does its I/O on a worker and its GC on the main thread, and the GC runs *before* the save is queued. If the app dies between the GC and the write, `shelf.json` still references files the GC already deleted (F3's destructive step, with a second trigger).
- No fsync of the containing directory in either store, so the rename is not crash-durable (the temp file is, the directory entry is not).
- A smaller instance of the same inversion: `settings_window/session_log.rs:35-42` opens, writes and flushes per line on whatever thread calls it (`log()` is called from AppKit callbacks).

**Bug class:** main-thread I/O stall on an interaction path. On APFS with a quiet disk an fsync is ~1-5 ms; on a busy disk or a network home directory it is 10-100+ ms, during which the Rune frame and any AppKit animation are blocked. **Known bug in the neighbourhood:** REG-153 (hover log wrote synchronously on main; fixed by moving to the bounded writer).

**Root design cause:** persistence is not a module. Each store re-implements "write a file" with whatever threading model suited its first caller: config was written from the simplest possible place (the command handler) and never revisited as the sink grew; the shelf was later moved to a worker, but its GC stayed behind on the main thread.

**Blast radius:** every Settings interaction (the 17 ms/1-drop ceiling is measured on this path), every Shelf mutation (GC scan + removals), and quit durability; the "the UI is occasionally janky" reports that have no stack to point at.

**Target design:** one `Persist<T>` actor (the `hover_log` writer generalised): `persist.set(config)` records the latest value; a worker coalesces (write at most every 100 ms, last-wins), `persist.flush_blocking(2 s)` on quit. Both config and shelf use it; both fsync the directory after the rename. The Drop Cache GC moves into the same actor, *after* the successful write, so it can never run ahead of the persisted reference set.

**Estimated effect:** removes N fsyncs per drag → ≤1 per 100 ms; unifies two policies; ~120 lines. Migration risk: low (the last-write-wins guarantee must be tested).

**How to verify:** a fake slow writer test asserting `set()` never blocks; a crash test (kill between rename and dir-fsync) documented; a test that the final config after 10 rapid sets equals the last set.

---

### 12-F8 — No config validation and no schema version; clamping exists only in the UI

**Severity: P2.**

**Evidence (READ).**
- `crates/glance-core/src/config.rs:154-156` — `from_toml_str` is raw `toml::from_str`; `#[serde(default)]` fills missing fields; there is **no** `deny_unknown_fields`, no range check, no `version`.
- The only clamping is in `SettingsModel` setters (`settings.rs:396, 427`).
- `crates/glance-core/src/machine.rs:2003-2012` consumes `hover_delay_ms`, `leave_delay_ms`, `deep_dormant_secs` directly.
- `machine.rs:2306` then makes `deep_dormant_secs == 0` take the "immediate deep dormant" branch on every collapse, which (because of F9) is now unconditional.
- `shelf.rs:748-758, 1012-1016` writes a `SHELF_SCHEMA_VERSION` field but **never validates it on load**; a future format change will not be detected (and config has no version field at all).

**Bug class:** a valid-but-hostile config (user edit, sync-conflict resolution, a downgraded build) changes behaviour in ways no test covers. A typo'd key is silently ignored, so the user believes a setting took effect when it did not.

**Root design cause:** validation lives at the *input widget* — the only writer the author was thinking about — instead of at the *data boundary*. `AppConfig` is a plain serde struct, so the machine, the env overrides and any future reader trust it.

**Blast radius:** any hand-edited or externally synced `config.toml`; the zero-timeout path (immediate Deep Dormant on every collapse, thrashing the GPU device); a hover delay of minutes (the notch appears dead); and every future field added without a matching clamp.

**Target design:** `AppConfig::normalized(self) -> AppConfig` applied at load and at every cross-crate entry, plus `#[serde(deny_unknown_fields)]`, plus `schema_version` with an explicit migration function. `NotchConfig` becomes the only timing type on the machine side, constructed only through `AppConfig::notch_config()` (it already exists), so a raw number cannot reach the machine.

**Estimated effect:** ~80 lines; removes the whole "invalid config" class; the Settings setters keep clamping for immediate feedback only.

**How to verify:** a table test of extreme values (0, u64::MAX, negative) asserting the normalized output; a test that an unknown key fails to parse and is logged rather than silently dropped.

---

### 12-F9 — `enter_warm_dormant` contains a provably dead condition

**Severity: P3 (but a perfect example of the class).**

**Evidence (READ + `git blame`).** `machine.rs:2303` sets `self.hovered = false` (commit 45bf0593), then `machine.rs:2306` tests `if !self.hovered && !self.drop.is_active() && self.config.deep_dormant_timeout.is_zero()` (the test arrived later, 9539a178). `!self.hovered` is always true; the intended "do not deep-dormant while hovered" guard no longer exists. No test covers a zero timeout. This is what a hand-maintained invariant looks like after two independent edits: the code still reads as if it enforces something.

**Bug class:** dead guards from reordering; intent lost without a compile error.

**Blast radius:** only the zero-timeout/`deep_dormant_secs == 0` path today, so no user impact yet; its real cost is that F8's normalization story assumes this guard works, and the next editor will read it as protection that does not exist.

**Root design cause:** phase transitions are written as a sequence of field assignments with checks interleaved, so the order of two lines *is* the invariant. A later edit can invert it silently, and only a property test (not an example test) can see it.

**Target:** express phase transitions as a function of explicit inputs (`fn transition(&self, trigger) -> Phase`), not incremental field clearing; add a property test ("hovered ⇒ never dormant after any event sequence"). **Estimated effect:** ~10 lines; the property test is the real value. **How to verify:** the property test fails on the current order (construct `WarmDormant + hovered + timeout=0`, call the collapse path, assert the phase is not `DeepDormant`).

---

### 12-F10 — `try_borrow_mut().is_ok()` silently drops platform commands

**Severity: P2.**

**Evidence (READ/MEASURED).** `main.rs:1544-1563` (`SetOverlayDisplay` → `EDGE_MONITOR`), `:1620-1624` (`TrimEphemeralCaches` → shelf), `:1900-1940` (`SetExcludeFromCapture`, `SetMenuBarIconVisible` → `STATUS_ITEM`), `:1970-2010` (media), `:2100-2240` (lazy adapters/teardown). ~20 sites. If the slot is borrowed (a synchronous re-entrant callback during the current dispatch), the command is dropped: the tray icon does not change, the monitor stays armed, the overlay stays on the old display — with no retry and no log. The `try_borrow` choice is deliberate (it prevents the REG-061 panic), but it converts a crash into a lost command.

**Root design cause:** the app's singletons are `thread_local RefCell` slots mutated by commands, so command execution can collide with the callback that produced it. The machine already models effects as data; the sink should be a queue processed *outside* any borrow, not a re-entrant mutation.

**Blast radius:** toggling "Show menu bar icon" or "Exclude from capture" at the moment a re-entrant callback is running (e.g. a tray menu action that opens Settings), display changes during a drag, and monitor arm/disarm during a hover callback — each is a silent no-op until the next unrelated state change.

**Target design:** the sink enqueues commands into a `VecDeque<PlatformCommand>` owned by the shell and drains it after `dispatch` returns (a single `drain_commands()` at the end of the `overlay.update` closure). No `try_borrow` in the sink; a borrow conflict becomes impossible by construction. Log-and-retry is the fallback if a queue is too invasive.

**Estimated effect:** ~20 `try_borrow` sites → 0; removes a silent-drop class. ~60 lines. Migration risk: low-medium (ordering: commands must run in emitted order, which the queue preserves).

**How to verify:** a test that emits `SetMenuBarIconVisible` from *inside* a tray action callback (the re-entrant case) and asserts the tray state changed; a test that every command emitted during a dispatch appears exactly once in the drained queue.

---

### 12-F11 — Main-thread affinity is a convention, not a type

**Severity: P2.**

**Evidence (READ/MEASURED).** 9 `thread_local!` blocks hold every macOS singleton: `main.rs:139-157` (7 slots), `focus.rs:34-38`, `settings_window.rs:198-207` (6 slots), `views.rs:44-51` (6 registries), `gate.rs:637-643`, `media_time.rs:1305-1311`, `quicklook.rs:78-85`, `theme.rs:24-26`, `ca_trace.rs:13-15`. Some entry points check `MainThreadMarker::new()` (`quicklook::close_preview:550`, `media_time::install:1315`, `focus::*`, `settings_window::open_or_focus:4188`); others do not (`settings_window::sync:4237`, `settings_window::last_position`, `views::restyle_registered`, `ca_trace::count`). Calling `WINDOW.with` from a worker silently reads that worker's empty TLS (no panic, no effect) or panics if the closure borrows across. `close_active` explicitly hops threads (`:4245-4255`) because the author knew; `sync` does not.

**Bug class:** a call from the wrong thread is a no-op or a panic that only shows up in a rare path.

**Root design cause:** AppKit's main-thread rule is enforced by a runtime marker, but the singletons are stored in TLS and exposed as free functions with no marker in their signatures, so the rule is invisible at the call site and unenforced at the boundary.

**Blast radius:** any future cross-thread call (a media callback that wants to sync Settings, a worker that wants to query window number); today it is latent, which is worse — the code *looks* callable from anywhere.

**Target:** pass a `MainActor` token (the `objc2` `MainThreadMarker` already is one) through every public macOS entry point; make the TLS accessors private to functions that take it. This is the "one FFI boundary module" of §7.

**Estimated effect:** ~40 public fns gain a token; the compiler then proves affinity. Migration risk: medium (touch every call site once), but mechanical.

**How to verify:** none of the `glance-macos` public functions that touch a TLS slot can be named without a `MainActor`; a negative compile test (`trybuild`) that calling `settings_window::sync` from a thread fails.

---

### 12-F12 — The Rune cross-thread update queue is unbounded and carries every media/telemetry event

**Severity: P2.**

**Evidence (READ).** `~/.cargo/git/checkouts/rune-.../crates/rune/src/overlay.rs:533-536`: `self.shared.updates.lock().unwrap().push(Box::new(f)); self.shared.core.wake();`. There is no bound and no coalescing. Glance pushes from the media worker, the adapter supervisor, URLSession's queue, the calendar worker, battery, and the settings sampler (70 `overlay.update(` call sites in `main.rs`, MEASURED). During a nested run loop (menu tracking, a drag, a share sheet) Rune does not drain, so the queue grows; each closure can own a `MediaTrack` (title/artist strings) or a `DecodedArtwork` (≤126 KiB). A burst of Spotify notifications (their distributed notifications are frequent) can queue hundreds. `updates.lock().unwrap()` is also a panic path in third-party code that we cannot guard.

**Blast radius:** memory growth and stale state during long modal interactions (an AirDrop sheet, a drag, a menu tracking loop); the Settings window is the most exposed because it stops the Rune loop while it is key and rebuilds view state on sync.

**Root design cause:** the app treats `overlay.update` as a synchronous "set state" call because that is how the Rune API reads, but it is actually an unbounded queue on a shared `Mutex`. The boundary hides the cost and the failure mode, so every producer uses it as if it were fire-and-forget.

**Target design:** a typed, coalescing mailbox in front of `overlay.update`: last-wins for `MediaPlayback*`/`HelperStatus`, drop-oldest for `Artwork`, append for `ShelfThumbnailReady` (bounded), drop for `HoverTrace` (already bounded separately). The `hover_log` bounded queue is the model. **Estimated effect:** bounds worst-case queued memory to a few hundred KiB; removes the "late stale track" class. ~150 lines. Migration risk: low.

**How to verify:** a test that 1,000 simulated media events produce ≤ a handful of queued closures and the final state is the last track; a memory test that a flooded queue stays under the cap.

---

### 12-F13 — Four persistent stores, four policies; no migrations; no directory fsync

**Severity: P2.**

**Evidence (READ).** `ConfigStore` (`config.rs:202-313`): sync, fsync file, rename, no dir fsync, no backup, resets to defaults on corruption. `ShelfStore` (`shelf.rs:822-1080`): worker, fsync file, rename, no dir fsync, no backup, silently empty on corruption, `version` ignored. `DropCache` (`drop_payload.rs:661-679`): `write_atomic` **without `sync_all`** (fine for a cache), content-addressed, GC on first use. `diag`/`hover_log`: append, truncate vs rotate. Four behaviours for "write a file that matters".

**Bug class:** a crash between rename and directory flush loses the new file on power loss (rare on APFS but real); no way to evolve a format; corruption handling differs per file. Failure modes are equally uneven: on a full disk or a read-only home, `DropCache` surfaces a typed rejection to the user (`DropPayloadError::Io`), `ShelfStore` logs to stderr (invisible, F6) and keeps the in-memory state, and `ConfigStore` logs to stderr and keeps running — three different user experiences for "the disk is full". **Target:** `Store<T>` (§7) with `save_atomic` (temp + file fsync + rename + dir fsync), `quarantine_corrupt`, `migrate`, a `Loaded<T>` that forces callers to handle recovery, and one `PersistError` policy (degrade + mark the window "not saved") shared by both stores. Three declarations replace ~400 lines of duplicated persistence.

**Root design cause:** there is no persistence module, so "durable file" means whatever the first caller needed. The atomic-write recipe is copy-pasted correctly in three places, but the *policy* around it (recovery, migration, threading, failure UX) was never factored out.

**Blast radius:** power-loss durability of config and Shelf; any future format change (no migration); the uneven "disk full / read-only home" experience; and every new persistent file, which will re-invent the policy a fifth time.

**Estimated effect:** ~400 lines of duplicated persistence → ~200 in one module; three recovery behaviours → one; migration becomes possible. Migration risk: low (format unchanged; behaviour changes only on the failure paths).

**How to verify:** a test that `save` creates no residue on failure (already true), a test that a corrupt file is quarantined, and a migration test from a v0 document.

---

### 12-F14 — Security posture is unowned: ad-hoc signing, no hardened runtime, no entitlements, env-overridable adapter, `--deep`

**Severity: P2 for a local utility; P1 if the threat model includes other local processes. This is also the root cause of recurring TCC pain.**

**Evidence (READ).**
- `scripts/bundle-macos.sh:172-174`: `codesign --force --sign -` (ad-hoc), `codesign --force --deep --sign - "${APP_DIR}"`, `--verify --deep`. No `--options runtime`, no `--entitlements`, no notarization. There is **no `.entitlements` file in the repo** (MEASURED: `find . -name '*.entitlements'` → none).
- Consequences, all observed in the code:
  1. **No hardened runtime / library validation.** Any process that can set `DYLD_INSERT_LIBRARIES` in Glance's environment can inject code into a process that has read the user's Calendar and media library. `tools/vsession` does exactly this by design (ADR 0005). This is acceptable for a dev harness, but it is also the production posture.
  2. **TCC identity changes on every build.** Ad-hoc signatures have no stable Team ID; TCC keys grants to the code requirement and invalidates them when the CDHash changes. The code carries a workaround for the symptom: `calendar_worker.rs:173-176` `auth_trusted` — "a prompt completion reported the user allowed even though a later passive TCC read still says NotDetermined (the per-process cache/identity case)". REG-101/REG-152 document the same identity problem at the bundle-id level. Users re-grant Calendar after updates.
  3. **`--deep` is deprecated by Apple** for signing and can mis-sign nested code; the adapter framework is signed separately first (`:172`), which mitigates it, but the flag is a symptom of "no signing design".
  4. **`GLANCE_MEDIAREMOTE_ADAPTER_DIR`** (`media_adapter.rs:105-110`) is honoured unconditionally, including in the production bundle: it points Glance at an attacker-chosen `mediaremote-adapter.pl` + framework, executed by `/usr/bin/perl`. Combined with (1), a local process that can influence Glance's environment can run code inside it.
  5. **The perl child inherits the full environment.** `perl_command` (`media_adapter.rs:255-262`) sets only stdin/null and two args; it does not use `env_clear()`, so `PERL5LIB`/`PERL5OPT`/`PERL_UNICODE` reach `/usr/bin/perl`. Apple's perl is SIP-protected and hardened, which limits the damage, but an explicit allow-list environment (`env_clear()` + `PATH=/usr/bin:/bin`) is both free and correct for a helper that executes a vendored script.
  6. 68 `GLANCE_*` env switches ship in the product binary, including `GLANCE_SETTINGS_ABOVE_DISCORD` (window level) and `GLANCE_SETTINGS_ACTIVATION_DEBUG` (focus behaviour). None is a remote risk; all widen the untested surface.
- Positives worth keeping: `/usr/bin/perl` is absolute (no PATH hijack), stdin is null, both pipes are drained with caps, a parent-death watchdog kills the helper, artwork URLs are public-host-filtered (`artwork_url_is_fetchable`), image decodes are dimension/alloc-bounded, temp text files are `0600`, corrupt data roots are refused (ADR 0004, REG-151).

**Blast radius:** every user's TCC grants (Calendar and Apple Events re-prompted after each update), the whole process's confidentiality if any local process can influence Glance's launch environment, and the harness's dependency on an injection seam that a future signing change will remove without notice.

**Root design cause:** signing and entitlements are a build-time concern with no owner in the code, so the runtime compensates: an `auth_trusted` latch for TCC identity drift, an env override to make the adapter findable during development, and a permissive process for the vsession harness. Each compensation is reasonable alone; together they define a posture nobody chose.

**Target design / decision (see §9):** either (a) Developer ID + hardened runtime + minimal entitlements (`com.apple.security.automation.apple-events` if Apple Events stay) + notarization, which stabilises TCC and blocks injection, or (b) explicitly accept ad-hoc and: remove the adapter-dir override from production (`#[cfg(feature = "dev-tooling")]`), compile out every harness env switch under the same feature, and add a first-run note that Calendar must be re-granted after updates. The current middle ground — ad-hoc but with production-open injection seams — is the worst of both.

**Estimated effect:** (a) removes the injection surface and the TCC re-grant (deletes the `auth_trusted` latch and its ~60 lines); (b) removes ~40 env branches from shipping code. Migration risk: (a) requires a $99 account and a notarization step in `bundle-macos.sh`; (b) is a build-flag change.

**How to verify:** `codesign -d --entitlements :-` on the shipped app shows the chosen entitlement set; `spctl --assess` passes (notarized) or is documented as expected to fail (ad-hoc); a fresh-install Calendar grant survives a rebuild (TCC identity stable); `GLANCE_MEDIAREMOTE_ADAPTER_DIR` has no effect in a production build.

---

### 12-F15 — `unsafe` is concentrated, well-documented, and structurally non-uniform

**Severity: P3.**

**Evidence (MEASURED).** 609 `unsafe` occurrences, 395 blocks, 136 `msg_send!`, 31 extern decls, 29 impls (2 `Send`), 12 `unsafe fn`, 5 `transmute`s; all in `glance-macos`. Every block is documented: a script check found only 6 of 395 without a `// SAFETY` on the line immediately above, and all 6 have it 4-6 lines above. Two `unsafe impl Send` are hand proofs: `MediaRemoteHandle` (`media.rs:218-228`, dlopen handle + fn pointers, correct) and `SecurityScopedAccess` (`shelf.rs:55-57`, `NSURL`, correct per Apple's documented thread-safety but unverifiable by the compiler).

The genuinely unsound-by-contract sites, none currently wrong but none checked at runtime:
- `fullscreen.rs:319-326` — `CGSCopyManagedDisplaySpaces` (private SkyLight API) is wrapped in `CFRetained::from_raw` and immediately `.count()`-ed as a `CFArray`. If a macOS update returns a different CF type, this is UB before any check. A `CFGetTypeID` check costs 3 lines and makes it sound-by-check.
- `media.rs:241-253`, `fullscreen.rs:292-303` — `dlsym` pointers transmuted to assumed signatures. Version-fragile, but the surfaces are small and each call is behind an optional.
- `audio_activity.rs:277-328` — `AudioObjectAddPropertyListener` / `RemovePropertyListener` are called **while holding `inner.listeners` and `inner.retired` mutexes**. CoreAudio may deliver a listener synchronously from `Add`, and `Remove` waits for in-flight callbacks. A callback that takes `listeners` while the caller holds it is a non-reentrant `Mutex` deadlock. The `retired` vec shows the right lifetime instinct; the lock scope is the bug. Fix: collect the removals under the lock, drop it, then call into HAL.

Category invariants and enforcement:

| Category | Invariant | Documented | Enforced |
|---|---|---|---|
| `msg_send!` | selector exists on a live object, args match | per site | debug-only objc2 checks |
| `super` calls | the receiver is the subclass instance | per site | none |
| CF `from_raw` | the API follows the Copy rule (+1) | per site | none; add `CFGetTypeID` checks on private APIs |
| `Retained::retain(self)` in teardown | `self` is live at the call | yes | none (but see the correct pattern below) |
| `unsafe impl Send` | the object is thread-safe | 2 sites | none |
| ObjC assign properties (target/delegate) | cleared before the target drops | yes: `tray.rs:445-459`, `quicklook.rs:438-445`, `airdrop.rs:175-202` | none |

**Things the code gets right and should not lose:** `objc2`'s `NoneFamily` autoreleases a returned `Retained` (`objc2-0.6.5/…/define_class.rs:137-145`), so `airdrop.rs:287` `Some(ProtocolObject::from_retained(self.retain()))` is *balanced*, not a leak — I checked the framework before reporting it. `BatteryMonitor` removes + invalidates its run-loop source before freeing the context (`battery.rs:358-383`). `GlobalEdgeMonitor` drops its `RefCell` borrow before invoking the callback (`hover.rs:498-538`) — the exact fix for the REG-061 class. `QuickLook` clears the panel's `assign` dataSource/delegate before dropping the controller (`quicklook.rs:549-582`) and keeps the controller alive in `handleEvent:` (`:279`). `StatusItemController` clears every menu-item target before releasing the targets (`tray.rs:445-459`).

**Target design:** one `ffi` module with the 8 primitives (`msg_send_checked`, `nsstring`, `nsurl`, `cf_borrow<T: CFTypeChecked>`, `callback`, `retained_self`, `assign_clear`, `run_on_main`) so new code cannot re-invent them. **Estimated effect:** with the native Settings rewrite (v1.4.0 removes `views.rs` and most of `settings_window.rs`), 609 → ~150; without it, 609 → ~350. Migration risk: none for behaviour.

**Blast radius:** this is the substrate under F4/F10/F11; a wrong private-API assumption (SkyLight/MediaRemote) or a wrong lock scope in the HAL callbacks is a process-level crash or hang, not a degraded feature.

**Root design cause:** unsafe is written where it is needed, one call at a time. Each site is careful, but the *patterns* are not named, so there is no place to fix a pattern once (`msg_send` typing, CF type checks, assign-target clearing, HAL lock scopes) and no way to review new code against them.

**How to verify:** a `cf_borrow` test with a wrong-type CF object returns `None` instead of UB; a stress test that adds/removes 1,000 CoreAudio listeners under a concurrent callback does not deadlock; a review checklist generated from the `ffi` module's doc comments.

---

### 12-F16 — Global registries own objects; a strong self-reference is the app's only theme mechanism

**Severity: P2 (leak + ownership inversion).**

**Evidence (READ).** `views.rs:44-51` holds `LABELS/IMAGE_VIEWS/CONTROLS` as `Retained` vectors; every label registers itself (`views.rs:53-55, 373`). `RESTYLE_HOOK` holds a `Box<dyn Fn()>` that **captures a `Retained<SettingsWindowController>`** (`settings_window.rs:2482-2486`), so the global registry owns the controller, which owns the window and the entire view tree. The cycle is broken only by `teardown_and_close` calling `views::clear_theme_registry()` (`settings_window.rs:3705`). If a window is ever destroyed without `windowWillClose` (process teardown, a failed build before `build_ui`, a future code path that drops `WINDOW` directly), the controller, window, panes and every label leak for the process lifetime; `Drop for ControllerIvars` (which decrements `LIVE_CONTROLLERS`, `:605-609`) never runs, so the gate's leak assertion is the only thing that would notice. Also, `observer_count` is set to `2` (`:2488`) while a full build registers 3 clip observers + 1 reduce-motion observer; `qa_observer_count()` is a gate input that reports a stale number.

**Bug class:** a global cache that outlives its owner. **Known bugs:** REG-074 (controller retained through `CURRENT_CONTROLLER`), REG-144 (restyle hook retained after a failed build).

**Blast radius:** a Settings window that is destroyed without `windowWillClose` leaks the controller, the window, three panes and every label (the certified Settings-open footprint is 26.33 MB, so the leak is a visible regression on the next open/close cycle); the gate's `live_controllers == 0` assertion is the only detector.

**Root design cause:** retheming is implemented as a global side table ("tell every label to re-apply") instead of as data the views read. A push-based global registry needs every view to be reachable, which forces strong references to the window; a pull-based theme value would not.

**How to verify:** drop the `SettingsWindowController` without calling `teardown_and_close` in a test and assert `live_controllers()` returns to 0; assert the theme registry holds only `Weak`/`Rc<Theme>` counts after close.

**Target design:** the theme registry should hold `Weak` references (or the controller should own the registry, not the reverse). A `ThemeRegistry` owned by the window, passed to views via a `Rc<Theme>` at construction, is the deep-module version: labels keep an `Rc<Theme>` and read the palette at draw time; "restyle" becomes "the palette version changed" (one `Cell<u64>` read) rather than "retain every label and iterate". That deletes the registry, the hook, the clear call, and the leak. **Estimated effect:** ~120 lines deleted; one global removed; the strong cycle gone.

---

## 3. Hand-maintained invariants inventory

| Invariant | Places that must agree | What breaks when they don't | Make it structural |
|---|---|---|---|
| Every AppKit callback is panic-guarded | 115 `#[unsafe(method` bodies + 23 blocks + `PURE_SELECTORS` allow-list (`regression_guards.rs:850-862`) | panic unwinds across `extern "C"` → abort (F4) | `ffi::callback`/`ffi::block` constructor; test greps constructors |
| Every deferred step knows its owner and generation | `schedule_selector_after` (8 sites) + `CURRENT_CONTROLLER` + `predisplay_in_flight`/`predisplay_cards` | stale step mutates a new window/pane; chain dies (F1) | owned `MainQueue` + generation token |
| Every worker stops bounded and never blocks main | 5 `stop`/`shutdown` impls + 5 call sites | quit/close hang (F2) | one `Worker::stop(grace)` |
| Every persistent file is atomic and recoverable | `ConfigStore`, `ShelfStore`, `DropCache`, `diag`, `hover_log` | partial writes, silent data loss, no migration (F3/F13) | one `Store<T>` |
| Every config value is in range | setters clamp (`settings.rs:396,427`), load does not, machine trusts (`machine.rs:2003`) | invalid-but-parseable config changes behaviour (F8) | `normalized()` at the boundary |
| Every config change is persisted once | `SettingsAction::ConfigChanged` → `ConfigUpdated` → `SaveConfig` (3 hops) | double saves, missed saves | persistence actor with last-wins |
| Every `Retained` self-reference has an owner and a break | `RESTYLE_HOOK`, `CURRENT_CONTROLLER`, `WINDOW`, `PREVIEW`, `SESSION`, `MEDIA_MONITOR`, … | permanent leak if a teardown path is skipped (F16) | `Weak` or owned registries |
| Every ObjC `assign` target is cleared before its owner drops | tray `:445`, quicklook `:438`, airdrop `:175`, drop view (no clear, hierarchy-owned), focus observer (never removed — intentional) | dangling target → crash on click (F15) | RAII `AssignTarget<T>` wrapper |
| Every notification observer is removed | settings `remove_observers` (`views.rs:2554`), focus (never), quicklook (on close), media (Drop), battery (Drop), fullscreen (Drop) | observer fires into a dead object; or lifetime leak | one `Observer` token type |
| Every thread-only singleton is touched on main | 9 TLS blocks; 40+ public entry points | silent no-op or borrow panic off-main (F11) | `MainActor` token in every signature |
| Every `GLANCE_*` switch has a product default | 68 env vars, 3 policy shims (`background`, `qa_harness_enabled`, `harness_active`) | shipped code diverges from tested code | compile-time feature set |
| The Settings pane is fully built before shown | `predisplayed[]`, `predisplay_in_flight`, `predisplay_cards`, `pane_laid_out[]`, `pane_layout_scheduled`, `first_show`, `pending_switch` (7 flags) | clipped page (F1) | one `PaneBuildState` enum + a "visible cards == declared cards" assertion |
| Calendar auth truth | TCC, `PublishedAuth.last`, `auth_trusted`, `SettingsModel.calendar_auth` | stale "Enable Calendar" prompt after a grant (REG-142 family) | one `AuthState` with a TCC re-read as the only writer |

---

## 4. State inventory

| Piece of state | Owner | Duplicated / derived | Invalidation story | Risk |
|---|---|---|---|---|
| `AppConfig` | `ConfigStore` (disk) | `NotchMachine.app_config` (`machine.rs:135`), `NotchMachine.config: NotchConfig` (derived, `:134`), `SettingsModel.config` (`settings.rs:254`), AppKit control states (16 controls), `last_position`-style transient | `ConfigUpdated` pushes a whole clone; `sync_from_notch` pushes it back to Settings; `SaveConfig` writes it | **High** — 5 copies, whole-struct clone per change, a control can disagree with the model (no per-field sync check) |
| Notch phase | `NotchMachine.phase` | `live_phase: Arc<AtomicU8>` (`main.rs:1500`, encode/decode at `:1055-1072`), `SettingsSync.phase`, `MemoryTelemetry.phase`, `status` label | set at each command; `decode_phase` maps an unknown back to `WarmDormant` | **Medium** — an unowned u8 copy of a 4-state enum; a missed store shows the wrong phase in Settings |
| Settings lifecycle | `SettingsWindowStatus` atomics (`settings_window.rs:77-166`) | `WINDOW`/`CURRENT_CONTROLLER` TLS, `OpenWindow.status`, `SettingsModel.visible`, machine `settings_open`, `pending_open`, `is_ready` | `teardown_and_close` clears all; the deferred slot clear (`:3716-3731`) leaves a torn-down controller visible to `qa_state_fingerprint` for one turn | **Medium** — 6 markers, two are cleared on a later turn |
| Pane build state | 7 fields (`predisplayed`, `predisplay_in_flight`, `predisplay_cards`, `pane_laid_out`, `pane_layout_scheduled`, `pending_switch`, `pane_cards_laid_out`) | implicit in the view hierarchy (hidden cards) | emergent from the selector chain | **High** — F1 |
| Media track | `MediaState.track` (core) | `MediaSession` phase (adapter supervisor), `MediaHelperInfo` status, `media_active` bool in machine, Rune view cache | each source dispatches; `reconcile_selection`; `media_active` recomputed | **Medium** — two machines plus a bool |
| Shelf items | `ShelfState.items` | `shelf.json`, `DropCache.entries`, `Exports/` hard links, thumbnails map, `requested_thumbnails`, Rune view cache | `SaveShelf`, `retain_cached_paths`, `retain_exported_paths` | **High** — 6 representations, GC is load-status-blind (F3) |
| Calendar auth | TCC | `PublishedAuth.last` (`calendar_worker.rs:117-160`), `auth_trusted` latch (`:173-176`), `CalendarState.auth`, `SettingsModel.calendar_auth` | re-read on key/expand/store-change | **Medium** — `auth_trusted` is a deliberate second truth (F14) |
| Display selection | `NotchMachine` (`connected_displays`, `active_display`, `active_display_uuid_hint`, `geometry`, `display_suspended`) | `DisplayObserver` native state, Settings popup options, `preferred_display_uuid` | `DisplaysChanged`/`ActiveDisplayChanged` recompute | **Medium** — 5 fields, order-dependent reconciliation |
| Timer deadlines | `pending_*: Option<Attempt>` (6) | Rune `wake_after` schedule, AppKit `NSTimer` (3), thread-sleep selectors | `CancelTimer` by kind; the machine fences by `Attempt` | **High** — three timer systems, one fencing discipline |
| Focus session | TLS `SESSION` (`focus.rs:35`) | machine `settings_open` (a coarse proxy) | user-switch observer, close | **Low** — one owner, but invisible to the core |
| Theme palette | `views::palette()` + registry | `LOGO_DARK/LIGHT` caches, registered labels' colours | `clear_theme_registry` only on close | **Medium** — F16 |
| Drop cache | `DROP_CACHE` static `Mutex<DropCache>` (`drop.rs:114-126`) | files on disk, `entries`, `share_pending`, `Exports/` | `prepare()` on first use, `retain_only`, `release_share_pending` | **Medium** — one global mutex around file copies |

---

## 5. Performance & memory notes for this area

- **Thread creations per Settings open** (INFERRED from 8 call sites × chain length): ~20-30 `glance-settings-delay` threads, each with a 512 KiB stack reservation. They are short-lived, but creation/destruction is on the interaction path that the gate measures at 12-17 ms, and a stale one is the P0 above.
- **`thread::sleep` based scheduling** (`schedule_selector_after`) is the only timer in the app that cannot be cancelled; the machine's timers are already zero-cost when idle (`wake_after` + `Attempt`).
- **Main-thread fsync**: one per config change (F7). At 10 detents per drag = 10 fsyncs. This is the kind of cost the gate attributes to "AppKit", which makes the 17 ms ceiling harder to defend than it needs to be.
- **`procwatch::snapshot()`** (`settings_window/telemetry.rs:56`) allocates `vec![0u64; 512]` and a `String` per thread, and walks every thread; it runs on the telemetry worker, but the *join* of that worker happens on the main thread at close (F2).
- **The Rune update queue** (F12) is the only unbounded buffer in the system; every other queue is bounded (`hover_log` 256, adapter line 8 KiB, drop cache 256 MiB, shelf 16 items/256 KiB text).
- **ObjC/CF lifetimes** are, with two exceptions, handled correctly: `BatteryMonitor` (source removed/invalidated before free), `MediaRemoteHandle` (dlclose on drop), `SecurityScopedAccess` (stop on drop), `ShareHostWindow` (orderOut/close on drop), `DistributedObserver` (removeObserver on drop), `PreviewItem` (temp file + scope on drop). The exceptions are the `assign` targets that rely on a manual clear (F15) and the `CGSCopyManagedDisplaySpaces` type assumption (F15).
- **Memory**: the theme registry retains every Settings view twice (hierarchy + registry) until close; the controller is retained by a closure in TLS (F16). Both are bounded by "one window at a time" today, but they are the reason a missed teardown is a multi-MB leak rather than a no-op.
- **`malloc_trim`** (`memory.rs:322-362`) is a nicely coalesced, self-terminating worker: a request storm costs one thread and at most two passes. This is the pattern the rest of the workers should copy.

---

## 6. Testability & observability

**What can be tested without the real OS today:** the pure machines (`machine`, `media`, `media_session`, `shelf`, `calendar`, `share`, `drop`, `settings`) via `FakePlatform` (`platform.rs:463-732`); data-root isolation (`tests/data_root_isolation.rs`); persistence round-trips; the regression ledger's source-text guards; the `objc_guard` contract; `hover_log`'s bounded queue.

**What cannot:** the Settings window's build/predisplay/switch choreography (needs a window server; the `settings_interaction_live` test exists but is a live Mac test, not CI); every AppKit callback's re-entrancy; the worker shutdowns (no fake blocking worker); the media adapter lifecycle (needs macOS + perl); the theme registry lifecycle; the log content; corrupt-file recovery end to end.

**The missing seam** is *time and the main queue*. If `schedule_selector_after`/`NSTimer`/Rune `wake_after` were one injectable `MainQueue` with a fake clock, the entire Settings state machine (F1) would be a headless test: build → predisplay → switch → close, asserting `visible cards == declared cards` and `observer/thread/timer counts == 0`. The same seam makes F2 testable (`Worker` with a fake blocking task).

**What a user bug report would let us diagnose today:** almost nothing in Settings. `Glance.log` gets calendar/media transitions only; the Settings window writes to `GlanceDev.log` and only for `.dev`/`GLANCE_DEV_DIAG`; every `eprintln!` (including contained panics and config-save failures) goes to `/dev/null` for a Finder launch. For the reported clip, the product can produce **zero** lines about the pane, the cards, the predisplay chain, the frame timing, or a contained panic. The `session_log` lines that would answer it (`predisplay index=… shown`, `predisplay index=… card=…`, `post_switch_apply`, `closed`) already exist in the code — they are simply disabled in production. Enabling a redacted, rotated version of exactly those lines (`settings.*`) in `Glance.log` is a one-day change with a large diagnostic payoff (F6).

**Observability that exists and is good:** `hover.log` (bounded, rotated, five tokens per line) is a model; `gate::trace_mark` and `WakeTrace` are excellent *for the gate* but are test instrumentation, not field instrumentation; the `CONTAINED_PANICS` counter is the right idea with no output.

---

## 7. Target architecture for this area

### 7.1 The shape

A `reliability` layer of four small, deep modules. Each has one interface and hides a class of bugs. They are independent enough to land one at a time.

```
glance-core
├── log        — levels, fields, redaction, bounded writer, rotation   (~250 LOC)
├── store      — Store<T: Versioned>: atomic save, quarantine, migrate (~200 LOC)
├── worker     — Worker<M>: bounded stop, detach, exited flag          (~120 LOC)
└── schedule   — MainQueue: owned, cancellable, generation-fenced tasks (~150 LOC, pure w/ Clock)
glance-macos
└── ffi        — MainActor token, callback/block guard, msg_send_checked,
                 cf_borrow<T: CFTypeChecked>, assign target RAII,
                 observer RAII, retained_self                      (~350 LOC)
```

That is ~1,070 lines of new foundation. It replaces (estimated): the 5 worker lifecycles (~250), 3 persistence implementations (~350 net), 57 `eprintln!` + 2 loggers (~150), the selector scheduler (~60), the ad-hoc guards (~80), and the TLS borrow dance in the command sink (~80) — roughly **1,000 lines deleted**, plus the classes they encode.

### 7.2 The ownership model

**Single-threaded main actor + message-passing workers.** Encode it:

```rust
// Only a MainActor may touch AppKit, the Settings window, the theme registry or the machine.
#[derive(Clone, Copy)]
pub struct MainActor(std::marker::PhantomData<*const ()>);   // !Send + !Sync
impl MainActor { pub fn acquire() -> Option<Self>; }          // MainThreadMarker::new().map(..)

pub fn open_settings(actor: MainActor, req: SettingsRequest) -> Result<SettingsHandle, SettingsError>;

// Workers own their state and communicate only through messages.
struct MediaWorker { worker: Worker<MediaMsg> }
impl MediaWorker {
    fn new(sink: impl Fn(MediaUpdate) + Send + 'static) -> Self;
    fn set_enabled(&self, on: bool);
    fn stop(&mut self) -> StopOutcome;   // ≤10 ms, always
}
```

The compiler then proves: no AppKit call off-main; no worker holds a `Retained`; no `RefCell` across a callback because the actor is `&mut` (or `Cell`-free) during dispatch.

### 7.3 Error and panic policy (typed, not generic)

Every fallible site names a policy, so "swallow" is a decision, not an accident:

```rust
pub enum Policy { Fatal, Degrade(/*user-visible?*/ bool), BestEffort }
pub fn handle<T>(scope: &'static str, policy: Policy, r: Result<T, Error>) -> Option<T>;
```
- `Fatal` only at startup (no data root) — currently `process::exit(64)`, which is right.
- `Degrade` for everything with a user-visible fallback (config save failure → keep running, log, mark "unsaved" in Settings; shelf save failure → keep the in-memory Shelf, retry once).
- `BestEffort` for caches/diagnostics.
- A `#[must_use]` on every `Result`, and a clippy deny for `let _ = <Result>` (the current `unused_must_use = deny` does not catch `let _ =`).

Panics: one `guard::contained(label, fallback, f)`; a bounded `PanicRing` surfaced in Settings; `panic = "unwind"` stays (REG-143); no raw `catch_unwind` outside the guard module.

### 7.4 Persistence

```rust
pub trait Versioned: Serialize + DeserializeOwned { const CURRENT: u32; fn migrate(from: u32, v: serde_json::Value) -> Result<Self, StoreError>; }
pub struct Store<T> { path: PathBuf, _t: PhantomData<T> }
pub enum Loaded<T> { Clean(T), Missing, Recovered { data: T, quarantined: PathBuf } }
impl<T: Versioned> Store<T> {
    pub fn load(&self) -> Loaded<T>;                 // quarantine, never silently reset
    pub fn save(&self, v: &T) -> Result<(), StoreError>;  // tmp + fsync + rename + dir fsync
}
```
Config, Shelf, and any future state are three declarations; the Drop Cache keeps its own (cache semantics differ) but gains the same `Loaded` contract for its prepare pass.

### 7.5 Privacy policy for logs

| Data | Default | Opt-in `GLANCE_DIAG_PII=1` |
|---|---|---|
| Song title/artist/album | `‹title len=42›` | verbatim |
| File names/paths from the Shelf | basename only, home-relative | verbatim |
| Calendar event titles | never | never (counts/status only) |
| Bundle ids / window numbers / phase / timings | verbatim | verbatim |
| Contained panic message | first 200 chars, non-string payload as `‹payload›` | verbatim |

The log line format stays `t=<ms> scope=<token> key=value …` so `grep` and the gate's parsers keep working.

### 7.6 Before / after (estimates)

| Metric | Now (MEASURED) | After (estimate) | Mechanism |
|---|---|---|---|
| `unsafe` occurrences | 609 | ~350 (or ~150 after the native Settings rewrite) | `ffi` primitives; deleted manual patterns |
| Uncaught-panic trampolines | 5 blocks + any future one | 0 by construction | `ffi::callback`/`block` |
| Product `eprintln!` | 31 | 0 | `log` |
| Log lines about Settings in production | 0 | ~6 per open/switch/close | `settings.*` events |
| Worker shutdown policies | 5 | 1 | `Worker` |
| Threads per Settings open | ~20-30 | 0 | `MainQueue` |
| Timer mechanisms | 3 | 1 | `MainQueue` + machine `Attempt` |
| Persistence implementations | 4 | 1 (`Store<T>`) + DropCache | `store` |
| Silent recovery paths | 3 (config, shelf, drop cache) | 0 (quarantine + log) | `Loaded<T>` |
| Swallowed `let _ =` | ~360 | ~40 (genuinely irrelevant) | `Policy` + lint |
| Lines in the reliability layer | — | +1,070 / −1,000 | the modules above |

### 7.7 Incremental migration (shippable at every step)

1. **`log` (1 day).** Route `eprintln!`, `objc_guard`, the 16 raw `catch_unwind` sites and a Settings lifecycle line into it; rotate instead of truncate; redact titles. No behaviour change. This alone makes the next bug report diagnosable and is the highest information-per-risk step.
2. **`Worker` (1 day).** Replace the four unbounded joins with `stop(grace)`; add the AppleScript `with timeout of 2 seconds` so detaching is safe. Quit can no longer hang.
3. **`Store` (1 day).** Quarantine + dir fsync + `Loaded<T>`; make the Drop Cache GC conditional on a clean load. Fixes F3.
4. **`MainQueue` (2 days).** Replace `schedule_selector_after` and the three `NSTimer` sites; add the generation token; add the "visible cards == declared cards" assertion. Fixes F1; makes Settings headlessly testable.
5. **Policy + lint (1 day).** Introduce `Policy`, convert `let _ =` on Results, add the deny lint.
6. **`ffi` (2-3 days).** `MainActor` through every public macOS entry point; `ffi::callback` for all blocks; `assign`/`observer` RAII; `CFGetTypeID` checks on the two private APIs; move the `audio_activity` HAL calls out of the mutex.
7. **`GLANCE_*` compile-out (1 day).** Put the 40 harness-only switches behind `dev-tooling`; remove the adapter-dir override from production.
8. **Native Settings rewrite (v1.4.0).** Deletes `views.rs` (2,732) and most of `settings_window.rs` (5,834); the `ffi` layer is what keeps the replacement reliable.

Steps 1-3 are independent and can land in any order. Step 4 is the only one that must precede the native-UI rewrite, because the rewrite will otherwise reproduce the same unowned-deferral pattern in AppKit.

---

## 8. Cross-area observations

- `crates/glance-macos/src/settings_window.rs:1113-1160` hard-codes the view hierarchy (`page → column → stack → card`) to drive layout and pre-display. Any structural change to a pane silently changes behaviour. (Layout auditor.)
- `crates/glance-macos/src/settings_window.rs:1087-1090` documents a stuck `pane_layout_scheduled` flag that "no pane is ever laid out or pre-displayed" — a second, independent stuck-flag bug in the same chain. (Layout auditor.)
- `crates/glance-macos/src/settings_window.rs:332-337` (`GLANCE_SETTINGS_ABOVE_DISCORD`) and `:329-331` adjust the window level for a calibration harness. (Performance/gate auditor.)
- `crates/glance-macos/src/settings_window.rs:2488` sets `observer_count = 2` while a full build registers 4 selector observers; `qa_observer_count()` is used as gate evidence. (Gate auditor.)
- `crates/glance-ui/src/notch_shell.rs` calls `glance_core::diag::log` from the view (`:962`) — the only UI→log dependency; fine, but it means the view layer knows about the data root indirectly. (Core/UI boundary auditor.)
- `crates/glance-macos/src/settings_window/pages.rs` builds 3 General cards, 2 Media cards, 2 Memory cards with ~670 lines per control; the card count is duplicated with `PREDISPLAY_CARDS`. (Settings auditor.)
- `crates/glance-app/src/main.rs:7231` calls `diag::init` once; there is no `log` statement for app start/quit/version. A user report cannot even establish which build ran. (Observability.)
- `tools/vsession` injects a dylib into the app by design (ADR 0005); that only works because the app is ad-hoc signed without hardened runtime (F14). If signing is ever hardened, the harness needs a different seam (e.g. a debug entitlement on a dev build only).
- `vendor/mediaremote-adapter/mediaremote-adapter.pl` is invoked with the framework path as `$ARGV[0]`; the script `require`s the framework. It is BSD-3 and vendored, but it is not pinned by a hash in the build (only by being in `vendor/`). (Supply-chain.)
- `docs/regressions.md` has 157 rows and grows by one per bug; there is no row class or cap. 17 rows are reliability-class (panic/leak/crash/join), all fixed one site at a time. (Process.)

---

## 9. Open questions for the user / lead

1. **Signing.** Do you want to move to a Developer ID + hardened runtime + notarization (stabilises TCC, blocks injection, costs $99/yr and a notarization step), or explicitly stay ad-hoc and accept that Calendar must be re-granted after updates and that any local process can inject into Glance? The current state is ad-hoc *with* production injection seams (F14), which is the worst combination.
2. **Log privacy.** May `Glance.log` contain song titles by default (current behaviour, but invisible), or should titles be redacted unless `GLANCE_DIAG_PII=1`? Calendar titles are never logged today; confirm that should stay absolute.
3. **Wall-clock budget.** Is a 10 ms bounded shutdown (detach if slower) acceptable for the media worker, or must quit always join (which needs the AppleScript timeout to be genuinely bounded)? The Calendar worker already chose detach.
4. **Settings card visibility.** Is "4 cards pre-displayed, the rest drawn on switch" a product requirement, or may the whole pane be laid out before first show? The latter removes the hidden-card mechanism entirely and with it the P0 class.
5. **`GLANCE_*` surface.** Which of the 68 env switches must remain in the shipped binary for field diagnosis, and which can be compiled out under `dev-tooling`?
6. **Corrupt-config/shelf notice.** Should a recovered config/Shelf show a one-line notice in the notch (so the user knows their settings were reset), or stay silent-but-logged?

---

## 10. Coverage table

Legend: **full** = read every line; **partial** = listed ranges read; **grep** = measured only.

| File | Lines | Read |
|---|---|---|
| `crates/glance-macos/src/objc_guard.rs` | 79 | full |
| `crates/glance-macos/src/drop.rs` | 833 | full |
| `crates/glance-macos/src/pasteboard.rs` | 598 | full |
| `crates/glance-macos/src/quicklook.rs` | 641 | full |
| `crates/glance-macos/src/battery.rs` | 397 | full |
| `crates/glance-macos/src/artwork.rs` | 224 | full |
| `crates/glance-macos/src/focus.rs` | 224 | full |
| `crates/glance-macos/src/media_adapter.rs` | 1,583 | full |
| `crates/glance-macos/src/audio_activity.rs` | 583 | partial: 1-100, 359-583; callback/lock analysis |
| `crates/glance-macos/src/fullscreen.rs` | 788 | partial: 240-788 |
| `crates/glance-macos/src/media.rs` | 1,345 | partial: 1-1,050; lifecycle/Send/AppleScript |
| `crates/glance-macos/src/shelf.rs` | 614 | partial: 30-615 (worker, bookmark, booking, QL block) |
| `crates/glance-macos/src/tray.rs` | 484 | partial: 1-460 |
| `crates/glance-macos/src/memory.rs` | 475 | partial: 1-419 (FFI, trim worker, procwatch) |
| `crates/glance-macos/src/airdrop.rs` | 843 | partial: 100-648 |
| `crates/glance-macos/src/settings_window.rs` | 5,834 | partial: 60-1,829, 2,460-2,500, 2,940-3,733, 4,160-4,290, 5,240-5,530 |
| `crates/glance-macos/src/settings_window/viewsrates/glance-macos/src/media.rs` | 1,345 | partial: 1-1,050; lifecycle/Send/AppleScript |
| `crates/glance-macos/src/shelf.rs` | 614 | partial: 30-615 (worker, bookmark, booking, QL block) |
| `crates/glance-macos/src/tray.rs` | 484 | partial: 1-460 |
| `crates/glance-macos/src/memory.rs` | 475 | partial: 1-419 (FFI, trim worker, procwatch) |
| `crates/glance-macos/src/airdrop.rs` | 843 | partial: 100-648 |
| `crates/glance-macos/src/settings_window.rs` | 5,834 | partial: 60-1,829, 2,460-2,500, 2,940-3,733, 4,160-4,290, 5,240-5,530 |
| `crates/glance-macos/src/settings_window/views.rs` | 2,732 | partial: 40-250, 356-415, 1,634-1,763, 2,098-2,140, 2,554-2,564 |
| `crates/glance-macos/src/settings_window/telemetry.rs` | 109 | full |
| `crates/glance-macos/src/settings_window/session_log.rs` | 43 | full |
| `crates/glance-macos/src/settings_window/pages.rs` | 1,104 | partial: card structure only (grep) |
| `crates/glance-macos/src/settings_window/gate.rs` | 740 | partial: 220-320, 630-700 |
| `crates/glance-macos/src/settings_window/{theme,ca_trace}.rs` | 231 | partial: TLS + enabled |
| `crates/glance-macos/src/media_time.rs` | 1,740 | partial: 250-470, timer/weak-target analysis; grep for unsafe |
| `crates/glance-macos/src/{window,display,hover,calendar}.rs` | 2,030 | partial: window 280-320; hover 300-599; display 150-200; calendar 190-210, 350-400, 660-690 |
| `crates/glance-macos/src/{lib,calendar_auth,app_identity,tray_icon_mask}.rs` | 95 | full |
| `crates/glance-core/src/machine.rs` | 2,609 | full |
| `crates/glance-core/src/config.rs` | 314 | full |
| `crates/glance-core/src/data_root.rs` | 350 | full |
| `crates/glance-core/src/settings.rs` | 1,421 | full |
| `crates/glance-core/src/share.rs` | 259 | full |
| `crates/glance-core/src/focus.rs` | 242 | full |
| `crates/glance-core/src/diag.rs` | 78 | full |
| `crates/glance-core/src/background.rs` | 157 | full |
| `crates/glance-core/src/wake.rs` | 269 | full |
| `crates/glance-core/src/platform.rs` | 733 | full |
| `crates/glance-core/src/drop_payload.rs` | 845 | partial: 1-200, 340-845 |
| `crates/glance-core/src/shelf.rs` | 2,392 | partial: 600-1,030, 1,580-1,690; grep for caps/GC |
| `crates/glance-core/src/calendar_worker.rs` | 697 | partial: 100-260, 480-697 (shutdown/worker) |
| `crates/glance-core/src/{media,media_adapter,media_session,media_clock,media_artwork,telemetry,calendar,drop,battery,motion,contrast,display,presentation,hotkey}.rs` | 5,700 | grep: constants, error types, `unwrap`/`expect`/panic, arithmetic; spot reads |
| `crates/glance-app/src/main.rs` | 7,279 | partial: 40-160, 1,050-1,230, 1,440-1,530, 1,540-2,260, 2,360-2,420, 3,280-3,400, 4,180-4,300, 5,850-5,900, 7,190-7,279; grep for all spawn/join/env/diag |
| `crates/glance-app/src/hover_log.rs` | 182 | full |
| `crates/glance-app/src/live_e2e.rs` | 1,393 | grep only (harness) |
| `crates/glance-e2e/src/{lib,live}.rs` | 1,315 | grep only (harness) |
| `crates/glance-ui/src/*` | 5,806 | grep: 0 unsafe, 0 unwrap/expect/panic, index/cast sites |
| `docs/adr/0003-focus-safety.md` | 90 | full |
| `docs/adr/0004-data-root-isolation.md` | 41 | full |
| `docs/regressions.md` | 157 rows | grep: panic/leak/crash/join class (17 rows), read the cited rows |
| `scripts/bundle-macos.sh` | 200 | full |
| `vendor/mediaremote-adapter/README.md` | 930 B | full; script invocation read via `media_adapter.rs` |
| `Cargo.toml` (workspace/lints/profile) | 2,859 B | full |
| `crates/*/Cargo.toml` | — | full |
| `crates/glance-core/tests/regression_guards.rs` | — | partial: REG-142…REG-153 block incl. the REG-143 scanner |

**Not read in depth (declared):** `tools/vsession` (49k lines, out of scope except ADR 0005 context), `settings_window/pages.rs` body, `media_time.rs` drawing code, `calendar.rs` EventKit detail, the large test suites. None of those changes a finding above; the file-level measurements (unsafe, panics, threads, locks) cover them.
