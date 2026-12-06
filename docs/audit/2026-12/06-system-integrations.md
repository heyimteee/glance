# 06 — System integrations and telemetry audit

Auditor scope: `crates/glance-core/src/{calendar.rs, calendar_worker.rs, telemetry.rs}`;
`crates/glance-macos/src/{calendar.rs, calendar_auth.rs, battery.rs, tray.rs, tray_icon_mask.rs, memory.rs, app_identity.rs, lib.rs}`;
`crates/glance-macos/Cargo.toml`; tests `crates/glance-core/tests/{calendar*.rs, battery*.rs, telemetry.rs, diag_log.rs, tray_and_config_session.rs}`
and `crates/glance-macos/tests/{calendar_live.rs, tray_live.rs, battery_live.rs, battery_parser.rs, memory_live.rs}`;
the `procwatch` calls in the pinned Rune checkout. Commit: `02629e6`.

---

## 0. Executive summary

Battery is the best-designed integration in this area: push-based, zero polling, a pure parser that is actually unit-tested, a dedupe layer, and RAII teardown that is exercised live. Tray is small and mostly correct, but its icon, identity and menu are hand-maintained and untested outside a live AppKit run. Calendar is the opposite: a competent pure domain model and a competent authorization policy welded together by **two independent control paths** (worker-internal `reconcile()` and the notch state machine) that do not share an owner for "which week am I showing", plus a third copy of authorization truth. The result is measurable today in the user's own log: opening Settings fires the same EventKit week query two to three times within tens of milliseconds, and the worker always queries week 0 even while the user is browsing week +1. Memory telemetry is 70 % release-gate instrumentation living in the product crate, and its one always-on cost — a counting global allocator — is paid by every allocation in the shipped app. Diagnostics is a calendar-only debug file that is synchronous, truncated at launch, unbounded in-session, contains media titles, and still cannot diagnose the Settings-clipping bug that motivated this audit because production Settings emits nothing at all.

Top 10 findings:

1. **P1** — Calendar duplicate fetch storm: three Settings hooks (`open`, `became key`, `pane switch`) each send `Recheck`, and `Recheck` performs a full week fetch; the worker coalesces only `StoreChanged`, and always fetches week 0 (`06-F1`).
2. **P1** — A revoked Calendar/Reminders grant is never published on the `Refresh` path; the strip keeps "Authorized" and then silently renders an empty week instead of the permission CTA (`06-F2`).
3. **P1** — Two store-change paths exist; the state machine's (`PlatformEvent::CalendarStoreChanged`) has **no production producer**, while the worker's private path bypasses the machine and queries week 0 (`06-F3`).
4. **P2** — The EventKit payload extraction (`deliver_week_snapshot`, `fetch_week_events`, `fetch_due_reminders`, `cg_color_to_srgb`) has no seam and zero test coverage; `calendar_live` asserts it never creates a store (`06-F4`).
5. **P2** — The durable week selection is a relative offset; at a week boundary the same offset names a different week, so a notch left open on "next week" jumps a week at midnight (`06-F5`).
6. **P2** — Worker failure is silent and unrecoverable: `send` discards errors, the thread is not guarded or restarted, `is_store_initialized` actually means "a thread exists", and normal quit never calls `ShutdownCalendar` (`06-F6`).
7. **P2** — Production Settings logs nothing; `Glance.log` is synchronous, truncated at startup, uncapped in-session, has no levels/fields, and logs raw media titles (`06-F8`, `06-F9`, `06-F19`).
8. **P2** — The Memory page's idle 0.18 % is its own 5 s refresh redrawing changed labels, not the sampler (65–121 µs per sample); the gate's 1 s idle window cannot even see a 5 s period (`06-F10`).
9. **P2** — `telemetry.rs` is ~600 gate-only lines in the product crate; `MemoryTelemetry::same_values` is unused while `update_telemetry` compares `sample_seq` with `==`; `gpu_driver_bytes` has no producer and is always displayed as 0.0 MB (`06-F11`).
10. **P2** — The counting allocator is installed unconditionally in the shipped app to power a Settings page that is almost always closed, adding ~4–8 atomics + 2 TLS accesses per allocation (`06-F12`).

**The single highest-leverage change for this area:** make `CalendarService` the one owner of authorization truth, the desired week (absolute anchor + generation), and the in-flight query, with latest-wins coalescing and a `Recheck` that only reads TCC. That single structural change deletes `PublishedAuth`, the worker's private store-change path, the three Settings hooks, the hardcoded `fetch(0)`, and the stale-week class — an estimated 100–150 net lines removed, three state copies collapsed into one, and 2–4 EventKit queries per intent reduced to one.

---

## 1. Map of the area

### 1.1 Files and responsibilities

| File | Lines | Responsibility | Thread |
|---|---:|---|---|
| `crates/glance-core/src/calendar.rs` | 948 | Pure week model (`CalendarItem`, `CalendarDayBucket`, `CalendarWeekSnapshot`) and the `CalendarState` UI state machine (auth, week offset, selection, midnight timer). | machine/UI thread |
| `crates/glance-core/src/calendar_worker.rs` | 697 | Driver-agnostic authorization policy (`CalendarWorker`), `PublishedAuth`, `CalendarService` (one worker thread + channel), store-change coalescer. | object on main; worker on `glance-eventkit` |
| `crates/glance-macos/src/calendar.rs` | 841 | `EKEventStore` adapter: TCC reads, store+observer, week range math (`NSCalendar`), event/reminder fetch, reminder save, colour conversion. | worker thread (store/fetch); main (probe) |
| `crates/glance-macos/src/calendar_auth.rs` | 6 | Re-export of `glance_core::calendar_worker::*` for a stable import path. | — |
| `crates/glance-macos/src/battery.rs` | 397 | IOKit `IOPSNotificationCreateRunLoopSource` + `NSProcessInfoPowerStateDidChangeNotification`; pure `parse_power_sources`. | AppKit main run loop |
| `crates/glance-macos/src/tray.rs` | 484 | `NSStatusItem`, `NSMenu`, action targets, template icon construction, dynamic show/hide. | main |
| `crates/glance-macos/src/tray_icon_mask.rs` | 47 | Baked 36×36 alpha mask. | compile time |
| `crates/glance-macos/src/memory.rs` | 475 | `proc_pid_rusage`, per-thread CPU, malloc zones, pressure relief, `procwatch` sample aggregation. | caller; trim on a short-lived worker |
| `crates/glance-macos/src/app_identity.rs` | 19 | `CFBundleIdentifier`. | main |
| `crates/glance-macos/src/lib.rs` | 26 | Module list. | — |
| `crates/glance-macos/Cargo.toml` | 266 | 158 `objc2-*` feature names across seven crates. | compile time |
| `crates/glance-core/src/telemetry.rs` | 850 | Product `MemoryTelemetry`/ceilings (~230 lines) + release-gate models and parsers (~600 lines). | — |

### 1.2 Real data and control flow

```
 AppKit main thread                                   Rune overlay / main thread
 ─────────────────                                    ─────────────────────────
 STATUS_ITEM (tray.rs) ──TrayAction──┐
 BatteryMonitor (CFRunLoop main) ────┤                NotchSession::dispatch
 SettingsWindow ──on_recheck_calendar┤                  ├─ CalendarState   (calendar.rs)
   (x3 hooks: open/key/pane)         ├──overlay.update─▶├─ BatteryState    (battery.rs)
 hover_log writer thread             │                  ├─ media / shelf / ...
 diag::log (SYNCHRONOUS, caller) ────┘                  └─ effects ──▶ PlatformCommand
                                                                    │
 CalendarService (Arc<Mutex<Option<LazyEventKitAdapter>>>)           │
   ├─ probe: EKEventStore::authorizationStatusForEntityType  ◀──────┘ (main)
   └─ worker "glance-eventkit"  ◀── mpsc<CalendarWorkerMessage> ── CalendarService::send
         CalendarWorker { backend, PublishedAuth, store }
         EventKitStore { _observer (NSNotificationCenter), EKEventStore }
         sink(PlatformEvent::CalendarUpdated | CalendarAuthChanged | ...)
              └── overlay.update ──▶ machine.dispatch ──▶ CalendarState
 EventKit daemon ──EKEventStoreChangedNotification──▶ observer block
                                              └── tx.send(StoreChanged)  [bypasses machine]
```

Two facts define most of the bugs:

1. **Two writers of calendar truth.** The worker decides auth status and fetches on its own (`reconcile`, `refresh`, `request_access`, `on_grant_completed`); the machine also decides when to fetch (`on_notch_expanded`, `on_store_changed`, `on_select_week`, `on_midnight_fired`). They communicate only by messages/events, and nothing owns "the current desired query".
2. **Three copies of authorization.** `CalendarState.auth_status` (UI), `CalendarWorker.auth_trusted` (worker latch), `PublishedAuth.last` (dedupe), plus the Settings snapshot captured at request time. They have different downgrade rules (see §4).

### 1.3 Threading and lifetimes

- The worker thread is created lazily at most once per `CalendarService` (`factory.take()`), named `glance-eventkit`, and blocks on `rx.recv()` otherwise (`calendar_worker.rs:630-655, 666-697`).
- The EventKit store and its `NSNotificationCenter` observer live and die on that thread; `EventKitStore`'s field order is the *only* thing guaranteeing observer-before-store teardown (`calendar.rs:232-239`).
- `shutdown()` queues `Shutdown`, spins ≤10 ms in 250 µs sleeps, then detaches the join handle (`calendar_worker.rs:603-621`). The store is released whenever the in-flight EventKit call returns (up to the 5 s reminder timeout).
- `deliver_week_snapshot` calls the sink on the worker thread; the sink is `overlay.update(...)`, which hops to the UI thread.
- Battery is entirely on the AppKit main run loop; the tray is main-thread-only; memory sampling runs on the caller (Settings main thread for `refresh_telemetry`, else the `glance-telemetry` queue thread).

---

## 2. Findings

### 06-F1 — Calendar: duplicate `Recheck`/week fetches on every Settings open, and the worker always fetches week 0

**Severity: P1.**

**Evidence (READ: the code path below is exact; the observed line sequence is the user log quoted in the audit brief).** The log shows, within ~35 ms, `send Recheck` twice with `fetch week=0` after each, and `Refresh week_offset 1` followed by a return to `fetch week=0`. The code explains it exactly:

1. Opening Settings calls the recheck callback unconditionally before it even checks whether the window already exists:
   `crates/glance-macos/src/settings_window.rs:4193` → `(request.on_recheck_calendar)();`
   That closure is built at `crates/glance-app/src/main.rs:1273-1280` and calls `adapter.recheck_auth()`.
2. The window becoming key calls it again:
   `settings_window.rs:3420` (`fn window_became_key`) → `recheck()`.
3. Switching to the Media & Calendar pane calls it a third time:
   `settings_window.rs:1585` (`if index == 1 … recheck()`). This runs from the delayed `postSwitchApply` turn, which the project's own measurements put ~24 ms after the switch (`docs/v133-perf-residuals.md`: "values/nav/recheck run 24 ms later") — matching a pair of log lines ~35 ms apart.
4. `CalendarService::recheck_auth` sends `Recheck` (`calendar_worker.rs:529-542`), and `CalendarWorker` handles `Recheck` as `reconcile()` (`calendar_worker.rs:214-216`).
5. `reconcile()` unconditionally calls `self.fetch(0)` when authorized/trusted (`calendar_worker.rs:271-274`). The `0` is hardcoded — the worker has no field for the current week.
6. The coalescer only special-cases `StoreChanged` (`calendar_worker.rs:670-691`). `Recheck` messages are handled strictly serially, so N hooks produce N reconciles and N EventKit week queries.
7. If the user was browsing week +1, `CalendarState::on_updated` drops the snapshot because the offsets differ (`crates/glance-core/src/calendar.rs:798-801`) — after the query has already run. The strip stays stale; the work is pure waste.

The three hooks were added deliberately by REG-056 (`docs/regressions.md:65`: "Settings never re-read Calendar authorization on open or activation"), and the refetch-on-every-expand by REG-142 (`docs/regressions.md:137`, `bd63858`). Each fix is locally reasonable; together they create the storm because nothing coalesces across them and `Recheck` is overloaded to mean "re-read TCC *and* query a week".

Trigger/query matrix as built today:

| Trigger | Emits | Week actually queried | Coalesced? |
|---|---|---|---|
| Notch expand, authorized | `RefreshCalendar { week_offset }` | current offset | no |
| Notch expand, unauthorized | `RecheckCalendarAuth` → `Recheck` | 0 (after `reconcile`) | no |
| `EKEventStoreChanged` | worker `StoreChanged` → `reconcile` | **0** | yes (50 ms) |
| Settings open | `on_recheck_calendar` → `Recheck` | **0** | no |
| Settings becomes key | `Recheck` | **0** | no |
| Settings → Media pane | `Recheck` | **0** | no |
| Grant completion with stale TCC | `schedule_recheck(1s)` → `Recheck` | **0** | no |

**Bug class:** missing single owner for a desired query + overloading one message with two jobs (status read and data fetch) + no coalescing policy across producers. The same class produced REG-051 (`a stale NotDetermined read downgraded a grant`), REG-052 (`second CTA a dead no-op`), REG-054 (`authorized expand with no snapshot never refetched`) and REG-142 (`only the first store change ever refetched`). Each is a patch on a different edge of the same missing owner.

**Blast radius:** calendar strip staleness; EventKit daemon wakeups; worker CPU; log volume; unnecessary Rune scene rebuilds (each accepted `CalendarUpdated` bumps `revision` and reschedules the midnight timer, `calendar.rs:811-821`); user trust ("why is the week wrong / why did my previous week's events vanish?").

**Root design cause:** `week_offset_weeks` lives in `CalendarState` but the worker's own refresh paths cannot see it; `PlatformCommand::RefreshCalendar` carries the offset, `CalendarWorkerMessage::Recheck` does not. Authorization rechecks and data refreshes are the same message.

**Target design:**

```rust
// One owner, one query.
struct CalendarService {
    auth: AuthMachine,                 // sole publisher of auth transitions
    desired: Arc<Mutex<DesiredWeek>>,  // absolute anchor + generation
    worker: WorkerHandle,              // one thread
    sink: EventSink,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct DesiredWeek {
    anchor_start_epoch: i64,           // absolute, not "offset from today"
    generation: u64,                   // increments on every user/target change
}

enum WorkerMsg {
    RecheckAuth,                       // TCC read only; never fetches
    SetDesired(DesiredWeek),           // last one wins
    StoreChanged,
    GrantCompleted { kind: GrantKind, granted: bool },
    SetReminder { id: String, completed: bool },
    Stop,
}
```

- `RecheckAuth` publishes only auth changes; it never queries.
- `SetDesired` is coalesced: the worker drains the channel and keeps only the newest generation.
- After a fetch, the worker compares its generation with `desired` and drops the result if stale.
- The machine's response to `CalendarAuthChanged(Authorized)` is already `Refresh` (`calendar.rs:777-778`), so the grant path still loads the week without `Recheck` doing data work.

**Estimated effect:** 3 fetches per Settings open → 1; 2–3 per grant settle → 1. `PublishedAuth` (55 lines) is replaced by a smaller `AuthMachine` (~50), the duplicated `refresh`/`request_access`/`on_grant_completed` publish paths (~80 lines) collapse into `observe` (~30), and the Settings hooks go 12 → 4. Net ~100–150 lines removed after the new coalescer; the bigger win is 3→1 authorization owners, 3→1 week owners and 2–4→1 fetches per intent.

**Migration risk:** medium — this touches the TCC grant flow that has six regression guards (REG-050/051/052/053/055/142). Do it behind the existing headless service tests: add tests that count `fetch_week` calls and assert the new contract *before* changing the policy.

**How to verify:** headless test `settings_open_rechecks_auth_once_and_never_queries_a_week`: dispatch open + became-key + pane switch through `CalendarService`, assert `fetched == []` (or one `Refresh` at the current anchor). Test `a_recheck_while_browsing_week_plus_one_never_queries_week_zero`. A field log line `calendar.query reason=expand|settings|store|grant|midnight week=… gen=… coalesced=…` should show one line per open in the user's log.

---

### 06-F2 — Calendar: revocation is never observed on the refresh path; the UI reports Authorized and then shows an empty week

**Severity: P1 (privacy-adjacent correctness).**

**Evidence (READ).** `CalendarWorker::refresh` reads TCC, and:

```rust
let status = self.backend.authorization_status();
if status == CalendarAuthStatus::Authorized {
    self.auth_trusted = true;
    self.published.publish(&self.sink, status);
} else if !self.auth_trusted {
    // Never publish a downgrade from a passive refresh.
    return;
}
self.ensure_authorized_store();
self.fetch(week_offset_weeks);
```

(`calendar_worker.rs:416-427`.) When `auth_trusted == true` and the read now says `Denied`, the function **falls through**, keeps `auth_trusted = true`, never publishes `Denied`, and fetches. `deliver_week_snapshot` then sees no `FullAccess` and emits an empty week (`crates/glance-macos/src/calendar.rs:540-564`). `CalendarState::on_updated` accepts it (auth is still `Authorized`), so the strip shows "No events" rather than "Grant access". The only paths that clear `auth_trusted` are `reconcile` (`calendar_worker.rs:262-266`) and explicit `request_access`/`on_grant_completed` — i.e. `Recheck`, which only expand/settings produce when the machine already thinks it is *not* authorized. After a revoke the machine thinks it *is* authorized, so expanding emits `Refresh`, not `Recheck`.

`CalendarState` itself has a deliberate no-downgrade guard for `Authorized → NotDetermined` (`calendar.rs:766-772`), which is correct for the TCC write race but is not the revoke case (`Denied` is unambiguous).

**Bug class:** monotonic "trusted" latch with no invalidation; a security-relevant state that can only move one way on the hot path. It is the same family as REG-051 (stale read must not downgrade), fixed by over-correcting: now *no* passive path can downgrade, including a genuine revoke.

**Blast radius:** user revokes Calendar in System Settings; Glance keeps showing the cached week while open, and after the next expand shows an empty strip with no explanation. Settings' "Calendar Access" chip only updates if the user opens/focuses Settings, which triggers `Recheck`. A privacy expectation (revoked = no calendar display) is violated for the lifetime of the loaded snapshot.

**Target design:** in `AuthMachine`, a `Denied` observation always wins and always publishes, regardless of source; only `NotDetermined` is allowed to be ignored after a completion-granted `Authorized` in the same process. Concretely replace the `auth_trusted` boolean with:

```rust
enum AuthState { Unknown, NotDetermined, Authorized { trusted: bool }, Denied }
fn observe(&mut self, read: CalendarAuthStatus, source: StatusSource) -> Option<Transition> {
    match (self, read) {
        (_, Denied) => Some(Transition::Denied),          // always
        (Authorized { trusted: true }, NotDetermined) => None, // TCC write race
        (_, s) if s != self.status() => Some(Transition::To(s)),
        _ => None,
    }
}
```

and call it from one place (the worker), deleting the `refresh` early-return branch.

**Estimated effect:** ~20 lines changed, one class of "stale permission state" gone; no measured perf change.

**Migration risk:** low. Add a headless test: scripted `Denied` after `Authorized`, call `refresh`, assert one `CalendarAuthChanged(Denied)` and `snapshot.is_none()` in the machine.

**How to verify:** fake backend test `a_revoke_is_published_from_a_passive_refresh`; live manual check: revoke in System Settings, hover the notch, expect the grant CTA (not an empty week) within one expand.

---

### 06-F3 — Calendar: two store-change paths; the machine's path is dead and the worker's bypasses the state machine

**Severity: P1.**

**Evidence (READ).** `PlatformEvent::CalendarStoreChanged` exists (`crates/glance-core/src/platform.rs:157-158`), `CalendarState::on_store_changed` handles it correctly (`calendar.rs:885-896`), `NotchShell` traces it (`crates/glance-ui/src/notch_shell.rs:946`), and headless tests drive it (`calendar_bridge.rs:531, 598-599, 641-661`). But **no production code emits it**:

```
$ grep -rn "CalendarStoreChanged" crates --include=*.rs | grep -v tests
crates/glance-core/src/platform.rs:158
crates/glance-core/src/machine.rs:705
crates/glance-ui/src/notch_shell.rs:946
```

All three are handlers or enum declarations; none constructs the event.

The real EventKit notification goes from `install_store_change_observer` straight into the worker channel (`crates/glance-macos/src/calendar.rs:197-230`) and is handled by `reconcile()` → `fetch(0)` (`calendar_worker.rs:217-219, 271-274`). The machine never learns that the store changed.

Consequences:
- Store changes while browsing week ±N query week 0 and are discarded by the offset guard (`calendar.rs:798-801`). The loaded non-current week is stale until the user collapses and expands (expand always refreshes the current offset after `bd63858`).
- The correct handler (`on_store_changed` → `RefreshCalendar { week_offset }`) is dead code that the tests and the regression ledger believe is live. REG-142's tests assert machine behavior that production cannot reach.
- Two sources of truth for "the store changed" means the eventual fix will diverge further.

**Bug class:** dead path under passing tests; test fidelity (the tested code is not the shipped path). This is exactly the "shipped code is the tested code" failure from the brief.

**Blast radius:** stale calendar for any user who navigates weeks; misleading regression coverage; every future store-change fix must be made twice.

**Target design:** one producer. Either:
(a) the worker's `StoreChanged` handler updates the single `DesiredWeek` and fetches it (the worker owns the anchor), or
(b) the observer emits `PlatformEvent::CalendarStoreChanged` through the sink and the worker does not fetch; the machine decides. (b) preserves the machine as policy owner, but adds a UI hop and can coalesce badly if the notch is collapsed.

Recommended: (b) with the worker as *executor*: the observer sends `PlatformEvent::CalendarStoreChanged`; `CalendarState::on_store_changed` emits `RefreshCalendar { anchor }`; the service coalesces. If collapsed, the machine can mark `stale = true` and let `on_notch_expanded` refresh (which it already does). That deletes the private path and makes the existing tests honest. If the extra hop is unacceptable, delete `PlatformEvent::CalendarStoreChanged` and `on_store_changed` entirely, and document that the worker owns freshness; do not keep both.

**Estimated effect:** ~20–30 lines deleted or rewired; removes a class of "fix works in tests, not in the app".

**Migration risk:** low if option (b); the notification block already runs on the worker thread and the sink is thread-safe.

**How to verify:** an integration test that wires the real `install_store_change_observer` block against a fake `tx` is impossible headlessly; instead add a compile-time guard test that `CalendarStoreChanged` has a producer (grep in `regression_guards.rs`), and a fake-store test that a store change while `week_offset = 1` produces `Refresh { 1 }`.

---

### 06-F4 — Calendar: the EventKit extraction layer is the only untested platform code, and `calendar_live` guarantees it stays untested

**Severity: P2.**

**Evidence (READ + MEASURED).** `CalendarBackend::fetch_week` returns `()` and publishes through the sink (`calendar_worker.rs:82-83`); the macOS implementation is `deliver_week_snapshot` (`crates/glance-macos/src/calendar.rs:294-296, 531-577`). All of the actual platform mapping lives below it:

- `week_range` (`calendar.rs:423-510`) — NSCalendar arithmetic, formatters, offsets;
- `fetch_week_events` (`579-642`) — predicate, per-event getters, colour;
- `fetch_due_reminders` (`644-772`) — blocking predicate + completion + 5 s condvar timeout;
- `cg_color_to_srgb` (`802-834`).

The live test explicitly asserts the opposite of coverage:

```rust
// 2. Unbundled cargo test binary lacks Info.plist privacy keys; guard detects this safely.
assert!(!has_cal_plist && !has_rem_plist, …);   // calendar_live.rs:152-157
…
// 4. Requesting access without Info.plist usage keys must NOT call TCC prompt or SIGABRT;
adapter.request_access();                        // calendar_live.rs:172-187
assert!(!adapter.is_store_initialized());
```

So every EventKit fetch/parse branch runs only on the user's machine. The reverse failure mode is equally bad: if the live test ever *did* acquire keys, it would prompt TCC in CI.

`is_store_initialized()` returns `service.is_worker_started()` (`crates/glance-macos/src/calendar.rs:133-136`), i.e. "a worker thread exists", not "a store exists"; the assertion at `calendar_live.rs:168` therefore proves less than it claims (a worker can exist with `store: None`, `calendar_worker.rs:398-406`).

**Bug class:** missing seam for OS payload → domain objects; untestable most-likely-to-change code. The battery module shows the right pattern: `RawPowerSource` + `parse_power_sources` are pure and unit-tested (`battery.rs:10-59`, `battery_parser.rs`), while only the IOKit reads are live.

**Blast radius:** wrong day bucketing, missing reminders, wrong colours, DST regressions and the 5 s reminder timeout are all only detectable by a human. Any EventKit behaviour change (macOS 15/16) ships untested.

**Target design:** deepen the backend interface so the extraction returns data instead of publishing:

```rust
pub struct WeekPayload {
    pub bounds: Vec<CalendarDayBounds>,
    pub next_midnight_epoch: i64,
    pub items: Vec<CalendarItem>,
    pub truncated_events: u32,
}

trait CalendarBackend {
    fn query_week(&mut self, store: &Self::Store, anchor: WeekAnchor) -> Result<WeekPayload, QueryError>;
}
```

Then `CalendarService` builds `CalendarWeekSnapshot` (pure, already tested) and publishes. Add a `FixtureBackend` that decodes captured `WeekPayload` JSON (the repo already captures gate dumps) for headless tests, and a `FakeEventKitStore` behind `#[cfg(test)]` on macOS for the predicate paths. Move `combine_auth_statuses` to `glance-core` (see F7).

**Estimated effect:** ~120 lines of macOS code become testable; the fake in `calendar_flow.rs` stops re-implementing the status-combination policy (`AuthModel::combined`, `calendar_flow.rs:152-166`).

**Migration risk:** low-medium: pure refactor plus new tests; no policy change.

**How to verify:** headless tests for: an event spanning three days lands in three buckets; a 23-hour DST day; an undated reminder; a reminder due after the week; a zero-calendar store (the empty-NSArray EventKit quirk at `calendar.rs:586-590`); a 5 s reminder timeout produces an empty list, not a hang.

---

### 06-F5 — Calendar: a relative week offset as durable state jumps a week at midnight

**Severity: P2.**

**Evidence (READ).** `week_offset_weeks` is the only durable week selection (`calendar.rs:551, 843-856`). At midnight `on_midnight_fired` calls `refresh_command()` with that offset (`calendar.rs:898-908, 943-947`). The offset is defined relative to *now* (`week_range`, `crates/glance-macos/src/calendar.rs:446-456`). At a Sunday→Monday boundary, "week +1" names a different calendar week; the midnight refresh silently replaces the visible schedule with the week after next (and "week −1" jumps one week earlier). The offset match check accepts it (`calendar.rs:798`), so no guard fires. The same happens at the next expand, so a user who leaves the notch on "next week" overnight reopens on a different week than they left.

This is not hypothetical for a notch that stays expanded on a second display, and it interacts with `selection_follows_today = false` (`calendar.rs:853`), which preserves the weekday index, not the date.

Separately, nothing observes `NSSystemTimeZoneDidChangeNotification` or `NSCurrentLocaleDidChangeNotification` (MEASURED: zero hits in `crates/`). A timezone or locale change while the app runs leaves the day labels and offsets from the previous zone until the next fetch. Expand now always fetches, so the common case self-heals, but an open notch across a wake in a new timezone keeps showing the old local times until it is collapsed and reopened.

**Bug class:** relative durable state; time-dependent identifier used as a key.

**Blast radius:** wrong week displayed, reminders/events seemingly "moved"; a hard-to-report bug ("my calendar jumped").

**Target design:** store an absolute anchor (`week_start_epoch_secs`, `tz identifier`) and derive the display offset from `now` only for the "‹ this week ›" label. Midnight behaviour becomes explicit: refresh if the anchor week contains "today", otherwise leave the anchor and only refresh if the app policy says "follow". `DesiredWeek` in F1 already carries the absolute anchor.

**Estimated effect:** changes ~40 lines in `CalendarState` + `week_range`; deletes the `offset == snapshot.offset` staleness check (replaced by generation).

**Migration risk:** medium (serialized snapshot includes the offset; scenes/tests construct it). Bump `CalendarWeekSnapshot` serde with a default anchor for old fixtures.

**How to verify:** headless test: load week +1, fire a midnight timer with `now` moved past the week boundary, assert the new snapshot's `week_start_epoch_secs` equals the old one (or the machine explicitly emits `CalendarToday` if the policy is "follow").

---

### 06-F6 — Calendar: worker failure is silent, unrecoverable, and normal quit never shuts it down

**Severity: P2.**

**Evidence (READ).**

- `CalendarService::send` logs `send …` and discards the send result: `worker.tx.send(message).ok()` (`calendar_worker.rs:623-628`). If the worker thread has exited, every later `Refresh`/`Recheck` is a no-op that still logs success.
- The worker closure is not wrapped in `catch_unwind`; `run_calendar_worker` sets `exited = true` only after it returns normally (`calendar_worker.rs:643-654`). A panic kills the thread with `exited == false`, so `shutdown()` will always detach, and `is_worker_started()` stays true forever.
- There is no supervision: `ensure_worker_started` returns early because `factory` was taken (`calendar_worker.rs:630-636`), so a dead worker cannot be restarted within a `CalendarService`.
- `TrayAction::Quit` cancels timers and pushes `QuitApp` (`machine.rs:1965-1974`); it never pushes `ShutdownCalendar`, and `QuitApp` calls `app_handle.quit()` (`main.rs:1967-1973`). So the `CalendarService::shutdown` path (and its careful 10 ms bound, REG-149) is not on the real quit path at all; thread-locals may or may not be dropped at process exit.
- `CalendarWorkerMessage::Init` is dead: no caller ever sends it (`grep` finds only the match arm at `calendar_worker.rs:214`). Its doc ("create the store only when already authorized", `calendar_worker.rs:47`) is false.
- Quick disable→enable creates a *new* adapter (the old slot is taken at `main.rs:1733-1739`) while the old detached worker can live for up to the 5 s reminder timeout; two workers and two `EKEventStore`s can publish into the same machine.

**Bug class:** unsupervised background service with no liveness signal; lifecycle commands wired to the test path but not the product path.

**Blast radius:** a single EventKit/foundation panic (e.g. a future Objective-C exception not caught) permanently disables calendar with no diagnostic; duplicate workers duplicate fetches and auth events; quit may tear down AppKit while an EventKit observer is alive.

**Target design:** a `WorkerHandle` with `exited: AtomicBool`, `exit_reason: Mutex<Option<ExitReason>>`, and `send()` returning `Result`; `send` errors trigger one restart (bounded) and a `calendar.worker_exit` diagnostic. Wrap the worker loop body in `catch_unwind` and record the payload. Wire `ShutdownCalendar` into `QuitApp` before `app_handle.quit()` (or into a `ServiceHost::shutdown_all`), and give the worker a cooperative `Stop` that is checked between EventKit calls. Add a generation to `CalendarService` so a detached worker's late sink events are ignored (`CalendarUpdated { generation }` or a service-id on the sink).

**Estimated effect:** ~80 lines added, one class of silent failure removed; quit becomes deterministic. No memory change.

**Migration risk:** low.

**How to verify:** fake backend that panics in `fetch_week`: assert a `calendar.worker_exit` log, `is_worker_started() == false`, and one bounded restart. Test `quit_emits_shutdown_before_quit`. Test that a detached generation's `CalendarUpdated` is dropped.

---

### 06-F7 — Calendar: a half-granted pair is presented as fully authorized

**Severity: P2.**

**Evidence (READ).** `combine_auth_statuses` maps *either* entity to `Authorized`:

```rust
if events == FullAccess || reminders == FullAccess { Authorized }
else if events == NotDetermined || reminders == NotDetermined { NotDetermined }
else { Denied }
```

(`crates/glance-macos/src/calendar.rs:55-70`.) `deliver_week_snapshot` then fetches each entity only if *that* entity is `FullAccess` (`calendar.rs:540-564`), so an events-only grant shows only events; a reminders-only grant shows only reminders. The Settings pane has one chip and one note ("Reads the local calendar only; no network.", `crates/glance-core/src/settings.rs:631-637`), and the notch has no per-entity state. The sequential prompt logic (`calendar_worker.rs:408-413`) only asks for reminders after an events completion; if the user denies reminders, the status still reads "Authorized" because events are granted. `AuthModel::combined` in the headless test re-implements the same policy (`calendar_flow.rs:152-166`) instead of sharing it, so a change in one will not be caught by the other.

**Bug class:** lossy enum (two booleans collapsed to one tri-state) + hand-maintained duplicate mapping; the UI cannot tell the truth it does not receive.

**Blast radius:** user grants Calendar but denies Reminders (or vice versa) and sees an "Authorized" app with an empty half of the feature. They cannot tell whether it is a bug or a permission choice; the CTA is hidden.

**Target design:** keep the per-entity truth:

```rust
pub struct AuthGrants { pub events: EntityAuth, pub reminders: EntityAuth }
pub enum EntityAuth { NotDetermined, FullAccess, Denied, WriteOnly }
```

`AuthGrants::combined()` is a *view* for a one-line summary; the Settings pane shows two rows/chips (events, reminders) with per-entity CTAs, and the notch's empty state names the missing entity ("Reminders access is off"). Move the pure mapping to `glance-core` and let the macOS adapter only convert `EKAuthorizationStatus` → `EntityAuth`.

**Estimated effect:** +1 small type, ~60 lines changed, +1 Settings row; deletes `combine_auth_statuses` duplication between production and the fake.

**Migration risk:** low-medium (serialized auth status is only in memory, not persisted).

**How to verify:** headless tests for all 4×4 entity pairs; Settings snapshot test that an events-only grant shows "Calendar on · Reminders off".

---

### 06-F8 — Diagnostics: production Settings is invisible; the log cannot diagnose the bug that motivated it

**Severity: P2.**

**Evidence (READ + MEASURED).** There are three independent logging modules with three formats, three enablement rules and three rotation policies:

| Module | Path | Format | Enabled | Rotation | Async? |
|---|---|---|---|---|---|
| `glance_core::diag` (`diag.rs:1-80`) | `<data root>/Logs/Glance.log` (doc wrongly says `~/Library/Logs`, `diag.rs:3`) | `t=<epoch_ms> <scope>: <free text>` | always, after `init` (`main.rs:7231`) | truncate to 0 at startup if >512 KiB (`diag.rs:16, 46-50`) | **no**: open+append+close per line, global mutex (`diag.rs:58-73`) |
| `hover_log` (`crates/glance-app/src/hover_log.rs`) | `<data root>/Logs/hover.log` | `t=<ms>ms source=… decision=… reason=…` | always | 256 KiB rotate once, 5000 lines/process (`hover_log.rs:30-33, 98-120`) | yes (bounded channel + writer thread) |
| `settings_window::session_log` (`settings_window/session_log.rs`) | `<data root>/Logs/GlanceDev.log` | `t=<ms>ms <text>` | `.dev` bundle or `GLANCE_DEV_DIAG` (`session_log.rs:12-18`) | none | no, flush per line |

Production Settings therefore emits **zero** lines. The `session_log` calls that exist are gated to dev bundles, and even they log only "request", "overlay open update", pane-build timings and `post_switch_apply` — not the window/content/document heights, the clip height, the number of visible rows, or whether the size was re-pinned. The clipped-General bug (`show()` pins the designed size only on first show, `settings_window.rs:3466-3473`; panes copy the scroll frame, `settings_window.rs:3046`) leaves no trace a user could send.

Scope coverage confirms the gap: `diag::log` is only called with scopes `calendar` (20 call sites) and `media` (2). Battery, tray, settings, memory and identity emit nothing (MEASURED: a regex over non-test `crates/**/*.rs` yields `22 {'calendar': 20, 'media': 2}`).

The log's own lifecycle is hostile to bug reports: it is truncated **at the next launch**, which is exactly when the user relaunches to reproduce; it is unbounded within a session (a store-change storm at the 50 ms coalescer or media transitions can exceed 512 KiB, then the evidence is deleted next launch); and it has no level, no fields, no sequence, no build id, no thread, no session id.

Privacy: `machine.rs:1739-1746` logs `title={:?}` (the actual media title) on every media selection/observation, to a file created with default mode (typically 0644). That is user content in a log.

**Bug class:** observability as an afterthought; three ad-hoc loggers; no event schema; no Settings instrumentation; evidence destroyed at exactly the wrong time.

**Blast radius:** every field bug in Settings, tray, battery or memory is undiagnosable; the calendar log is verbose but unstructured (string parsing only); user content leaks into logs; disk growth is unbounded in a session.

**Target design:** one `diag` module with a stable event schema, one background writer, level filtering, redaction and size rotation. Sketch in §6.2 and §7.3. Minimum viable event set for this area:

```
app.start     pid bundle build version data_root
settings.open trigger tab activation window_w window_h content_w content_h
              doc_h clip_h visible_rows first_show
settings.pane from to commit_ms visible_ms drops
settings.layout_warn pane doc_h clip_h overflow_rows reason
calendar.auth observed applied source trusted
calendar.query week anchor gen reason
calendar.query_done gen week items truncated ms dropped reason
calendar.worker_exit reason panic
battery.snapshot pct plugged charging lpm ttf_min source
battery.alert kind pct
tray.action action
tray.icon ok
memory.sample source footprint_mb heap_mb artwork_kb thumbs_kb gpu_mb
              unaccounted_mb cpu_pct fds ms seq
media.selection origin source title_hash title_len state suppressed_reason
```

**Estimated effect:** 308 lines across three modules → ~250 in one (net −60), but one format and one rotation; ~20 new call sites (Settings 8, tray 3, battery 4, memory 4) plus the existing 22; Settings becomes diagnosable. Disk bounded at 3 × 512 KiB.

**Migration risk:** low; keep `hover.log`'s writer design (bounded channel, drop on full) and merge its entries as `hover.decision` events.

**How to verify:** a test that a fake `settings.open` + `settings.layout_warn` sequence round-trips through the writer; a fuzz-ish test that a full queue drops and never blocks; a check that `Glance.log` rotates to `.1` at startup and that the media title is absent by default.

---

### 06-F9 — Diagnostics: `Glance.log` is written synchronously on the interaction path

**Severity: P2 (performance/robustness).**

**Evidence (READ).** `diag::log` performs `OpenOptions::new().create(true).append(true).open(path)` and `write_all` for every line while holding a process-global `WRITE_LOCK` (`diag.rs:58-73`). It is called from the main thread by `CalendarService::send` (`calendar_worker.rs:624`) and by the notch on every expand (`notch_shell.rs:962`), and from the worker thread otherwise. There is no queue, no cached handle, no level filter, and no rate limit. `hover_log` was built with an async writer precisely because hover decisions are on the hot path (`hover_log.rs:16-20`); calendar was not.

On a local SSD each line is ~30–100 µs; on a busy or network-backed home directory it can be milliseconds. During a hover reveal the budget is 100 ms (mostly intentional `hover_delay`), so this is usually invisible — but it is avoidable main-thread I/O on the reveal path and it is the only integration that does it.

**Bug class:** inconsistent I/O policy between two diagnostic systems; synchronous logging in a latency-sensitive app.

**Blast radius:** a slow disk or a log storm can add latency to every expand; a full queue never drops (it blocks), so logging can stall the worker and the UI in the same global mutex.

**Target design:** the unified writer from F8: format on the caller into a small stack record, `try_send` to a bounded queue, one writer thread owns the file handle, drop (and count) on full. Never block the caller.

**Estimated effect:** removes 0 main-thread disk I/O; the worker never blocks on the log mutex; ~100 lines (writer) replaces `diag`'s 20-line `log`.

**Migration risk:** low.

**How to verify:** a test that a full diagnostic queue returns immediately and increments `dropped`; a timing test that `diag::event` is <5 µs on the caller.

---

### 06-F10 — Memory page: the 0.18 % idle is the page's own 5 s refresh, and the gate cannot see it

**Severity: P2 (measurement + product cost).**

**Evidence (READ + arithmetic).**

- The visible Memory pane samples on a 5 s cadence, not 1 Hz: `MEMORY_REFRESH_SECS = 5.0` (`crates/glance-core/src/settings.rs:84-89`); `enable_auto_refresh` sets `now + MEMORY_REFRESH_SECS` (`settings.rs:1199-1206`); `telemetry_due` returns `Light` and re-arms 5 s later (`settings.rs:1233-1265`). The "Cheap 1 Hz refresh" comment at `settings.rs:1037` is stale.
- A full `procwatch::snapshot()` costs 65–121 µs measured on the reference Mac (issue #84, "Telemetry sampling is not the stall"). At one sample per 5 s that is **0.0013–0.0024 % CPU** — 75–130× smaller than 0.18 %. The sampler is not the cause.
- The page refresh is: `apply_telemetry_response` compares the formatted presentation (`settings_window.rs:2649-2668`); if changed it schedules `memoryRefresh` at 0.2 s (`settings_window.rs:3204-3219`); `update_memory` then calls ~20 setters (`settings_window/pages.rs:1034-1104`). Setters no-op on equal strings (`settings_window/views.rs:385-395`), but at 0.1 MB text granularity the footprint, peak, heap, artwork, OS-runtime, delta and several fraction bars change on most samples; each changed `NSTextField`/layer triggers a glyph raster and a CA window transaction. 9 ms per 5 s = 0.18 % — the observed number.
- The gate measures idle CPU over **1 second** after the settle sample (`main.rs:5229-5235`). A 5 s periodic refresh is invisible in a 1 s window, so the certified `idle_cpu_pct=0.0000` does not contradict the user's 0.18 %.

`gpu_driver_bytes` is hardcoded 0 (`memory.rs:444`), so "GPU Driver Pool 0.0 MB" and the "OS & Metal Runtime" split are computed from a constant; the v133 residuals doc itself flags a hidden 120 Hz Rune overlay as the idle-CPU candidate (`docs/v133-perf-residuals.md`, "Idle CPU 0.67–0.95 % with media playing").

**Bug class:** a periodic UI refresh whose cost scales with the number of changed formatted values; a gate measurement window shorter than the period it is meant to catch.

**Blast radius:** 0.18 % continuous CPU and a window transaction every 5 s while Settings sits open on Memory — the exact surface the product uses to claim efficiency. On battery, that is a wakeup every 5 s.

**Target design:**
1. Display deadbands: footprint to 0.5 MB, peak to 1 MB, CPU to 0.05 %, fds only on change, subsystem values to 0.5 MB, bars to 2 %.
2. Split cadence: headline footprint every 5 s; subsystem breakdown every 30 s or on explicit Refresh.
3. Skip `update_memory` entirely when the only change is below the deadband (presentation already supports this; make the presentation itself quantized).
4. Gate: measure idle CPU over ≥15 s (3 periods) and report p95 per-thread CPU, not one 1 s average.

**Estimated effect:** 0.18 % → <0.02 % (estimate; one label every 5 s at most); 2–3 fewer window transactions per tick.

**Migration risk:** low; snapshot tests on the formatted presentation need updated expected strings.

**How to verify:** 60 s `sample <pid>` on the Memory page before/after; a gate stage that asserts a 5 s-cadence cost over 15 s; `GATE_SETTINGS_SETTLED` gains `window_s=15`.

---

### 06-F11 — Telemetry: `telemetry.rs` is 70 % gate code in the product crate, with a string-keyed check registry, two dead fields and a stale ceiling

**Severity: P2.**

**Evidence (READ + MEASURED).** Line accounting in `crates/glance-core/src/telemetry.rs`:

| Lines | Content | Consumer |
|---|---|---|
| 1–47 | `Gauge` statics + accessors | product (Settings) |
| 49–81 | `V1MemoryCeilings` | product + gate |
| 83–344 | `SettleSample`, `StageSettlement`, `PeakSample`, `StagePeak`, `GatePeakLine`, parsers | gate only |
| 346–462 | `BudgetHealth`, `MemoryTelemetry`, `phase_label`, formatting | product |
| 464–829 | `ReleaseGateMetrics`, `GateMode`, `GateCheck`, `ReleaseGateResult`, evaluation, markdown | gate only (also used by the gate harness linked into `glance-app`) |
| 831–850 | unit test | test |

So ~600 of 850 lines are release-gate instrumentation in the product domain crate. `GateCheck::is_functional_invariant` matches **check names as string literals** (`telemetry.rs:587-594`); renaming a check in `evaluate()` silently reclassifies it from "must pass in functional mode" to "memory evidence", and the compiler cannot help. Two dead product fields:

- `MemoryTelemetry::same_values` (`telemetry.rs:381-393`) exists precisely to ignore `sample_seq`, and its doc says "the 1 Hz light sample would redraw forever". It is **never called in production** (`grep -rn same_values` → definition + unit test only). `SettingsModel::update_telemetry` instead compares the whole struct with `==` (`settings.rs:524-535`), which always differs because `sample_seq` increments, so every sample bumps the Settings revision (`bump_revision`) even when nothing visible changed.
- `gpu_driver_bytes` (`telemetry.rs:370-372`) is never set by any producer; `sample_procwatch_telemetry` writes `0` (`memory.rs:444`). The Memory page renders a "GPU Driver Pool" row and folds it into `os_runtime_non_neg_bytes` (`telemetry.rs:422-426`), always showing 0.0 MB.
- `ReleaseGateMetrics::evaluate` uses `settings_idle_cpu_pct < 0.05` (`telemetry.rs:719-724`) while the measured idle is 0.18 % (see F10) — the ceiling is not the one the product achieves.

**Bug class:** test/gate infrastructure living in the product (shipped code is not the tested code, and the product pays for the gate's types); string-keyed registries; fields with no producer.

**Blast radius:** 600 lines of product crate to maintain and compile; a false "all zero" memory ledger; a gate whose names can drift silently.

**Target design:** move lines 83–344 and 464–829 plus the gate driver in `glance-app/src/main.rs` into a `glance-gate` crate (or a `gate` module behind `#[cfg(feature = "release-gate")]`). Replace `is_functional_invariant` with a typed `CheckClass` on `GateCheck`. Delete `gpu_driver_bytes` (or implement it via `task_vm_info` ledger tags). Use `same_values` in `update_telemetry`. Keep `V1MemoryCeilings`, `MemoryTelemetry`, `BudgetHealth` and formatting in `telemetry.rs`.

**Estimated effect:** product crate 850 → ~250 lines; gate crate gains ~600; `glance-app` can eventually drop the gate harness from the shipped binary (81 `GATE_` references in `main.rs` today).

**Migration risk:** low for the type move; medium for feature-gating the gate harness (the gate script invokes the same binary with env vars). Start by moving types, keep the harness in place.

**How to verify:** `cargo test -p glance-core` still passes; `scripts/verify-release-gate.sh` unchanged; a unit test asserts every `GateCheck.name` produced by `evaluate()` is classified by the typed field (no string lookup).

---

### 06-F12 — Memory: the counting allocator is always on in the shipped app

**Severity: P2.**

**Evidence (READ).** `crates/glance-app/src/main.rs:4-5` installs `procwatch::alloc::Counting` as the global allocator unconditionally. Every allocation executes `installed()` + `counted()` (two relaxed `fetch_add` + two TLS accesses) + `grew()` (`LIVE.fetch_add`, `PEAK.load`, `LARGEST` compare, tag TLS + `TAG_NET.fetch_add`); every free executes `shrank()` (`LIVE.fetch_sub`, tag TLS + `TAG_NET.fetch_sub`) (`procwatch/src/alloc.rs:104-170`). That is ~4–8 atomic RMWs and 2–3 TLS accesses per alloc/free pair, with three process-wide hot cache lines (`LIVE`, `PEAK`, `ALLOCS`) shared across the main, Rune render, media, calendar and telemetry threads. At ~50–80 ns/pair and 100 k allocations/s, that is 0.5–0.8 % CPU (INFERRED; needs an A/B on the Mac). `release-gauges` is enabled in the workspace (`Cargo.toml:21`) so gauge atomics also run in release.

The only consumer of the heap counters is the Settings Memory page, which is closed almost all the time. The crate already offers `malloc_zone_statistics` (`memory.rs:294-313`, currently used only by the gate) as a coarse heap figure with zero per-allocation cost.

**Bug class:** observability instrumentation paid on the product hot path for a rarely visible surface; always-on measurement that changes the thing it measures.

**Blast radius:** every allocation in the app, including Rune's frame path and the media helper; contributes to the gap between "0.05 % idle ceiling" and measured values; cannot be measured separately today because there is no build without it.

**Target design:** a Cargo feature `memory-counting` (default off in release, on in gate/live tests). In the product, use `malloc_zone_statistics` for a "Rust/system heap (zone)" row and keep gauges only for artwork/thumbnails (cheap atomics) or gate them too. The Settings page labels must say which measurement it is.

**Estimated effect:** removes 4–8 atomics/alloc from the shipped app; expected 0.1–0.8 % CPU while allocating heavily (INFERRED); Settings memory numbers become coarser but honest.

**Migration risk:** low; the gate can keep the counting allocator by building with `--features memory-counting`. The `unaccounted` metric disappears in product builds — replace with the zone figure or hide the row.

**How to verify:** A/B on the Mac: release with/without the feature, 60 s idle + 60 s media + 10 reveal cycles; compare CPU and the gate memory stages.

---

### 06-F13 — Tray: hand-maintained icon, identity predicate and menu; no persistence of position

**Severity: P3.**

**Evidence (READ).**

- The 36×36 alpha mask is a 1,296-byte literal (`tray_icon_mask.rs:10-47`) whose doc claims it is "rasterized directly from `assets/menubar-icon.svg`", but nothing generates or checks it: no `build.rs`, no test comparing the two, no script. The SVG can change and the menu bar icon silently will not. `tray_live.rs` only asserts >200 lit pixels and max alpha 255.
- `dev_build()` uses `bundle_identifier().ends_with(".dev")` (`tray.rs:476-484`), while `session_log` uses `contains(".dev")` (`session_log.rs:12-18`) and `DataRoot` uses equality with the production id (`data_root.rs:115-145`). A `.dev.gate` bundle (used by `scripts/focus-ab.sh:46`) is non-production for data isolation but **not** a dev build for the tray: no "Glance Dev — test build" item and a production tooltip.
- `NSStatusItem` has no `autosaveName`; macOS persists the user's Cmd-drag position by autosave name, so the icon's position is not remembered across launches (READ: no `autosave` in `tray.rs`).
- `validateMenuItem:` always returns `true` (`tray.rs:79-82`), so every item is enabled in every context, including "Toggle Glance" while Settings is frontmost — `on_toggle` does not check `settings_open` (`machine.rs:1384-1411`), unlike hover (edge monitor disabled on `SettingsOpened`, `machine.rs:1878-1913`). Clicking the tray item can reveal the notch over the Settings window.
- The tray registers no global hotkey. Its `⌘,` / `⌘Q` are menu-scoped key equivalents, not system shortcuts; the only global chord in the app is the Shelf `Cmd+V` owned by `glance-ui::hotkey` (`crates/glance-core/src/hotkey.rs`), so tray/hotkey interaction is limited to the tray not stealing it. Tray lifetime is a main-thread `thread_local!` `STATUS_ITEM` slot (`main.rs:3220-3241`); `install_status_item` returning `None` silently leaves no tray icon and emits no log.
- All menu titles are hardcoded English; the checkmark is the only live state.

**Bug class:** hand-maintained binary asset + duplicated identity predicate + missing platform persistence.

**Blast radius:** stale brand icon after a design change; dev gates that look like production; notch appearing behind Settings; menu bar icon position lost.

**Target design:** generate the mask in `build.rs` from the SVG (one source of truth) or add a test that rasterizes the SVG and compares; one `Identity` struct (`is_production`, `is_dev`, `bundle_id`, `display_name`, `data_root`, `dev_marker`) used by tray/session_log/DataRoot; `status_item.setAutosaveName("GlanceStatusItem")`; `ToggleGlance` gated by `!settings_open` or routed through the same `SettingsOpened` suspension as hover.

**Estimated effect:** −40 lines of duplicated predicate logic, one generated asset, one behavior fix.

**Migration risk:** low.

**How to verify:** unit test comparing the generated mask to the committed one; test that `Identity::for_bundle("com.heyimteee.glance.dev.gate").is_dev`; live test that the status item's `autosaveName` is set.

---

### 06-F14 — Battery: initial snapshot can overwrite a newer event; no wake re-read

**Severity: P3.**

**Evidence (READ).** `BatteryMonitor::new` reads `initial_snapshot` before installing the run-loop source (`battery.rs:253-287`). `main.rs` then stores the monitor and dispatches `BatteryUpdated(initial_battery)` in a later overlay turn (`main.rs:3350-3365`). If an IOKit callback fires in between, its newer snapshot is delivered first, then the older initial snapshot is dispatched second; `BatteryState::on_updated` applies events in arrival order and has no timestamp/sequence, so the state regresses to the older snapshot until the next IOKit event (INFERRED; narrow race). The monitor already dedupes against `last_snapshot` (`battery.rs:210-225`), but the initial dispatch does not go through that dedupe.

There is no `NSWorkspaceDidWakeNotification` / display-wake re-read. IOPS notifications normally cover a capacity change across sleep, but if one is missed the strip shows a stale percentage until the next change. The rest of the integration is sound: push-based, no timers, LPM notification, edge-triggered alerts, attempt-fenced dismissal, and 5 live install/drop cycles (`battery_live.rs:37-70`).

**Bug class:** unordered events with no sequence; relying on an OS source for post-sleep refresh without a wake hook.

**Blast radius:** a briefly stale battery percentage; a missed update after wake.

**Target design:** give battery snapshots a source sequence (`BatterySnapshot { seq: u64, .. }` or an `ObservedAt` monotonic stamp) and ignore older ones; dispatch the initial snapshot *inside* `install_battery_monitor` before returning (or make `initial_snapshot()` the only seed and drop the separate dispatch). Add a `Wake` lifecycle event that re-reads `current_battery_snapshot()` and emits only on change.

**Estimated effect:** ~20 lines; one stale-state class removed.

**Migration risk:** low.

**How to verify:** unit test feeding `initial` after a newer update and asserting no regression; live wake test (sleep/wake) with a logged `battery.snapshot source=wake`.

---

### 06-F15 — App identity: one concept, three predicates; TCC identity is knowingly unstable

**Severity: P3 (with a P1 product consequence that is user-accepted).**

**Evidence (READ + issue).** `app_identity.rs` is 19 lines and only returns `CFBundleIdentifier`. The consequences are spread across three modules with three different rules (`tray.rs:480-484` endswith `.dev`; `session_log.rs:12-18` contains `.dev`; `data_root.rs:115-145` equality with `com.heyimteee.glance`). The release script still ad-hoc signs (`scripts/bundle-macos.sh:172-174`), and issue #84's owner comment records the decision: "**User decision: signing stays ad-hoc.** The self-signed certificate is removed from scope… the release notes will say a re-grant is needed once after each update." This is disclosed in `CHANGELOG.md:59` and `README.md:84`.

Effect: every update changes the cdhash designated requirement, so macOS drops the Calendar/Reminders TCC grant and the user must re-grant. The grant flow is consequently hot-path critical (and heavily patched: REG-050/051/052/053/055), which is part of why F1–F3 exist. The product decision is the user's; the engineering consequence is that the grant flow must be perfect, and it currently is not (F2).

**Bug class:** identity as scattered string checks; a known platform constraint compensated by flow complexity rather than by fixing identity.

**Blast radius:** dev/test builds mislabeled or mis-isolated; calendar re-grant after every update; extra TCC prompts that look like bugs.

**Target design:** a single `Identity` value resolved once at startup (bundle id, `Origin::{Production,Dev,Gate,Unbundled}`, display name, data root, dev marker, `is_production`). All modules take `&Identity` instead of re-reading `NSBundle`. Keep ad-hoc signing if the user prefers, but add a first-class "re-grant after update" UX: detect `NotDetermined` at startup after an update and show one clear calendar CTA rather than relying on the user to hover/expand.

**Estimated effect:** ~60 lines → ~40, one predicate; the TCC consequence is a product decision (see §9).

**Migration risk:** low.

**How to verify:** table-driven test for all bundle ids used by scripts (`com.heyimteee.glance`, `.dev`, `.dev.gate`, `.dev.probe`, none) asserting `Origin` and data root; a test that tray and session_log use the same `Identity`.

---

### 06-F16 — Cargo/features: 158 feature names, ~13 likely unused; one monolithic crate

**Severity: P3.**

**Evidence (MEASURED).** `crates/glance-macos/Cargo.toml:18-188` enables:

| Crate | Feature count |
|---|---:|
| `objc2-app-kit` | 68 |
| `objc2-foundation` | 30 |
| `objc2-core-graphics` | 16 |
| `objc2-quartz-core` | 13 |
| `objc2-core-foundation` | 12 |
| `objc2-event-kit` | 11 |
| `objc2-quick-look-thumbnailing` | 8 |

A source-reference scan finds no use of `NSSplitView`, `NSSplitViewController`, `NSSplitViewItem`, `NSTableHeaderView`, `NSFontDescriptor`, `NSParagraphStyle`, `NSButtonCell`, `NSUserInterfaceLayout`, `NSViewController`, `NSImageRep`, `NSClipView`, `NSLayoutAnchor`, `NSPredicate` (some may be pulled transitively by other features; verify with a per-feature build). `NSPredicate` is notable: the calendar predicate is created through `EKEventStore` methods, not `NSPredicate` directly.

Why the rest are there: AppKit is the Settings window, tray, focus/fullscreen, drop and shelf UI; Foundation is calendar/media/settings (dates, notifications, AppleScript, URL sessions); CoreGraphics is focus/display/shelf/QuickLook geometry, window capture and colours; QuartzCore is the Settings/notch layer tree; EventKit and QuickLook are the two OS integrations; CoreFoundation is the battery run-loop source and CFString/CFDictionary handling.

Compile-time impact is modest: objc2 features are per-module generated bindings, roughly 50–200 ms each; 13 features ≈ 1–3 s of rustc time (SPECULATIVE). The dominant cost is that `glance-macos` is one 24.6k-line crate: any change recompiles every live test target, and `objc2-event-kit` / QuickLook are linked into every target whether or not the test touches them. `rune-core` is a dependency only for `Effects` in `media_adapter.rs` (three signatures) and `Attempt/Seq` in core.

**Bug class:** dependency surface maintained by accretion; no feature boundary between independent integrations.

**Blast radius:** slower builds/tests; a larger unsafe/FFI surface than needed per target; harder to remove Rune (the v1.4 plan).

**Target design:** remove the listed features after a `cargo check --no-default-features` + feature-by-feature verification; add features `calendar`, `quicklook`, `media-adapter`, `tray` with `default = ["calendar","tray",...]` so live tests compile only what they exercise; move `procwatch` out of the Rune git dependency (vendor it or publish it) before #77 removes Rune; drop the `rune-core` dependency from `glance-macos` by moving the `Effects` types to `glance-core` (they are already re-exported there).

**Estimated effect:** 1–3 s build time (estimate), smaller per-test link surface, one fewer Rune coupling point.

**Migration risk:** low for feature removal; medium for `glance-macos` → feature-gated modules (many `#[cfg]`s).

**How to verify:** a CI job that builds `-p glance-macos --no-default-features --features calendar` and `--features tray`; `cargo tree -e features` diff before/after; the release binary size.

---

### 06-F17 — Calendar/UI: mixed localization (localized weekdays, hardcoded English labels and 24-hour times)

**Severity: P3.**

**Evidence (READ).** `week_range` uses `NSDateFormatter` with `EEE`/`d` (`crates/glance-macos/src/calendar.rs:470-500`) — correctly localized. But `CalendarItem::time_label`/`start_time_label` format `{sh:02}:{sm:02}` unconditionally (`calendar.rs:128-154`), ignoring the user's 12/24-hour setting, and `"All day"` is hardcoded English (`calendar.rs:130, 149`). Battery alert labels (`"Charging"`, `"Unplugged"`, …) and every tray/Settings string are hardcoded English. The bundle declares `CFBundleDevelopmentRegion en` and ships no localizations (`scripts/bundle-macos.sh:120-123`). A user in a non-English locale therefore gets a strip with localized weekday/date labels and English/24-hour content — the worst of both.

**Bug class:** partial localization; formatting policy embedded in the domain model.

**Blast radius:** visual inconsistency and incorrect times for 12-hour users; no functional data loss.

**Target design:** either commit to English-only (use `en_US_POSIX`-style fixed labels and stop localizing weekdays) or localize fully: pass a `TimeFormat { hour12, locale }` into the presentation layer, use `DateFormatter` for times, and add `.lproj` strings. The domain model should not format; return `LocalTime { hour, minute }` and let the UI format. This also removes `String` allocations from `time_label` in the render path.

**Estimated effect:** ~40 lines moved; tests for `time_label` change to presentation snapshots.

**Migration risk:** low.

**How to verify:** a 12-hour locale snapshot (`en_US`) shows `2:15 PM`; a 24-hour locale shows `14:15`; Chinese locale shows localized weekday labels.

---

### 06-F18 — Calendar/macOS: avoidable per-fetch allocations and off-by-one cap

**Severity: P3.**

**Evidence (READ).** Per fetch (`deliver_week_snapshot` → `week_range` → `fetch_week_events`):

- two `NSDateFormatter` objects are created per fetch (`calendar.rs:470-476`) — NSDateFormatter creation is one of Foundation's more expensive object constructions;
- `cg_color_to_srgb` creates a new `CGColorSpace` per event (`calendar.rs:802-804`), so a 200-event week creates 200 color spaces;
- `fetch_week_events` checks `if out.len() > MAX_WEEK_ITEMS { break; }` *before* pushing (`calendar.rs:603-606`), allowing `MAX_WEEK_ITEMS + 1` items; the tests assert `<= MAX_WEEK_ITEMS`, so the cap contract and the implementation disagree at the boundary (`calendar.rs` test `week_item_caps…`, `tests/calendar.rs:390`);
- the reminders completion reserves `MAX_WEEK_ITEMS` and then caps at `> MAX_WEEK_ITEMS` too (`calendar.rs:681-685`);
- `CalendarWeekSnapshot::new` counts `retained_items` across day-bucket copies, so one 7-day event consumes 7 of 512 slots; that is intentional but means the effective event cap is 512/7 for long events (document it).

**Bug class:** repeated construction of expensive Foundation objects inside a loop; off-by-one cap.

**Blast radius:** worker CPU per fetch; a 1-item cap overrun that no test observes.

**Target design:** cache the two formatters per time zone (or per service); create one `CGColorSpace` per fetch and pass it down; use `>= MAX` before push or push then check; add a test at exactly `MAX` and `MAX+1`.

**Estimated effect:** removes 2 formatter + N colour-space allocations per fetch; one boundary bug.

**Migration risk:** low.

**How to verify:** a unit test on the extraction with 512 and 513 events; Instruments allocation count per fetch before/after (Mac).

---

### 06-F19 — Logging/privacy: user content and default file mode

**Severity: P3.**

**Evidence (READ).** `machine.rs:1739-1746` logs the media `title` with `{:?}` on every media selection/observation. `diag::log` creates the file with `OpenOptions` defaults (mode 0666 & umask → typically 0644) and never sets 0600 (`diag.rs:58-73`). `hover.log` logs only decisions. `session_log` logs pane/timing text. Calendar logs never contain event titles/ids (good), but do contain auth status and week offsets.

`on_media_playback_observed` is called for every adapter observation (`machine.rs:1684-1701`), so the rate depends on the adapter's helper output cadence (INFERRED: up to ~2/s while playing, given `HELPER_SUSTAINED_OUTPUT = 500 ms`, `media_adapter.rs:40`). At that rate, the log can exceed the 512 KiB startup cap in a couple of hours and then be deleted at the next launch (F8).

**Bug class:** logging user content by default; no redaction policy; inconsistent file permissions.

**Blast radius:** anyone with read access to the user's home sees listening history; log growth and evidence loss.

**Target design:** log `title_len` + a stable hash (or the first 2 characters) by default; a Settings "Verbose diagnostics" toggle includes full titles for a bounded session. Create logs with 0600 and a `Logs` directory with 0700. Add a `redact` field to the event schema so the decision is per-field, not per-call-site.

**Estimated effect:** no user content in default logs; bounded growth; ~10 call sites changed.

**Migration risk:** low.

**How to verify:** a test that `diag::event("media.selection", title=…)` writes `title_hash` not the title unless `redact=false`; `stat -f %Lp` shows 600.

---

## 3. Hand-maintained invariants inventory

| # | Invariant | Places that must agree | What breaks when they don't | Make it structural |
|---|---|---|---|---|
| 1 | Authorization truth | `CalendarState.auth_status` (`calendar.rs:546`), `CalendarWorker.auth_trusted` (`calendar_worker.rs:176`), `PublishedAuth.last` (`calendar_worker.rs:111-113`), Settings `calendar_auth` snapshot (`main.rs:1298`), TCC | Stale "Authorized" after revoke (F2); duplicate/lost `CalendarAuthChanged`; dead CTA (REG-051/052) | One `AuthMachine` in the worker; delete the other three copies; publish from one place |
| 2 | Current week | `CalendarState.week_offset_weeks` (`calendar.rs:551`), `RefreshCalendar` arg (`platform.rs:369`), `CalendarWeekSnapshot.week_offset_weeks` (`calendar.rs:308`), worker (none) | Worker fetches 0 while user browses ±N (F1/F3); midnight jump (F5) | Absolute `WeekAnchor` + generation in one `DesiredWeek` |
| 3 | "Store exists" | `LazyEventKitAdapter.is_store_initialized` (`calendar.rs:133-136`), `CalendarService.worker.is_some`, `CalendarWorker.store` | Test asserts no store but only proves no thread; shutdown/shutdown-store confusion | Rename to `is_worker_started`; expose `has_store` separately, or return an enum |
| 4 | EventKit observer drop order | `EventKitStore` field order (`crates/glance-macos/src/calendar.rs:232-239`) | Observer removed after store → callback on a dead object (UAF) | A dedicated `StoreWithObserver` type with `Drop` that removes the observer; field order no longer load-bearing |
| 5 | Status mapping | `combine_auth_statuses` (`macos/calendar.rs:55-70`) and `AuthModel::combined` (`tests/calendar_flow.rs:152-166`) | Production and tests disagree about "Authorized" | Move pure mapping to `glance-core`; both call it |
| 6 | Caps | `MAX_WEEK_ITEMS`, `MAX_ITEMS_PER_DAY`, `MAX_WEEK_HEAP_BYTES` (`calendar.rs:22-28`), extraction loops (`macos/calendar.rs:604, 683`), tests | Off-by-one (F18); heap cap test only checks estimate | One `BoundedSink` iterator that enforces the cap; assert `<=` in the type |
| 7 | Weekday/date labels | `NSDateFormatter` output (`macos/calendar.rs:470-500`) vs hardcoded `"All day"`/24h (`calendar.rs:128-154`) | Mixed-language strip (F17) | Presentation formatter with a `Locale/TimeFormat` input |
| 8 | Public memory ceilings | `V1MemoryCeilings` (`telemetry.rs:52-81`), README/CHANGELOG, `scripts/verify-release-gate.sh`, user-approved numbers | Gate passes a number the product does not meet (F10) | One `Ceilings` value in the gate config; product reads a display budget only |
| 9 | Gate check classification | `GateCheck.name` strings (`telemetry.rs:587-594`) with `evaluate()` construction (`639-768`) | Rename silently changes what functional mode certifies | Typed `CheckClass` field |
| 10 | Memory presentation fields | `MemoryTelemetry` (`telemetry.rs:360-376`), `memory_presentation` (`settings.rs:729-828`), `update_memory` (`pages.rs:1034-1104`), `same_values`/`==` | Dead `gpu_driver_bytes`; revision churn; wrong idle math | Derive presentation from a quantized `MemoryView`; one diff function |
| 11 | Tray icon | `tray_icon_mask.rs` array, `assets/menubar-icon.svg`, `TRAY_ICON_PIXELS/POINTS` (`tray.rs:5-8`) | Icon stays stale after a design change | Build-time generation or a rasterize-and-compare test |
| 12 | Bundle identity | `app_identity.rs`, `tray.rs:480-484`, `session_log.rs:12-18`, `data_root.rs:115-145`, `scripts/bundle-macos.sh:20-29` | `.dev.gate` is dev for data but not for tray (F13) | One `Identity` value |
| 13 | Calendar config persistence | `machine.rs:675-697` (enable/grant), `on_config_updated` (`2021-2030`), Settings `ConfigChanged` | Config not persisted (REG-053); double SaveConfig | One `ConfigCommand` path; tests assert one save |
| 14 | Midnight timer fencing | `pending_midnight`/`midnight_seq` (`calendar.rs:554-555, 815-821, 898-908`), host `TimerKind` | Stale timer fires; wrong week refreshed | Keep (this one is good) and extend to the anchor |
| 15 | "1 Hz" vs 5 s | Comment `settings.rs:1037`, `MEMORY_REFRESH_SECS=5.0` (`settings.rs:89`), gate 1 s window (`main.rs:5229-5235`) | The documented cadence, the code, and the measurement disagree (F10) | One constant; gate window = 3× period |

---

## 4. State inventory

| State | Owner | Duplicated/derived | Invalidation story | Risk |
|---|---|---|---|---|
| Auth status | `CalendarState.auth_status` | `CalendarWorker.auth_trusted`, `PublishedAuth.last`, Settings snapshot | Events from worker; dedupe in `PublishedAuth`; no passive downgrade | **High** — revoke invisible (F2); three rules |
| Desired week | `CalendarState.week_offset_weeks` | `CalendarWeekSnapshot.week_offset_weeks`, `RefreshCalendar` arg | Only on user selection / today / midnight; stale responses dropped by offset | **High** — worker cannot see it; midnight jump (F5) |
| Snapshot | `CalendarState.snapshot` | Rune scene (memo by `revision`), Settings doesn't show it | Replaced on every accepted `CalendarUpdated`; no equality check → rebuilds on identical data | Medium |
| Initialized / worker started | `CalendarState.initialized` | `CalendarService.worker.is_some`, `LazyEventKitAdapter.is_store_initialized`, config `calendar_enabled` | `set_enabled`, `init`, `shutdown` | Medium — misnamed accessor |
| Store generation | `CalendarWorker.store_generation` | Logs only | Incremented on create/recreate; never used to reject stale events | Medium — no generation on `CalendarUpdated` |
| Midnight timer | `CalendarState.pending_midnight` + host timer | `snapshot.next_midnight_epoch_secs`, `midnight_seq` | Attempt fencing; rescheduled on every update | Low (good) |
| Selection | `CalendarState.selected_day` + `selection_follows_today` | Derived `today_index` from snapshot + `now_epoch_secs` | Recomputed on update if following | Low-medium (stale `now` between updates) |
| Grants (events/reminders) | TCC + `auth_trusted` | Collapsed into one `CalendarAuthStatus` everywhere | Never separately stored | **High** — half-granted lies (F7) |
| Battery snapshot | `BatteryState.snapshot` | `BatteryMonitor.dedupe.last_snapshot`, compact pill scene | `BatteryUpdated` (deduped by exact equality), `None` clears | Low (ordering race F14) |
| Low Power Mode | `BatteryState.snapshot.is_low_power` | `last_low_power_override`, `dedupe.last_low_power` | LPM notification + IOKit snapshot | Low |
| Tray visibility/check | `StatusItemController.exclude_from_capture` + `status_item: Option` | `AppConfig.show_menu_bar_icon`, `exclude_from_capture` | Commands on config diff; no external config reload | Low |
| Memory telemetry | `SettingsModel.telemetry` | `SettingsSession` fields (peak, settled, baseline), `prev_cpu` closure, queue `PENDING` static, `last_memory_presentation` | Every sample; presentation diff; queue drains | Medium — `sample_seq` makes model always "changed" |
| Diagnostics path | `diag::PATH` `OnceLock` | — | First `init` wins; truncate at startup | Medium — evidence loss, no rotation |
| Log sinks | `hover_log::WRITER`, `session_log` (none) | — | Once per process | Low |

---

## 5. Performance & memory notes for this area

### 5.1 Calendar

- **Threads:** one `glance-eventkit` worker (idle-blocked on `recv`), one short-lived `glance-eventkit-recheck` thread per trusted grant (`macos/calendar.rs:330-342`). The latter is unnecessary once `Recheck` is a message.
- **Per fetch:** 2 `NSDateFormatter`, 1 `NSCalendar`, 1 `NSTimeZone`, N `CGColorSpace` (one per event), N `EKEvent` ObjC getters, one `Vec<CalendarItem>` (up to 513 due to the off-by-one), one `CalendarWeekSnapshot` with cloned strings (up to 128 KiB), one 50 ms worker sleep if the trigger was a store change.
- **EventKit array:** `eventsMatchingPredicate` materializes the whole week before the 512 cap is applied (`macos/calendar.rs:593-606`); a pathological calendar costs MBs temporarily. The cap protects retention, not the transient.
- **Reminder fetch:** blocks the worker on a condvar up to 5 s (`macos/calendar.rs:47, 749-771`). During that time all other messages queue; a `Shutdown` is not seen for up to 5 s, and the 10 ms shutdown bound always detaches.
- **Duplicate fetches:** 1 per hover/expand + 2–3 per Settings open/focus/pane + 1 per grant settle (F1). Each accepted duplicate bumps `revision`, rebuilds the Rune calendar strip and reschedules the midnight timer.
- **Logging:** 1–3 synchronous file writes per expand (`send`, `fetch`, optionally `publish`), on the main thread for `send`.
- **Memory:** bounded 128 KiB snapshot; the peak during a fetch is EventKit's array + items + old snapshot, so ~2× snapshot + EventKit. No leak observed; the store is recreated on grant and on pre-grant reset, which is correct.

### 5.2 Battery / tray

- Battery: no timers, no polling; one run-loop source + one NSNotification observer; one callback per power-source change; each callback allocates 2–3 `String`s (`dict_string`) and reads `NSProcessInfo`. Negligible.
- Tray: one ~5 KB `NSImage` backing store (36×36×4 = 5,184 bytes, plus the AppKit object), one menu, 5 items, 5 targets. Built once. `menubar_template_image` allocates the bitmap, writes 5,184 bytes, builds an `NSImage`; only on attach. No leak (10 create/destroy cycles in `tray_live.rs:203-217`).
- Tray `set_visible` creates/destroys an `NSStatusItem` and a fresh `NSImage` each time the config toggles; if a user toggles the setting rapidly, that is N status items and images. Not a leak, just churn.

### 5.3 Memory telemetry

- `procwatch::usage()` (light): 2 `proc_pidinfo` calls + 1 `rusage` + a `Vec` allocation for fds (`procwatch/src/lib.rs:206-215, 240-253`); `current_process_metrics()` duplicates the `rusage` read and calls `mach_timebase_info` (`memory.rs:258-280`); plus 2 gauge atomic loads. 5 syscalls + 1 heap allocation per light sample. ~10–30 µs.
- `procwatch::snapshot()` (full): `rusage` + `proc_pidinfo(PROC_PIDLISTTHREADS)` + one `proc_pidinfo(PROC_PIDTHREADINFO)` per thread + `pthread_getname_np` per thread + heap tags (a 16-entry `Vec` of atomic loads) + gauges; measured 65–121 µs (issue #84). Thread-count dependent.
- `per_thread_cpu` (`memory.rs:169-255`): another thread walk with `task_threads`, `thread_info` ×2, `pthread_getname_np`, `vm_deallocate`. Used only by the gate/attribution, not the page.
- `request_malloc_trim` (`memory.rs:322-362`): one short-lived thread per burst, coalesced into ≤2 relief passes; correct and cheap.
- Counting allocator: F12, the dominant always-on cost.
- Settings refresh: 5 s light sample + a window transaction when a value crosses its formatted granularity (F10); a full sample on `window_became_key` runs on the main thread (`settings_window.rs:3430-3434` → `refresh_telemetry` → `sample_now`), ~65–121 µs.

### 5.4 Logs

- `Glance.log`: synchronous, unbounded in a session, truncated at next launch. Media titles on transitions; calendar ~1–3 lines per reveal.
- `hover.log`: async, bounded (5,000 lines, 256 KiB rotate). This is the model to copy.
- `GlanceDev.log`: sync, flush per line, unbounded, dev only.

---

## 6. Testability & observability

### 6.1 What can and cannot be tested without the real OS

| Layer | Testable today | Seam |
|---|---|---|
| `calendar.rs` domain (buckets, DST, caps, labels, midnight math) | Yes — 5 test files, thorough | none needed |
| `calendar_worker.rs` policy (grant flow, store reset, publish dedupe, coalescing) | Yes — `calendar_flow.rs`, `calendar_worker.rs` | `CalendarBackend` (good) |
| EventKit extraction (`week_range`, events, reminders, colour, timeout) | **No** — live test asserts no store/plist | missing: `query_week -> WeekPayload` (F4) |
| Calendar machine transitions | Yes — `calendar_bridge.rs` | good |
| Store-change path | Tests a dead production event (F3) | fix producer |
| Battery parsing/state | Yes — `battery_parser.rs`, `battery_bridge.rs`, randomized walk | good |
| Battery IOKit monitor | Live only (install/drop cycles) | acceptable |
| Tray menu/actions | Live only (`tray_live.rs`); machine actions headless | acceptable; icon drift is not |
| Memory sampling | Live only (`memory_live.rs`); `MallocZoneSample` unit | `procwatch` is the seam; could inject a `Sampler` trait for `SettingsSession` (it already has `SettingsTelemetrySampler`, good) |
| Settings session/telemetry cadence | Yes — `settings_session.rs` | good |
| Settings window layout/clipping | **No** | missing layout diagnostics + a headless frame model |

### 6.2 What a user bug report can diagnose today

| Report | Today | After the proposed log |
|---|---|---|
| "General page clipped after Deep Dormant Timeout" | **Nothing** (production Settings logs nothing; dev log lacks geometry) | `settings.open window=720x500 content=720x500 doc_h=1020 clip_h=444 visible_rows=7/12` + `settings.layout_warn pane=general doc_h=1020 clip_h=444 overflow_rows=4` |
| "Wrong media / pill hidden" | Media title + phase + suppression reason (`machine.rs:1739`) — actually good, but the title is private and the rate is high | `media.selection source=… state=… suppressed_reason=… title_hash=…` |
| "Calendar stale / wrong week" | `send Recheck`, `fetch week=0`, auth status, item count (`diag` calendar scope) — enough to see duplicates, not enough to see generations/drops | `calendar.query`/`query_done` with `week`, `anchor`, `gen`, `dropped_reason`, `items`, `ms` |
| "Battery stuck at 87 %" | **Nothing** | `battery.snapshot source=iokit|wake` + `battery.alert` |
| "Menu bar icon disappeared" | **Nothing** | `tray.action`, `tray.visibility`, `tray.icon ok=false` |
| "Memory number is wrong" | Nothing in production | `memory.sample source=full|light footprint_mb=… heap_mb=… gpu_mb=… ms=… seq=…` |
| "Settings slow / dock icon" | Dev-only timing marks, not in production | `settings.pane commit_ms=… visible_ms=… drops=…` |

### 6.3 Proposed minimal structured event log

One module, one file family, one schema:

```
t=2026-12-06T01:02:03.456Z level=info seq=1842 session=7f3a ev=calendar.query
  week=1 anchor=1795392000 gen=42 reason=expand
t=… ev=calendar.query_done gen=42 week=1 items=17 truncated=0 ms=6
```

Implementation sketch (report-only):

```rust
// glance-core/src/diag.rs
pub enum Level { Error, Warn, Info, Debug }

pub struct Field<'a>(&'a str, Value<'a>);
pub enum Value<'a> { Str(&'a str), Int(i64), Float(f64), Bool(bool), Hash(u64) }

pub struct Event<'a> {
    pub code: &'static str,          // stable, dotted, ≤ 40 chars
    pub level: Level,
    pub fields: &'a [Field<'a>],     // fixed order per code
}

pub struct Diag;                     // process singleton
impl Diag {
    pub fn init(spec: DiagSpec) -> &'static Diag;  // level, dir, max_bytes=512K, keep=3, redact
    pub fn event(&self, ev: Event<'_>);            // format + try_send; never blocks
    pub fn span(&self, code: &'static str) -> Span; // logs ms on drop
    pub fn health(&self) -> DiagHealth;             // dropped, written, rotated, last_error
}
```

Rules:
- Writer thread owns the file; one open handle; rotate `Glance.log` → `.1` → `.2` at 512 KiB; mode 0600, dir 0700.
- The caller formats into a small stack buffer (or a reused thread-local) and `try_send`s a bounded 1,024-entry queue; a full queue increments `dropped` and returns.
- `redact=true` by default: `Value::Str` for user content must be passed as `Value::Hash`. Media uses `title_hash` + `title_len`.
- No `format!` of user data in `Event`; the macro takes fields, so a new log site cannot interpolate a title by accident.
- Session id (8 hex chars) + build `git describe`/bundle id at `app.start`; a user can send one file and it is self-describing.
- Keep `hover.decision` as an event code; delete `hover_log`'s private writer and `session_log`, which is dev-only and can be replaced by `level=debug` plus a Settings toggle.

Event catalogue (24 codes, all fields stable):

| Code | Fields | Why |
|---|---|---|
| `app.start` | pid, bundle, version, commit, data_root, origin | one-line environment |
| `app.quit` | reason, uptime_s | quit path |
| `app.wake` | source | post-sleep refresh |
| `settings.open` | trigger, tab, activation, window, content, doc_h, clip_h, visible_rows, first_show | clipping bug |
| `settings.pane` | from, to, commit_ms, visible_ms, drops | latency |
| `settings.layout_warn` | pane, doc_h, clip_h, overflow_rows, reason | clipping bug |
| `settings.control` | id, from, to, source | wrong setting |
| `settings.close` | footprint_mb, host_released | lifecycle |
| `calendar.auth` | observed, applied, source, trusted | grant/revoke |
| `calendar.store` | gen, reason | lifespan |
| `calendar.query` | week, anchor, gen, reason | duplicate/stale |
| `calendar.query_done` | gen, week, items, truncated, ms, dropped, drop_reason | duplicate/stale |
| `calendar.worker_exit` | reason, panic | silent failure |
| `calendar.save` | id_hash, ok, ms | reminder toggle |
| `calendar.timer` | kind, delay_s, attempt | midnight |
| `battery.snapshot` | pct, plugged, charging, lpm, ttf_min, source | stale battery |
| `battery.alert` | kind, pct, plugged | false alert |
| `tray.action` | action | missing menu |
| `tray.visibility` | visible | icon disappeared |
| `tray.icon` | ok, bytes | icon failure |
| `memory.sample` | source, footprint_mb, peak_mb, heap_mb, artwork_kb, thumbs_kb, gpu_mb, unaccounted_mb, cpu_pct, fds, ms, seq | trust |
| `memory.trim` | reason, requests, ms | memory |
| `media.selection` | origin, source, title_hash, title_len, state, suppressed_reason | wrong media |
| `hover.decision` | source, decision, reason | hover |

---

## 7. Target architecture for this area

### 7.1 One adapter shape

Every system integration in this area should be one of two shapes, not a bespoke mix:

**Push source (battery, tray, power, wake).** A main-thread RAII object that installs OS observers, normalizes into a pure event, dedupes, and pushes into the machine. It owns no timers and no threads. Battery already is this; tray mostly is; a `WakeSource` is missing. Interface:

```rust
trait PushSource {
    type Event;
    fn start(sink: impl Fn(Self::Event) + Send + Sync + 'static) -> Result<Self, SourceError>
    where Self: Sized;
    fn health(&self) -> SourceHealth;   // installed, last_event_at, last_error
}
```

**Worker service (calendar; media helper is the other one).** One OS-owning thread with a command channel, one *latest-wins* job slot, and a supervisor. Interface:

```rust
struct Service<B: Backend> {
    desired: Arc<Mutex<Desired>>,   // what the UI wants, absolute + generation
    worker: Option<Worker>,          // restartable
    sink: EventSink,
}

enum Desired { Week(WeekAnchor, u64), AuthCheck, Reminder { id, completed }, Stop }

impl<B: Backend> Service<B> {
    fn set_desired(&self, d: Desired);       // coalesces; last wins
    fn health(&self) -> ServiceHealth;       // running, generation, last_error, queue_depth
}
```

The worker loop is the *only* place that talks to EventKit. The main thread never probes TCC (or does so only for a UI hint that is overwritten by the worker's publish). The sink carries `{ seq, generation }` so stale results are rejected by the machine, not by an offset comparison.

**Lifecycle fan-out.** One `Lifecycle` event is delivered to every source/service by the app shell:

```rust
enum Lifecycle {
    Start, NotchExpanded, NotchCollapsed, SettingsOpened, SettingsClosed,
    Wake, Sleep, DisplayChanged, TimeZoneChanged, LocaleChanged, Quit,
}
```

Calendar needs: `SettingsOpened` (auth hint only — no query), `NotchExpanded` (refresh current anchor), `Wake` (refresh), `TimeZoneChanged`/`LocaleChanged` (refresh labels), `Quit` (stop worker). Today it gets only `InitCalendar`/`Recheck`/`Refresh` commands from ad-hoc call sites; timezone/locale/wake are not delivered at all.

### 7.2 What this replaces

| Today | Lines | Target | Lines |
|---|---:|---|---:|
| `PublishedAuth` + three publish/probe paths | 50 | one `AuthMachine` in the worker | 60 |
| `Init` + `Recheck` + `Refresh` overloaded messages | 20 | `Desired` enum with typed jobs | 25 |
| `CalendarState` week offset + offset guard | 40 | absolute `WeekAnchor` + generation | 45 |
| Worker serial fetch loop + 50 ms sleep coalescer | 35 | batch drain + latest-wins | 40 |
| EventKit extraction publishing via sink | 250 | `query_week -> WeekPayload` | 230 |
| Settings 3 recheck hooks | 12 | one `Lifecycle::SettingsOpened` + one pane event | 4 |
| Dead `CalendarStoreChanged` path (or make it live) | 20 | one producer | 8 |
| **Total** | **~427** | | **~412** |

Line count is roughly neutral; the win is structural: **1 auth owner instead of 3, 1 week owner instead of 3, 1 fetch per intent instead of 2–4, and stale results rejected by generation rather than by offset equality.** The deletion test: if `PublishedAuth` were deleted today, the complexity would reappear in three callers (that is why it exists); if the single `CalendarService` were deleted, the complexity would reappear in the machine and the worker (it earns its keep) — so deepen it rather than delete it.

### 7.3 Unified diagnostics

Replace `diag`, `hover_log`, `session_log` with one `diag` module as in §6.3. Before/after:

| | Before | After |
|---|---|---|
| modules | 3 | 1 |
| lines | 308 | ~260 (writer + schema) |
| formats | 3 | 1 logfmt |
| rotation | truncate-at-start / 256 KiB×1 / none | 512 KiB×3 at runtime |
| blocking | yes (diag, session_log) | never (bounded queue) |
| levels | none | Error/Warn/Info/Debug |
| fields | free text | typed fields |
| Settings coverage | 0 production lines | 8 events + layout warning |
| privacy | raw media title | hash + length by default |
| permissions | 0644 | 0600 |

### 7.4 Memory/telemetry

- Move gate types to `glance-gate`; keep ~250 lines in `crates/glance-core/src/telemetry.rs`.
- Feature-gate the counting allocator; product uses `malloc_zone_statistics` for a coarse heap row.
- Delete `gpu_driver_bytes` or implement it from `task_vm_info` ledger tags; do not ship a constant.
- Quantize the Memory presentation (0.5 MB / 0.05 % / 2 % bars); split 5 s headline from 30 s breakdown.
- Gate idle window ≥15 s.
- Use `same_values` in `update_telemetry` (or delete both and compare a quantized view).

### 7.5 Identity

One `Identity` resolved at startup from `CFBundleIdentifier` + `GLANCE_DATA_DIR` + build flags:

```rust
struct Identity { bundle_id: Option<String>, origin: Origin, display_name: &'static str,
                  data_root: PathBuf, logs: PathBuf, is_dev: bool }
enum Origin { Production, Dev, Gate, Unbundled }
```

Tray, session log, DataRoot and diagnostics take `&Identity`; no module calls `NSBundle` directly. This fixes `.dev.gate` and makes the data root and the DEV marker agree by construction.

### 7.6 Migration path (shippable at every step)

1. **Diagnostics first (no behavior change).** Add `settings.open`/`pane`/`layout_warn`, `calendar.query`/`query_done`, `battery.snapshot`, `tray.action`. Merge the three writers behind the existing `diag::log` API (keep the signature, make it async). This makes the next steps verifiable from the user's log and gives the clipped-Settings bug a reproduction artifact.
2. **Calendar auth single owner.** Delete the `Refresh` downgrade hole (F2); make `Recheck` status-only; collapse the three Settings hooks into one `SettingsOpened` + one pane event. Headless tests first: one publish per transition, one fetch per open.
3. **Calendar desired week.** Add `DesiredWeek` (absolute anchor + generation) and latest-wins coalescing. Delete `fetch(0)`; add `query_done` generation checks. Headless tests: week +1 survives rechecks; N refreshes → 1 fetch.
4. **Store-change path.** Pick one producer (recommend `PlatformEvent::CalendarStoreChanged` + machine refresh), delete the other; make the existing REG-142 tests exercise the real path. Add `worker_exit` + restart + quit shutdown.
5. **EventKit seam.** `query_week -> WeekPayload`; move status combination to core; fixture tests for events/reminders/DST/empty-store/timeout. This is the largest single test-coverage gain in the area.
6. **Tray/identity/battery polish.** `Identity`, generated icon, autosave name, settings-open gate for Toggle, battery sequence + wake re-read.
7. **Telemetry split.** Move gate models to `glance-gate`; feature-gate counting; quantize the Memory page; extend the gate idle window.
8. **Cargo cleanup.** Remove unused AppKit features; add per-integration features; move `procwatch` out of the Rune git dependency (blocking for #77).

Each step is independently shippable. Steps 1–3 fix the user's observed log anomaly; 4–5 fix the class; 6–8 pay down the maintenance debt.

---

## 8. Cross-area observations

- `crates/glance-macos/src/settings_window.rs:4193, 3420, 1585` — three unconditional Calendar rechecks on open/key/pane; the Settings auditor should treat this as an input to the Settings lifecycle, not a Calendar fix.
- `crates/glance-macos/src/settings_window.rs:3466-3473` — size re-pinned only on first show; a `settings.layout_warn` event is the cheapest way to diagnose the clipped General page (Settings auditor, F8/F10 here).
- `crates/glance-app/src/main.rs:5229-5235` — the gate's 1 s idle-CPU window is shorter than the 5 s telemetry period (gate auditor).
- `crates/glance-app/src/main.rs:4-5` — the counting allocator is a product-wide tax for the Settings page (performance auditor).
- `crates/glance-app/src/main.rs:7231` + `crates/glance-core/src/diag.rs:3` — doc says `~/Library/Logs/Glance.log`, actual is `~/Library/Application Support/Glance/Logs/Glance.log` (docs auditor).
- `scripts/bundle-macos.sh:172-174` — ad-hoc signing is the root cause of the per-update TCC re-grant (release auditor; user-accepted).
- `Cargo.toml:21` + `crates/glance-macos/Cargo.toml:11` — `procwatch` comes from the Rune git checkout; #77 (remove Rune) will break the build unless it is vendored (dependency auditor).
- `crates/glance-core/src/machine.rs:1739-1746` — raw media titles in `Glance.log` (privacy; media auditor).
- `crates/glance-core/src/platform.rs:157-158` + `machine.rs:705` — `CalendarStoreChanged` has no producer (calendar, F3; test-fidelity auditor).
- `crates/glance-core/tests/regression_guards.rs:441-459, 793-821` — REG-056/REG-142 are source-text greps that lock in the three Settings hooks and the worker's coalescer string; they prevent the structural fix (regression-ledger auditor).

---

## 9. Open questions for the user / lead

1. **Identity/signing.** The user accepted ad-hoc signing and a re-grant after every update. Is that still acceptable now that the grant flow is the most-patched code in the app? The alternative (stable self-signed certificate) was in #84's approved design and removed by owner decision. A stable identity would delete a whole class of TCC-state bugs.
2. **Week semantics.** When the notch is left on "next week" across a week boundary, should it keep the *calendar week* (absolute) or follow "next week" relative to the new today? The current code does the latter silently. I recommend absolute.
3. **Calendar freshness policy.** Is one EventKit week query per notch expand acceptable (the REG-142 fix), or should freshness come from the store notification plus a stale flag? The answer determines whether expand stays a network/XPC wake.
4. **Memory page honesty.** Should the GPU row be removed until it can be measured, or implemented from `task_vm_info`? A permanent 0.0 MB row is worse than no row.
5. **Media titles in logs.** Keep t titles (better diagnosis, privacy cost) or hash them by default with an opt-in verbose mode?
6. **Battery on desktop Macs.** The app is a menu-bar utility; on a Mac mini/Studio the battery surface is empty. Confirm that is intentional (it is handled cleanly today).

---

## 10. Coverage table

| File | Lines | Read fully? |
|---|---:|---|
| `crates/glance-core/src/calendar.rs` | 948 | yes |
| `crates/glance-core/src/calendar_worker.rs` | 697 | yes |
| `crates/glance-core/src/telemetry.rs` | 850 | yes |
| `crates/glance-macos/src/calendar.rs` | 841 | yes |
| `crates/glance-macos/src/calendar_auth.rs` | 6 | yes |
| `crates/glance-macos/src/battery.rs` | 397 | yes |
| `crates/glance-macos/src/tray.rs` | 484 | yes |
| `crates/glance-macos/src/tray_icon_mask.rs` | 47 | yes |
| `crates/glance-macos/src/memory.rs` | 475 | yes |
| `crates/glance-macos/src/app_identity.rs` | 19 | yes |
| `crates/glance-macos/src/lib.rs` | 26 | yes |
| `crates/glance-macos/Cargo.toml` | 266 | yes |
| `crates/glance-core/tests/calendar.rs` | 567 | yes |
| `crates/glance-core/tests/calendar_bridge.rs` | 836 | yes |
| `crates/glance-core/tests/calendar_flow.rs` | 869 | yes |
| `crates/glance-core/tests/calendar_labels.rs` | 296 | yes |
| `crates/glance-core/tests/calendar_worker.rs` | 149 | yes |
| `crates/glance-core/tests/battery_bridge.rs` | 665 | yes |
| `crates/glance-core/tests/battery_labels.rs` | 110 | yes |
| `crates/glance-core/tests/telemetry.rs` | 733 | yes |
| `crates/glance-core/tests/diag_log.rs` | 34 | yes |
| `crates/glance-core/tests/tray_and_config_session.rs` | 378 | partial: 1-320 |
| `crates/glance-macos/tests/calendar_live.rs` | 235 | yes |
| `crates/glance-macos/tests/tray_live.rs` | 226 | yes |
| `crates/glance-macos/tests/battery_live.rs` | 83 | yes |
| `crates/glance-macos/tests/battery_parser.rs` | 75 | yes |
| `crates/glance-macos/tests/memory_live.rs` | 67 | yes |

Supporting files read for wiring/context (not owned by this report): `crates/glance-core/src/diag.rs` (80), `crates/glance-app/src/hover_log.rs` (183), `crates/glance-macos/src/settings_window/session_log.rs` (45), `crates/glance-core/src/data_root.rs` (1-280), `crates/glance-core/src/settings.rs` (524-535, 615-645, 700-828, 1000-1299), `crates/glance-macos/src/settings_window.rs` (1430-1549, 1570-1600, 2600-2699, 2974-2994, 3038-3055, 3204-3219, 3400-3435, 3455-3480, 4180-4200), `crates/glance-macos/src/settings_window/telemetry.rs` (whole), `crates/glance-macos/src/settings_window/pages.rs` (1034-1104), `crates/glance-macos/src/settings_window/views.rs` (385-395, 1429-1440), `crates/glance-app/src/main.rs` (1-30, 1220-1430, 1650-1740, 1900-1990, 2050-2130, 3200-3260, 3340-3380, 5190-5260, 7210-7240), `crates/glance-core/src/machine.rs` (660-715, 1380-1420, 1655-1760, 1783-1850, 1878-2058, 2187-2215), `crates/glance-core/src/platform.rs` (74-180, 360-380, 430-445, 700-725), `scripts/bundle-macos.sh` (1-60, 100-175), `docs/regressions.md` (REG-050…REG-056, REG-141…REG-152), `docs/v133-perf-residuals.md` (whole), issue #84 and #86 via `gh`, `procwatch/src/{lib.rs, alloc.rs, gauge.rs}` in the pinned Rune checkout.
