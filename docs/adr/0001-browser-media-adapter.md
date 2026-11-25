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
  CoreAudio process-object listener watches `IsRunningOutput` for non-system processes.
  Sustained output (~500 ms) starts the helper; after audio stops it is stopped after an
  idle grace (8 s).
- Stream adapter output as bounded JSON lines (`--no-diff --debounce=250`), decode
  artwork off-main through the existing `<=176×176`, `<=126 KB` pipeline, and drop
  malformed or oversized payloads.
- Feed tracks through the existing `MediaProvider::MediaRemote` / `source_bundle_id` /
  `source_label` seam (#20). Native-playing still beats system-paused and vice versa.
  Transport continues through the existing MediaRemote command path.
- Health-check the adapter before each start. A failure marks Browser & System Media
  `Unavailable` in Settings and suppresses automatic retries for the current macOS
  version; disabling and re-enabling is the explicit retry.
- The setting is on by default for fresh installs. A stored opt-out is preserved.
  Settings shows helper status and measured helper RSS while streaming.

## Consequences

- Browser media costs ~24 MB RSS only while media is actually playing; the helper-off
  memory gate is unchanged and no helper process exists at idle.
- The adapter depends on Apple-signed Perl and private MediaRemote behavior. A macOS
  update can break it; the app fails closed with a visible status instead of retrying.
- The long-term successor is the v1.2 browser-extension + loopback bridge, which removes
  the helper process. This adapter is explicitly a v1.1 bridge, not an App Store path.
