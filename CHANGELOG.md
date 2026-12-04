# Changelog

## v1.3.3 — 2026-12-03

Glance v1.3.3 is a Settings and reliability release. It adds no new permissions and keeps the
same memory ceilings.

### Settings

- Settings opens fast and no longer freezes. The window builds in stages, draws with layers
  only, and releases the notch GPU while it is open: about **27 MB open / 23 MB closed** with
  **0 MB graphics**. First clicks work on the very first open.
- Preview is reliable: it plays a native miniature and the real notch once, then returns focus
  and the phase label to the live notch.
- The titlebar band and page padding are restored.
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
- A 120-entry regression ledger maps every known bug to a test that fails if it returns.

### Known

- Glance is ad-hoc signed. After updating, macOS may ask for Calendar access once more.

### Release

- Certified final gate: `<<GATE NUMBERS>>`
- `Glance-v1.3.3-arm64.dmg`, SHA-256 `<<DMG SHA256>>`

Earlier releases are summarised in the [README roadmap](./README.md#roadmap).
