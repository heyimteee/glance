# Notch app idle memory — same-method comparison (20 December 2026)

Glance 1.3.6 used **15.9 MB** of memory at idle, **4.2× to 11× less** than Boring Notch, Alcove
and Atoll measured the same way on the same Mac.

## Results

Physical footprint in MB (MiB), median of 3 samples. "Helpers" are the app's child processes and
executables inside its bundle, read the same way and added to the total.

| App | Version | Main app | Helpers | **Total at idle** | vs Glance |
| :--- | :--- | ---: | ---: | ---: | ---: |
| Glance | 1.3.6 (release DMG) | 15.86 | 0 | **15.9** | 1× |
| Boring Notch | 2.7.3 | 52.28 | 14.36 (XPCHelper 2.45, Sparkle Downloader 5.52, perl 6.39) | **66.6** | 4.2× |
| Alcove | 1.7.11 (trial) | 75.27 | 3.78 (AlcoveHelper) | **79.0** | 5.0× |
| Atoll | 3.1.0 | 163.00 | 12.36 (log stream, sh, zsh) | **175.4** | 11.0× |

Main process only, the ratios are 3.3× (Boring Notch), 4.7× (Alcove) and 10.3× (Atoll).

With the cursor held on the notch, Glance measured 27.6 MB for the main process and 33.9 MB in
total, including its optional media adapter (6.25 MB). That helper runs only while browser or
system media is playing and exits after an idle grace period.

## Method

- **Machine:** one MacBook with Apple silicon and a built-in notch display, macOS 27.2.1, on
  battery.
- **Reading:** `footprint -f bytes -p <pid>`, the physical footprint that Activity Monitor's
  Memory column shows, converted to MiB.
- **Protocol:** one app at a time, with every other notch app quit. Launch with `open -g`, leave
  untouched for 90 seconds, then take 3 samples 5 seconds apart. Then hold a real cursor on the
  notch strip and take 5 samples 2 seconds apart. Medians are reported.
- **Versions:** the latest public build of each app on the test date.

## Limits

- This is a single run on one Mac. Absolute numbers will differ on other Macs and macOS versions;
  the claim is "on the same Mac, measured the same way".
- For Alcove and Atoll the hover state could not be confirmed (memory barely moved), so only idle
  numbers are compared.
- Glance showed one transient 83.9 MB sample 9 seconds after expanding, then returned to 27.6 MB;
  the median excludes it.
- NotchDrop has no published release build and NotchNook needs a licence or account flow, so
  neither was measured.

Glance also reports its live footprint in **Settings → Memory & Performance**. The release memory
limits are in [release.toml](../../release.toml) and
[ADR 0006](../adr/0006-ceilings-policy.md).
