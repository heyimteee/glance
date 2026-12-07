# Changelog

> **Release notes are historical.** Each section records the release it names; the top section
> is the next release and is marked unreleased until it ships. Current ceilings are in
> [ADR 0006](./docs/adr/0006-ceilings-policy.md) and the current architecture is in
> [docs/architecture.md](./docs/architecture.md).

## v1.3.4 — unreleased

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

### Known limits

These limits are measured in the hidden test tier; they are not certified visible numbers.
Present and Preview miss the same budgets on v1.3.3, and the first page build is marginal on
this release. They are disclosed rather than claimed as fixed:

- **Presenting the Settings window is slower than its internal 8 ms budget on both releases.**
  It measured 14.5–20.4 ms over the four final hidden-tier runs (v1.3.3: 14.1–16.9 ms). Most of
  the time is the two WindowServer round-trips that make the window active and key in the test
  path, not building the page.
- **Preview varies run to run and can miss its 18 ms / 3-dropped-frame budget on both releases.**
  Over the four final hidden-tier runs it measured 14–20 ms with 1–4 dropped frames; one of the
  four went over the limit, where only one of four v1.3.3 runs stayed within it. The Settings
  click pays the cost of the notch's GPU surface starting cold while Settings is open; the
  toggle itself is fast.
- **The first Settings page build is marginal against its 28 ms budget.** It measured
  25.3–26.8 ms over the final hidden-tier runs: under the limit, but with little headroom. The
  full page layout is the work; it is not page construction.

Settings memory at the taller window is certified only by the visible release run. Hidden-tier
memory readings are reported as deferred evidence, not as a pass.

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
