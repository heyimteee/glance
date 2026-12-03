# ADR 0004 — Data-root isolation by bundle identity

- Status: Accepted for Glance v1.3.3
- Date: 2026-12-03
- Ticket: #84
- Related: [ADR 0003](0003-focus-safety.md)

## Context

Dev/test builds (`.dev`, `.dev.gate`, `.dev.probe`, live harnesses) shared the shipped app's
`~/Library/Application Support/Glance` directory. A real-input Settings run rewrote the user's
`config.toml` (`universal_media_remote=false`, `calendar_enabled=false`) while the shipped app
was running, so media detection and Calendar stopped working. `shelf.json` and `Drop Cache` had
the same exposure.

## Decision

Every app-owned persistent path derives from one `glance_core::data_root::DataRoot`:

- `com.heyimteee.glance` → `~/Library/Application Support/Glance` (unchanged; existing data
  keeps working).
- Any other bundle id → `~/Library/Application Support/<sanitized bundle id>`.
- No bundle identity (unbundled test binaries) → `~/Library/Application Support/Glance Dev`.
- `GLANCE_DATA_DIR` is an explicit absolute override. Harnesses/gates/live tests set it to a
  fresh temporary directory.

`DataRoot` owns `config.toml`, `shelf.json`, `Drop Cache` (including `Exports/`) and `Logs/`.
A non-production identity may not point `GLANCE_DATA_DIR` at (or under) the production directory;
resolution fails instead. Every `--glance-harness` process additionally refuses to start when
`GLANCE_DATA_DIR` is unset or resolves to production, and every shell/Swift/Rust harness makes
the same assertion before launching.

## Consequences

- A `.dev` build writes only its own config; the user's production config is never read or
  replaced by test runs.
- Existing users keep their config, Shelf and Drop Cache at the old path.
- A dev build starts with fresh dev data; this is intentional and must not be "fixed" by
  pointing dev back at `Glance`.
- New persistent paths must be added to `DataRoot`; ad-hoc `HOME`/Application Support joins are
  a review failure.
