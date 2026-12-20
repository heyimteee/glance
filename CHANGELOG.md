# Changelog

> **Release notes are historical.** Each section records the release it names; the top section
> is the latest release; a section is marked unreleased until it ships. Current ceilings are in
> [ADR 0006](./docs/adr/0006-ceilings-policy.md) and the current architecture is in
> [docs/architecture.md](./docs/architecture.md).

## v1.3.6 — 2026-12-20

Stable reliability and architecture-renewal release on top of v1.3.5, approved by the owner
after hands-on testing of the combined all-phases test build (`Glance-v1.3.6-allphases-arm64.dmg`,
commit `d7c135f`). The shipped DMG is built from this release's final code commit and verified for
checksum, mounted ad-hoc code signature and hidden native test suites; the full away `--final`
certification was not re-run for this build (the last certified away record remains v1.3.5).

### Notch, media, calendar and Shelf fixes

- **Calendar grant works immediately (#179)** — freshly granted EventKit access populates the
  calendar without requiring an app relaunch.
- **Shelf drag-out to sandboxed apps (#180)** — drag-and-drop to WhatsApp and other sandboxed or
  Catalyst apps works through the ephemeral share path.
- **Shuffle and repeat truth (#181)** — controls appear only for sources that support them; the
  advertised state follows the active player instead of hardcoded MediaRemote calls.
- **Fullscreen auto-hide false positive (#182)** — Notification Center's layer-23 overlay no
  longer hides the Compact Pill.
- **Compact pill timer and stale media (#183)** — elapsed time stops at the track end and clears
  stale songs; adapter clear and source-app quit clear stale media sessions.
- **On-demand helpers / AutoFill (#184)** — AutoFill is opted out and AirDrop/QuickLook run in an
  ephemeral helper that exits to zero idle XPC memory.
- **Compact pill hover crossfade (#185 / REG-T185-1)** — compact wings stay pinned in place and
  fade in place on expand instead of sliding expanded metadata across the pill.
- **Memory ranges and lazy GPU (#176, #120)** — Settings and notch memory are enforced as
  floor-to-maximum ranges; the dormant launch keeps lazy GPU creation and allocator counting only
  runs while the Memory page is visible. First cold Preview retains the approved temporary
  `preview_ms = 28` exception until v1.5.0.

### Architecture renewal foundation (Phases 3, 4, 5, 7)

- **Phase 3 (#122–#129)** — `glance-app` is a library with one exhaustive `ProductionExecutor`
  and `PlatformBridge` conformance suite; dev-only `glance-harness` carries scenes, probes and
  headless drivers while behavioural `GLANCE_*` env reads leave the shipped app; core owns
  explicit `RevealHolds`, `SurfaceState`, injected `Clock`/deadlines and the declarative
  `SETTING_REGISTRY`; `glance-core` no longer depends on Rune, procwatch or gate types.
- **Phase 5 (#133–#139)** — single owners for media (source table, partial snapshots, helper
  driver policy, one playback rate clamp and clock), Shelf (storage owner, command reducer,
  outbound resolver, one drop destination), Calendar (`CalendarService` generation dedup), and
  input/display (`InputHub`, `PresenceState`, `DisplayWorld`, `DisplayWorldMonitor`), wired into
  the production app.
- **Phase 4 (#131, ADR 0015)** — accepted Design B native UI foundation: pure `glance-design`
  tokens/motion/geometry, `glance-core::ui` declarative view tree with Taffy layout, keyed
  reconciler, tree hit-testing (including concave notch shoulders), accessibility, invariants and
  zero-commit live leaves; `glance-ui-native` AppKit and Core Animation backends, deep Settings
  and Notch hosts, non-activating panels, `ui-foundation-proto` and `notch-layer-proto`; Rune-free
  `NativeSettingsController` and `NativeNotchController` in `glance-app`. This is a tested
  foundation/prototype and is not yet wired into the shipped product runtime.
- **Phase 7 (#142–#144)** — generated evidence moved out of the repo, docs checks made
  authoritative, and architecture layering/public-facade tests added; the gate/Stage Host/Shadow
  Mode/fast-gate updates from `main` (PRs #185, #187–#195) are included.

### Release artifact

- **`Glance-v1.3.6-arm64.dmg`** — 12,614,748 bytes, SHA-256
  `cdb6caedd37585186965721090656ca1d9aa052c604d098fe3669ae9cf68364f`; built from app commit
  `356fea789ab699baf55c11277fa612b3799eb768` (bundle version `1.3.6`, `GlanceCommit=356fea7`).
  `hdiutil verify` checksum VALID; mounted `codesign --verify --deep --strict` valid; hidden Mac
  native suites passed (`glance-design/core/ui-native/e2e/harness` 1021 passed / 0 failed / 2
  ignored, `glance-app` 13/0, `glance-macos --lib` 49/0, `glance-ui` 135/0); Linux workspace
  checks (`glance-gate` 762/0, core family 1017/0/2, app 13/0, aarch64 cross-clippy `-D warnings`,
  check-docs) passed.

## v1.3.5 — 2026-12-09

Focused reliability, polish, and focus-safety release on top of v1.3.4, certified through the new
`glance-gate` hidden + away certification pipeline (`e3af49d`).

### Notch & Calendar

- **Compact pill time row has one owner and stays vertically centered.** Elapsed, `/`, and
  duration now share one layout rule with exact 9 pt optical glyph rendering, contextual `0:0`
  colon height, and shared optical centering against the synth bars. Cleared the native overlay
  view's autoresizing mask and added a frame-drift self-heal so panel resizes (`44 ↔ 52 ↔ 220 pt`)
  can no longer drop the synth bars or timer to the floor or ceiling. (#154)
- **Compact Pill layout option.** Added a **Compact Pill** selector (`Full` / `Minimal` / `None`)
  in Media Settings so you can choose the full pill, a compact cover + synth pill, or hide the
  compact pill while audio plays.
- **Hover reliability and smooth expand.** Commit-gated shell expand priming (`frames_built`),
  preserved the compact focus rect across display notifications, cleared stale dismissal fences on
  outside-to-inside pointer entry, and resynced the live pointer position after key-window
  resignation so switching `Now → Shelf → Now` with a stationary cursor no longer collapses the
  notch.
- **Calendar left padding.** Added 12 pt left padding inside the authorized expanded Calendar week
  pane (`16 pt` total off the vertical divider) while keeping centered empty/permission states
  unchanged.

### Settings

- **Opening Settings no longer takes the keyboard from your app.** v1.3.4 made the Settings panel
  the key window even though Glance was not active, so typing went into a Settings window with no
  focused field. Opening Settings now leaves the keyboard where it is. A click in Settings acts
  first, and once its page is on screen the keyboard moves to Settings, so Tab and Esc work
  there. Closing still activates nothing. (#155)
- **Settings goes behind when you click another window.** It opens at normal window level
  (`layer 0`) and yields behind other apps when you click outside. (#155)
- **Responsive two-column Settings layout.** Widening Settings past `920 pt` detail width switches
  pages to a two-column layout (`1180 pt` max width, `24 pt` column gap); default `720×620` and
  `900×700` remain single-column.
- **Bounded pre-show and tab-layout turns.** Split Media tab layout, pre-show initial pane
  construction/layout, and sidebar header layout into bounded main-thread turns (`initial_pane`
  `15.8 ms`, `sidebar_header` `1.86 ms`).

### Release and testing

- **Unified `glance-gate` certification harness.** Added `crates/glance-gate` with `prepare --for
  away`, `run --mode away`, `proved`, host-verified rehearsal, and a listen-only user-input
  detector; the real-input gate checks keyboard safety on inactive opens (#155), ignores the
  system cursor (#156), and verifies window level ordering (`settings-level-order`).
- **Memory limits are ranges with a floor and a maximum.** The floor is what Glance builds for;
  the maximum (floor + 5 MB) decides whether a release is blocked. Settings may use up to 33 MB
  open (floor 28) and 29.4 MB closed (floor 24.4); the notch up to 23 / 27 / 35 / 51 MB (floors
  18 / 22 / 30 / 46). (#176)

### Certified release record (`e3af49d`)

- **Hidden tier (`v135-cert12-hidden`, 0 violations):** `40/40` stages passed fresh (`PROOF_OK`),
  `APP IDENTITY PASS` (`082c12373bfc9af6` identical across dev and production bundles).
- **Away certification (`v135-cert12-away2`, 22/22 PASS, 12m 45s):**
  - Visible Settings: open **97 ms**, first frame **99 ms** (`0` frame gaps), Tab 1 first switch
    **15 ms** (`10 ms` commit, `1` drop), handover order ok, Tab 2 **6 ms** (`0` drops), Tab 0
    **1 ms** (`0` drops), Preview **8 ms** (`1` gap), idle CPU **0.016% / 0.004% / 0.088%**,
    memory **28.61 MB** open / **24.25 MB** closed, **0.00 MB** graphics.
  - Real-cursor `10/10` (`open_p50=65 ms`, `click_p50=54 ms`, cursor & user windows unchanged),
    `LEVEL_ORDER PASS` (`layer 0`), `ORACLE PASS`, `PEER_TIE PASS`, `FIDELITY PASS`, calibration
    record `26B131-be74dced1e8f94d5` (`RELEASE RECORD VERIFIED`).
  - Final memory gate (`away.final`, `8/8` ranges under floor): deep dormant **15.38 MB**, warm
    dormant **15.41 MB**, warmed deep **22.31 MB**, compact **20.84 MB**, expanded **28.33 MB**,
    Settings open **26.84 MB** (displayed **26.89 MB**), Settings closed/warm **24.66 MB**;
    compact-playing **0 presents / 0 wakes / 0.0235% idle CPU** (3 synth bars).
- **Installer:** `Glance-v1.3.5-arm64.dmg` (`12,900,369` bytes), SHA-256
  `334c1e101b6ba1a10aedbabae95ed649d5ca9c9da7b3a59fc6b84c7295595f24`.
- **Known limits (disclosed):**
  - **#155 post-frame key-transition stall (`31–42 ms`):** on the first click inside an inactive
    Settings window, the click acts and commits its frame first, after which AppKit's
    `makeKeyWindow` round-trip costs `31–42 ms` once to move keyboard focus to Settings. Subsequent
    clicks while Settings is key pay zero transition cost.
  - **3-cycle visible Settings closed memory delta:** cycle 1 closed at `24.25 MB` (under floor),
    cycles 2–3 settled at `25.33 / 25.38 MB` (`+1.08 / +1.13 MB`, well below the `29.4 MB` max;
    `away.final` `settings_open_warm` measured `24.66 MB` under floor).

## v1.3.4 — 2026-12-07

Glance v1.3.4 is a safety and reliability release on top of the v1.3.3 Settings redesign.
It adds no new permissions and keeps the same memory ceilings.

### Settings

- **The clipped Settings page is fixed.** Settings could open with about a third of the page
  cut off, or with a blank band above it: the page kept a frame copied while the window was
  still being laid out. Pages now take their size from the window every time they are shown or
  resized, so General fits without scrolling and the clipped frame cannot come back. (#105,
  #106)
- **Settings is taller by default.** It opens at 620 pt instead of 500 pt, so the whole General
  page is visible without scrolling. A size you choose by resizing the window now survives
  closing and reopening. (#92)
- **Opening Settings no longer takes focus back.** Settings is a non-activating panel: it opens
  over your work without becoming the front app, and closing it activates nothing, so the app
  you were using keeps focus. (#97)
- **Closing Settings during Preview no longer leaves the notch open.** A running Preview
  collapses normally when Settings closes, or stays compact while media is playing. (#96)

### Shelf

- **A bad shelf file can no longer delete pasted content.** An unreadable `shelf.json` is kept
  next to the new one and the session enters recovery. Cleanup runs only after a successful
  save, and only a session that loaded a valid shelf may collect older payloads; a failed or
  recovering load protects them. (#93)
- **Removed copies go to the Trash.** Deleting a pasted image or received file, and evicting the
  oldest item, moves Glance's own copy to the macOS Trash under a friendly name. A Finder file
  is never touched. If the Trash refuses, the item is kept and the failure is logged. (#94,
  #145)
- **Files on a disconnected volume stay on the Shelf with an "Offline" badge.** Offline tiles
  refuse drag-out, copy, Quick Look, Share and Reveal, and the badge clears when the volume is
  readable again. Truly deleted files are still pruned. (#95)

### Calendar

- **The calendar opens on the current week.** A week you navigate to snaps back when the notch
  collapses, and the displayed week is pinned to an absolute week start, so it never jumps at
  midnight or across a week boundary. (#99)
- **Revoked access shows the permission prompt.** If Calendar access is revoked while Glance is
  running, the next refresh shows the prompt instead of an empty week. (#98)

### Media

- **Artwork stays with the track it belongs to.** A cover that arrives for a different track is
  attached to that track (and kept in the small recent cache), never painted over the track you
  are playing. Skipping back shows the first track's cover again. (#100)

### Privacy and diagnostics

- **One private structured log.** Glance writes one `key=value` line per event with a stable
  code. Files are owner-only (`0600`, in an owner-only `0700` directory), each line is capped at
  16 KiB, and the log rotates at 512 KiB with a 512 KiB per-session cap, so it never grows
  without bound. Song titles, file names and paths are written as short per-install keyed
  hashes: they correlate within an install but cannot be matched across installs, and the key
  never appears in the log. (#90)
- **Documentation is checked, not trusted.** The README, changelog, architecture notes and ADRs
  are verified against the code, `release.toml` and the ledger by `scripts/check-docs.sh` in CI,
  and generated evidence no longer lives in the repository. (#142, #143)

### Release and testing

- **Every regression row states its proof.** The ledger records whether each guard was actually
  seen failing before the fix (`observed red` with the observation) or is still `unproven`, and
  the counts are computed instead of hand-written. (#102)
- **Linux CI for the pure crates.** Formatting, clippy with `-D warnings` and `glance-core` tests
  run on GitHub for every push. macOS crates still need the Mac. (#101)
- **The hidden gate checks content, not just shapes.** The product↔test harness is a typed,
  versioned protocol; the gate now fails on a missing or off-document Settings control, on a
  blank capture, and after every step of a Settings walkthrough. (#103, #104)
- **The Settings interaction matrix is hidden.** Its window now lives below the wallpaper inside
  the virtual session and its input is posted only to the test process; the gate fails if any
  test window leaves the band or the test process becomes frontmost. Three matrix checks that
  could never fail were made real. (#147, #148, #149)
- **One ceilings file, one certification record.** Approved limits live in `release.toml` and
  are compiled into the product and read by the shell gate. `--final` verifies a calibration
  record bound to the macOS build, hardware, display, tool binaries, protocol and ceilings
  digest, and refuses environment overrides; it never re-runs the away tier. (#107, #108)
- **Hidden memory is reported, never certified.** Hidden-tier memory is classified as deferred
  and the gate states which tier certifies it; only the visible run can certify the Settings
  memory ceilings. (#109)
- **Rust artifact hygiene.** The weekly prune script now keeps the active release target and the
  pinned Rune checkout, and no longer targets the retired `glance-target-v12-base`. (#110)
- **The gate no longer disturbs the memory it measures.** The release gate's focus probe used to
  redraw the notch inside the settled window, so the measurement included a frame still holding
  GPU memory. It now reads without drawing, and a settled sample is rejected if the notch
  presents any frame while it is being measured. (#152)
- **The hidden consistency check compares the settled input state.** It used to compare a log
  field printed before the notch applied its new clickable region, so two identical runs could
  disagree on that stale value. It now waits for the notch to settle and compares the real
  regions and whether the panel accepts the pointer. (#151)

### Certification

- **Final gate passed on the visible display** at `914edea` on the reference Apple M4 (macOS
  27.2.1): deep dormant 15.92 MB, warm 15.99 MB, compact 21.24 MB, expanded 28.69 MB, Settings
  26.53 MB open / 24.52 MB warm, post-churn 22.77 MB (churn -0.30 MB, FD 0), compact playing
  0 presents / 0 wakes / 0.0292 % CPU. Ceilings are unchanged.
- **Hidden gate and soak:** every scenario passed, every canary failed as required, 10 runs /
  420 checks / 0 flakes.
- **Real-cursor record `26B131-e820d3e292ad1a90`:** visible routing oracle 225 checks, real
  mouse and keyboard 10/10. It was recorded at `b79bb7c`; after that only the gate's
  measurement code, test scripts and documentation changed. Visible Settings memory in that
  run: 26.16 MB open, 22.56 MB closed, 0 MB graphics.
- **Expanded notch proof (#152):** 10 of 10 visible runs settled at 28.5-28.9 MB. With the old
  probe, 6 of 13 runs across v1.3.3 and v1.3.4 read over 46 MB.
- `Glance-v1.3.4-arm64.dmg`: 13,227,803 bytes, SHA-256
  `1eec089b1ce90812e91b3eb6bcb3187bc25b860e4973cf1e8c7af56ba6b7de78`.

### Known limits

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

## v1.3.3 — 2026-12-05

Glance v1.3.3 is a Settings and reliability release. It adds no new permissions and keeps the
same memory ceilings.

### Settings

- Settings opens fast and no longer freezes. The window builds in stages, draws with layers
  only, and releases the notch GPU while it is open: about **27 MB open / 23 MB closed** with
  **0 MB graphics**. First clicks work on the very first open.
- Preview is reliable: it plays a native miniature and the real notch once, then returns focus
  and the phase label to the live notch.
- The titlebar band and page padding are restored.
- **Keyboard focus is visible.** Focus rings were drawn outside the control bounds and never
  shown; every focusable control now shows a ring (≥3:1 against its surroundings, light and dark,
  thicker with Increase Contrast).
- **Light-mode status badges meet WCAG AA** (sage text 5.06:1).
- Rust panics inside AppKit callbacks are contained in release builds instead of ending the app.

### Hover

- Fixed five independent reasons hover could stop opening the notch: a dismissal fence that
  latched with the pointer away; closing Settings during its build without telling the notch;
  Settings left open behind another app; full-screen auto-hide blocking the prewarm a deliberate
  hover needs; and media or park transitions re-arming the monitor while Settings was frontmost.
- Full-Screen Auto-Hide "Any App" still hides the automatic pill, but a deliberate hover now
  always opens the expanded player.

### Calendar

- Enabling Calendar and granting access shows the week immediately and saves the setting.
- Reminders are requested separately after Events, and Settings re-checks access whenever it
  opens or becomes active.
- Every calendar edit refreshes the notch without a relaunch.

### Media

- Artist-less items show their source, for example `Netflix` / `Google Chrome`, instead of a
  blank second line.
- Unknown, zero or live durations show `–:––`, never a fabricated `0:00`.
- A media log records each transition. Netflix in full-screen Chrome is hidden by
  Full-Screen Auto-Hide "Any App" by design; set it to "Never" to keep the pill.

### Reliability

- Dev builds use their own data directory and cannot read or replace your real config, Shelf or
  Drop Cache.
- Diagnostics live in `~/Library/Application Support/Glance/Logs/` (`hover.log`, `Glance.log`).
- The regression ledger maps every known bug to its guard, names the tier that certifies it,
  and records whether the guard was observed failing against the unfixed code, a named mutation
  or the recorded pre-fix pattern; only observed-red rows are counted as proof.
- New background UI test harness (development only, never shipped): Glance test builds run real
  interaction scenarios hidden below the wallpaper with their own virtual cursor and focus, and a
  one-time real-cursor calibration proves the harness against real input.

### Known

- Glance is ad-hoc signed. After updating, macOS may ask for Calendar access once more.
- Two Settings timing residuals were measured on the reference Mac and are not hidden: one first
  tab switch dropped 2 frames (ceiling 1), and the Memory page idles at 0.18 % CPU. Tracked in #86.

### Release

- Final gate: `hidden gate PASS (expected canaries only), soak 10 runs/420 checks/0 flakes; calibration 26B131-b214bc39 on app code 2add7599 (visible oracle 225/0, real-cursor 10/10, REG-154 confirmation 6/6); visible Settings memory 26.22 MB open / 22.72 MB closed, graphics 0.00 MB; idle CPU 0.099/0.092/0.180 %`
- `Glance-v1.3.3-arm64.dmg`, SHA-256 `6a23ffe1d2bbaacc9fbc2908fce23ebae2afdbfff1a44c077929305cbc9e698e`

Earlier releases are summarised in the [README roadmap](./README.md#roadmap).

Approved ceilings are recorded in [ADR 0006](./docs/adr/0006-ceilings-policy.md); the historical
notes above keep the values that were documented at their release.
