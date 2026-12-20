<div align="center">
  <br />
  <img src="./assets/logo.png" alt="Glance Official Logo" width="136" height="136" />
  <h1>Glance</h1>
  <p><strong>An ultra-low-memory, native Metal dynamic notch and live activity bar for macOS.</strong></p>
  <p>Built in Rust on <a href="https://github.com/heyimteee/rune">Rune</a> — engineered from the ground up for low memory use and zero-tick idle CPU.</p>

  <p>
    <img src="https://img.shields.io/badge/macOS-14%2B%20Sonoma%20%7C%20Apple%20Silicon-0A0B0F?style=flat-square&logo=apple&logoColor=white" alt="macOS 14+" />
    <img src="https://img.shields.io/badge/Rust-1.100%20%7C%20Edition%202024-0A0B0F?style=flat-square&logo=rust&logoColor=white" alt="Rust 1.100" />
    <img src="https://img.shields.io/badge/UI%20Engine-Rune%20%28Native%20Metal%29-0A0B0F?style=flat-square" alt="Rune Native Metal" />
    <img src="https://img.shields.io/badge/Measured%20Idle%20RAM-~12%20MB-0EA5E9?style=flat-square" alt="Measured Idle RAM ~12 MB" />
    <img src="https://img.shields.io/badge/Status-Stable%20%28v1.3.6%29-0EA5E9?style=flat-square" alt="Status Stable v1.3.6" />
  </p>

  <p>
    <a href="#why-glance">Why Glance</a> &bull;
    <a href="#features">Features</a> &bull;
    <a href="#memory-and-timing-contract">Memory &amp; timing</a> &bull;
    <a href="#building-from-source">Building</a> &bull;
    <a href="#roadmap">Roadmap</a> &bull;
    <a href="./docs/architecture.md">Architecture</a> &bull;
    <a href="./CHANGELOG.md">Changelog</a> &bull;
    <a href="./docs/history/v1-plan.md">v1 history</a> &bull;
    <a href="https://github.com/heyimteee/glance/releases/latest">Download latest release</a>
  </p>
</div>

---

## Why Glance

Notch utilities stay resident for days at a time. Traditional SwiftUI notch apps commonly settle at **300–380 MB** of physical memory due to always-resident full-size backing stores, chained CoreAnimation/CoreImage blurs, eager subsystem initialization, uncompressed album art, and persistent background helper processes.

**Glance** takes a systems-engineering approach to the same experience:

- **Native Metal, Single Draw Call:** Powered by [Rune](https://github.com/heyimteee/rune)'s native `metal-backend` with precompiled shaders (`uber_native.metallib`), submitting **1 `MTLCommandBuffer`** and **1 instanced uber-quad draw call** per frame — zero offscreen blur passes and zero SwiftUI/CoreAnimation graph churn.
- **Two-Stage Tier 0 Dormant Mode:** When closed with no active media or alert, Glance hides its overlay (`0` wakes/s, `~0.002%` CPU) with **~0.4 ms** warm reveal, then parks its Metal drawables after 60 seconds of quiet. The measured dormant footprint and the approved ceilings are recorded in [ADR 0006](./docs/adr/0006-ceilings-policy.md) and the release history; the gate enforces them. Once the notch has painted text and media, Rune keeps a lazy 256 KiB glyph atlas plus a bounded image atlas warm, so the settled post-churn state stays within the approved ceiling.
- **Bounded Image & Cache Budgets:** Album artwork is decoded off-thread and downscaled to `≤ 176×176 px` (`121 KB` max) with `16×16` OKLCH color extraction (`1 KB`, no `CIContext`); Shelf thumbnails live in a strict **16-item LRU cache** (`≤ 576 KB`).
- **Zero Eager Bloat, No Idle Helper Processes:** Settings is a lazily created native AppKit window with no Rune/Metal host and no GPU device at all (v1.3 replaced the Rune host; v1.3.3’s redesign measures ~27 MB open / ~23 MB closed with 0 MB graphics); its pages are built on demand and released on close. Calendar (`EventKit`) and AirDrop (`NSSharingService`) initialize strictly on demand; Apple Music, Spotify, and IOKit Battery run in-process. Browser & System Media is the one opt-out-able exception: a bundled BSD-3 MediaRemote helper runs **only while non-system browser/system audio is actually playing**, stops after an 8 s idle grace, and never exists at launch or at idle.
- **Built-In On-Demand Memory Telemetry:** Ships with an integrated [`procwatch`](https://github.com/heyimteee/rune) monitor inside Settings displaying `ri_phys_footprint`, peak memory, resident size, CPU %, open FDs, and unaccounted-byte leak checks. An open shows a neutral `Measuring…` current footprint until one one-shot 2.5 s settle sample publishes the settled value, so the first-paint compositor peak is never displayed; the immediate sample still feeds the lifetime peak and subsystem gauges. The approved Settings budget is in [ADR 0006](./docs/adr/0006-ceilings-policy.md) (the window is part of the measurement) while the notch phase stays a separate badge. Refresh and Trim & Park re-sample immediately, and there is no periodic repaint loop.

### Memory and timing contract

The approved ceilings — dormant, compact, expanded and Settings — live in
[ADR 0006](./docs/adr/0006-ceilings-policy.md). They are the contract the release gate enforces;
this README does not restate them. The last certified measurement for each release is in the
release history below and in [CHANGELOG.md](./CHANGELOG.md).

> **Release history — historical record.** The certification numbers below belong to the named
> release. They are kept as evidence and are not the current ceiling; the current contract is
> [ADR 0006](./docs/adr/0006-ceilings-policy.md). Later changes (for example #97's non-activating
> Settings) are named where they supersede a v1.2 contract.

> For comparison, our baseline audit of `TheBoringNotch` measured **365.5 MB** physical footprint (excluding its external `XPC` and `perl` helper processes). See [the v1 plan history](./docs/history/v1-plan.md) for the full forensic breakdown.
>
> **v1.1.0 measured on the Apple M4 reference Mac (macOS 27.2.1, built-in Liquid Retina XDR):** the post-#17 v1.1 tree measured deep dormant **16.6 MB**, warm dormant **20.5 MB**, compact **25.24 MB**, expanded **44.91 MB**, and Settings open **42.92 MB** / warm **43.47 MB**, with dirty graphics under 15 MB. The 10-cycle post-churn warmed-deep sample drifted to **34.30 MB** (ceiling 30) on the long-running, loaded host, so the v1.1.0 release was subsequently completed. See the v1.2 and v1.3 sections in [the v1 plan history](./docs/history/v1-plan.md).
>
> **v1.2.0 measured on the Apple M4 reference Mac (macOS 27.2.1, built-in Liquid Retina XDR, real 220 pt notch):** the quiet-host final gate certified deep dormant **17.74 MB**, warm dormant **19.42 MB**, compact **23.77 MB**, expanded **37.36 MB**, Settings open **40.91 MB** / warm **44.95 MB**, and post-churn warmed deep **28.45 MB** (churn delta **+1.59 MB**, FD **0**). All unchanged 18/22/30/46/55 MB ceilings and settled-sample checks pass, with 43-stage focus/cursor/key evidence unchanged. `Glance-v1.2.0-arm64.dmg` is **11 MB**, SHA-256 `ec3662505b41437e7620a53265a6388acc54418c6e75279b7ca20e4b33010c07`.
>
> **v1.3.0 final gate — certified at `00cb027` (ticket/61-release).** The quiet-host certification ran on the reference Apple M4 (macOS 27.2.1, real 220 pt notch). Recorded at release: deep dormant **12.05 MB**, warm dormant **12.05 MB**, compact **18.99 MB**, expanded **30.63 MB**, Settings open **26.24 MB** / warm **24.78 MB**, post-churn **21.25 MB** (churn delta **-0.38 MB**, FD **0**), compact-playing left-wing present/wake/idle-CPU **0 / 0 / 0.0314%** (three synth bars attached). Advisory evidence: startup high-water **66.94 MB** (settles to 12.58 MB), per-stage lifetime peaks warm **67.50 MB**, compact **75.30 MB**, expanded **88.36 MB**, post-churn **113.61 MB**, and reveal latency p50 **254.40 ms** / p95 **256.36 ms** (release p50 252.02 / p95 264.70 ms, extra p95 8.34 ms). `Glance-v1.3.0-arm64.dmg` is **11 MB**, SHA-256 `7273c8ef2530684aaa063b8fdd0610142abd56d575b50ca6ba61617685c84bc4`. Ceilings are unchanged: deep **18**, warm **22**, compact **30**, expanded **46**, Settings **55**, post-churn **≤30 MB**, churn **<2 MB**, FD **0**, idle CPU **<0.05%**. The gate adds a compact-playing stage that asserts zero left-wing Metal presents, at most one wake per displayed second, three attached synth bars, and unchanged 43-stage focus/cursor/key evidence.
>
> **v1.3.1 final gate — certified at `eacd097` (ticket/79-80-release-v1.3.1).** The quiet-host certification ran on the reference Apple M4 (macOS 27.2.1, real 220 pt notch): deep dormant **12.00 MB**, warm dormant **12.03 MB**, compact **18.84 MB**, expanded **38.66 MB**, Settings open **26.83 MB** / warm **25.47 MB**, post-churn **21.69 MB** (churn delta **-2.75 MB**, FD **0**), compact-playing presents/wakes/idle CPU **0 / 0 / 0.0295%** (three synth bars attached). Advisory evidence: startup high-water **67.05 MB** (settles to 12.61 MB), per-stage lifetime peaks compact **75.14 MB**, hover **86.95 MB**, expanded **88.33 MB**, Settings open **27.14 MB** / warm **25.83 MB**, churn max **113.00 MB**, and reveal latency warm p50 **106.06 ms** / p95 **111.86 ms**, release p50 **115.66 ms** / p95 **117.37 ms** (extra p95 **5.51 ms**, release parked 5/5). `Glance-v1.3.1-arm64.dmg` is **11 MB** (11,670,964 bytes), SHA-256 `fb1d25b9ab4685c584a2ab2246b5e4e33af55ed4fceec4d011d16f52dad8ba46`. Ceilings are unchanged from v1.3.0, and the 43-stage focus/cursor/key evidence remained unchanged.
>
> **v1.3.2 final gate — certified at `3167698` (ticket/82-release-v1.3.2).** The quiet-host certification ran on the reference Apple M4 (macOS 27.2.1, real 220 pt notch): deep dormant **11.91 MB**, warm dormant **11.91 MB**, compact **18.72 MB**, expanded **28.24 MB**, Settings open **26.33 MB** / warm **24.84 MB**, post-churn **21.27 MB** (churn delta **-0.30 MB**, FD **0**), compact-playing presents/wakes/idle CPU **0 / 0 / 0.0242%** (three synth bars attached). Advisory evidence: startup high-water **66.58 MB** (settles to 12.16 MB), per-stage lifetime peaks compact **75.05 MB**, hover **84.55 MB**, expanded **85.92 MB**, Settings open **26.81 MB** / warm **25.34 MB**, churn max **113.44 MB**, and reveal latency warm p50 **103.81 ms** / p95 **106.77 ms**, release p50 **114.96 ms** / p95 **117.01 ms** (extra p95 **10.23 ms**, release parked 5/5). `Glance-v1.3.2-arm64.dmg` is **11 MB** (11,712,856 bytes), SHA-256 `e58787c4b5be11793eec0348ec636cd47a8791f0f1c72f244259ffd52319e955`. Ceilings are unchanged from v1.3.1, and the 43-stage focus/cursor/key evidence remained unchanged.
>
> **v1.3.5 final gate — certified at `e3af49d` (`renewal/integration` / `gates/integration`).** Certified on the reference Apple M4 via the unified `glance-gate` pipeline (`40/40` fresh hidden stages `PROOF_OK`, `22/22` away stages PASS in 12m 45s, `APP IDENTITY PASS` `082c12373bfc9af6`, calibration `26B131-be74dced1e8f94d5` `RELEASE RECORD VERIFIED`): all 8/8 memory ranges under floor — deep dormant **15.38 MB**, warm dormant **15.41 MB**, warmed deep **22.31 MB**, compact **20.84 MB**, expanded **28.33 MB**, Settings open **26.84 MB** (displayed **26.89 MB**), Settings closed/warm **24.66 MB**; visible Settings open **97 ms** / first frame **99 ms** (`0` gaps), Tab 1 **15 ms** (`1` drop), Preview **8 ms** (`1` gap), idle CPU **0.016% / 0.004% / 0.088%**, graphics **0.00 MB**; compact-playing **0 presents / 0 wakes / 0.0235% idle CPU** (3 synth bars); real-cursor **10/10**, `LEVEL_ORDER PASS` (`layer 0`), `ORACLE PASS`, `PEER_TIE PASS`, `FIDELITY PASS`. `Glance-v1.3.5-arm64.dmg` is **12 MB** (`12,900,369` bytes), SHA-256 `334c1e101b6ba1a10aedbabae95ed649d5ca9c9da7b3a59fc6b84c7295595f24`.
>
> **v1.3.3 final gate — hidden gate PASS (expected canaries only), soak 10 runs/420 checks/0 flakes; calibration 26B131-b214bc39 on app code 2add7599 (visible oracle 225/0, real-cursor 10/10, REG-154 confirmation 6/6); visible Settings memory 26.22 MB open / 22.72 MB closed, graphics 0.00 MB; idle CPU 0.099/0.092/0.180 %.** Certified on the reference Apple M4 with the new background test harness (hidden tier: every interaction scenario, canaries and soak) plus a one-time real-cursor calibration on the release build (visible routing oracle, real-cursor calibration, visible memory). `Glance-v1.3.3-arm64.dmg` SHA-256 `6a23ffe1d2bbaacc9fbc2908fce23ebae2afdbfff1a44c077929305cbc9e698e`. Ceilings are unchanged from v1.3.2; two Settings timing residuals are disclosed in the changelog (#86).
>
> **v1.3 fixed canvas:** the overlay canvas is now **680 pt wide in every phase** (warm `680×44`, compact `680×52`, expanded `680×220`), so the panel origin never moves and the shell always grows from the hardware notch instead of sliding. The compact pill keeps its `460×38 pt` silhouette. The two extra 2× BGRA drawables cost about **+0.9 MiB warm** and **+0.4 MiB compact**; Deep Dormant is unchanged because its surface is released.
>
> **v1.3 memory work (development measurements, not final certification):** the Settings rebuild is a native AppKit window with no Metal host, measured at **~38–39 MB** peak/settled versus **~114 MB** with the Rune host; #63 releases the Rune overlay GPU device **3 s after collapse** and prewarms during the hover delay, returning the **~26 MB** AGX pool (idle footprint 18.7 → 14.8 MB) and pacing released grows at **~118 fps** (p50 8.34 ms, p95 9.42 ms). Album artwork is decoded **at the display size with ImageIO** (176 px result, no full-frame RGBA intermediate), and Rune's layer/atlas budgets cap isolated-group targets at two window layers (32 MiB) while glyph atlas pages grow on demand. The gate now samples a **40 ms per-stage peak** (advisory, with `/usr/bin/footprint` category evidence) and the #64 20-minute soak records the allocator floor: Malloc Small grows **33 → 39 MB** in 20 minutes and the process settles at **50.05 MB** with **77.7%** DefaultMallocZone fragmentation. No allocator change was kept. The certified final-gate figures are recorded above.
>
> **v1.2 Settings settle:** the Memory tab no longer publishes its first-paint compositor peak (measured 139–142 MB on the loaded reference host) as `CURRENT FOOTPRINT`. It shows `Measuring…` until the one-shot 2.5 s settle sample, then the settled ~42 MB value; the immediate sample still feeds the lifetime peak and subsystem gauges. The release gate now samples `settings_open`, `settings_open_warm`, compact and expanded at **≥14 s** with a second reading 2 s later (≤1 MB spread and **zero notch presents between the early and settled readings**), after the first-paint graphics/IOAccelerator pool releases (10–16 s on the reference host). It asserts the process footprint and the **displayed** Settings value are ≤55 MB with ≤15 MB dirty graphics, and keeps the compact ≤30 / expanded ≤46 ceilings. Ceilings are unchanged.
>
> **v1.2 focus and gate contract (historical):** hover, media, compact and automatic reveals never request overlay keys; Shelf keyboard mode is entered only by an explicit Shelf selection, and collapsing releases the keys. Settings opened through a one-shot focus session in v1.2; that contract was superseded on 2026-12-06 by #97 and [ADR 0003](./docs/adr/0003-focus-safety.md): the shipped panel is non-activating, closing activates nothing, and there is no restore target. Background gate/live runs use `show()` only. The release gate records the frontmost app, key window, cursor and activation before/after every stage and fails on any change, with a busy-host `--functional` mode that reports memory evidence without certifying ceilings and a quiet-host `--final` mode that certifies them.

---

## Features

### v1.3.6 Scope
- **User-facing fixes (#179–#185)** — Calendar fresh-grant refresh, Shelf drag-out to sandboxed apps, media shuffle/repeat truth, fullscreen false-positive pill hide, compact timer rollover and stale-source clearing, ephemeral AirDrop/QuickLook + AutoFill opt-out, and in-place compact-pill hover crossfade.
- **Memory and GPU controls (#120, #176)** — floor/maximum memory ranges for Settings and notch phases, lazy GPU creation on dormant launch, allocation counting only while the Memory page is shown; first cold Preview keeps the approved temporary 28 ms exception until v1.5.0.
- **Architecture renewal (Phases 3, 4, 5, 7)** — `glance-app` library + exhaustive executor, dev-only `glance-harness` and no behavioural env reads in the shipped binary, core-owned clocks/deadlines and explicit holds/surface state, declarative settings registry, single-owner media/Shelf/Calendar/input/display services, pure native UI foundation (`glance-design`, `glance-core::ui`, `glance-ui-native`, ADR 0015) with tested prototypes, and crate-layering checks.
- **Release status** — approved by the owner after hands-on testing; shipped as `Glance-v1.3.6-arm64.dmg`; hidden native tests and DMG checksum/codesign verified; full away `--final` certification was not re-run (last away record is v1.3.5).
- **Known** — Glance is ad-hoc signed; the native Phase 4 UI is a foundation/prototype and is not yet enabled in the visible product UI; remaining limits are in [Known Limits](#known-limits-v136).

### v1.3.5 Scope
- **Keyboard-safe inactive Settings (#155)** — Opening Settings no longer takes keyboard focus from the front app; the first click acts and commits its frame before handing keys to Settings, and clicking outside lets Settings fall behind normal windows (`layer 0`).
- **Compact pill alignment & layout modes (#154)** — Single-owner compact time row with 9 pt optical glyph rendering, contextual `0:0` colon height, and frame-drift self-heal across panel resizes, plus a **Compact Pill** layout setting (`Full` / `Minimal` / `None`) in Media Settings.
- **Hover reliability & Calendar polish** — Commit-gated expand priming, preserved compact focus rect on display changes, pointer resync after key-window resignation (fixing `Now → Shelf → Now` stationary-cursor collapse), and 12 pt left padding in the authorized Calendar pane.
- **Wide Settings two-column layout & bounded build turns** — Pages switch to a two-column layout when widened past `920 pt` detail width while keeping default sizes unchanged; Media layout, initial pane, and sidebar header are split into bounded turns.
- **Unified `glance-gate` certification (#156, #176)** — `crates/glance-gate` runs hidden prep + away certification + proof checks with floor/maximum memory ranges (`release.toml`).
- **Known** — Glance is ad-hoc signed; after updating, macOS may ask for Calendar access once more. Remaining timing and memory limits are disclosed in [Known Limits](#known-limits-v136).

### v1.3.4 Scope
- **Settings clipping fixed (#105, #106)** — Settings no longer opens with part of the page cropped or with a blank band. The page derives its size from the window on every install, attach and resize; the copied frame and the deferred layout chain that caused the bug are gone.
- **Taller Settings (#92)** — The default is 720×620 (620 pt instead of 500 pt), so General fits without scrolling. A window you resize keeps that size when you close and reopen Settings.
- **Non-activating Settings (#97)** — Opening Settings never pulls focus back from the app you are using, and closing it activates nothing ([ADR 0003](./docs/adr/0003-focus-safety.md)).
- **Preview collapses with Settings (#96)** — Closing Settings during a running Preview no longer leaves the notch open; a real hold still keeps it open.
- **Shelf durability (#93, #94, #95, #145)** — A corrupt `shelf.json` is preserved and the session enters recovery, so pasted content is never deleted after a bad load. Removed Glance-owned copies go to the macOS Trash under a friendly name; files on a disconnected volume stay visible with an "Offline" badge.
- **Calendar truth (#98, #99)** — The calendar opens on the current week, a navigated week snaps back on collapse, the displayed week is pinned so midnight never shifts it, and revoked access shows the permission prompt instead of an empty week.
- **Artwork ownership (#100)** — A cover is attached only to the track it belongs to; a cover for another track waits in the recent cache and is shown again when you skip back.
- **Private structured log (#90)** — One `key=value` event per line with a stable code, owner-only files, a 16 KiB line cap and bounded rotation. Titles, file names and paths are short per-install keyed hashes, never clear text.
- **Checked docs and release records (#102, #107, #108, #109, #142, #143)** — `scripts/check-docs.sh` verifies the current facts in CI, the ledger states each row's red proof, `release.toml` is the only ceiling source, and `--final` verifies an environment-bound calibration record instead of re-running the away tier.
- **Known** — Glance is ad-hoc signed; after updating, macOS may ask for Calendar access once more. Remaining timing and memory limits are disclosed in [Known Limits](#known-limits-v134-historical).

### v1.3.3 Scope
- **Native Settings Redesign (#84)** — Settings opens fast and no longer freezes. The window is built in stages, draws with layers only, and releases the notch GPU while it is open: about **27 MB open / 23 MB closed** with **0 MB graphics**. First clicks work on the first open, Preview plays the real notch reliably and returns the phase label to the live notch, the titlebar band and padding are restored, and AppKit callback panics are contained in release builds.
- **Hover Reliability** — Five independent causes are fixed: a dismissal fence that latched with the pointer away, closing Settings mid-build without notifying the notch, Settings left open behind another app, full-screen auto-hide blocking the prewarm a deliberate hover needs, and transitions re-arming the monitor while Settings was frontmost. Full-screen "Any App" still hides the automatic pill, but a deliberate hover opens the expanded player.
- **Calendar Grant Flow** — Granting access shows the week immediately and saves the setting; Reminders are requested separately after Events; Settings re-checks access on open/activation; every calendar edit refreshes the notch without a relaunch.
- **Media Truth** — Artist-less items show their source instead of a blank line, unknown/zero/live durations show `–:––`, and a media log records each transition. Netflix in full-screen Chrome is hidden by Full-Screen Auto-Hide "Any App" by design; set it to "Never" to keep the pill.
- **Reliability & Diagnostics** — Dev builds use an isolated data root and cannot touch your real config, Shelf or Drop Cache. Diagnostics go to one product log, `~/Library/Application Support/Glance/Logs/Glance.log` (the dev-only Settings geometry trace is replaced in #91): one `key=value` event per line with a stable code (for example `calendar.fetch`, `settings.open`, `hover.decision`, `panic`), owner-only permissions, each line capped at 16 KiB, rotated to `Glance.log.1` at 512 KiB (never wiped), and at most 512 KiB accepted per session. Song titles, file names and paths are written as short keyed hashes: the per-install key lives beside the log (`Logs/.diag-key`, owner-only), so hashes correlate within an install but cannot be matched across installs or by anyone who does not hold that key — correlation, not anonymity from someone who holds it. Set `GLANCE_DIAG_REVEAL_PRIVATE=1` only if you choose to share a fuller log. The [regression ledger](./docs/regressions.md) maps known bugs to guards and records each row's red proof; counts are computed by `scripts/check-docs.sh --ledger-summary`.
- **Known** — Glance is ad-hoc signed; after updating, macOS may ask for Calendar access once more.

### v1.3.2 Scope
- **Hour-Long Media (#82)** — The expanded time labels could be the stale compact glyph clock after the notch hid: `hide()` left the compact glyph layers visible, and the next expanded `apply()` returned early because its mode flag was already false. `hide()` now clears every glyph and restores the shared text layer, `enter_mode(false)` enforces the expanded layers, and `apply()` always rewrites both text layers so a same-frame update cannot leave elapsed blank. Expanded label boxes measure the longest format in play (`h:mm:ss` up to `10:00:00`, 43.92 pt at 9.5 pt) and the seek track shrinks by exactly the same width on both sides; compact slots grow from 5 to 8 glyph cells and shrink 9→7 pt only when needed. Tabular (`tnum`) digits keep `1:28:36 / 22:15` and `10:00:00` aligned with no clipping or overlap.
- **Hover Re-Arm Fence** — A passive focus re-arm with the cursor outside changed the tracker but never told the machine, so a deliberate-dismissal fence stayed set and hover stopped opening the notch; the same path could hold the compact stage's GPU pool (~99 presents and a ~54 MB dirty-graphics pool in the gate cross-check). A focus change now emits `Armed { pointer_inside }`, an outside re-arm clears the fence (and cancels a pending reveal), `sync_focus_pointer_appkit` re-evaluates without resetting a drag, and compact `PointerWakeArmed { pointer_inside:false }` restores click-through.
- **Cold First Settings Open** — On the very first Settings window, sidebar nav cells and labels swallowed `mouseDown`, so `NSTableView` never saw the click; custom `NSButton` subclasses also needed explicit forwarding. Nav-cell hit-testing now returns the cell and forwards `mouseDown` to the enclosing table, `ToggleView`/`FocusButtonView` forward to `NSButton`'s tracking path, and sidebar clicks drain the synthetic mouse-up so a stale up cannot break the next control. The real status-menu `⌘,` key equivalent and gear paths open and respond inactive or active; `⌘,` remains a status-menu key equivalent only, not a global hotkey.
- **Native Preview** — Preview is a native Core Animation notch miniature (body, shoulders and centre bump, palette ink on the card, compact → expanded → compact at the selected MotionSpec duration) plus a real-notch play through `SettingsAction::PreviewNotch`; inactive apps stay inactive, active Settings stays key. The Settings phase/status label now follows the real notch: the host relays every phase change (`ShowOverlay`, `EnterWarmDormant`, `ParkGpuSurface`, key request/release), and a telemetry sample captured during Preview can no longer roll the authoritative phase back to Expanded.
- **Testing Protocol** — Real-screen captures of our own bottom-left-placed windows, never forced redraws; the hour-media test parks its synthetic pointer outside before each scenario so the host cursor cannot choose the starting phase.

### v1.3.1 Scope
- **Settings Reliability (#79)** — The Settings crash was a `RefCell` re-entrancy: `setDocumentView:` posts `NSViewBoundsDidChangeNotification` synchronously while AppKit is still mutating the scroll view, and the observer re-borrowed Settings state on that stack. Bounds work is now coalesced and deferred to the next run-loop turn, every Settings AppKit callback is wrapped in `catch_unwind`, and state reads tolerate a busy borrow. Sidebar selection has one source of truth: selecting a row invalidates both the old and the new row in the same display pass, so exactly one accent pill survives. First-open clicks and keys route through the real controls while the window is not key, Preview animates from the shared MotionSpec, the explicit key-view loop returns to the sidebar table, and light/dark contrast fixes keep every label at ≥4.5:1.
- **Notch Parity & Coverage (#80)** — A renderer-independent `glance-e2e` suite drives the then-current **36 scenarios** through `NotchDriver`: lifecycle/pointer, media/battery, scoped `Cmd+V`/keys, Shelf/drag/drop, Calendar, displays/fullscreen and teardown. It passed **36/36** on both the virtual `CoreNotchDriver` and the real `LiveAppDriver` (real Rune renderer and platform, synthesized in-process `NSEvent`s, private pasteboard). The **600 s** live stress completed **746 scenarios** with zero invariant failures, and line coverage is **90.91%** (7765/8541). Notch-only contrast tokens fix the seek trough, battery gauge tracks, paused synth, disabled chevrons, drop-ready rim, AirDrop/tile borders and highlighted Shelf subtitle.
- **Testing Protocol** — Settings and notch evidence now comes from real-screen `CGWindowListCreateImage` captures of our own windows, placed at the screen's bottom-left and ordered front before sampling. Tests never call `displayIfNeeded`/`cacheDisplay` or force a redraw before a capture, so a stale AppKit row or a missing invalidation fails the run. Harness windows are env-gated, non-activating, and never touch the user's cursor, pasteboard, Helium or installed app.

### v1.3 Scope
- **Grow, Never Slide** — A fixed-width `680 pt` overlay canvas in every phase means the panel's horizontal origin never moves, so the shell always springs down and outward from the hardware notch instead of sliding in from the left. The compact pill keeps its `460×38 pt` silhouette; the canvas alone is wider. Collapse shrinks back into the notch symmetrically.
- **Native Compact Live Media** — The compact left wing is drawn natively: elapsed/duration text advances with one coalesced wake per displayed second from the rate-aware playback clock, and three seeded Core Animation synth bars are rendered by the window server. Zero left-wing Metal presents, no per-frame app work and no new thread while playing; the layers detach on pause, expand, dormant, battery alert or auto-hide, and Reduce Motion keeps the bars static.
- **Playback Clock Truth** — A provider position read that failed is *unknown*, never a known `0:00`. The clock keeps running when the same normalised content moves between Apple Music, Spotify and browser media, and treats a MediaRemote timestamp as the *measurement instant*: because Chromium browsers republish position only on play/seek/pause, the full non-negative age (often minutes during normal playback) is applied with playing-time rules — the first measured sample uses its full age, a playing sample is capped by the local playing episode plus receipt latency, and a resume after pause counts only transport latency. Measured observations are authoritative in both drift directions; receipt-aged AppleScript samples keep the stale-backward guard, and a metadata-only update followed by the first real measured position is a first sample, not a rewind (ADR 0002).
- **Calendar Access Without Relaunch** — Events and Reminders access are requested independently and non-blocking. Each grant and store-change notification re-reads status, recreates the `EKEventStore` and its observer, and fetches the week; expanding the notch re-checks status, so a grant made in System Settings shows up immediately and a stale refresh never downgrades it. Previous/next-week controls now flank the week strip as full-height 24 pt pill arrows (13 pt chevrons, 5% resting / 10% hover fill), with the header reduced to kicker, date, count and a dimmed-while-current Today pill.
- **Shelf AirDrop Column & Tiles** — The two-column Shelf returns: a full-height `154 pt` AirDrop drop column on the left and a `400 pt` tray of `88 pt` tiles on the right, four per page, up to 16 items. Tiles carry a native thumbnail (or category icon), title and subtitle; text entries render a text tile from their bounded first line, never the full text.
- **Image & Screenshot Paste** — Shelf paste reads file URLs, then image data (PNG preferred, then TIFF), then text. Images are size-checked before copying, materialised off the main thread through the bounded drop cache, stored content-addressed so a repeat paste does not duplicate, and staged as highlighted Shelf files; oversized or invalid images surface the existing rejection badge.
- **Multi-Selection & Delete** — Shelf selection is an ordered set with an anchor and lead item: plain click replaces, `Cmd`-click toggles, `Shift`-click extends. Dragging a selected tile carries the whole selection, `Cmd+C` copies every selected file and text in one pasteboard write, and `Space` Quick Looks the selected set. `⌫`/`⌦` removes the selection in one pass with a single save, ignores key repeat, selects a neighbour, and never touches the original files on disk.
- **Hover-Scoped `Cmd+V`** — While the notch is hover-expanded, one temporary Carbon `Cmd+V` hotkey (no Accessibility permission) pastes the clipboard into the Shelf and switches to the Shelf tab. It is released on pointer leave before the collapse delay and again on collapse/dormant/suspend/quit, is never registered in background or gate runs, never requests overlay keys, and yields to secure input (ADR 0003).
- **Native AppKit Settings** — The Rune/Metal Settings host is gone. A lazily created, drawn-rect AppKit window owns the sidebar, three pages, focus chain, Cmd-W/Esc close, appearance restyle and teardown; pages are built on demand and released on close. The Memory page keeps the settled `Measuring…` sample, per-session peak, resident/CPU/FD telemetry and the separate GPU-driver-pool row, with no periodic repaint. Measured **~38–39 MB** open/settled versus **~114 MB** with the Rune host; v1.3.3’s redesign further reduces this to **~27 MB open / ~23 MB closed** with **0 MB graphics**. Settings is a non-activating panel: opening keeps the user's app frontmost and closing activates nothing (#97; [ADR 0003](./docs/adr/0003-focus-safety.md)). The approved ceilings are in [ADR 0006](./docs/adr/0006-ceilings-policy.md) and [release.toml](./release.toml).
- **GPU Release & Prewarm** — Three seconds after the shell settles into Warm Dormant (and no reveal is pending), Glance drops the Rune surface, renderer and Metal device, returning the ~26 MB AGX graphics pool; the next hover prewarms during the existing hover delay so the grow still paces at **~118 fps**. The release is cancelled by hover, compact media, drag-in, Settings, display suspend and force-Deep-Dormant.
- **Bounded Memory Evidence** — The release gate samples stage-local peaks every 40 ms (peak, time-to-peak, settled, transient, time above settled, area) with `/usr/bin/footprint` category evidence, records the one-time startup high-water separately, and runs a 10-cycle fast churn. ImageIO decodes artwork directly to its 176 px display size instead of materialising a full-resolution RGBA frame, malloc-zone relief runs on a short-lived worker off the main thread, and Rune budgets isolated-group targets to two window layers (32 MiB cap) while growing glyph atlas pages on demand. A separate opt-in 20-minute `GLANCE_SOAK` / `--soak` stage replays the real hover/tab/calendar/media/Settings pattern for allocator evidence only; it asserts no ceiling (#64).
- **Unchanged Focus, Permission & Memory Contract** — Hover still never takes keyboard focus, v1.3 adds no permissions and no idle thread, and the deep/warm/compact/expanded/Settings ceilings and post-churn budget are unchanged. The gate gains a compact-playing stage that proves zero left-wing presents and at most one wake per displayed second.

### v1.2 Foundation
- **Focus-Safe Notch & Shelf Keyboard Mode** — Rune `KeyPolicy::Explicit` plus explicit `acceptsFirstMouse` keep the user’s app focused through hover, media clicks, compact and automatic reveals. Only an explicit Shelf selection requests keys; collapsing releases them. v1.2 shipped a one-shot Settings focus session; #97 superseded it on 2026-12-06 with the non-activating panel ([ADR 0003](./docs/adr/0003-focus-safety.md)): opening keeps the user's app frontmost and closing activates nothing. Background gate/live opens use `show()` only.
- **Shelf Text, Clipboard & Quick Look** — Shelf entries are files or text (`16` items, `64 KiB`/text, `256 KiB` total, exact-content dedupe). `Cmd+C` writes real `public.file-url`/`public.url` (path only as a text fallback), `Cmd+V` stages files or text, and `Space` opens native Quick Look for the selected file or text snippet. Drag-out remains a real file promise.
- **Symmetric Compact Mirror** — The compact pill grows to the full `460×38` silhouette with wings sized from the actual hardware housing (`123 pt` at the 202 pt synthetic notch, `114 pt` at the reference Mac's real 220 pt notch). The album cover clears the real housing by 8 pt and the left-aligned title/artist ellipsize inside the remaining wing. *(v1.3 supersedes the left-wing GPU spectrum/time with the native compact layer and fixes the canvas at `680×52`.)*
- **Concave Dynamic Notch Shell** — Native non-activating `NSPanel` floating flush above the macOS menu bar (`level = 27`), joining all Spaces including full-screen apps, with exact per-element click-through (`OverlayInput::Regions`), hardware notch geometry detection, and 120 Hz analytic spring physics.
- **Reliable Hover & Grow Entrance** — A 48×8 pt passive wake band with hysteresis, a 100 ms configurable edge-hover default, synthetic re-arm for a cursor already at the notch, and deliberate-dismissal fencing. The shell opens as a two-frame grow from the exact previous notch geometry (height-led, fixed top/center) and collapses before the overlay resizes; Reduce Motion settles immediately. *(v1.3's fixed canvas removes the residual slide when the overlay widened.)*
- **Music Live Activity & Controls** — Event-driven Apple Music and Spotify tracking, plus a lazy Browser & System Media source (bundled BSD-3 MediaRemote adapter that runs only while browser/system audio plays), cardless expanded playback controls, neutral OKLCH fallback tint, and a full-width interactive seek scrubber. *(v1.3 moves the compact time and synth to the native layer.)*
- **Battery Live Activity** — Event-driven IOKit power-source notifications for plug/unplug, charging state, percentage, and Low Power Mode without polling.
- **Native Drop Zones & File Shelf** — A Glance-owned AppKit drag destination installs on the notch overlay, routes Finder files, file promises, and bounded image payloads by pointer zone, highlights only the zone under the pointer, and shows a neutral drop-ready rim elsewhere. Shelf items keep persisted security-scoped bookmarks and 96 px LRU QuickLook thumbnails with native drag-out. The Shelf also accepts text, supports `Cmd+C`/`Cmd+V`, and previews files or text with native Quick Look on `Space`.
- **AirDrop & Quick Share** — Drop onto the AirDrop zone to start macOS's native `NSSharingService` immediately (never staged onto the Shelf), or share staged shelf items lazily; direct AirDrop is centered on the active display through a lazy transparent host while the Share picker stays notch-anchored, and completions/cancels/failures stay in the zone.
- **Week Calendar & Scrollable Day** — Lazy `EventKit` integration loads one week in a single predicate, shows a seven-date bar with today marker, previous/next-week and Today controls, and a bounded scrollable list of every event/reminder for the selected day with DST-correct day boundaries.
- **Plain Underline Tabs** — The active Home/Shelf tab is a plain typographic label with one matched 1 px glacier underline; the segmented capsule and per-section card fills are gone.
- **Multi-Monitor & Full-Screen Auto-Hide** — Persistent per-display UUID targeting with automatic screen-change adaptation and full-screen media auto-hide so video playback stays unobstructed, including browser media through its real source bundle.
- **Lazy Settings & On-Demand `procwatch` Monitor** — Secondary window with zero GPU cost when closed, providing notch tuning, Browser & System Media status/memory, and an on-demand process footprint/CPU/FD inspector sampled on open, once at ~2.5 s after the window settles, on Refresh, and after Trim & Park. *(v1.3 replaces the Rune host/runtime with a native AppKit window: no Metal device, pages built on demand, released on close.)*
- **Background-Safe Gate** — The release/live gate records frontmost app, key window, cursor and activation before/after every stage. `--functional` exercises every stage on a busy host without certifying memory ceilings; `--final` is the quiet-host certification. The Shelf stage proves key suppression (`forwarded=0`, `suppressed≥1`). Memory limits are ranges: the **floor** is the development goal (below it is good, never a failure) and the **maximum** (floor + 5 MB) only decides whether a release is blocked; a reading between them passes and is reported with its distance above the floor (ADR 0006).
- **Rust Artifact Hygiene** — `scripts/prune-rust-artifacts.sh` keeps active/recent targets and the current Rune checkout, skips entirely while cargo/rustc is alive, and runs weekly via `scripts/install-macos-prune-rust.sh`.
- **Minimal Permission Footprint** — v1.2 requires **no Accessibility permission** and **no Camera permission**.
- **Honest Media-Helper Budget** — The helper-off gate preserves the v1 cold/warm ceilings. While browser media is active, Settings discloses the helper's measured memory; the v1.1 reference measurement was **20.5 MB resident / 5.6 MB phys_footprint** while streaming, and helper-inclusive totals are reported as app + helper separately.

---

## Architecture

Glance is a nine-crate Rust workspace: `glance-design` (pure design tokens, motion, geometry
and shapes), `glance-core` (domain), `glance-macos` (macOS adapters and native windows),
`glance-ui` (Rune views), `glance-ui-native` (AppKit/Core Animation native backends and the
event-driven surface runtime for the shared pure UI kernel), `glance-app` (accessory entrypoint as
a library), the dev-only `glance-harness` harness binary, the dev-only `glance-e2e` parity seam and
the dev-only `glance-gate` Gate runner. The crate table, dependency direction, Rune pin and release
profile live in [docs/architecture.md](./docs/architecture.md); `Cargo.toml` is the crate-list
authority.

### Three-Tier Lifecycle Flow

```mermaid
stateDiagram-v2
    [*] --> WarmDormant

    WarmDormant: Tier 0a — Warm Dormant
    WarmDormant: Hidden alpha-0 panel, passive edge monitor (0.4 ms wake)

    DeepDormant: Tier 0b — Deep Dormant
    DeepDormant: Metal surface parked & caches trimmed (15-30 ms wake)

    CompactPill: Tier 1 — Compact Pill
    CompactPill: 460x38 pt live music / 408x38 battery activity (680x52 canvas)

    ExpandedNotch: Tier 2 — Expanded Notch
    ExpandedNotch: 640x190 pt Home (Music + Calendar) & Shelf (Drop + AirDrop)

    WarmDormant --> DeepDormant: 60s quiet
    WarmDormant --> CompactPill: Media / Battery event
    DeepDormant --> CompactPill: Media / Battery event
    WarmDormant --> ExpandedNotch: Top-edge hover / Drag / Hotkey
    DeepDormant --> ExpandedNotch: Top-edge hover / Drag / Hotkey
    CompactPill --> WarmDormant: Activity idle
    CompactPill --> ExpandedNotch: Hover / Click / Drag
    ExpandedNotch --> CompactPill: Collapse (activity running)
    ExpandedNotch --> WarmDormant: Collapse (idle)
```

---

## Building from Source

### Prerequisites
- **macOS 14 (Sonoma)** or later (Apple Silicon recommended)
- **Xcode Command Line Tools** (`xcode-select --install`)
- **Rust `1.100.0`** (Edition 2024 — pinned via `rust-toolchain.toml`)

### Commands

```bash
# Run workspace unit tests (state machine, downscaler cap, LRU eviction)
cargo test --workspace

# Render deterministic headless Metal PNG snapshots & element trees
cargo run -p glance-app --features dev-tooling -- \
  --scene expanded-home \
  --snap target/snaps/expanded-home.png \
  --tree target/snaps/expanded-home.json

# Build optimized release binary & package Glance.app. The default bundle id is the dev id;
# only an explicit `--production` (as package-dmg.sh uses) produces the shipped identity.
cargo build --release -p glance-app
./scripts/bundle-macos.sh

# Run the helper-off background gate against dist/Glance.app (macOS, busy-host safe;
# reports memory evidence without certifying any memory ceiling)
./scripts/verify-release-gate.sh

# Quiet-host release acceptance with every v1 ceiling. Verifies the bound calibration
# record from release.toml; it never re-runs the away tier.
./scripts/verify-release-gate.sh --final --hidden

# The hidden tier runs the Mac gate against three canaries whose exact bundle id and binary
# hash are pinned in tools/vsession/canaries/identity.json. The gate resolves them from one
# root (default $HOME/dev/glance-v13); export GLANCE_CANARY_ROOT to point at another
# checkout. Explicit VSESSION_CANARY027/VSESSION_PRE076/VSESSION_CANARY_ACT overrides must
# still live under GLANCE_CANARY_ROOT (or set GLANCE_CANARY_ROOT to cover them), because
# scripts/vsession-canary-identity.sh confines canary paths to that root.
GLANCE_CANARY_ROOT=$HOME/dev/glance-v13 ./scripts/verify-release-gate.sh --final --hidden

# Re-record the one-time real-cursor calibration (explicit user-approved away window only;
# writes the record --final verifies).
./scripts/verify-release-gate.sh --recalibrate --user-approved-away <token>

# Prepare every hidden half while the user still works. No approval words are needed yet: the
# rehearsal's synthetic permission only covers a running Glance so the plan can be walked.
# Prepare compiles the quit helper but never starts it and never quits or touches the user's
# Glance; the real away run and a standalone `glance-gate rehearse --for away` still refuse
# approval.scope unless the user allowed quitting it.
cargo run -p glance-gate -- prepare --for away

# Build the signed app and Glance-v1.3.6-arm64.dmg installer
./scripts/package-dmg.sh
```

### Evidence

Generated gate dumps, captures and soak output are not committed. `scripts/evidence_archive.py`
writes each run outside the checkout and keeps the newest three runs per tier; the live root,
retention and the recovery of the pre-renewal dumps (git history plus a host-local copy) are
documented in [docs/evidence.md](docs/evidence.md). The December 2026 audit under
[docs/audit/2026-12](docs/audit/2026-12/) is frozen input, not a run archive.

---

## Roadmap

> **Historical release notes.** Each section records what that release delivered and the
> ceilings documented at the time; this is not the current contract: current ceilings are
> [ADR 0006](./docs/adr/0006-ceilings-policy.md), the current Settings focus contract is
> [ADR 0003](./docs/adr/0003-focus-safety.md), and the v1.3.5 notes are in
> [CHANGELOG.md](./CHANGELOG.md).

### v1.3.6 (Shipped)
- [x] Calendar fresh grant, Shelf drag-out to sandboxed apps, media shuffle/repeat truth, fullscreen pill false-positive, compact timer rollover/stale media, ephemeral helpers/AutoFill opt-out, compact hover crossfade (#179–#185)
- [x] Memory ranges by floor/maximum, lazy GPU launch, Memory-page-only allocator counting; Preview 28 ms temporary exception (#120, #176)
- [x] Phase 3 library/executor/harness split, core clocks/deadlines, explicit holds/surface state, settings registry, core free of Rune/procwatch/gate (#122–#129)
- [x] Phase 5 media/Shelf/Calendar/input-display single owners production-wired (#133–#139)
- [x] Phase 4 native UI foundation: ADR 0015 Design B, `glance-design`, `glance-core::ui`, `glance-ui-native`, proto runners, Rune-free controllers (#131)
- [x] Phase 7 evidence/docs/architecture layering (#142–#144); gate/Stage Host/Shadow Mode/fast-gate updates from `main` included
- [x] Owner approved after hands-on test of the combined all-phases build; `Glance-v1.3.6-arm64.dmg` (12,614,748 bytes, SHA-256 `cdb6caedd37585186965721090656ca1d9aa052c604d098fe3669ae9cf68364f`, app commit `356fea7`) published on GitHub Releases; checksum, ad-hoc codesign and hidden native tests verified (core family 1021/0/2, app 13/0, macOS lib 49/0, UI 135/0)

### v1.3.5 (Shipped)
- [x] Compact pill time row (#154): one layout rule and one owner for elapsed, slash and duration, 9 pt optical glyph rendering, contextual colon height, cleared autoresizing mask + frame-drift self-heal, plus `Full` / `Minimal` / `None` Compact Pill layout setting
- [x] Keyboard-safe Settings (#155): inactive open keeps the keyboard with the front app, first click acts before handing keys over, normal window level (`layer 0`) yields behind clicked apps
- [x] Hover reliability & Calendar polish: commit-gated expand priming, preserved compact focus rect on display changes, key-resign pointer resync (`Now → Shelf → Now`), 12 pt authorized Calendar left padding
- [x] Wide Settings two-column layout (`>= 920 pt` detail width) and bounded pre-show / Media layout turns (`initial_pane` `15.8 ms`, `sidebar_header` `1.86 ms`)
- [x] Unified `glance-gate` certification harness (#156, #176): `prepare --for away`, `run --mode away`, `proved`, host-verified rehearsal, floor/max memory ranges
- [x] Certified final gate at `e3af49d`: `40/40` hidden fresh (`PROOF_OK`), `22/22` away stages (`12m 45s`), `8/8` memory ranges under floor (deep **15.38 MB**, warm **15.41 MB**, warmed deep **22.31 MB**, compact **20.84 MB**, expanded **28.33 MB**, Settings open **26.84 MB** / displayed **26.89 MB** / warm **24.66 MB**), compact-playing **0 presents / 0 wakes / 0.0235% idle CPU**, real-cursor **10/10**, `LEVEL_ORDER PASS`, calibration `26B131-be74dced1e8f94d5`
- [x] `Glance-v1.3.5-arm64.dmg` — 12,900,369 bytes, SHA-256 `334c1e101b6ba1a10aedbabae95ed649d5ca9c9da7b3a59fc6b84c7295595f24`

### v1.3.4 (Shipped)
- [x] Settings clipping fixed (#105, #106): pages derive their size from the window on install, attach and resize; the copied frame and the deferred layout chain are gone
- [x] Taller Settings (#92): 720×620 default (620 pt instead of 500 pt), General fits without scrolling, and a user-resized window keeps its size on reopen
- [x] Non-activating Settings (#97): opening keeps the user's app frontmost and closing activates nothing
- [x] Preview collapses with Settings (#96): a running Preview follows the normal collapse path; a real hold still keeps the notch open
- [x] Shelf durability (#93, #94, #95, #145): corrupt shelf preserved and recovery entered, cache collection only after a durable save and a valid load, removals go to the Trash, offline entries stay visible
- [x] Calendar truth (#98, #99): current week by default, snap back on collapse, absolute week pin, revoked access shows the permission prompt
- [x] Artwork ownership (#100): a delivery is attached only to its own track, non-selected covers wait in the recent cache
- [x] Private structured log (#90): bounded `key=value` events, owner-only files, keyed hashes for personal content
- [x] Release integrity (#101, #102, #103, #104, #107, #108, #109, #142, #143, #147, #148, #149): Linux CI, honest ledger, typed harness seam, content checks, environment-bound calibration, one ceilings file, deferred hidden memory, checked docs
- [x] Gate that doesn't disturb what it measures (#151, #152): read-only focus probe, zero notch presents in every settled window, settled input comparison
- [x] Visible final gate — certified at `914edea`: deep **15.92 MB**, warm **15.99 MB**, compact **21.24 MB**, expanded **28.69 MB**, Settings open **26.53 MB** / warm **24.52 MB**, post-churn **22.77 MB** (churn delta **-0.30 MB**, FD **0**), compact-playing **0 presents / 0 wakes / 0.0292% idle CPU**; soak 10 runs / 420 checks / 0 flakes; real-cursor record `26B131-e820d3e292ad1a90` (10/10)
- [x] `Glance-v1.3.4-arm64.dmg` — 13,227,803 bytes, SHA-256 `1eec089b1ce90812e91b3eb6bcb3187bc25b860e4973cf1e8c7af56ba6b7de78`

### v1.3.3 (Shipped)
- [x] Native Settings redesign (#84): staged open, layer-only drawing, ~27 MB open / ~23 MB closed, 0 MB graphics, first clicks, reliable Preview, restored padding, release crash containment
- [x] Hover reliability (#84): five wedges fixed, one Settings-modal invariant, deliberate hover in full-screen
- [x] Calendar grant flow (#84): immediate week, saved setting, sequential Reminders, recheck on open/activate, live refresh on every edit
- [x] Media truth (#84): source fallback for artist-less items, `–:––` for unknown/live durations, media transition log, full-screen policy documented
- [x] Data isolation (#84): dev/harness data root separated by bundle identity; no production config/Shelf writes
- [x] Diagnostics + regression ledger (#84): `Logs/hover.log`, `Logs/Glance.log`; every [ledger](./docs/regressions.md) entry names its tagged guard and its red proof
- [x] Final gate (hidden tier + real-cursor calibration) — `hidden gate PASS (expected canaries only), soak 10 runs/420 checks/0 flakes; calibration 26B131-b214bc39 on app code 2add7599 (visible oracle 225/0, real-cursor 10/10, REG-154 confirmation 6/6); visible Settings memory 26.22 MB open / 22.72 MB closed, graphics 0.00 MB; idle CPU 0.099/0.092/0.180 %`
- [x] `Glance-v1.3.3-arm64.dmg` — SHA-256 `6a23ffe1d2bbaacc9fbc2908fce23ebae2afdbfff1a44c077929305cbc9e698e`

### v1.3.2 (Shipped)
- [x] Hour-long media (#82): expanded labels own the clock again after hide, `h:mm:ss` widths grow to 10 h on both sides of the seek track, compact slots 5→8 glyphs with tnum digits
- [x] Hover re-arm fence (#82): outside focus re-arm emits `Armed { pointer_inside }`, clears the dismissal fence and pending reveal, restores click-through and frees the compact GPU pool
- [x] Cold first Settings open (#82): nav cells/labels forward `mouseDown` to the table, custom buttons forward to `NSButton`; real status-menu `⌘,` and gear paths respond inactive/active (⌘, remains a status-menu equivalent, not a global hotkey)
- [x] Native Preview + phase label (#82): Core Animation miniature and real-notch play; host relays every phase change and stale telemetry can no longer pin the footer to Expanded
- [x] Quiet-host final gate — certified at `3167698`: deep **11.91 MB**, warm **11.91 MB**, compact **18.72 MB**, expanded **28.24 MB**, Settings open **26.33 MB** / warm **24.84 MB**, post-churn **21.27 MB** (churn delta **-0.30 MB**, FD **0**), compact-playing **0 presents / 0 wakes / 0.0242% idle CPU**; ceilings unchanged (deep 18 / warm 22 / compact 30 / expanded 46 / Settings 55 MB, post-churn ≤30, churn <2, FD 0, idle CPU <0.05%)
- [x] `Glance-v1.3.2-arm64.dmg` — 11 MB (11,712,856 bytes), SHA-256 `e58787c4b5be11793eec0348ec636cd47a8791f0f1c72f244259ffd52319e955`

### v1.3.1 (Shipped)
- [x] Settings reliability (#79): bounds-change observer work deferred out of the AppKit callback to break the `RefCell` re-entrancy crash; every Settings callback panic-guarded; one sidebar selection repainting both the old and new rows; first-open clicks/keys route through the real controls; Preview from the shared MotionSpec; explicit key loop returns to the sidebar; light/dark contrast ≥4.5:1
- [x] Notch parity (#80): renderer-independent 36-scenario suite on virtual + live drivers (**36/36 each**), 600 s live stress (**746 scenarios**, zero invariant failures), **90.91%** line coverage, notch-only WCAG AA contrast fixes
- [x] Testing protocol: real-screen captures of our own bottom-left-placed windows, never forced redraws; stale rows and missing invalidations now fail the run
- [x] Quiet-host final gate — certified at `eacd097`: deep **12.00 MB**, warm **12.03 MB**, compact **18.84 MB**, expanded **38.66 MB**, Settings open **26.83 MB** / warm **25.47 MB**, post-churn **21.69 MB** (churn delta **-2.75 MB**, FD **0**), compact-playing **0 presents / 0 wakes / 0.0295% idle CPU**; ceilings unchanged (deep 18 / warm 22 / compact 30 / expanded 46 / Settings 55 MB, post-churn ≤30, churn <2, FD 0, idle CPU <0.05%)
- [x] `Glance-v1.3.1-arm64.dmg` — 11 MB (11,670,964 bytes), SHA-256 `fb1d25b9ab4685c584a2ab2246b5e4e33af55ed4fceec4d011d16f52dad8ba46`

### v1.3.0 (Shipped)
- [x] Grow-not-slide: fixed `680 pt` canvas in every phase (warm `680×44`, compact `680×52`, expanded `680×220`); compact pill stays `460×38`
- [x] Native compact live media: 1 Hz coalesced elapsed/duration wakes, three seeded Core Animation synth bars, zero left-wing Metal presents, Reduce Motion static
- [x] Clock truth: unknown positions never render `0:00`, provider switch keeps time, stale samples never rewind, MediaRemote measurement age applied as playing time (minutes-old Chromium timestamps accepted), notch-open probe while streaming
- [x] Calendar access without relaunch: independent Events/Reminders prompts, store recreation on grant/change, expand-time re-check, no downgrade on refresh
- [x] Calendar week arrows: full-height 24 pt pill controls flanking the week strip, 13 pt chevrons, dimmed-while-current Today pill
- [x] Shelf AirDrop column (`154 pt`) + `88 pt` thumbnail tiles, four per page, text tiles from the bounded first line
- [x] Image/screenshot paste: PNG→TIFF image data materialised off-main, content-addressed dedupe, clear rejection badge
- [x] Multi-select (`Cmd`-click toggle, `Shift`-click extend) with whole-selection drag/copy/Quick Look, `⌫`/`⌦` removal in one save, originals untouched
- [x] Hover-scoped `Cmd+V` through a temporary Carbon hotkey; no focus request, released on pointer leave, blocked in background/gate runs
- [x] Native AppKit Settings: no Rune/Metal host or GPU device, pages built on demand and released on close, **~114 MB → ~38–39 MB** settled, v1.3 focus handoff and restore as shipped (superseded by #97: non-activating panel, no close-time activation; [ADR 0003](./docs/adr/0003-focus-safety.md))
- [x] GPU lifetime: release the Rune overlay device **3 s after collapse**, hover prewarm at full refresh — **~26 MB** AGX pool returned, **~118 fps** released grow
- [x] Memory work (#52): ImageIO artwork decode at display size (176 px), off-main malloc-zone relief, Rune window-scaled layer budget and on-demand glyph atlas pages, advisory per-stage peak gate (40 ms sampler + category evidence)
- [x] #64 advisory 20-minute malloc soak (`GLANCE_SOAK` / `--soak`); records the fragmentation floor with no ceiling and ships no allocator change
- [x] Quiet-host final gate — certified at `00cb027`: deep **12.05 MB**, warm **12.05 MB**, compact **18.99 MB**, expanded **30.63 MB**, Settings open **26.24 MB** / warm **24.78 MB**, post-churn **21.25 MB** (churn delta **-0.38 MB**, FD **0**), compact-playing **0 presents / 0 wakes / 0.0314% idle CPU**; ceilings unchanged (deep 18 / warm 22 / compact 30 / expanded 46 / Settings 55 MB, post-churn ≤30, churn <2, FD 0, idle CPU <0.05%)
- [x] `Glance-v1.3.0-arm64.dmg` — 11 MB, SHA-256 `7273c8ef2530684aaa063b8fdd0610142abd56d575b50ca6ba61617685c84bc4`

### Known Limits (v1.3.6)

- **Full away `--final` certification was not re-run for v1.3.6:** release was approved after
  owner hands-on testing of the combined build plus hidden native tests and DMG verification; the
  last away certification record remains v1.3.5.
- **Phase 4 native UI is a foundation/prototype:** `NativeSettingsController` and
  `NativeNotchController` plus the AppKit/Core Animation foundation are compiled and tested, but
  the shipped visible Settings/Notch surfaces still use the existing runtime until Phase 6/cutover.
- **Cold first Preview** keeps the approved temporary `28 ms` ceiling exception until v1.5.0.
- **Ad-hoc signing:** Glance is not notarised; after updating, macOS may ask for Calendar access
  once more.

### Known Limits (v1.3.5, historical)

- **Post-frame Settings key-transition stall (`31–42 ms`, #155):** on the first click inside an
  inactive Settings window, the click acts and commits its frame first, and AppKit's subsequent
  `makeKeyWindow` round-trip takes `31–42 ms` once to hand keyboard focus to Settings. Subsequent
  clicks while Settings is key have zero transition stall.
- **3-cycle visible Settings closed memory delta:** cycle 1 closed at `24.25 MB` (under floor),
  while cycles 2–3 settled at `25.33 / 25.38 MB` (`+1.08 / +1.13 MB`, well below the approved
  ceiling in [ADR 0006](./docs/adr/0006-ceilings-policy.md); the final memory gate's
  `settings_open_warm` measured `24.66 MB`).
- **An open notch holds extra GPU memory for a while after each redraw,** as in earlier releases,
  and for longer while the Mac is busy. The active browser-media helper can cause a needless
  redraw every 5 s (#135). The native notch removes this cost (#67).
- **Ad-hoc signing:** Glance is not notarised; after updating, macOS may ask for Calendar access
  once more.

### Known Limits (v1.3.4, historical)

- **Presenting the Settings window missed its internal 8 ms budget in the hidden runs of both
  releases:** 14.5–20.4 ms (v1.3.3: 14.1–16.9 ms). Most of it is the two WindowServer round-trips
  that make the window active and key in the test path.
- **Preview varies from run to run.** The visible run measured 9 ms with 1 dropped frame, within
  its 18 ms / 3-frame limit. One of four hidden runs went over it; three of four did on v1.3.3.
- **The first Settings page build has little headroom:** 25.1 ms visible and 25.3–26.8 ms hidden,
  against 28 ms.
- **The Memory page idles above its 0.1 % CPU target:** 0.148 % in the visible run (v1.3.3:
  0.180 %).
- **Closed Settings memory grew 1.03 MB by the third open and close,** against a 1.0 MB target. It
  stayed under the 24.4 MB ceiling.
- **The REG-154 check on the old build gave no usable evidence this time.** The gate recorded
  0 of 6 toggles and no row commits on it, probably because it can no longer read that build's
  log format.
- **An open notch holds extra GPU memory for a while after each redraw,** as in earlier releases,
  and for longer while the Mac is busy. The active browser-media helper can cause a needless
  redraw every 5 s (#135). The native notch removes this cost (#67).

### Known Issues (v1.3.3, historical)

- **Startup GPU high-water 71–95 MB.** One-time Metal/AGX shader, archive and drawable pools are paid at launch; the process settles to the measured dormant footprint. Recorded by `GATE_STARTUP_PEAK`, not a ceiling.
- **Hover GPU-driver pool ~55 MB while the Rune notch draws.** `Owned physical footprint (unmapped) (graphics)` while the Metal overlay is live; reclaimable after idle and freed when #63 drops the device.
- **Malloc fragmentation floor ~50 MB with Metal.** DefaultMallocZone reserves ~60 MB while only ~17 MB is live (77.7% fragmented in the 20-minute soak); the Metal binary-archive re-parse after a GPU release seeds the small-allocation churn. No allocator experiment beat this floor (mimalloc, GPU retention, extra pressure relief).
- **Fix planned for v1.4.0.** The native Core Animation notch removes the Metal device, drawable and AGX pool (prototype measured 16.44 MB settled / 16.61 MB lifetime peak at 120 fps); the v1.3.2 certified numbers above (gate `3167698`) are the previous baseline; v1.3.3 certified numbers are `hidden gate PASS (expected canaries only), soak 10 runs/420 checks/0 flakes; calibration 26B131-b214bc39 on app code 2add7599 (visible oracle 225/0, real-cursor 10/10, REG-154 confirmation 6/6); visible Settings memory 26.22 MB open / 22.72 MB closed, graphics 0.00 MB; idle CPU 0.099/0.092/0.180 %`.
- **⌘, is not a global hotkey.** It works only as the status menu's key equivalent (or the gear button); with the menu closed no global shortcut is registered.
- **Ad-hoc signing.** Glance is not notarised; after updating, macOS may ask for Calendar access once more.

### v1.2.0 (Shipped)
- [x] Monochrome Studio notch: black-dominant, cardless 54/46 media-calendar split, centered player/empty state, plain underline tabs, system SF Pro Text/tabular figures, one glacier accent
- [x] Media truth: monotonic playback clock, lifecycle probe/grace/watchdog, artwork retained across pause/play/helper restart/Deep Dormant
- [x] Native 1 Hz media time (4 Hz scrubbing), first-frame wake content, MotionSpec speed 0.5×–2×, neutral system Settings with `Measuring…` → settled footprint
- [x] Focus-safe notch: `KeyPolicy::Explicit`, no key/focus capture on hover/media/expand, Shelf keys only on explicit selection, native Settings focus handoff and restore as shipped in v1.2 (superseded by #97: non-activating panel, [ADR 0003](./docs/adr/0003-focus-safety.md)), background show-only opens
- [x] Shelf text, file/text clipboard, native Space Quick Look, paste-into-Shelf, tab switch and highlight
- [x] Symmetric 460-wide compact mirror with cover left of left-aligned title/artist and live elapsed/duration on the left
- [x] Settled release gate for Settings/compact/expanded; Rune lazy atlas + at-rest release; Settings Host/Runtime released on close; background-safe functional/final modes with focus/cursor/key evidence
- [x] Rust artifact hygiene: dry-run/apply prune script, weekly LaunchAgent and post-gate hook
- [x] `Glance-v1.2.0-arm64.dmg` package — quiet-host final gate green; 11 MB, SHA-256 `ec3662505b41437e7620a53265a6388acc54418c6e75279b7ca20e4b33010c07`

### v1.1.0 (Shipped)
- [x] Native overlay drop destination with zone-accurate Shelf/AirDrop highlighting and promise/image payloads
- [x] 100 ms wake-band hover, synthetic re-arm, two-frame grow entrance, deferred collapse, Reduce Motion
- [x] Content-carrying matched Home/Shelf tab capsule (superseded by the v1.2 plain underline tabs)
- [x] One-week calendar with seven-date bar, week navigation, Today, day selection, and scrollable schedule
- [x] Browser & System Media through a lazy, bundled BSD-3 MediaRemote adapter with helper status/memory disclosure
- [x] Helper-off release gate preserved; helper-on totals reported separately
- [x] `Glance-v1.1.0-arm64.dmg` package (ad-hoc signed)

### v1.0 (Shipped)
- [x] Architecture blueprint, forensic memory audit & brand identity
- [x] Rust workspace scaffold (`1.100.0`) + Rune `metal-backend` integration
- [x] Concave `NotchShape` shell, Tier 0 two-stage Dormant mode & passive top-edge wake
- [x] Multi-monitor display switching & full-screen media auto-hide
- [x] Music live activity & controls (Apple Music / Spotify native)
- [x] Battery live activity (IOKit)
- [x] File Shelf (`on_drop_files` / `drag_out` / 16-item LRU thumbnails) & AirDrop
- [x] Lazy Calendar & Reminders (`EventKit`)
- [x] Lazy Settings window & on-demand `procwatch` memory dashboard

### v2 (Planned)
- [ ] On-demand Webcam Mirror via zero-copy `CVMetalTextureCache` (`NativeSurface`)
- [ ] Optional Lock Screen overlay & trackpad swipe gestures

---

## Brand Assets

| Asset | Purpose | Format |
| :--- | :--- | :--- |
| [assets/logo.png](./assets/logo.png) | Official README & brand mark (abstract squircle) | `512×512` RGBA PNG |
| [assets/app-icon.png](./assets/app-icon.png) | macOS HIG Dock / `.icns` master icon | `1024×1024` RGBA PNG |
| [assets/logo.svg](./assets/logo.svg) | Scalable geometric vector master | SVG |
| [assets/menubar-icon.svg](./assets/menubar-icon.svg) | macOS template status bar icon | `24×24` SVG |

---

## Acknowledgments

- **[Rune](https://github.com/heyimteee/rune)** by Anomaly — native GPU-rendered Rust UI framework, Metal backend, and `procwatch`.
- **[Boring Notch](https://github.com/TheBoredTeam/boring.notch)** by TheBoredTeam — primary UX inspiration and baseline reference.

---

<div align="center">
  <sub>Crafted for speed, silence, and memory discipline.</sub>
</div>
