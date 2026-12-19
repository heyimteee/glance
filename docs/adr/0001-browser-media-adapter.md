# ADR 0001 — Browser & System Media via a lazy MediaRemote adapter

- Status: Accepted for Glance v1.1
- Date: 2026-11-25
- Ticket: #21

## Context

macOS exposes the current Now Playing session (including browser media) through
MediaRemote, but modern macOS returns no metadata to non-Apple bundle identifiers for
direct `MRMediaRemoteGetNowPlayingInfo` reads. The reference Mac proves the BSD-3
`mediaremote-adapter` framework, loaded by Apple's signed `/usr/bin/perl`, can read a
real browser track (Helium, `net.imput.helium`) without spoofing an Apple identity.
Native Apple Music and Spotify keep their zero-subprocess distributed-notification
providers.

## Decision

- Vendor the BSD-3 `MediaRemoteAdapter.framework` and driver script, bundle them in
  `Glance.app/Contents/Resources/MediaRemoteAdapter/`, and ship the BSD-3 notice.
- Never start the adapter at launch or keep it running all day. A public, event-driven
  CoreAudio watcher combines process-object listeners with the default output device's
  `DeviceIsRunningSomewhere` property (a reliable wake-up when a process starts output).
  Audibility is always confirmed from `kAudioProcessPropertyIsRunningOutput` for a
  non-system process, so a system-only sound never starts the helper. Sustained output
  (~500 ms) starts the helper; after audio stops it is stopped after an idle grace (8 s).
- Stream adapter output as bounded JSON lines (`--no-diff --debounce=250`), decode
  artwork off-main through the existing `<=176×176`, `<=126 KB` pipeline, and drop
  malformed or oversized payloads.
- Feed tracks through the existing `MediaProvider::MediaRemote` / `source_bundle_id` /
  `source_label` seam (#20). Native-playing still beats system-paused and vice versa.
  Transport continues through the existing MediaRemote command path.
- Health-check the adapter before each start with the vendored entitlement test client.
  A failure marks Browser & System Media `Unavailable` in Settings and suppresses
  automatic retries for the current macOS version; disabling and re-enabling is the
  explicit retry.
- The setting is on by default for fresh installs. A stored opt-out is preserved.
  Settings shows helper status and measured helper RSS while streaming. Memory is sampled
  after the first real stream snapshot (not immediately after spawn, when the process is
  still ~0.1 MB) and refreshed every 5 s while the helper stays active.

## Consequences

- Browser media costs **20.5 MB resident / 5.6 MB phys_footprint** while streaming on the
  reference Mac (measured after stream load with no live Now Playing track; a real-track
  first-snapshot reading is live QA). The helper-off memory gate is unchanged and no helper
  process exists at idle. Helper-on totals are reported separately from the v1 deep/warm
  ceilings (cold 18 / warm 22 MB, post-churn delta < 2 MB); on the long-running loaded
  reference Mac the post-#17 tree measured compact **25.24 MB** / expanded **44.91 MB**
  (under the 30/46 ceilings), and Settings open **42.92 MB** / warm **43.47 MB** under the
  55 MB Settings-open ceiling with dirty graphics below 15 MB. The v1.1.0 release was subsequently completed; the v1.3.0 final gate uses a quiet host
  (apps closed), not a reboot. In v1.2 the Settings Memory tab withholds its first-paint compositor peak
  behind a `Measuring…` placeholder until the single one-shot ~2.5 s settle sample publishes
  the settled footprint, and the release gate samples Settings first/warm, compact and expanded at **≥14 s** with a
  second reading 2 s later (≤1 MB spread) so the first-paint graphics/IOAccelerator pool has
  released before the process footprint, displayed value and `/usr/bin/footprint` dirty-graphics
  checks are read. The 55 MB Settings, 30 MB compact and 46 MB expanded ceilings are unchanged.
- The adapter depends on Apple-signed Perl and private MediaRemote behavior. A macOS
  update can break it; the app fails closed with a visible status instead of retrying.
- The long-term successor is the v1.2 browser-extension + loopback bridge, which removes
  the helper process. This adapter is explicitly a v1.1 bridge, not an App Store path.

## Amendment — 2026-12-19 (#134)

- **Decision 16 keeps the lazy `MediaRemoteAdapter` helper as the primary system-wide and
  browser media source.** The browser extension + loopback bridge is explicitly only a
  fallback if a macOS update breaks MediaRemote, not the primary successor; it does not
  replace the helper today.
- **No probe per hover; probes are strictly event-driven.** The helper never starts and no
  one-shot probe runs while Apple Music or Spotify reports playback covering the session.
  Opening the notch probes at most once per audio/idle transition, and only a real audio
  transition (or an explicit forced recovery probe) re-arms the latch.
- **One `MediaSource` seam.** Native sources and the lazy helper implement the unified
  `MediaSource` trait (`provider`, `is_native`, `health`, `probe_or_start`, `stop`) and
  the pure `MediaSession` policy is driven through a stubbable `HelperDriver` with no
  `/usr/bin/perl` in tests.
- **Helper errors are observable.** Missing adapter files, health-check/probe failures,
  spawn/reader failures, oversized lines, and unexpected helper exits emit structured
  `lvl=warn code=media.helper` events with stage/kind fields and hashed private detail.

**How enforced:** `crates/glance-core/tests/media_helper_policy.rs`,
`crates/glance-core/tests/media_session.rs`, and the adapter supervisor tests
(`crates/glance-macos/tests/media_supervisor_trigger.rs`).
