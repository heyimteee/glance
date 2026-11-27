# ADR 0002 — Media session truth: one clock, one session, one artwork store

- Status: Accepted for Glance v1.2; amended for Glance v1.3 (spec #52 measurement timestamps)
- Date: 2026-11-26
- Ticket: #28 (v1.2 review fixes: #37)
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
  MediaRemote adapter's `timestamp`/`timestampEpochMicros` is a **measurement instant**, not a
  metadata-change time: the position it accompanies is advanced to receipt by
  `receipt_now − timestamp` (spec #52).
- Any measurement age `>= 0` is usable, however many minutes old. Chromium-based browsers
  (Helium, Chrome) publish `elapsedTime` only on play/seek/pause, stamped with that instant,
  so a 427 s-old stamp is exactly the measurement age that makes the label correct. A future
  timestamp (wall-clock step, helper clock skew) yields age `0`; an absent, malformed or
  non-finite timestamp falls back to the app's own capture/receipt age. There is no age
  window and no 60 s cap; extrapolation clamps to the track duration instead.
- Measurement age counts only time the source was actually playing. The clock tracks the
  local instant its current continuous playing episode began. A first sample (or new content)
  uses the full measured age (the standard MediaRemote rule). While the same content was
  already playing, the age is capped by
  `min(measured_age, now − playing_since + receipt_latency)`. A sample following a paused
  state is a resume: only local transport latency counts, never a measurement age that
  embeds the pause interval. Paused samples never advance.
- A measured observation is authoritative. If its receipt-extrapolated position differs from
  the local clock by more than the `350 ms` drift tolerance in **either** direction, the clock
  re-anchors. The stale-backward guard remains only for sources without a measurement
  timestamp (AppleScript/notification receipt-aged paths), where a delayed sample may trail
  the running clock but cannot rewind it unless the provider itself seeks backwards.
- The age provenance crosses the boundary with the observation
  (`PlaybackObservationAge`): the macOS adapter passes measurement age and local receipt
  latency separately, while Apple Music/Spotify AppleScript captures stay receipt-aged.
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
- `track_loaded` is helper-session state, not metadata retention. It is cleared on grace
  expiry, helper exit/retry, health failure and a missed probe, so the next audio-started
  helper with no track always gets its confirmation stop. Metadata and artwork retention
  stay in `MediaState`.
- Health/start failures retry with exponential backoff (`1 s`, `2 s`, `4 s`), then fail
  closed as `Unavailable` for the current macOS version.
- Every adapter process gets a parent-death watchdog process. Normal shutdown kills the
  child; SIGTERM/SIGKILL re-parents the watchdog, which terminates the adapter. No helper
  survives app exit. A watchdog that cannot spawn fails the helper start (backoff/fail
  closed) instead of running the adapter unprotected.
- One-shot `get`/`test` processes drain stdout **and** stderr concurrently into bounded
  readers. An artwork-bearing JSON line larger than the pipe buffer therefore cannot
  deadlock the probe; its `captured_at` is the spawn instant, not the post-exit time.
- An idle helper stop is **not** a source clear. It emits no `Cleared` event, so the last
  track metadata and cover stay retained for the next probe/reopen.

### Stable identity and durable artwork

- Track identity is provider + reporting source + normalized title/artist. Source content
  ids, positions, album churn and artwork keys never define identity, so notification and
  AppleScript refresh paths resolve to the same track.
- `ArtworkKey` is separate (fingerprint or URL).
- Artwork delivery is deduped by `(stable track identity, content fingerprint)`, not by
  fingerprint alone. A same-cover consecutive track still receives its cover because the
  identity changed; a replay after a real `Cleared` receives it because the dedupe reset.
  The adapter and the native Apple Music/Spotify worker both use this rule.
- `ArtworkStore` keeps the current decoded cover (`<= 176×176`, `<= 126 KB`) and a bounded
  recent cache of two covers. A metadata-only snapshot never clears the current cover; a
  real track change may release it (the recent cache allows an immediate skip-back); a
  real source clear releases everything.
- Decode bounds are checked before the full frame is allocated: encoded input `<= 16 MiB`,
  source dimensions `<= 4096 px`, decoder working allocation `<= 64 MiB`. The final cover
  remains `<= 176×176` / `<= 126 KB`.
- URL artwork uses a bounded, non-blocking HTTPS fetch (3 s request timeout). URLs must be
  HTTPS, `<= 2048` chars and point at a public host; literal loopback, private, link-local
  and unique-local addresses are rejected. Playback metadata is delivered before the
  asynchronous fetch starts, and the response is length-checked before copying.
- A native distributed-notification `Player Position`/`Playback Position` is position-known
  only when the field is present and finite. A metadata-only notification can no longer
  claim `0:00` and re-anchor the clock.
- Same-identity snapshots that only change position/timestamp do not bump the media
  revision; the native clock consumes the new position without a Rune repaint.
- Disabling Browser & System Media removes the selected MediaRemote source, clock and cover
  immediately, even if no source-clear event follows from a stopped helper.
- Deep Dormant trims the recent cache but keeps the current cover; reopening re-uploads it
  to the single reused GPU pixel slot. The GPU slot itself remains zero-cost while parked.
- A source with no artwork gets a deterministic generated cover (initial + bounded pastel
  accent) instead of a blank card.

### Adapter contract

- `parse_adapter_line_at` stamps the local receipt instant and accepts elapsed time, rate,
  amplitude state, stable content identity, artwork bytes or a bounded public `https` URL,
  and mime type. `AdapterNowPlaying::measured_age_secs` returns the full non-negative age of
  the measurement instant; a future timestamp yields `0`, never a forward seek.
- The adapter passes `measured_age_secs` and `receipt_latency_secs` separately. When no
  measurement timestamp exists, the snapshot is receipt-aged by local latency and the
  stale-backward guard applies.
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
