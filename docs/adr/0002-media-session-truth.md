# ADR 0002 — Media session truth: one clock, one session, one artwork store

- Status: Accepted for Glance v1.2
- Date: 2026-11-26
- Ticket: #28
- Related: [ADR 0001](0001-browser-media-adapter.md)

## Context

v1.1 could show an elapsed time far behind playback, lose an album cover after pause/play or
a helper restart, and hold the lazy MediaRemote helper for arbitrary non-system audio. The
adapter is a separate Perl process; its timestamps belong to another clock, helper restarts
produce metadata-only snapshots, and Deep Dormant used to clear the current artwork hash.

## Decision

### One playback clock

- `PlaybackClock` is the only elapsed/progress source.
- Every provider observation is anchored at the **local monotonic receipt instant**. The
  adapter's own `timestamp` field is never mixed into app time.
- A captured observation is advanced to receipt by its measured capture age (adapter line
  parse time, AppleScript query start).
- The clock advances locally only while playing, using the reported playback rate, freezes
  when paused, and clamps to the track duration.
- Play/pause/seek resynchronize immediately. Repeated snapshots within a `350 ms` drift
  tolerance do not re-anchor, so adapter jitter cannot make the label rubber-band.
- A metadata-only snapshot with no position never looks like a seek to `0:00`.

### One media session

- `MediaSession` is a pure state machine:
  `idle → probing → active(playing|paused) → grace → stopped`.
- Start the helper on sustained non-system audio, or a now-playing `get` probe when the
  notch opens/wakes (recovering a missed audio start).
- A helper started from audio must deliver a real track within `4 s`; arbitrary audio does
  not hold a process.
- A loaded track keeps the helper through a bounded pause grace (`30 s`); no track stops
  after the short idle grace (`8 s`). Playing state is never torn down by an audio edge
  alone.
- Health/start failures retry with exponential backoff (`1 s`, `2 s`, `4 s`), then fail
  closed as `Unavailable` for the current macOS version.
- Every adapter process gets a parent-death watchdog process. Normal shutdown kills the
  child; SIGTERM/SIGKILL re-parents the watchdog, which terminates the adapter. No helper
  survives app exit.
- An idle helper stop is **not** a source clear. It emits no `Cleared` event, so the last
  track metadata and cover stay retained for the next probe/reopen.

### Stable identity and durable artwork

- Track identity is provider + reporting source + normalized title/artist. Source content
  ids, positions, album churn and artwork keys never define identity, so notification and
  AppleScript refresh paths resolve to the same track.
- `ArtworkKey` is separate (fingerprint or URL).
- `ArtworkStore` keeps the current decoded cover (`<= 176×176`, `<= 126 KB`) and a bounded
  recent cache of two covers. A metadata-only snapshot never clears the current cover; a
  real track change may release it (the recent cache allows an immediate skip-back); a
  real source clear releases everything.
- Deep Dormant trims the recent cache but keeps the current cover; reopening re-uploads it
  to the single reused GPU pixel slot. The GPU slot itself remains zero-cost while parked.
- A source with no artwork gets a deterministic generated cover (initial + bounded pastel
  accent) instead of a blank card.

### Adapter contract

- `parse_adapter_line_at` stamps the local receipt instant and accepts elapsed time, rate,
  amplitude state, stable content identity, artwork bytes or an `http(s)` URL, and mime
  type.
- Missing artwork is metadata-only, not a clear. Missing elapsed time marks the position
  unknown. Malformed/oversized lines and artwork are dropped without retaining bytes.
- The MediaRemote helper keeps the existing `stream --no-diff --debounce=250` source.

The Rune scrubber cadence remains `15 s`; ticket #30 owns the smooth native time layer.

## Consequences

- On the reference Mac, the adapter plus its parent-death watchdog report ~25.0 MB after
  the first stream snapshot while streaming with no live now-playing track (adapter alone
  ~21.5 MB). Helper-on totals remain outside the helper-off 18/22/30/46 MB notch ceilings.
- Deep Dormant retains one 126 KB decoded cover by design. The recent cache is released.
- No new idle thread, timer, FD or GPU layer is introduced. Probes and health checks are
  one-shot processes; the watchdog exists only while an adapter is running.
- A real browser now-playing track and 100 live hover trials remain human QA on the
  reference Mac.
