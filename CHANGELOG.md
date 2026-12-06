# Changelog

> **Release notes are historical.** Each section records what shipped at that date. Current
> ceilings are in [ADR 0006](./docs/adr/0006-ceilings-policy.md), the current architecture is in
> [docs/architecture.md](./docs/architecture.md), and later changes are listed at the bottom.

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

## Later changes (after v1.3.3)

- **#97 — Settings is a non-activating panel.** The focus-restore session was removed; opening
  keeps the user's app frontmost and closing activates nothing. See
  [ADR 0003](./docs/adr/0003-focus-safety.md).
- **#143 — docs are authoritative.** The frozen v1 plan moved to
  [docs/history/v1-plan.md](./docs/history/v1-plan.md); current facts live in
  [docs/architecture.md](./docs/architecture.md); `scripts/check-docs.sh` runs in CI.
- **Approved ceilings** are recorded in [ADR 0006](./docs/adr/0006-ceilings-policy.md). The
  v1.3.x notes above keep the values that were documented then.
