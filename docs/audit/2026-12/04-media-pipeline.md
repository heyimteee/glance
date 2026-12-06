# 04 — Media pipeline audit

Auditor scope: `crates/glance-core/src/{media.rs, media_adapter.rs, media_session.rs, media_clock.rs, media_time.rs}`; `crates/glance-macos/src/{media.rs, media_adapter.rs, media_time.rs, audio_activity.rs, artwork.rs}`; `vendor/mediaremote-adapter/`; media tests in `glance-core`, `glance-macos`, `glance-e2e`; ADRs 0001/0002; media history and issues. Commit: 02629e6.

Evidence labels: **MEASURED** = counted/grepped; **READ** = read the code; **INFERRED** = reasoned from read code; **SPECULATIVE** = plausible, unverified.

---

## 0. Executive summary

The media **domain core** is the best-designed part of Glance: one monotonic `PlaybackClock` with explicit age provenance, a durable bounded artwork store, a pure session FSM, and 186 media tests across 9,110 test lines. The media **integration model** is the weak part: `MediaTrack` is a 16-field *full snapshot* with no field presence, stored twice in untyped source slots plus a selected clone; the clock's "now" is smuggled inside the track; artwork crosses the boundary with no owner; one global `revision` mixes visible content with helper RSS telemetry; two different renderers own two different label timers; and there is no source-health or staleness policy at all. That is why the area has 31 of the ledger's 157 regression rows ("media", "synth", "artwork", compact media) and 18 `fix(media|compact)` commits, while still being the most heavily unit-tested feature in the app. The bugs are not in the math; they are in the data contract between adapters, the model and the two views.

Top 10 findings:

1. **P1** No end-of-track or helper-stop transition: a provider that stops sending while `Playing`, or a helper that ids out, leaves `MediaState` "playing" forever — the compact pill sticks at 100% with a clock clamped to duration (`media_adapter.rs:1261-1266`, `media.rs:838-845`, no end handler).
2. **P1** Artwork is delivered as a bare `DecodedArtwork` and attached to *whatever is selected when it lands*, so a slow cover can attach to the next track or to a native track from the system source (`platform.rs:280-281`, `main.rs:3324-3330`, `media.rs:1232-1243`, `media_adapter.rs:1371-1378`).
3. **P1** The 5 s helper-RSS sample bumps `MediaState::revision`, rebuilding the notch and breaking the "0 presents while compact playing" contract whenever a browser helper is active (`media.rs:838-845`, `media_adapter.rs:1475-1485`, `notch_shell.rs:1017-1025`, `music.rs:664-668`).
4. **P1** Full-snapshot replacement plus fabricated defaults: metadata-only producers set `shuffle=false`, `repeat=Off`, `rate=1.0`, `duration=0`; the model overwrites known values, and a stale native slot suppresses a *playing* system report by bundle id alone (`media.rs:915-930`, `media.rs:1030-1047`, `macos/media.rs:121-143`).
5. **P2** Five "now" bases and six rate clamps: the clock clamps to 4×, the cadence to 8×, the native compact tick to 4×, plus three sample-path clamps; at >4× the label schedule and the clock disagree (`media_clock.rs:56-57`, `media_time.rs:41-56`, `macos/media_time.rs:997`).
6. **P2** Native Apple Music fetches artwork inside the same AppleScript that reads metadata, delaying the first playback snapshot by the cover transfer; and three artwork paths use two decoders, one allowing a 64 MiB transient (`macos/media.rs:824-990`, `macos/artwork.rs:68-79`, `media_adapter.rs:1437` vs core `decode_and_bound_artwork`).
7. **P2** The CoreAudio watcher allocates and takes mutexes on the HAL callback thread and grows a `retired` listener list forever (`audio_activity.rs:277-328`, `405-412`, `521-583`).
8. **P2** Media is dark in the field: zero `diag::log` calls in macOS media code, adapter stderr is `/dev/null`, probe and AppleScript errors are swallowed, and Settings promises a retry the session does not perform (`media_adapter.rs:1032-1033`, `964-968`, `macos/media.rs:752-761`, `settings.rs:687-693`).
9. **P2** "Lazy" is overstated: every notch open/hover emits a now-playing probe that spawns `/usr/bin/perl` plus a watchdog and busy-polls at 50 Hz; any app audio (including Apple Music/Spotify, whose paths are not "system") starts the helper; duplicate data is then discarded by bundle dedupe (`machine.rs:1103`, `2204`, `media_adapter.rs:269-343`, `audio_activity.rs:511-519`, `media.rs:920-930`).
10. **P2** Hand-maintained duplication and dead state: three identity notions (`MediaIdentity`, `PlaybackContent`, bundle dedupe), three spectrum-constant sets, two grace/backoff constant sets, dead `MediaState::accent`, dead `MediaTrack::artwork_key`, dead session `playback`, dead `failed_os`, and a 24-field test snapshot in the shipping binary.

**Single highest-leverage change:** replace the two `Option<MediaTrack>` slots + selected clone + `PendingMeasurement` with one partial, source-owned `MediaSnapshot` (all "unknown" fields are `Option`, never fabricated), one `ContentKey`, a `SourceTable` with per-source health and TTL, and one owner-tagged artwork update; then feed one reducer and one clock. This simultaneously kills findings 1, 2, 4 and half of 10, and makes 3/5 straightforward cleanups. Estimated: ~1,600 lines deleted or collapsed by this change; ~2,900 in the full target (§7.2), with 3 bug classes structurally removed.

---

## 1. Map of the area

### 1.1 Modules and responsibilities

| Module | Lines | Responsibility |
|---|---:|---|
| `glance-core/src/media.rs` | 1,377 | `MediaProvider`/`MediaTrack`/`MediaCommand`, labels, bounded artwork decode (pure `image`), OKLCH accent, elapsed math, `MediaState` (slots, arbitration, clock reconcile, artwork/accent, pause grace, revision) |
| `glance-core/src/media_clock.rs` | 557 | `PlaybackClock`, content key, age provenance, drift/seek tolerances |
| `glance-core/src/media_time.rs` | 599 | Pure native-overlay contract: `MediaTimeFrame`, geometry, style data, synth spec, label widths, next-tick planning |
| `glance-core/src/media_adapter.rs` | 667 | Bounded JSON parsing of adapter lines, `AdapterNowPlaying`, helper status model, artwork-URL policy, bundle→label map |
| `glance-core/src/media_session.rs` | 498 | Pure helper lifecycle FSM (`idle → probing → active → grace → backoff/stopped`) |
| `glance-core/src/media_artwork.rs` (dependency, not in scope) | 332 | `MediaIdentity`, `ArtworkKey`, `ArtworkStore` (current + 2 recent), dedupe, fallback cover |
| `glance-macos/src/media.rs` | 1,345 | Distributed-notification observers, AppleScript worker (`glance-media`), Apple Music/Spotify refresh, `MediaRemote.framework` dlopen for transport, `MediaUpdate` boundary type |
| `glance-macos/src/media_adapter.rs` | 1,583 | Lazy Perl adapter supervisor, health/probe, stream reader, drains, watchdog, helper memory, URL artwork fetch |
| `glance-macos/src/media_time.rs` | 1,740 | AppKit `NSView` with `CATextLayer`/`CALayer`, compact glyph clock, synth `CAKeyframeAnimation`, NSTimer, live probes/stats |
| `glance-macos/src/audio_activity.rs` | 583 | CoreAudio HAL process-output watcher |
| `glance-macos/src/artwork.rs` | 224 | ImageIO thumbnail decode (display-size) with pure fallback |
| `vendor/mediaremote-adapter` | 268 script + binaries | BSD-3 adapter: Perl driver loads framework and calls `adapter_stream/get/send/seek/...` |
| UI projection | 1,016 (`music.rs`) + 1,921 (`notch_shell.rs`) | Rune compact pill/expanded card, native-sink orchestration |
| App wiring | `main.rs` 3285-3348, 3947-4159, 5036-5078 | Sink, overlay install, probes, gate evidence |

Total source in scope: **9,173 lines** (core 3,698, macOS 5,475). MEASURED (`wc -l`).

### 1.2 Pipeline

```
 OS sources                          adapters / processes                    core model (UI thread)                 views
 ─────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────
 Music.app  --distributed notif-->  DistributedObserver (block)  ─┐
 Spotify    --distributed notif-->  DistributedObserver (block)  ─┤
                                    glance-media worker (thread)  │
                                      NSAppleScript refresh        │
                                      inline cover decode          │
                                    MediaRemoteAdapter (perl)      │
                                      `stream --no-diff            │
                                       --debounce=250 --micros`    │
                                      reader thread: bounded line  │
                                      JSON parse (+inline decode)  │
                                      supervisor thread            │
 CoreAudio HAL --property events--> AudioActivityMonitor ─────────┤
 notch open/hover ────────────────> probe `get` (perl) ───────────┤
                                                                    │
                                      MediaUpdate::{Playback,      │
                                        Cleared, Artwork,          │
                                        HelperStatus}              │
                                                                    ▼
                                                    main.rs sink → overlay.update
                                                    PlatformEvent::MediaPlaybackUpdated / Observed /
                                                      SourceCleared / ArtworkUpdated / HelperStatusChanged
                                                                    │
                                                                    ▼
                                                    MediaState (two slots + selected + clock +
                                                      pending measurement + artwork + fallback +
                                                      helper_info + revision + pause grace)
                                                      └─ select_source() → reconcile_selection()
                                                                    │
                                      ┌─────────────────────────────┴───────────────────────────┐
                                      ▼                                                         ▼
                          Rune notch (glance-ui)                                  Native overlay (glance-macos)
                          MusicLiveVisuals (Live/LiveText)                        NSView + CATextLayer/CALayer
                          compact_pill_view / expanded_player_view                one-shot NSTimer (compact) +
                          Rune wake 1 Hz while expanded playing                   window-server CAKeyframeAnimation
```

### 1.3 Threads and processes

| Thread/process | Created by | Work | Blocks on |
|---|---|---|---|
| Main/UI | app | Rune build/draw, AppKit, `MediaState` mutations, native overlay apply, compact NSTimer callback | run loop |
| `glance-media` | `enqueue_worker` (`macos/media.rs:483-511`) | AppleScript queries/commands, native artwork decode, Spotify URL fetch kickoff | `mpsc::recv` |
| `glance-media-adapter` | `SystemMediaSupervisor::ensure_thread` (`media_adapter.rs:640-666`) | session loop, health check, one-shot `get`, stream process management, memory sample | `mpsc::recv_timeout` |
| `glance-media-adapter-reader` | per helper start (`media_adapter.rs:1071-1089`) | blocking line read, `parse_adapter_line_at` (incl. inline artwork decode), send | pipe read |
| `glance-media-probe-drain` ×2 | per one-shot `get`/health check (`media_adapter.rs:345-370`) | drain stdout/stderr, cap retention | pipe read |
| `/usr/bin/perl mediaremote-adapter.pl stream` | helper start | framework load + MediaRemote stream | — |
| `/usr/bin/perl -e <watchdog>` | every adapter/probe process | parent-death kill | sleep(0.5) |
| CoreAudio HAL thread(s) | CoreAudio | `process_list_changed` / `process_output_changed` → recompute | — |
| URLSession queue | Foundation | artwork URL completion + ImageIO decode | network |
| `tx.clock` time base | Rune runtime | used by all `MediaState` anchors and `PollTimers` | — |
| `Instant::now` time base | adapter reader, native compact tick, helper timers | receipt/capture and local label advance | — |
| adapter wall epoch | MediaRemote payload `timestamp` | measurement age | — |

### 1.4 Push vs poll

| Signal | Mechanism | Cadence |
|---|---|---|
| Native Music/Spotify metadata/state | `NSDistributedNotificationCenter` push | per provider notification |
| Native refresh/artwork | AppleScript on worker | per notification, per command, startup probe |
| Browser/system track | Perl stream JSON lines (`--no-diff`, debounce 250 ms) | per metadata change, ≥250 ms apart |
| Start trigger | CoreAudio process-object push; sustained 500 ms | event-driven |
| Recovery on notch open/hover | one-shot `get` probe (≤1.5 s budget) | per open, throttle 1 s |
| Position/progress | `PlaybackClock` deadline math | no polling; read on demand |
| Compact label | native one-shot `NSTimer` self-rearmed | one wake per displayed second |
| Expanded label | Rune `tx.wake_at` at next boundary; `poll` returns false so no present | one UI wake per displayed second |
| Compact synth | Core Animation keyframes in WindowServer | 1.15–1.9 s loops, no app wakes |
| Rune intro burst | `tx.live_only()` uniforms | 30 Hz for ≤1.8 s |
| Helper memory | `sample_helper_memory` timer in session loop | 5 s while active |
| One-shot adapter wait | `try_wait` poll | 20 ms (50 Hz) for the process lifetime |
| Idle/dormant | nothing | 0 |

### 1.5 The two "media time" files: duplication or split?

Verdict: **a clean layering split with three small duplications, not duplicated modules.** MEASURED:

- Core `media_time.rs` has 39 public items; macOS `media_time.rs` has 16 public functions/types + one `imp` module. Shared public *type* names: **0**. macOS imports 11 names from core (`MediaTimeFrame`, `CompactSynth`, styles, geometry, `next_compact_tick`, …).
- The macOS file is 1,740 lines because 435 of them (25%) are diagnostics/live-test infrastructure: `MediaTimeOverlayStats` (16 fields) + atomics (`75-202`, 128 lines), live-test seam functions + `test_window` (`1395-1630`, ~235 lines), unit tests (`1669-1740`, 72 lines). Another ~190 lines are the pre-rendered glyph clock (`256-290`, `1008-1117`, `1163-1207`), which exists to satisfy "no Rune wake".
- The genuine duplication is three value tables: the SF Pro em advances `0.664/0.334/0.618` are written in core `media_time.rs:380-391` and again in macOS `media_time.rs:614-616`; the rate clamp is `0.1..4.0` in `media_clock.rs:56-57` and `0.1..8.0` in `media_time.rs:41-43` and `0.1..4.0` in `macos/media_time.rs:997`; the 9.0/9.5 pt label sizes exist as core defaults, theme values, and native defaults.

So: **not duplication; three copies of a few constants, and a renderer file carrying half a feature's test harness.** The split is directionally right. The problem is that the *contract* (what a frame means) is duplicated in the sense that the frame is built from three different truths (clock, track, native free-run), not that the module is rewritten.

`media_adapter.rs` is split the same way: core = parsing + bounded models + helper status (667), macOS = process/lifecycle/OS integration (1,583). That is a good split. The duplication is timing policy: `MEDIA_SESSION_{PAUSE,IDLE}_GRACE`, `..._BACKOFF_BASE`, `..._MAX_HEALTH_ATTEMPTS` in `media_session.rs:12-19` vs `HELPER_{PAUSE,IDLE}_GRACE`, `..._BACKOFF_BASE`, `..._MAX_HEALTH_ATTEMPTS`, plus sustained/probe/confirm/memory in `macos/media_adapter.rs:39-63`. Eight values must agree; `apply_session_effects` ignores the `ArmGrace.delay` the pure session computed and re-derives it from `HelperTimings` (`media_adapter.rs:1284-1291`), so the FSM's public effect type lies about who owns timing.

`media.rs` is also a split (domain vs OS providers) but has four production `MediaTrack` constructors (`media_adapter.rs:392`, `macos/media.rs:121`, `943`, `1073`), each of which votes on 16 fields.

---

## 2. Findings

### 04-F1 — A playing session has no end: no end-of-track, no helper-stop demotion, so the pill can stay "playing" forever

**Severity: P1**

**Evidence (READ, MEASURED).**
- `run_helper_session_loop` stops the helper after the idle/pause grace and explicitly emits no `Cleared`; the comment says the last track/cover stay retained (`media_adapter.rs:1261-1266`).
- The helper status event reaches `MediaState` only through `on_helper_status`, which stores `helper_info` and bumps `revision`; it does not touch the selected track or the clock (`media.rs:838-845`).
- There is no end-of-track state anywhere: `grep -i "track end|ended|finished"` over core/macOS media returns only adapter-stream EOF (`media_adapter.rs:1199-1201`) and doc comments. `PlaybackClock::elapsed_at` clamps at duration (`media_clock.rs:545-556`).
- Selection/`media_active` changes only on media events and timers (`machine.rs:1665-1772`, `1797-1832`); the only media timer is the 5 s pause grace, armed only for `Paused` (`media.rs:1139-1157`).
- A second trigger: `on_transport(PlayPause)` on a retained `MediaRemote` track flips optimistic state to `Playing`, re-selects it, and wakes the pill (`media.rs:1275-1288`, `machine.rs:1758-1772`); if the browser session is gone, the command has no ack/failure/timeout and nothing corrects it.

**Bug class:** "stuck progress / pill never leaves / media shows playing after it ended". History in this class: REG-001 (compact elapsed froze), REG-006 (fabricated 0:00), REG-011 (looks like missing media but policy hid it), REG-096 (probe overlapped CPU measurement). The exact end-of-track case has not been ledgered yet.

**Root design cause:** two independent state machines — `MediaSession` (process lifecycle) and `MediaState` (truth) — with no channel. Session outcomes (`GraceElapsed`, `NoTrackTimeout`, `HelperExited`, `Unavailable`) never become a media event. The model has no notion of sample age, source health, or "ended".

**Blast radius:** compact pill permanence, expanded card time, full-screen auto-hide (`now_playing_bundle_id` still valid), battery/CPU (1 Hz native timer forever), deep-dormant reclaim (a "playing" pill prevents the ordinary dormant path), memory (helper may stop, but cover/track retained). A user reading "playing" at 100% for hours is a trust bug.

**Target design:** `SourceHealth` in the model (`Live`, `Starting`, `Idle`, `Unavailable(reason)`), and `MediaSnapshot` carries `observed_at`. A selected source whose last `Playing` sample is older than `max(2× duration, 60 s)` *and* whose helper/audio source reports idle becomes `Ended`; the reducer emits `Effect::DemoteToPaused`/`Effect::ClearIfStale`, cancels the pill via the normal `media_active=false` path, and retains the track/cover as "last played" with an explicit `stale` flag. An end-of-track deadline can be scheduled at `anchor + (duration - position)/rate` so the UI stops at the right instant without a provider event.

**Estimated effect:** removes the entire "stuck at 100%" class; one new `Ended` state, ~80 lines in the reducer + tests; deletes the special cases spread across `media_active`, pause grace and helper retention (~100 lines net zero/small). Migration risk: medium — needs a policy decision about how long a stale last track remains visible (see §9).

**Verification:** feed `Playing` at 0:10 of a 10 s track with no further events and a helper `Idle` after 8 s → model must report `Ended`/not-playing, pill must leave CompactPill, clock must stop, `MediaState::is_playing()` must be false. Add a live browser test where the video ends on its final frame and assert the pill is gone within the grace.

---

### 04-F2 — Artwork has no owner at the boundary; a late cover is attached to whatever is playing now

**Severity: P1**

**Evidence (READ).**
- The boundary type carries no identity: `MediaUpdate::Artwork(DecodedArtwork)` (`macos/media.rs:48-52`). The platform event likewise: `MediaArtworkUpdated(DecodedArtwork)` (`platform.rs:280-281`).
- `on_artwork_decoded` derives the identity from `self.track` at *arrival* (`media.rs:1232-1243`) and stores the bytes under it.
- URL artwork checks only the supervisor's notion of current identity (`media_adapter.rs:1371-1378`), which is set on every `deliver_snapshot` (`1355-1356`) *before* the machine may reject the snapshot as a native duplicate (`media.rs:920-930`). So a system-source cover can be attached to a native track.
- Native Apple Music fetches and delivers artwork on the worker after the playback event (`macos/media.rs:966-990`); a track change during the AppleScript/cover transfer leaves the old cover in flight.
- `ArtworkDeliveryDedupe` is keyed by `(identity, fingerprint)` (`media_artwork.rs:27-55`), which prevents resends but not mis-attachment.

**Bug class:** "wrong cover / old cover flashes on the new song / browser cover appears on Apple Music". History: REG-120 (dedupe lost covers on same-album tracks), REG-139 (metadata-only snapshot erased cover), REG-126 (URL fetch blocked playback), #37 P1. The *ownership* race is unledgered.

**Root design cause:** the artwork pipeline was designed as "decode → send pixels"; identity was added only inside the dedupe, not to the message. The store's key is computed at the consumer from ambient state.

**Blast radius:** user-visible wrong art in both compact and expanded; `ArtworkStore` can retain the wrong cover as "current" until the next real cover arrives; accent (dead today) would also be wrong; `sync_artwork_pixels` uploads it to the one shared GPU texture.

**Target design:** `ArtworkUpdate { owner: ContentKey, key: ArtworkKey, decoded: DecodedArtwork, observed_at }`. The reducer drops it unless `owner == selected.key`. The adapter/supervisor sends the owner it captured with; `MediaState` no longer infers identity.

**Estimated effect:** ~20 lines to add the field and check; deletes the "supervisor current identity" lock/state (`Shared::current`, `set_current_identity`, `is_current_identity`, `ArtworkState.current`, ~40 lines); removes an entire race class. Low migration risk (mechanical; all producers already have the identity). Verification: dispatch artwork for A after selecting B → `has_artwork()==false` / B's cover unchanged; keep an integration test with a delayed cover.

---

### 04-F3 — Helper telemetry invalidates the media view: a 5 s RSS sample rebuilds the notch and breaks the zero-present compact contract

**Severity: P1**

**Evidence (READ, MEASURED).**
- `Shared::set_status` sends `MediaHelperStatus(info)` whenever the struct differs (`media_adapter.rs:466-481`); the active status includes `memory_bytes`.
- `sample_helper_memory` publishes `MediaHelperInfo::active(bytes)` after the first snapshot and every `memory_refresh` = 5 s (`media_adapter.rs:46`, `1475-1485`, `1222-1230`).
- `main.rs` dispatches `MediaHelperStatusChanged` (`3332-3337`); `MediaState::on_helper_status` bumps `revision` (`media.rs:838-845`).
- `NotchShellState::update` rebuilds when the media revision changed (`notch_shell.rs:1017-1025`); `expanded_player_view` is memoized on `media.revision()` (`music.rs:664-668`).
- The certified compact stage uses a synthetic track with the helper idle; the gate only counts Rune surface presents/wakes (`main.rs:5036-5078`, `verify-release-gate.sh:627-680`). With a real browser helper active, each changed footprint sample forces a Rune frame. During compact playing that is a present at ~0.2 Hz, not 0.

**Bug class:** "certified optimization does not hold in real use", plus needless full-tree rebuilds. No regression row yet because the gate configuration cannot see it.

**Root design cause:** one `revision` counter serves three unrelated audiences: visible track/artwork, helper diagnostics (Settings only), and internal state (accent). `MediaState` also owns `helper_info`, duplicating the supervisor's authoritative `Mutex<MediaHelperInfo>`.

**Blast radius:** CPU/battery and dropped-frame risk while a browser plays; expanded memo rebuild allocates the whole player tree every sample; misleading performance evidence.

**Target design:** split `view_revision` (labels/track/artwork/clock identity) from `diagnostics_revision` (helper status). Move `helper_info` out of `MediaState` into a `SourceHealth` table that the notch does not consume. Settings reads the supervisor status directly (already synced). The reducer only bumps `view_revision` when the *projected view* changes.

**Estimated effect:** removes ~1 Rune frame/5 s per active helper (MEASURED cadence × 0.2 Hz); deletes `MediaState::helper_info`, `on_helper_status`, one revision-bump site and the `MediaState` clone of helper data (~30 lines). Zero behavior risk. Verification: with a fake helper status stream, assert `view_revision` unchanged and zero Rune presents over 10 s in compact/expanded while playing.

---

### 04-F4 — `MediaTrack` is a full snapshot with fabricated defaults; a stale native slot suppresses live system truth

**Severity: P1**

**Evidence (READ).**
- 16 fields, no presence per field (`media.rs:176-208`). `position_known` is a bool alongside `position_secs`; `playback_rate` defaults to 1.0; `shuffle`/`repeat` default false/Off; `duration_secs` 0 means unknown.
- Four production constructors: adapter (`media_adapter.rs:392-417`), distributed notification (`macos/media.rs:121-142`), Apple Music refresh (`943-964`), Spotify refresh (`1073-1094`). The adapter knows shuffle/repeat/rate; the AppleScript refresh knows shuffle/repeat but hardcodes rate 1.0; the distributed-notification parser knows neither and defaults both.
- `on_playback_updated` stores the whole `next` in a slot, then `reconcile_selection` clones the selected track and re-observes the clock with all fields (`media.rs:915-944`, `1049-1118`). A metadata-only notification with `shuffle=false` overwrites a known `shuffle=true`.
- `same_visible_track` treats every replaced field as visible, so the revert also repaints (`media.rs:1163-1176`).
- System dedupe is by bundle id only, against *any* existing native slot, with no liveness/TTL: a paused (or stale) native Apple Music object causes every system Apple Music report — including a genuinely playing one — to be dropped (`media.rs:920-930`). The test codifies this: `media_source_arbitration.rs:209-226`.
- Arbitration is a fixed precedence with no recency: `playing native > playing system > paused native > paused system` (`media.rs:1030-1047`). After a YouTube pause with a paused Music session, the notch switches to Music.

**Bug class:** lossy merge, stale source, wrong source/state. History: REG-002 (provider switch reset), REG-003 (age semantics), REG-121 (`position_known` fabricated), REG-128 (disable left stale card), REG-139 (metadata-only erased art). The shuffle/repeat/liveness variants are new.

**Root design cause:** the codebase treats "a snapshot" as "the complete truth from a provider". All providers are lossy; the consumer has no way to distinguish "provider says false" from "provider cannot say". The two slots plus selected clone add a third copy of the same lossy object.

**Blast radius:** every media surface; transport buttons that revert; source flapping; a live browser track hidden behind a dead native object; clock re-anchors on fabricated durations/rates.

**Target design:** `MediaSnapshot` with `Option<T>` for `duration`, `position`, `rate`, `shuffle`, `repeat`, `album`, `artwork`, and a `fields_seen` set or simply "only overwrite Some". Merge per source; never fabricate. Replace the native/system slots with a `SourceTable` keyed by `SourceKey::{Native(AppleMusic), System(bundle)}` so Apple Music native and system Apple Music are *one logical source* with two inputs; coalesce at ingest, not at select. Rank by `(state, last_observed)`; add a TTL.

**Estimated effect:** removes the duplicate 10-line dedupe in `on_playback_updated`/`on_playback_observed`, the `source_slot` enum mapping, and two of the three track copies (~150-200 lines). Fixes the shuffle/repeat class structurally. Migration: medium; wire format at the macOS boundary changes (keep `From<MediaTrack>` during migration).

**Verification:** metadata-only notification after a known shuffle=true must keep true; paused-native + playing-system report must select system; 60 s old native sample must not outrank a live system sample; next/prev on Spotify must not flip repeat to Off.

---

### 04-F5 — Five "now" bases, six rate clamps, three cadences: the label and the clock disagree at the edges

**Severity: P2**

**Evidence (READ, MEASURED).**
- Time bases: the app clock `tx.clock()` (`main.rs:3300`, `3312`), `std::time::Instant::now()` in the adapter reader (`media_adapter.rs:1493`), the adapter's wall epoch (`media_adapter.rs:1343-1347`), `std::time::Instant` in the compact tick (`macos/media_time.rs:992-998`), and Rune's clock again in `compact_tick` base seeding (`946`). The compact tick advances from its own `(elapsed, Instant)` base, not from `PlaybackClock`.
- Rate clamps: 0.1..4.0 in `media.rs:235-238`, `media.rs:642-646`, `media_adapter.rs:350-354`, `media_clock.rs:526-535`; 0.1..8.0 in `media_time.rs:41-56`; 0.1..4.0 again in `macos/media_time.rs:997`.
- `MediaTimeFrame::at` takes `elapsed/progress` from the clock but `playing` and `playback_rate` from the track (`media_time.rs:461-512`); the native compact tick uses the frame's rate (`macos/media_time.rs:997`).
- At 5× playback the clock advances at 4× (`effective_rate`) but `next_update_due` schedules at 1/5 s; the tick recomputes from a 4× base. At 0.1×–4× the two agree; above 4× they cannot.

**Bug class:** wrong progress/label rate, especially podcasts/video speed. History: REG-009 (rate/seek/rollover), REG-122 (rate-aware cadence). The >4× divergence is unledgered.

**Root design cause:** rate is a value copied into three components instead of one policy. The frame mixes clock truth (elapsed) with snapshot truth (playing/rate). The native tick is a second mini-clock.

**Blast radius:** label drift at high rates, double/absent wakes, seek preview mismatch; the "within one displayed second" acceptance criterion silently fails above 4×.

**Target design:** one `clamp_rate` used by the clock, the projector and the tick; one `MediaFrame { anchor_elapsed, anchor_at, rate, playing, duration }` from the clock only; both renderers compute `elapsed(now)` with the same function; the native tick re-reads `now` against the frame anchor rather than keeping an independent base. Set the supported range once, e.g. 0.1..8.0, and test 0.1/0.5/1/2/4/8.

**Estimated effect:** deletes four clamp copies and one time base (~40 lines); removes a class of drift bugs. Low risk. Verification: property test for rates {0.1,0.25,0.5,1,2,4,8} that `frame.elapsed(now)` matches the clock and that the next deadline changes the displayed second exactly once.

---

### 04-F6 — Native Apple Music blocks its first snapshot on artwork; three artwork paths use two decoders with very different memory peaks

**Severity: P2**

**Evidence (READ, MEASURED).**
- `refresh_apple_music` runs one AppleScript that reads metadata **and** `data of artwork 1 of current track` (`macos/media.rs:824-866`), then sinks playback only after the script returns (`966-972`) and only then decodes the bytes (`974-990`). A large cover delays title/artist/position.
- Spotify sends playback first and fetches the URL asynchronously (`macos/media.rs:1098-1126`); the adapter also sends playback first (`media_adapter.rs:1358-1366`). Three inconsistent adapter contracts.
- Decoders: native AppleScript and inline adapter `artworkData` use the pure `image` decoder (`macos/media.rs:157`, `media_adapter.rs:520-535`); URL artwork uses ImageIO (`media_adapter.rs:1437` → `macos/artwork.rs:68-79`). The pure decoder allows a 4096² source and 64 MiB working alloc (`media.rs:37-46`, `400-416`); ImageIO downsamples during decode.
- Inline artwork in the adapter is decoded on the *reader* thread before the snapshot is forwarded (`media_adapter.rs:1487-1500`), so a cover also delays the next metadata line.

**Bug class:** slow first recognition / memory spikes on large covers. History: REG-023 (decompression bomb), REG-126 (URL blocking), `98fd490` (ImageIO decode at display size). The native-artwork-before-metadata path is unledgered.

**Root design cause:** each adapter invents its own delivery order and decode path; there is no `ArtworkRef`/`ArtworkDecoder` seam. The pure decoder is a fallback that silently became a primary path.

**Blast radius:** first-snapshot latency, startup/high-water footprint, worst-case 64 MiB transient per cover, inconsistent image quality.

**Target design:** adapters always deliver metadata first; artwork is an `ArtworkRef { owner, source: Bytes|Url }` resolved by one `ArtworkPipeline` that uses ImageIO on macOS, with the pure decoder as a test/fallback. Delete the direct `decode_and_bound_artwork` calls from both adapters.

**Estimated effect:** first Apple Music snapshot ~50-300 ms faster on large covers (estimate); removes the 64 MiB pure-decode path from production (keeps it for tests/headless); ~60 lines moved. Medium risk: AppleScript script shape must split metadata from artwork (two scripts or a second call after metadata).

**Verification:** live AppleScript test with a 3000×3000 cover: playback event observed before artwork; peak footprint bounded; adapter `get` with a 2 MiB inline cover still meets 1.5 s.

---

### 04-F7 — The CoreAudio watcher does real-time-unsafe work on the HAL callback thread, and leaks retired listener contexts

**Severity: P2**

**Evidence (READ).**
- `process_list_changed` calls `process_object_list()` (allocates a `Vec<u32>`) and `install_process_listeners` (locks two mutexes, may call `AudioObjectAddPropertyListener`) on the CoreAudio callback thread (`audio_activity.rs:521-537`, `277-328`).
- `recompute_active` allocates a new process list and calls `process_path` per object, which allocates a 4 KB `Vec` and a `String` (`405-412`, `499-509`).
- `retired` only ever gets pushed; it is cleared on `Drop` (`123`, `293-312`, `246-270`). A long session with many audio processes grows it without bound.
- `process_is_audible` calls `proc_pidpath` (syscall/VM walk) per audible process per event.

**Bug class:** audio glitch risk on a real-time HAL thread, unbounded small-object growth, slow teardown. History: none ledgered; this is latent.

**Root design cause:** the watcher combines OS event handling, JSON-side policy, and allocation-heavy path inspection in one callback module; there is no "callback posts a cheap token to a worker" boundary.

**Blast radius:** rare audio glitches while media events fire; tens of KB/day leak (estimate: ~200 B/context, 20 apps/day → trivial; contexts are Arc + sink, not huge, but unbounded is still wrong); CPU on every HAL event.

**Target design:** callbacks do only `tx.try_send(ProcessListChanged)` (or set an atomic flag + wake a worker); all HAL queries/allocations/listener registration happen on the worker. Prune `retired` with a generation/epoch after a grace, or use an `ArcSwap`/epoch scheme.

**Estimated effect:** removes all allocation/mutex work from the RT thread; bounds retired state; ~80 lines restructured. Low/medium risk (listener identity semantics).

**Verification:** a unit test of the worker decision function with a fake `Hal` trait; a live afplay test that the callback only sends; Instruments/`sample` shows no allocations on the HAL thread; `retired.len()` bounded under churn.

---

### 04-F8 — Media is nearly undiagnosable in the field

**Severity: P2**

**Evidence (READ, MEASURED).**
- `diag::log` count in `glance-macos/src`: **0**; in media core: only `log_media_selection` (4 call sites in one function, `machine.rs:1722-1752`). MEASURED by `grep`.
- The media selection line includes title, source label, state, active, phase, pill, fullscreen_hidden — good for "why no pill" (REG-011) but no `track_id`, position, rate, clock anchor, artwork key, helper status or adapter event.
- Adapter stream stderr is `/dev/null` (`media_adapter.rs:1032-1033`); probe errors are discarded (`964-968`); `refresh_active_now_playing` failures are silent (`989-991`); AppleScript `executeAndReturnError:` passes `err_out = null` and drops the error (`macos/media.rs:752-761`); `fetch_artwork_url_async` failures are silent.
- `failed_os` is written and cleared but never read (`media_adapter.rs:460`, `490-501`, `1567`) — the "fail closed for the current macOS version" claim is not implemented.
- Settings says "Glance retries when audio starts again" for `Unavailable` (`settings.rs:687-693`), but `MediaSession` fails closed and ignores `AudioSustained` (`media_session.rs:398-414`, `458-489`; test `health_failures_retry_with_exponential_backoff_then_fail_closed`).
- Panics in AppKit media callbacks are contained but printed to stderr (`objc_guard.rs:33-38`), not `Glance.log`.

**Bug class:** every user report ("wrong song", "stuck at 2:15", "no artwork", "browser media gone") is inferred from one transition line or nothing. History: REG-011 was only diagnosable after `fullscreen_hidden` was added; REG-096 was a measurement artifact; #82's hover symptom looked unrelated to media.

**Root design cause:** diagnostics were added per regression at the *selection* layer only; the adapters and native overlay have no trace surface, and there is no bounded event ring.

**Blast radius:** support cost, inability to distinguish TCC denial vs adapter failure vs no track; gate evidence is rich but only in-process under env vars.

**Target design:** a bounded `MediaTrace` ring (e.g. 256 entries) in core, covering: source, snapshot key, state, position/rate/known, age provenance, selected/rejected + reason, helper status transitions, adapter parse drops/oversized/artwork failures (rate-limited), native overlay install/accept/hide, tick anchors. One `Copy media diagnostics` button in Settings. Log one line per helper transition and per selection rejection. Surface `MediaTimeOverlayStats` in Settings (already cheap atomics).

**Estimated effect:** ~150 lines; makes all three bug-report classes answerable. No product behavior change. Verification: reproduce each scenario and assert the ring contains the expected records; a "diagnose media" QA script.

---

### 04-F9 — "Lazy" helper: every notch open probes with a subprocess, any app audio starts it, and the probe busy-polls

**Severity: P2**

**Evidence (READ).**
- `ProbeMediaNowPlaying` is emitted on parked-cursor re-arm (`machine.rs:1094-1104`) and on every pointer entry/expand (`2204`). The supervisor handles it by running a one-shot `get` (`media_adapter.rs:935-969`) with a 1.5 s budget.
- `probe_now_playing_with_timeout` spawns `/usr/bin/perl` + a watchdog; `run_with_timeout` polls `try_wait` every 20 ms (`media_adapter.rs:313-342`), i.e. up to 75 wakeups per probe, plus 2 drain threads.
- `is_system_process` excludes `/System/Library`, `/System/Volumes`, `/usr/libexec`, `/usr/sbin`, `/sbin`, `/Library/Apple/System` only (`audio_activity.rs:511-519`). Apple Music (`/System/Applications/...`) and Spotify (`/Applications/...`) are "non-system" by this rule, so their audio starts the helper even though `MediaState` then discards the system copy by bundle dedupe (`media.rs:920-930`).
- The helper holds a 30 s pause grace for any loaded track (`media_session.rs:12-13`) and its RSS is sampled every 5 s.
- Probe throttle is 1 s (`media_adapter.rs:60`, `503-513`), so repeated hovers/openings can spawn a `get` every second.

**Bug class:** unnecessary processes/CPU and misleading "zero cost at idle" claims; contention with the 1.5 s recognition budget when a probe runs during the 500 ms sustained window.

**Root design cause:** source selection lives in `MediaState`, but trigger policy lives in `AudioActivityMonitor` + `MediaSession`; neither knows whether a native source already owns the notch. The probe is treated as "recover a missed start" but is emitted unconditionally.

**Blast radius:** CPU/memory spikes on hover, helper RSS while Music/Spotify play, probe latency on open, extra failure surface.

**Target design:** model-aware trigger: only probe/start when the selected source is `None`/stale or a non-native source is plausible; pass `has_live_native_source` into the supervisor (a `SourcePolicy`), or let the reducer request a probe. Use `wait_timeout`/pidfd instead of 20 ms polling. Throttle by selected-source change, not 1 s.

**Estimated effect:** with native Music/Spotify playing, zero helper processes and zero probes on hover (currently up to 1/s); with browser media, one probe per transition instead of per open. Saves a 20-25 MB helper and ~50 wakeups/probe. Medium risk: a missed edge could delay browser media; keep the probe on the first open after idle.

**Verification:** inject a native playing source and hover 10 times → zero `get` process starts (stub adapter count); browser playing + helper idle + open → one `get`; measure probe CPU.

---

### 04-F10 — One `revision` for everything, and `MediaTrack`'s "now" is an in-band float that defaults to 0

**Severity: P2**

**Evidence (READ).**
- `revision` is bumped in 12 places (`media.rs:843, 906, 1025, 1075, 1206, 1242, 1287, 1295, 1303, 1318, 1325, 1329`) for: helper status, scene setup, clear, visible change, universal toggle, artwork, transport state/seek/shuffle/repeat. The UI uses it as a full-tree rebuild key (`notch_shell.rs:1017-1025`) and as the music memo key (`music.rs:664-668`).
- `position_timestamp_secs` is the *only* receipt instant; `MediaPlaybackObserved` carries no `now`, so `reconcile_selection` uses the value inside the track as the clock instant (`media.rs:1117`). `MediaPlaybackUpdated` relies on the producer having called `receipt_at` (`media.rs:229-252`); a producer that constructs a track with `0.0` (the serde/default value) anchors at app-time 0, which clamps every track to its end. `main.rs:3300-3314` and tests set it manually; nothing enforces it.
- `same_visible_track` compares exact `f64` duration/rate (`media.rs:1170-1173`), so a float jitter in `durationMicros` counts as a visible change and repaints.

**Bug class:** "repaint for invisible state" and "clock jumps to end on a new adapter". History: REG-125 (position-only repaint) fixed the known case; the general revision problem and the in-band timestamp trap remain. This is a latent class for the next source added (browser extension).

**Root design cause:** the model's output (a view) is not typed; a scalar revision stands in for a diff. Time is data, not an event parameter.

**Blast radius:** performance (rebuilds), correctness for any new source, test brittleness.

**Target design:** events carry `at: Monotonic` (`MediaEvent::Snapshot { snapshot, at }`); remove `position_timestamp_secs` from the snapshot. Per-source `revision` + a `ViewDelta` (or hash of the projected view) drives rebuilds; helper diagnostics get their own revision.

**Estimated effect:** deletes `position_timestamp_secs` (21 non-test references), `PendingMeasurement`, and 7 of 12 bump sites (~120 lines); prevents a whole class of future-source bugs. Medium migration risk (all producers/tests).

**Verification:** a new fake source that omits any timestamp must still anchor at the receipt `at` passed by the harness; changing only helper RSS must not change `view_revision`; duration float jitter within tolerance must not rebuild.

---

### 04-F11 — Identity is defined three times, and artwork identity is not the clock's identity

**Severity: P2**

**Evidence (READ).**
- `MediaIdentity` = provider + normalized source bundle + title/artist (or album/track_id when both empty) (`media_artwork.rs:72-93`).
- `PlaybackContent` = normalized title/artist + album-if-both + duration-within-2 s (`media_clock.rs:65-129`).
- Bundle-id dedupe = case-insensitive native/system source match (`media.rs:920-930`).
- Consequences: two recordings with the same title/artist but different album are the *same* artwork identity (old cover sticks) but *different* clock content; the same song moving provider is the same clock content but a *different* artwork identity (cover clears/flickers); unknown system sources with no bundle collapse to one identity.
- `MediaTrack::artwork_key` is written by all four producers and **never read** (MEASURED: `grep '\.artwork_key'` outside tests returns nothing).

**Bug class:** wrong cover on a same-title/artist recording; cover blink on native↔system handoff; duplicated normalization. No ledger row for the handoff blink.

**Root design cause:** each consumer invented the identity it needed; no single `ContentKey` owns both "same song" and "same cover" semantics.

**Blast radius:** artwork store, dedupe, synth seed (uses `track_id`), clock, source coalescing.

**Target design:** one `ContentKey { normalized title, artist, album_if_present, duration_s }` with explicit `matches()`; artwork owner uses the same key (artwork may be shared across sources when the key matches); delete `MediaIdentity`, `PlaybackContent`, `artwork_key`.

**Estimated effect:** ~150 lines collapsed; fixes both cover cases. Medium risk (behavioral changes in matching); property tests for the matrix (same title/different album, missing duration, provider switch).

---

### 04-F12 — Transport state is optimistic with no failure path; shuffle/repeat are broken for system media and revert for native

**Severity: P2**

**Evidence (READ).**
- `on_transport` mutates the track/clock optimistically, then re-arbitrates and emits `SendMediaCommand` (`media.rs:1262-1344`). There is no command id, ack, timeout or failure event.
- MediaRemote transport always sends literal `3` for both shuffle and repeat and never reads the current mode (`macos/media.rs:277-288`); the code comment says `3 = All`, which is at best true for repeat, not shuffle. Browser shuffle/repeat can never cycle.
- The adapter parser hardcodes `shuffle: false`, `repeat: Off` (`media_adapter.rs:407-408`); native notification parsing has no shuffle/repeat fields and defaults them (`macos/media.rs:121-142`); a full replacement wipes the AppleScript-refreshed values.
- The UI cycles Off→All→One for all providers (`music.rs:904-916`), so it can display a state the provider cannot hold.

**Bug class:** buttons that lie / state reversion. History: REG-125 (repaint), no transport regression row. This is a user-visible functional bug.

**Root design cause:** capabilities and current transport state are not modeled; `MediaCommand` is assumed to always succeed; `MediaTrack` has no `capabilities`.

**Blast radius:** expanded player controls; clock re-anchors after optimistic pause if the command fails; no feedback to the user.

**Target design:** `Capabilities { seek, next, previous, shuffle: Option<bool>, repeat: Option<RepeatMode>, rate: Option<f64> }` per source; `MediaCommand` returns `CommandOutcome` via a one-shot `PendingCommand { id, deadline }`; optimistic state rolls back on timeout. For MediaRemote, read the current shuffle/repeat from the snapshot (if exposed) and send the *next* mode, or hide the controls when unsupported.

**Estimated effect:** ~100 lines; removes a lying-UI class. Low risk for native (AppleScript already reads the values); medium for MediaRemote (the adapter doesn't expose shuffle/repeat today — hide or read via `get`).

**Verification:** click shuffle twice on a browser track → state cycles or the control is hidden; command failure test rolls back; native notification after a shuffle toggle preserves the value.

---

### 04-F13 — Two label timers and three cadences for one clock

**Severity: P2**

**Evidence (READ).**
- Compact: native one-shot `NSTimer` self-rearmed (`macos/media_time.rs:922-1006`); compact `refresh` sets `next_media_time_due = None` (`notch_shell.rs:534-536`).
- Expanded: Rune `tx.wake_at` at the next displayed second; `poll_timers` refreshes the native layer but does not set `changed`, so the present is skipped (`notch_shell.rs:1291-1405`); `next_update_due` in core (`media_time.rs:551-577`).
- Intro spectrum: 30 Hz `tx.live_only()` for ≤1.8 s (`music.rs:99-100`, `321-373`, `notch_shell.rs:1027-1043`), disabled when native compact owns the wing (`music.rs:274-278`).
- `refresh_native_media_time(now, true)` is called on every shell update with `force=true` (`notch_shell.rs:1007`), and in every layout callback (`349`, `373`, `405`), so it re-applies styles/text even when nothing changed; each `MediaTimeFrame` allocates two `String`s (`media_time.rs:499-508`).
- The compact native tick uses its own `Instant` base and mutates the stored frame's elapsed/text but not `progress` (`macos/media_time.rs:977-1005`).

**Bug class:** redundant wakes, allocations per frame, two sources of truth for the label. History: REG-001 (frozen compact), REG-009 (cadence), REG-021 (120 Hz poll), REG-122 (rate cadence). The design is a pile of per-regression cadence rules.

**Root design cause:** each renderer owns its own scheduler; the model exposes deadline math but not a single "tick plan" object.

**Blast radius:** expanded playing costs one Rune wake/s (no present) and a native apply per animation frame; compact has an independent clock; progress/fill in expanded can lag the native text during a tick.

**Target design:** one `TickPlan { next: Option<Monotonic>, reason }` from the reducer; the native view owns one timer for both modes and advances both text and fill from the frame anchor; Rune arms no per-second wake while the native layer is accepted. `apply_if_changed` replaces `force`.

**Estimated effect:** 0 Rune wakes while expanded playing (currently 1/s), 0 redundant native applies per animation frame, 2 String allocations per tick removed in native. ~120 lines. Medium risk: expanded native fill/thumb must tick; live fallback must still work.

**Verification:** expanded + playing + native accepted → 0 presents and 0 Rune wakes over 10 s; native text and fill stay within 1 s of the clock; fallback path unchanged; 10-hour label test.

---

### 04-F14 — Process lifecycle is fragile on exit and has no timeouts where it matters

**Severity: P2**

**Evidence (READ).**
- `MediaMonitor::shutdown` sends `Shutdown` to the worker and joins it (`macos/media.rs:456-470`); the worker may be inside `NSAppleScript` (`752-761`), which has no timeout, or an 80 ms settle sleep (`180`, `729-744`).
- `SystemMediaSupervisor::shutdown` joins the supervisor (`media_adapter.rs:742-757`); the supervisor may be inside a synchronous 1.5 s `get` probe or a 2 s health check (`935-969`, `204-217`).
- Each adapter/probe gets a Perl watchdog; watchdog spawn failure fails the start (REG-129) — good — but the watchdog is another process to manage.
- The stream's stderr is discarded, so a framework/perl failure reason is lost (`1032-1033`).
- `run_with_timeout` busy-polls every 20 ms instead of using `wait_timeout`.

**Bug class:** slow/hung quit, invisible failure reason. History: REG-115 (orphans) fixed the hard case; REG-129 (watchdog spawn) fixed fail-open. The shutdown-latency class is unledgered.

**Root design cause:** OS calls without deadlines are run synchronously on a thread that teardown joins. There is no "abandon the worker after N ms" policy.

**Blast radius:** app quit can take 1.5-2 s (probe/health) or longer (hung AppleScript); the user sees a slow quit or force-quit. Logs have no reason.

**Target design:** cooperative cancellation with deadlines: probes/health get a hard timeout (already have), AppleScript runs with an OS-level deadline (NSAppleScript has no API; use a separate process or accept non-join with a detached worker on shutdown); `stop_helper` kills before join; shutdown returns within a fixed budget and abandons threads. Use `wait_timeout`.

**Estimated effect:** bounded quit latency (<100 ms) and a reason in the log. Low risk (teardown only). Verification: a stub AppleScript that sleeps 30 s + quit → app exits within budget; no orphan processes.

---

### 04-F15 — A panic in the async artwork completion can unwind across the Objective-C block boundary

**Severity: P2 (safety)**

**Evidence (READ).**
- `fetch_artwork_url_async` creates an `RcBlock` whose body calls `data.to_vec()`, `crate::artwork::decode_and_bound_artwork`, and `deliver(artwork)` → `Shared::deliver_artwork` → the sink → `overlay.update` (`media_adapter.rs:1415-1447`). There is no `catch_unwind`/`objc_guard`.
- Other callbacks do guard: the distributed-notification block (`macos/media.rs:523-560`) and the compact tick target (`macos/media_time.rs:329-340` via `objc_guard`).
- `deliver` also locks a `Mutex` and allocates; `Pixels::set`/Rune update can in principle panic (poisoned lock, index bug).

**Bug class:** undefined behavior / process abort on a rare panic. No regression row. SPECULATIVE on the panic trigger, but the missing boundary guard is READ.

**Root design cause:** panic containment is a convention applied per callback, not a single "run this block at the FFI boundary" wrapper; the artwork path was added later and missed it.

**Blast radius:** crash/UB on the URLSession queue, hard to reproduce.

**Target design:** wrap every block completion in `guarded("artwork_fetch", (), || ...)`; make `MediaUpdateSink` itself defensively catch panics at the platform boundary (one wrapper). Delete per-call ad-hoc handling.

**Estimated effect:** a handful of lines; eliminates a crash class. Low risk. Verification: a test delivery closure that panics; the block returns normally and logs.

---

### 04-F16 — Helper status is duplicated, and disabling Browser & System Media can be raced back

**Severity: P2/P3**

**Evidence (READ).**
- Two copies of helper status: `Shared.status` (supervisor, authoritative) and `MediaState.helper_info` (synced by sink) (`media_adapter.rs:458`, `466-488`; `media.rs:744`, `838-845`). Settings reads the `MediaState` copy (`main.rs:1161`, `1300`), so a dropped status event diverges.
- `on_playback_observed`/`on_playback_updated` do not check `self.universal_media_remote`; a late adapter snapshot after `set_universal_media_remote(false)` can re-add a system source (`media.rs:915-986` vs `1192-1226`). The disable test only exercises the state toggle in isolation (`media_truth.rs:495-525`).
- `MediaSession` `playback`/`is_playing` are written but never read outside the module (MEASURED); `MediaSessionPhase::is_playing` has no callers.
- `MediaPlaybackCleared` is dispatched only by harnesses/probes, never by the product (MEASURED: `main.rs:3505/4567/5165/5374/5489/5592`, `live_e2e`), so the all-clear path is test-only.
- `MediaSessionAction::ArmGrace.delay` is ignored by the supervisor (`media_adapter.rs:1284-1291`), so the pure FSM's public contract is not the real timing.
- `AdapterNowPlaying.position_known` is never read (track.position_known is used).

**Bug class:** duplicated truth/dead state; a race that reintroduces REG-128. No new user-visible bug proven, but the disable race is real.

**Root design cause:** helper policy lives in the supervisor, media truth in the model, and Settings reads the model; no single status object. Event APIs are not total.

**Blast radius:** stale Settings status, stale card after disable, dead code confusion.

**Target design:** one `MediaSources`/`SourceHealth` owned by the model, fed by `SourceStatus` events; Settings reads a projection; delete `MediaState.helper_info`, `MediaSessionPlayback`, the dead action delay, the dead fields and `MediaPlaybackCleared` (or make it a test-only helper). Guard ingest with `enabled`.

**Estimated effect:** ~120 lines deleted; removes the disable race. Low risk.

---

### 04-F17 — The 1,740-line native file is ~25% test/diagnostic surface, and its live tests assert default styles, not the shipping theme

**Severity: P3**

**Evidence (READ, MEASURED).**
- Breakdown by range (lines): docs/3 pure geometry fns 74; stats structs + 17 atomics + getters 128; class/ivars/new 209; expanded apply 125; mode/style caches 112; compact apply 159; synth 79; hide/timer 57; schedule/tick 56; glyph clock 110; helpers/fonts/colors 185; install/seams/test window 326; non-macOS stubs 37; unit tests 72.
- The live test `media_time_overlay_live.rs` builds `MediaTimeStyle::default()` and `CompactMediaTimeStyle::default()` (lines 102, 232-236, 428) while the app uses `theme::media_time_style()` (track height 2.0 vs default 3.0) and `theme::compact_media_time_style()` (accent vs default blue-gray). So the pixel/baseline assertions do not exercise the shipping style.
- The test's final message says `sublayers=7` (line 583) while asserting 15 (lines 92-96); docs claim the seconds "roll in a window-server `contents` animation" (`media_time.rs:12-15`) while the code swaps contents with actions disabled (`1057-1111`); docs call the framework "opt-in" while `AppConfig::universal_media_remote` defaults true (`config.rs:114`).
- `capture_media_time_overlay_png`, `test_window`, `MediaTimeOverlaySnapshot` (24 fields), `media_time_overlay_stats` are all compiled into the shipping binary and written on every apply.

**Bug class:** maintenance cost, test realism, misleading docs. History: REG-007/008/010/118/131 all landed in this file/test.

**Root design cause:** the renderer and its QA harness grew together; test hooks were never isolated behind a feature/`#[cfg]`, and the theme seam is bypassed in tests.

**Blast radius:** every media label change pays a large file and a live-only verification; reviewers can't tell product from probe.

**Target design:** split `media_time.rs` into `renderer.rs` (~650 lines), `probe.rs` (test/diagnostic API behind a `media-probe` feature, ~250), and `geometry.rs` (pure helpers, ~80); live tests should use `theme::*` styles, not defaults. ~500 lines removed from the shipping compile unit.

**Estimated effect:** file 1,740 → ~1,100; tests exercise the real style; docs corrected. Low risk.

**Verification:** `cargo bloat`/symbol check that probe functions are absent in release; live baseline against theme styles; a test asserting the 15-sublayer contract message.

---

### 04-F18 — The "0 presents / 0 wakes / 0.024%" certificate is a best-case Rune metric

**Severity: P2 (evidence integrity)**

**Evidence (READ, MEASURED).**
- Gate counts `overlay.surface_stats().totals.{presents,wakes}` deltas over 3 s (`main.rs:5042-5077`), `compact_timer_armed`, synth count, and CPU from procwatch (`5058-5063`); the compact contract is `presents=0`, `wakes≤ceil(s)+2`, CPU<0.05% (`verify-release-gate.sh:653-677`).
- The compact native one-shot `NSTimer` is a process wake at 1 Hz (or 2 Hz at 2×); it is invisible to the Rune counter (`macos/media_time.rs:922-949`).
- Three Core Animation layers run continuously in WindowServer (`813-881`); their GPU/compositor cost is outside app CPU.
- The stage uses a synthetic track and a quiet host (helper idle), so the helper-RSS revision path (F3) cannot fire; with a browser helper active the same stage would show Rune presents.
- The playlist/certificate is quoted as "0 presents / 0 wakes / 0.0242% idle CPU" without qualification (`README.md:62`, `implementation_plan.md:38`, `README.md:233`).

**Bug class:** measurement claim that does not generalize; optimization regression invisible to the gate.

**Root design cause:** the counter measures one runtime's surface, not the process or the system; the gate scenario is not representative of browser playback.

**Blast radius:** false confidence; future regressions (helper status, artwork, animation) can break the property without failing the gate.

**Target design:** add two gate stages: compact-playing with a stub browser helper active (assert 0 presents over 10 s) and expanded-playing (assert 0 presents, 0 Rune wakes after moving the expanded tick into the native view). Report process wakeups (powermetrics/`proc_pid_rusage` energy or `sample` counts) separately from Rune wakes; label README as "0 app presents, 1 native tick/s, WindowServer animation".

**Estimated effect:** no code; +2 stages, ~50 lines of gate. Verification: the new stages fail on today's main (F3) and pass after the fix.

---

## 3. Hand-maintained invariants inventory

| Invariant | Places that must agree | What breaks when they don't | Make it structural |
|---|---|---|---|
| Track fields are complete | 4 production `MediaTrack` constructors (`media_adapter.rs:392`, `macos/media.rs:121`, `943`, `1073`) × 16 fields | Fabricated shuffle/repeat/rate/duration, lost known values | `MediaSnapshot` with `Option` fields; one merge function |
| `position_timestamp_secs` is the receipt instant | `media.rs:1117`, `macos/media.rs:966-972`, `main.rs:3300/3312`, tests | Clock anchors at 0 → every track starts at its end | `at: Monotonic` on the event; remove field |
| Sync (native) and system sources are one logical source | bundle dedupe `media.rs:920-930`, `source_slot` `media.rs:702-714`, `select_source:1030` | Live system track hidden by stale native; flapping labels | `SourceKey` in a `SourceTable`; coalesce at ingest |
| Selected track == clock content | `reconcile_selection` `1087-1118`, `set_for_scene` `863-907`, `on_transport` `1262` | Frame shows A's progress on B | One `Selected { key }`; clock owns content; assert |
| Artwork owner == selected track | `on_artwork_decoded` `1232-1243`, URL `is_current_identity` `1371-1378` | Wrong cover | `ArtworkUpdate.owner: ContentKey` |
| `MediaIdentity` and `PlaybackContent` agree on "same song" | `media_artwork.rs:72-93`, `media_clock.rs:65-129` | Cover sticks / clock splits for same title+artist | One `ContentKey` |
| `visible_changed` ⇒ revision ⇒ rebuild | `same_visible_track` `1163-1176`, `revision` 12 sites, `notch_shell.rs:1021`, `music.rs:666` | Stale UI or needless rebuilds | Projected `ViewDelta`/hash |
| Compact and expanded label styles match | core defaults `media_time.rs:145-161`, theme `theme.rs:356-386`, UI constants `music.rs:74-79`, native metrics `macos/media_time.rs:614-616` | Label jumps when ownership swaps | Import all constants from core; theme is the only source |
| Compact and expanded tick cadence agree | core `next_update_due` `551-577`, `next_compact_tick` `581-591`, native `schedule_compact_timer` `951-973` | Double/skipped label seconds | One `TickPlan` |
| Rate range is one range | `media_clock.rs:56-57`, `media_time.rs:41-43`, `macos/media_time.rs:997`, `media.rs:235/643`, `media_adapter.rs:354` | Clock and label diverge >4× | One `clamp_rate` |
| Grace/backoff timings are one policy | `media_session.rs:12-19`, `macos/media_adapter.rs:39-63`, `1284-1291`, `1322-1328` | Test timing vs product; action delay lies | `MediaPolicy` passed to both; action carries no delay |
| Helper status has one owner | `Shared.status` `media_adapter.rs:458`, `MediaState.helper_info` `media.rs:744` | Settings stale; rebuilds | `SourceHealth` in model; Settings projection |
| Provider→slot mapping is exhaustive | `source_slot` `media.rs:702-714`, dedupe `920-930`, display names `media_adapter.rs:623-667` | New provider silently lands in the wrong slot | `SourceKey` enum; exhaustive match |
| Transport state matches provider | optimistic `media.rs:1262-1344`, MediaRemote `3` constants `macos/media.rs:277-288`, parser defaults `media_adapter.rs:407-408` | Buttons lie / revert | Capabilities + command outcome |
| Auxiliary media layers don't wake Rune | `music.rs` live/kill, `notch_shell.rs` tick, gate `main.rs:5036-5078` | Certified 0 presents lost | View revision split + gate stage with helper active |
| Sleep/wake keeps the clock honest | `tx.clock` origin (Rune), `playing_since_secs` `media_clock.rs:326-330` | Position jumps by sleep duration | Measure the time base; add a suspend/resume signal |

---

## 4. State inventory

| Piece of state | Owner | Duplicated/derived where | Invalidation story | Risk |
|---|---|---|---|---|
| Selected track (16 fields) | `MediaState.track` | Native slot clone, system slot clone, `mirror_selected_track` | Replaced on every `reconcile_selection` | Three copies; stale field overwrite (F4) |
| Native source snapshot | `MediaState.native_source` | — | Only on `MediaSourceCleared(AppleMusic/Spotify)` or `MediaPlaybackCleared` | No TTL; dead native suppresses system (F4) |
| System source snapshot | `MediaState.system_source` | — | On helper `Cleared` / disable / all-clear | No TTL; re-added after disable race (F16) |
| Pending measurement | `MediaState.pending_measurement` | macOS `measured_age_secs`/`receipt_latency_secs` | Consumed once by matching provider; cleared by a newer update | Easily lost; age semantics subtle |
| Clock anchor/rate/state/content | `PlaybackClock` | Frame copies playing/rate; native compact copies elapsed | Re-anchored on play/pause/seek/drift | Two time bases (F5) |
| Position in the track | `MediaTrack.position_secs/timestamp/known` | Clock anchor | Written by `receipt_at`, `on_transport`, `mirror` | In-band `now`; default 0 trap (F10) |
| Media identity | `MediaIdentity` | `PlaybackContent`, bundle dedupe | Recomputed each update | Three notions (F11) |
| Artwork current + 2 recent | `ArtworkStore` | GPU `Pixels` texture, dedupe | Sync on identity change; clear on source clear; trim on dormant | Owner race (F2); identity mismatch (F11) |
| Fallback cover | `MediaState.fallback` | Derived from track | Rebuilt on track change | None |
| Accent | `MediaState.accent` | `DecodedArtwork.accent` | Rebuilt on artwork/track | **Dead product state** (MEASURED) |
| Helper status | supervisor `Shared.status` | `MediaState.helper_info` | Status events | Divergence; revision coupling (F3/F16) |
| Helper loaded/playback | `MediaSession` | MediaState track state | Session events | No channel to model (F1); `playback` dead |
| Pause grace | `MediaState.pending_pause_grace` | Shell `media_pause_grace` timer | Fenced `Attempt`; CancelTimer | Two registries, command-dependent |
| Revision | `MediaState.revision` | — | 12 bump sites | Over-broad (F10/F3) |
| Native overlay frame | `GlanceMediaTimeOverlayView.frame` | `MediaTimeOverlaySnapshot` atomics | Every apply/tick | Third position copy (F5/F13) |
| Compact tick base | `compact_base (elapsed, Instant)` | Frame elapsed | Re-seeded every apply | Independent clock (F5) |
| Music visual elapsed labels | `LiveText` in `MusicLiveVisuals` | Frame | Every `sync_from_track` | Duplicate projection |
| Adapter current identity | `Shared.artwork.current` | `WorkerState.last_inline_identity` | Every snapshot | Not the selected identity (F2) |
| Adapter dedupe/request | `ArtworkState` / `WorkerState` | Core `ArtworkDeliveryDedupe` used twice | Reset on clear | Duplicated policy |

---

## 5. Performance & memory notes for this area

### 5.1 Hot paths and wakes

| Path | Cost | Evidence |
|---|---|---|
| Compact playing label | 1 `NSTimer` wake/displayed second; glyph image swap only for changed cells; no CoreText | `macos/media_time.rs:922-1006`, `1008-1116` |
| Compact synth | 3 `CAKeyframeAnimation`s (5 keyframes, 1.15-1.9 s loops) in WindowServer; 0 app wakes | `813-881` |
| Compact artwork | one 24×24 draw from the shared 56×56 texture; no new texture | `music.rs:491-497`, `notch_shell.rs:738-753` |
| Expanded playing label | one Rune wake/s (no present because `poll` returns false) + a native apply; 2 String allocations per frame | `notch_shell.rs:1291-1405`, `media_time.rs:499-508` |
| Expanded animation frames | `refresh_native_media_time(force=true)` on every `update` → native `setString`/`setFrame` | `notch_shell.rs:1007`, `macos/media_time.rs:414-538` |
| Intro spectrum | 30 Hz GPU uniform writes for ≤1.8 s, only when native not owning | `music.rs:253-315`, `notch_shell.rs:1027-1043` |
| Adapter stream | JSON `Value` parse + `RawPayload` parse + optional base64/image decode per line; 250 ms debounce | `media_adapter.rs:253-293`, `295-418`; `macos/media_adapter.rs:1487-1500` |
| Adapter probe | 2 processes + 2 drain threads + watchdog; 20 ms poll (≤75-400 wakeups) | `macos/media_adapter.rs:269-343` |
| Helper memory | 1 sample/5 s while active; `proc_pid_rusage` for adapter+watchdog | `1475-1485`, `1222-1230` |
| HAL watcher | allocations + mutexes per property event on the HAL thread | `audio_activity.rs:405-412`, `499-509`, `521-583` |
| Idle/dormant | zero media timers/threads; helper off; audio listeners only | `machine.rs:542-550`, `media_adapter.rs:626-636` |

### 5.2 How 0 presents / 0 wakes / 0.024% is achieved, and why it is fragile

Achieved by: (a) the compact left wing is moved out of Rune into a plain layer-backed `NSView` (28 KB backing store), so no Metal present; (b) the label ticks on a single native one-shot timer and swaps pre-rendered glyph images; (c) the synth runs in WindowServer; (d) Rune arms no timer while compact (`next_media_time_due=None`); (e) geometry/style/synth caches compare and skip work.

Fragile because:
1. **Any `MediaState::revision` bump while compact** forces a Rune frame. The helper RSS sample does this every ~5 s when a browser helper is active (F3). The gate cannot see it because it runs with the helper idle.
2. **Any new media event** (even a position-only update) calls `refresh_native_media_time(force=true)` and re-arms the `NSTimer`; that is bounded, but it recreates the timer and allocates (F13).
3. **The glyph path is limited to 8 cells**; longer text falls back to `CATextLayer` (`macos/media_time.rs:1019-1055`), and a future format could lose the fast path silently.
4. **WindowServer animation cost is outside the metric**; power impact is not certified.
5. **The 1 Hz native timer is a real process wake**; App Nap/timer coalescing across displays is untested.
6. **The gate's `wakes` counter is Rune wakes**, not process wakeups (F18).

### 5.3 Memory

- Artwork store: current + 2 recent × ≤126 KB ≈ **378 KB** max; GPU `Pixels` slot 56×56×4 ≈ **12.5 KB** (one texture reused for compact/expanded); compact draw does not allocate a second texture. MEASURED constants: `media.rs:32-46`, `media_artwork.rs:19`.
- Decode peaks: core pure decoder allows a 4096² source and 64 MiB working alloc (`media.rs:37-46`), plus an encoded copy (≤16 MiB) and a 126 KB bounded copy; ImageIO avoids the full frame. Native Apple Music and inline adapter artwork use the core path (F6).
- Adapter parse peak: line Value + base64 string (≤2 MiB) + decoded bytes (≤1.5 MiB) + image frame. Bounded but a few MB transient per cover.
- Helper: measured ~21.5 MB adapter + ~3.5 MB watchdog on the reference Mac (ADR 0001/0002); outside the helper-off ceilings.
- `AudioActivityMonitor.retired`: unbounded small contexts (F7).
- `MediaTimeOverlayStats`: 17 atomics, no allocation; `MediaTimeOverlaySnapshot` allocates strings only when a probe calls it.
- Per-update String allocations: track clone into the slot + selected clone (~7 each) + two `MediaIdentity`s + a `PlaybackContent` ≈ ~20 allocations per adapter snapshot at ≤4/s. Small but avoidable (F4/F10).
- Deep Dormant retains one 126 KB cover + `FallbackCover`; GPU texture is cleared (`notch_shell.rs:1193-1206`) and re-uploaded on wake.

### 5.4 CPU/energy estimates

- Certified compact playing: **0 app presents, 0 Rune wakes, 0.0242% CPU** over 3 s (README). The 1 Hz timer callback is ~0.2-0.5 ms/s (estimate), consistent with 0.02-0.05%.
- Real browser compact playing: +1 Rune frame/5 s from helper RSS (F3), + cover frame per track. Estimate +0.2-0.5% CPU average and periodic 1-2 frame jitter (estimate; needs a gate stage).
- Expanded playing: 1 Rune wake/s (no present) + native apply; during animations, native apply per frame. Estimate <0.5% CPU; the present cost is avoided, but `MediaTimeFrame` allocations and `setString` per dispatch remain.
- Adapter probe: 2 processes + framework load + 20 ms polling; estimate 50-150 ms CPU per probe, 20-25 MB RSS transient. Per notch open. A native-only user pays this on hover despite no browser media (F9).
- HAL watcher: per audio event, a hash map + Vec + per-process `proc_pidpath`; estimate tens of microseconds to a few ms with many processes; RT-thread risk is the main concern (F7).

---

## 6. Testability & observability

### 6.1 What exists (MEASURED)

| Test file | Lines | Tests | Kind |
|---|---:|---:|---|
| `core/tests/playback_clock.rs` | 451 | 24 | pure clock/age/drift/seek |
| `core/tests/media_truth.rs` | 662 | 20 | full machine through `FakePlatform` |
| `core/tests/media_time.rs` | 555 | 21 | frame/geometry/cadence/synth |
| `core/tests/media_session.rs` | 428 | 18 | lifecycle FSM |
| `core/tests/media_adapter.rs` | 415 | 20 | bounded JSON/URL/artwork |
| `core/tests/media_source_arbitration.rs` | 416 | 10 | source selection/dedupe |
| `core/tests/media_coverage.rs` | 788 | 6 | real-world payload matrix |
| `core/tests/media_artwork.rs` | 283 | 8 | identity/store/dedupe |
| `core/tests/media_labels.rs` | 260 | 8 | labels/math/font widths |
| `core/tests/media_bridge.rs` | 373 | 5 | machine ↔ media lifecycle |
| `ui/tests/music.rs` | 1,691 | 29 | fake native sink + Rune runtime |
| `macos/tests/media_supervisor_trigger.rs` | 1,062 | 14 | stub Perl adapter, injected audio |
| live/subprocess harnesses (macOS/E2E) | 1,726 | 3 | real adapter/overlay/screen |
| **Total** | **9,110** | **186** | |

This is a ~1:1 test-to-source ratio for the area. The tests are not the problem; the design makes each regression require a new guard.

### 6.2 Seams

Good seams:
- `FakePlatform` + `NotchSession::dispatch` for the whole core path.
- Pure `PlaybackClock` with caller-supplied `now` (fully deterministic).
- `parse_adapter_line_at` with an injected `Instant` and fixture payloads.
- `SystemMediaSupervisor::new_injected` + `on_audio_output` + stub adapter scripts (real process behavior, no CoreAudio).
- `MediaTimeSink` fake in UI tests; `test_window`/overlay snapshot for the native layer.
- `GLANCE_MEDIAREMOTE_ADAPTER_DIR` to point at a stub adapter.

Missing seams:
- No `MediaSource` trait or fake source at the core; the model can only be driven by full `MediaTrack`s, so "source health/staleness/end" has no test surface.
- No clock injection at the macOS boundary: `measured_age_secs` uses `SystemTime::now`; `run_with_timeout`/retry uses `Instant`; native tick uses `Instant::now`.
- No fake `NSRunningApplication`, `NSAppleScript`, `proc_pidpath`, `AudioObject*`; the native provider and HAL watcher are only testable through real OS objects.
- No allocator/wake instrumentation in unit tests; allocation regressions are invisible.
- The adapter supervisor tests are timing-sensitive (`wait_until` with 1.5 s budgets, real sleeps); a loaded machine can flake.

### 6.3 What is only testable live

- Adapter health/entitlement and real MediaRemote now-playing; browser `get`/`stream`.
- Automation TCC for Music/Spotify; distributed notifications.
- CoreAudio trigger on a real audio session (SSH skip path in `media_adapter_live.rs`).
- AppKit native overlay placement, hitTest, glyph rendering, WindowServer animations, compositor pixels.
- `NSTimer` behavior under menu tracking/display sleep; real wake counts.
- The quiet-host CPU/memory certificate.

### 6.4 Observability: what a report tells us today

| Report | What `Glance.log` shows today | Verdict |
|---|---|---|
| "Wrong song" | `media: updated/observed title=... source=... state=... active=... phase=... pill=... fullscreen_hidden=...` per transition; no `track_id`, no source slot, no arbitration reason | Partial: can see a flip, not why; cannot distinguish native/system or duplicate |
| "Progress stuck / at the end" | Nothing after the last transition; the clock anchor/position/rate are never logged | Undiagnosable |
| "Artwork missing/wrong" | Nothing; no decode failure, no owner, no URL result | Undiagnosable |
| "Browser media not working" | Nothing at helper start/stop/probe/health; only Settings status if the user opens it; stderr discarded | Undiagnosable |
| "No pill at all" | `fullscreen_hidden=...` (added after REG-011) | Diagnosable |
| "Hover broken with media" | Hover trace (`hover_trace`), not media; REG-024/025 show how a media mode flag looked like a hover bug | Cross-subsystem ambiguity |

Numeric counters (`MediaTimeOverlayStats`, `compact_timer_armed`, surface stats) exist but are only reachable in-process from gates/probes, not from a shipped Settings window. Recommendation: expose them in Settings → Memory & Performance (a "Media" section) plus a bounded `MediaTrace` ring and a Copy button; log helper transitions and rejected snapshots at low volume. That is the cheapest path to making the three headline classes answerable.

---

## 7. Target architecture for this area

### 7.1 The properly designed foundation

One **partial, owned snapshot** per source; one **content key**; one **source table** with health/TTL; one **clock**; one **reducer**; one **tick plan**; adapters behind one trait; two renderers that only project.

```rust
// 1. A source owns a partial snapshot. Unknown is None, never a fabricated default.
struct MediaSnapshot {
    key: ContentKey,                 // title/artist + album-if-present + duration compatibility
    source: SourceKey,               // Native(AppleMusic) | System(bundle) | Extension(id)
    title: String, artist: String, album: Option<String>,
    duration: Option<f64>,
    position: Option<PositionSample>,// { secs, measured_at: Monotonic, provenance: Measured|Receipt }
    rate: Option<f64>,               // None = provider didn't say; keep the last known
    state: PlaybackState,
    artwork: Option<ArtworkRef>,     // { key, bytes|url }
    shuffle: Option<bool>, repeat: Option<RepeatMode>,
    capabilities: Capabilities,      // seek/next/prev/shuffle/repeat/rate
    observed_at: Monotonic,
}

// 2. One clock (keep today's PlaybackClock, simplified around Option samples).
struct MediaModel {
    sources: SourceTable,            // SourceKey -> { snapshot, health, last_observed }
    selected: Option<SourceKey>,
    clock: PlaybackClock,
    art: ArtworkStore,
    policy: MediaPolicy,             // TTLs, graces, rate range, priorities
    view_revision: u64,              // projected-view changes only
}

impl MediaModel {
    fn ingest(&mut self, event: MediaEvent) -> Effects;   // snapshot/status/command/end
    fn view(&self) -> MediaView;                          // labels, capabilities, artwork, stale
    fn frame(&self, now: Monotonic) -> MediaFrame;        // ONE projection
    fn tick(&self, now: Monotonic) -> Option<Monotonic>;  // ONE cadence
}

// 3. Adapters behind one trait; each owns its process/permissions/bounds.
trait MediaSource {
    fn key(&self) -> SourceKey;
    fn start(&mut self, tx: SourceTx) -> Result<(), SourceError>;
    fn command(&mut self, cmd: MediaCommand);
    fn stop(&mut self);
}

// 4. Artwork is owned, not ambient.
struct ArtworkUpdate { owner: ContentKey, key: ArtworkKey, decoded: DecodedArtwork, at: Monotonic }
```

Key structural rules:
- **Unknown ≠ false.** A metadata-only notification cannot clear shuffle/repeat/rate/duration; merge only present fields.
- **Health is part of truth.** `SourceHealth::Idle/Unavailable(reason)` demotes a `Playing` snapshot after a TTL and stops the pill; `Ended` is scheduled from `anchor + remaining/rate`.
- **One identity.** `ContentKey` drives clock matching, artwork ownership, dedupe, coalescing and the synth seed (track_id only for the seed).
- **One time parameter.** `MediaEvent` carries `at`; no timestamp field inside the snapshot.
- **One cadence.** `tick()` returns the next label boundary; the native view owns one timer for compact and expanded; Rune arms nothing while the native layer is accepted.
- **Capabilities, not assumptions.** The UI shows only controls the source supports; optimistic commands carry a deadline and roll back.

### 7.2 Before/after estimate

| Module | Now | Target | Rationale |
|---|---:|---:|---|
| `media.rs` | 1,377 | 850 | snapshot/key/merge; delete slots/pending/accent/artwork_key; keep labels/artwork math |
| `media_clock.rs` | 557 | 420 | keep age rules; simplify with `PositionSample`; one rate |
| `media_time.rs` | 599 | 380 | frame/geometry/style/projection; one cadence |
| `media_adapter.rs` (core) | 667 | 520 | parse + source error model; keep bounds |
| `media_session.rs` | 498 | 320 | keep FSM; remove dead playback/action delay; policy input |
| `macos/media.rs` | 1,345 | 900 | providers emit `MediaSnapshot`; split artwork; remove `MediaUpdate` enum duplication |
| `macos/media_adapter.rs` | 1,583 | 1,050 | supervisor unchanged in behavior; remove drains duplication?; `wait_timeout`; no busy poll |
| `macos/media_time.rs` | 1,740 | 1,100 | renderer split; probe behind feature; one timer |
| `audio_activity.rs` | 583 | 520 | callback posts; worker queries; prune |
| `artwork.rs` | 224 | 224 | keep |
| **Total** | **9,173** | **~6,300** | **−31%** (range 5,700–6,500; estimates) |

Tests: 9,110 → ~7,000 (fewer fixture permutations, more property tests). The win is not only lines: 6-8 classes of state-handling bugs become unrepresentable (unknown-vs-false, stale source, wrong artwork owner, in-band time, rate divergence, end-of-track).

### 7.3 Incremental migration path (shippable at every step)

1. **Artwork ownership (small, independent).** Add `owner: ContentKey` to `ArtworkUpdate`/`MediaArtworkUpdated`; drop mismatches in `on_artwork_decoded`. Deletes the supervisor current-identity check. Tests: delayed cover.
2. **Split revisions.** Add `view_revision` and `diagnostics_revision`; remove the helper-status bump; expose helper status to the notch only through the source table. Tests: fake RSS stream → no presents.
3. **Source health/TTL.** Add `SourceHealth` events from `MediaSession` (helper started/idle/unavailable) and an end-of-track deadline; demote to `Paused`/`Ended`, clear `media_active`, keep the last-known cover. Tests: end, helper idle, stale native.
4. **Partial snapshots.** Introduce `MediaSnapshot` with `Option` fields; `impl From<MediaTrack>` for the boundary; merge per source instead of replace. Fixes shuffle/repeat/liveness; delete the duplicated dedupe.
5. **One `ContentKey`.** Replace `MediaIdentity`/`PlaybackContent`/bundle dedupe; artwork owner and clock share it. Property tests for the matching matrix.
6. **One tick plan.** Move the expanded label/fill tick into the native view; delete `next_update_due` call sites and `next_compact_tick`; `apply_if_changed`.
7. **Source trait.** Wrap the four producers (`AppleMusicNotifications`, `AppleScriptRefresh`, `MediaRemoteAdapter`, future `BrowserExtension`) behind `MediaSource`; the model only sees snapshots/health. Delete `MediaTrack`/`MediaUpdate` glue.
8. **Delete dead state** (`accent`, `artwork_key`, `failed_os`, `MediaSessionPlayback`, `MediaPlaybackCleared` as product path, result/payload dead fields) and split the native probe module.

Each step is independently testable and gated; steps 1-3 already remove the three highest-severity pathologies (stuck pill, wrong cover, silent rebuild) with ~200 lines and no data-model rewrite.

### 7.4 Verification for the target

- **Invariants as tests:** `selected.key == clock.content.key`; artwork owner == selected key; one `at` passed to every observation; rate within one range; `tick()` changes the displayed second exactly once across rates/seeks.
- **Gate:** compact-playing with a real stub helper active (0 presents over 10 s); expanded-playing (0 presents, 0 Rune wakes); zero-alloc tick (allocation counter); quit within 100 ms with a hung AppleScript.
- **Field:** a Settings "Media diagnostics" panel with the last 256 trace records and helper/overlay counters.

---

## 8. Cross-area observations

- `crates/glance-core/src/machine.rs:1017-1025` is a god-file boundary: the notch rebuild predicate reads every subsystem's `revision`, including media's over-broad one. The media model should emit a typed delta, not a scalar.
- `crates/glance-ui/src/notch_shell.rs:82,1149-1160,1270,1472` keeps its own `PendingTimer` for `MediaPauseIdleGrace` while `MediaState` keeps the fenced `Attempt`; the two are synchronized only by emitted commands. Cross with the machine/timer auditor.
- `crates/glance-ui/src/music.rs:74-79,459-469` duplicates the spectrum constants and the empty-track chord that core `media_time.rs:21-27,281-292` owns; any change must be made twice. `theme.rs:356-386` is the only style seam but the live test bypasses it.
- `crates/glance-macos/src/media_time.rs:12-15,583` has doc/print statements that contradict the code (window-server `contents` animation; `sublayers=7` vs 15). Cross with the docs/claims auditor.
- `crates/glance-app/src/main.rs:5084` says the expanded native 1 Hz layer "adds no Rune frames"; the code does arm a Rune wake per second (`notch_shell.rs:1291-1405`), it merely skips the present. The claim should say "no present".
- `crates/glance-app/src/main.rs:3947-4159` is a ~200-line media-time probe inside the app binary; cross with the test-hooks auditor.
- `crates/glance-macos/src/settings_window/pages.rs:494,1016` consumes `MediaHelperInfo`; the "Unavailable retries" copy (`core/settings.rs:687-693`) is false. Cross with Settings.
- `crates/glance-core/src/telemetry.rs:20-35` tracks artwork RGBA bytes; the media model should report one `artwork_bytes` gauge from one place.
- `docs/regressions.md` has 157 rows; media/compact accounts for ~31. The ledger pattern (a test per bug) is visible in this area more than anywhere else.
- `vendor/mediaremote-adapter/README.md` and ADR 0001 call the framework "opt-in"; `AppConfig::universal_media_remote` defaults true (`config.rs:114`), and the private framework is `dlopen`ed in `MediaMonitor::new` by default (`macos/media.rs:352-356`). Cross with the packaging/privacy auditor.
- There is no `GLOSSARY.md`; the media area alone uses "provider/source/slot/helper/adapter/session/native/system/pill" with overloaded meanings. Cross with the domain-docs recommendation in the brief.

---

## 9. Open questions for the user / lead

1. **Stale track policy.** After a video ends (or a helper stops) with no provider event, should the compact pill disappear immediately, after the pause grace, or show a dimmed "last played" card? The target `Ended` state needs a product decision.
2. **Should the browser/system helper run while Apple Music/Spotify play?** Today it does (their paths are "non-system"), then the data is discarded. If native media is active, starting the helper buys only recovery; the 20-25 MB could be avoided.
3. **Is the `fullscreen_auto_hide = AnyApp` default intended?** REG-011 was a policy surprise that looked like a media bug. If the answer is "yes", the Settings copy and the `log_media_selection` line should make it obvious.
4. **Do we keep the Perl adapter?** ADR 0001 calls it a v1.1 bridge; the successor browser extension would remove the process, the private framework, the 25 MB helper and the TCC risk. Is v1.4 the point to switch, or do we invest in the current model?
5. **Highest supported playback rate?** The clock says 4×, the cadence says 8×, the UI/time labels assume a few ×. Pick one and test it.
6. **Sleep/wake semantics.** Does Rune's `tx.clock()` advance during system sleep? The clock's `playing_since_secs` rule is only correct if it excludes sleep. Needs a measurement before the next TTL design.
7. **Transport fidelity.** Is it acceptable to hide shuffle/repeat for sources that cannot report/cycle them (MediaRemote), or should the adapter expose them? The current UI lies either way.

---

## 10. Coverage table

| File | Lines | Read fully? |
|---|---:|---|
| `crates/glance-core/src/media.rs` | 1,377 | yes |
| `crates/glance-core/src/media_adapter.rs` | 667 | yes |
| `crates/glance-core/src/media_session.rs` | 498 | yes |
| `crates/glance-core/src/media_clock.rs` | 557 | yes |
| `crates/glance-core/src/media_time.rs` | 599 | yes |
| `crates/glance-core/src/media_artwork.rs` (dependency) | 332 | yes |
| `crates/glance-macos/src/media.rs` | 1,345 | yes |
| `crates/glance-macos/src/media_adapter.rs` | 1,583 | yes |
| `crates/glance-macos/src/media_time.rs` | 1,740 | yes |
| `crates/glance-macos/src/audio_activity.rs` | 583 | yes |
| `crates/glance-macos/src/artwork.rs` | 224 | yes |
| `vendor/mediaremote-adapter/README.md` | 18 | yes |
| `vendor/mediaremote-adapter/mediaremote-adapter.pl` | 268 | yes |
| `vendor/mediaremote-adapter/LICENSE` | 29 | yes |
| `vendor/mediaremote-adapter/MediaRemoteAdapter.framework` | binary | inspected with `file`/`find` (universal Mach-O framework; not source) |
| `vendor/mediaremote-adapter/MediaRemoteAdapterTestClient` | binary | inspected with `file` (universal Mach-O) |
| `crates/glance-core/tests/media_adapter.rs` | 415 | yes |
| `crates/glance-core/tests/media_artwork.rs` | 283 | yes |
| `crates/glance-core/tests/media_bridge.rs` | 373 | yes |
| `crates/glance-core/tests/media_coverage.rs` | 788 | yes |
| `crates/glance-core/tests/media_labels.rs` | 260 | yes |
| `crates/glance-core/tests/media_session.rs` | 428 | yes |
| `crates/glance-core/tests/media_source_arbitration.rs` | 416 | yes |
| `crates/glance-core/tests/media_time.rs` | 555 | yes |
| `crates/glance-core/tests/media_truth.rs` | 662 | yes |
| `crates/glance-core/tests/playback_clock.rs` | 451 | yes |
| `crates/glance-macos/tests/media_supervisor_trigger.rs` | 1,062 | yes |
| `crates/glance-macos/tests/media_adapter_live.rs` | 546 | yes |
| `crates/glance-macos/tests/media_time_overlay_live.rs` | 593 | yes |
| `crates/glance-macos/tests/media_live.rs` (adjacent) | 142 | yes |
| `crates/glance-e2e/tests/hour_media_live.rs` | 445 | yes |
| `docs/adr/0001-browser-media-adapter.md` | 61 | yes |
| `docs/adr/0002-media-session-truth.md` | 137 | yes |
| `crates/glance-ui/src/music.rs` (delivery target) | 1,016 | yes |
| `crates/glance-ui/src/notch_shell.rs` (media sections) | 1,921 | yes (media/time sections; full file skimmed for timer/coupling) |
| `crates/glance-core/src/machine.rs` (media sections) | 2,609 | yes (media/timer/log/reconcile sections; rest skimmed for coupling) |
| `crates/glance-app/src/main.rs` (media wiring/probes/gate) | 7,279 | yes (media sections 3285-3348, 3947-4159, 5036-5078; rest skimmed) |
| `crates/glance-core/src/platform.rs` (media events/commands) | — | yes (media variants and command table) |
| `crates/glance-core/src/settings.rs` (helper presentation) | — | yes (lines 649-700) |
| `crates/glance-core/src/config.rs` (media config) | — | yes (defaults) |
| `crates/glance-ui/tests/music.rs` (native fake tests) | 1,691 | partial: read the harness + compact-native/unknown/hour-label tests; not every pixel test (out of primary scope) |
| `crates/glance-core/src/media_artwork.rs` tests | — | via production file and `media_artwork.rs` test file (yes) |
| History | — | `git log/show` on the 10 source files; 18 `fix(media|compact)` commits; merge commits; issue #20/#21/#28/#30/#37/#54/#55/#82/#46/#45/#84 (bodies read) |
| Issues | — | `gh issue list/search media` (read-only); key bodies quoted above |

No builds, tests, ssh or repo writes were performed. All line counts are from `wc -l`; all "MEASURED" claims state the command or count in the finding.
