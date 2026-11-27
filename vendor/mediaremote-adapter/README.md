# MediaRemoteAdapter (vendored)

BSD-3-Clause system Now Playing adapter from the Boring Notch project, by
Jonas van den Berg and contributors. See `LICENSE`.

- `MediaRemoteAdapter.framework` — universal (arm64 + x86_64) framework loaded
  by Apple's signed `/usr/bin/perl`. It reads the macOS Now Playing surface
  without spoofing an Apple bundle identifier.
- `mediaremote-adapter.pl` — driver script. Glance runs it lazily as
  `perl mediaremote-adapter.pl <framework> stream --no-diff --debounce=250`
  only while non-system audio output is active, and stops it after an idle
  grace.
- `MediaRemoteAdapterTestClient` — entitlement probe used only by the `test`
  health check before each helper start.

Glance does not modify the vendor sources. The framework and script are copied
into `Glance.app/Contents/Resources/MediaRemoteAdapter/` by
`scripts/bundle-macos.sh`, and the BSD-3 notice is bundled alongside them.
