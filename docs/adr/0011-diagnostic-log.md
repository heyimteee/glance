# ADR 0011 — One structured, bounded, privacy-aware diagnostic log

- Status: Accepted
- Date: 2026-12-06
- Ticket: #89 (renewal plan, ticket 01); design and implementation from #90
- Related: spec #88 decision 10; [ADR 0004](0004-data-root-isolation.md)

## Context

Before #90 the product had four log sinks and no usable field evidence. `eprintln!` went to
`/dev/null` for a Finder launch; `Glance.log` was truncated wholesale at 512 KiB on the next
start; Settings wrote only to a `.dev`-only log; and song titles were written in plain text on
every media transition. The Settings clipping report produced zero lines about the page, so the
bug was undiagnosable by construction (12-F6, 02-F10, 06-F8/F9/F19).

#90 replaced this with one module at commit `b288be7`. This ADR records the design so later
tickets extend it instead of adding another sink.

## Decision

1. **One module and one format.** `glance_core::diag` writes one event per line:
   `t=<unix-ms> lvl=<level> code=<area.event> key=value ...`. Values with whitespace, quotes,
   `=` or control characters are quoted and escaped, so a line is always one line. Levels are
   `debug`, `info`, `warn`, `error`.
2. **Stable event codes.** Every event uses an `area.event` code (`settings.open`,
   `calendar.fetch`, `media.selection`, `hover.decision`, `diag.dropped`, `panic`,
   `ffi.panic`, ...). Codes are part of the interface: rename only with a consumer.
3. **Callers never touch the filesystem.** `diag::event(...).field(...).private(...).emit()`
   enqueues to a bounded channel (256). One writer thread (`glance-diag`) owns the file and
   sleeps while idle. A full queue drops the event and counts it; the next successful write
   emits `diag.dropped count=N`. No caller blocks.
4. **Bounded, never wiped.** The log lives at `<data root>/Logs/Glance.log`, mode `0600`. At
   512 KiB it is renamed to `Glance.log.1` (replacing the older one) and a fresh file starts, so
   disk use is bounded at twice the cap and prior evidence survives. A session accepts at most
   20,000 lines, then writes one `diag.cap_reached` and ignores the rest. Nothing truncates the
   file.
5. **Privacy by default.** Personal content (song titles, file names, paths, calendar titles)
   must use `.private()`. It is written as a stable 32-bit FNV-1a hash (`h:xxxxxxxx`) so one
   value can be correlated across lines without being readable. `GLANCE_DIAG_REVEAL_PRIVATE=1`
   is the only opt-in that writes the plain value, and only for a user who chooses to share a
   fuller log. Calendar titles are never logged.
6. **Diagnostics, not tracing.** Log state transitions; never per-frame or sampled data. The
   in-memory ring keeps the most recent 128 lines for a future diagnostics snapshot.
7. **Panics are evidence.** A panic hook writes `code=panic` with message, location and thread,
   flushes briefly, then runs the previous hook. Contained FFI panics use `ffi.panic` with
   `context`, `location` (`file:line:col`) and the bounded, private `message` (#114, which
   renamed `ffi.panic_contained`; the contained-panic counter is unchanged).
8. **One process log.** The first successful `start` wins; a harness cannot retarget a running
   product's log. `flush` and `recent` are the only synchronous affordances.

## Consequences

- A user can hand over one bounded, shareable file; titles and paths are hashed unless the user
  opts in.
- Log volume cannot grow without bound and cannot rotate the early evidence away in one session.
- Every new product path must choose an event code and classify personal values; a raw
  `eprintln!` on a product path is a defect.
- The Settings geometry trace and subsystem health lines are consumers of this module (#91 and
  later tickets), not new mechanisms.

## How enforced

- `crates/glance-core/tests/diag.rs`, `diag_events.rs` and `diag_global.rs` cover format,
  rotation, caps, drops, privacy hashing and the opt-in at the module interface.
- The privacy test was proven red by mutation (writing the title raw fails it).
- The #90 migration removed `hover.log` and the product-path `eprintln!` calls; new ones are a
  review finding, and the product-path check lands with the observability ticket.
- The release notes document `GLANCE_DIAG_REVEAL_PRIVATE=1` and the log location.

## Links

- Implementation: commit `b288be7`, `crates/glance-core/src/diag.rs`, issue #90.
- Audit: [12-F6](../audit/2026-12/12-reliability-safety.md#12-f6--production-has-no-usable-log-eprintln--devnull-glancelog-truncated-wholesale-settings-dev-only),
  [02-F10](../audit/2026-12/02-app-composition.md),
  [06-F8](../audit/2026-12/06-system-integrations.md).
- Spec #88: decision 10; user stories 40–44.
