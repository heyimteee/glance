# Hidden memory: measured, deferred, never certified

ADR 0006 section 5 is the contract: **hidden runs measure memory; the visible tier certifies
it.** The hidden tier runs below the wallpaper with the occlusion override on, so its absolute
footprint includes a window/compositing floor that the visible tier does not have. Comparing
those numbers to the visible `release.toml` ceilings would either fail every hidden run or need
an arbitrary allowance. This document records the method and the measurements; the code keeps
the two facts separate.

## What the gate reports

- A hidden memory check still prints its raw `GATE fail=target7 ...` line. The hidden gate's
  classifier keeps every such line in `memory_deferred`; it never counts one as a hidden pass and
  never deletes it. A hidden result never reports `memory_passed: true` (the field is null).
- `scripts/vsession-settings-compare.py` reports the hidden and visible numbers and the measured
  offset under `memory`, with `"tier": "deferred-to-visible"` and `"certified": false`. There is
  no +10 MB allowance and no memory row in `failures`.
- `scripts/vsession-calibration.py` stores `memory.hidden` (deferred, with the offset when the
  same run has a visible log), `memory.visible`, and `memory.certified_by = "visible"`. `check`
  prints `MEMORY certified=visible tier=visible ... hidden=deferred ... certified_hidden=false`.
- `scripts/verify-release-gate.sh` prints `GATE_MEMORY certified=... tier=...`; a final hidden
  run says the verified visible record certifies memory, a final visible run says the run itself
  does, and a functional run says `certified=none`.

## Method: paired hidden runs of one binary

1. Build the dev bundle once and keep its executable SHA-256. Every log below must come from
   that exact executable; the tool records the hash but cannot prove it.
2. Run the Settings gate hidden, twice or more, on the same host:

   ```sh
   GLANCE_GATE_APP="$BUNDLE" GLANCE_HIDDEN_APP="$BUNDLE" \
   GLANCE_GATE_OUT=/tmp/opencode/hidden-1.log scripts/gate-settings.sh --hidden
   GLANCE_GATE_APP="$BUNDLE" GLANCE_HIDDEN_APP="$BUNDLE" \
   GLANCE_GATE_OUT=/tmp/opencode/hidden-2.log scripts/gate-settings.sh --hidden
   ```

   Hidden tier only. No visible or away run is part of this method.
3. Measure the spread, and the offset when a **same-build** visible log already exists:

   ```sh
   python3 scripts/vsession-memory-overhead.py \
     --app-sha256 "$(shasum -a 256 "$BUNDLE/Contents/MacOS/<exe>" | cut -d' ' -f1)" \
     --hidden-log /tmp/opencode/hidden-1.log \
     --hidden-log /tmp/opencode/hidden-2.log \
     --visible-log /path/to/same-build-settings-visible.log   # optional
   ```

   The tool prints `MEMORY_RUN`, `MEMORY_SPREAD`, `MEMORY_OFFSET` (or
   `unavailable=no-visible-reference`) and `MEMORY_CERTIFICATION certified=false`. It requires at
   least two hidden runs; one run is not a paired measurement.

The user's Mac is normally in use. Chrome, the production Glance and background work change the
hidden floor and timing, so a run may be `INCONCLUSIVE` and the baseline can move by megabytes
between runs. Report the range and the host condition; never turn one run into a point estimate.
The gate's own load classifier records `sustained_busy` and exits 75 rather than passing timing.

## Measurements on record

### The audit's quoted pair (different runs, treated as an indicator)

Audit finding 10-F4 quoted +18.16 MB open and +21.37 MB closed. Those numbers come from two
different evidence files, not one paired run. Both were committed at `c9d1ea5` and moved out of
the tree by #142; restore them with `git show` (`docs/evidence.md`):

| Source | baseline | open | close10 |
|---|---:|---:|---:|
| hidden `git show c9d1ea5:tools/vsession/evidence/v133-release/gate.log` | 25.20 | 46.00 | 44.78 |
| visible `git show c9d1ea5:docs/gate-ca-final.txt` | 12.41 | 27.84 | 23.41 |
| **difference** | +12.79 | **+18.16** | **+21.37** |

The hidden log and the visible log are from different days and app builds. The arithmetic is
real, but it is not a same-build pair; do not cite it as a certified overhead.

### Same-build paired runs, v1.3.3 (best paired evidence to date)

Three away bundles on 2026-12-05 (17:32, 17:55, 18:19) ran the hidden and visible Settings gates
on the same app executable (SHA-256 `ec5f2580…c5ebc`, build of 2026-12-05 05:49). The raw logs
were copied from the away runs to `~/dev/glance-v13/109-evidence/v133-pair-{1,2,3}-{hidden,visible}.log`
on the reference Mac; the numbers below are what `vsession-memory-overhead.py` reports for each
pair.

| Pair | visible open | hidden open | open offset | visible close10 | hidden close10 | closed offset |
|---|---:|---:|---:|---:|---:|---:|
| 17:32 | 26.14 | 41.77 | +15.63 | 23.67 | 40.88 | +17.21 |
| 17:55 | 26.02 | 40.39 | +14.37 | 23.49 | 38.42 | +14.93 |
| 18:19 | 26.22 | 41.27 | +15.05 | 23.72 | 40.39 | +16.67 |
| **mean** | 26.13 | 41.14 | **+15.02** | 23.63 | 39.90 | **+16.27** |

Spread: open offset 14.37–15.63 MB (+1.26 MB range), closed offset 14.93–17.21 MB (+2.28 MB
range). The hidden-vs-visible **baseline** floor difference was 5.89–6.50 MB in the same pairs.
The open/closed offset is larger than the baseline difference because hidden Settings retains
about 9–10 MB more after the window settles. These are measurements of one build on one Mac;
they are not a ceiling and not a certification.

### Current dev build (2026-12-06, two hidden runs, no visible reference)

`renewal/109-honest-memory-tier`, executable SHA-256 `6d68ed3f…3ce221`, built on macOS 26B131.
The user was at the Mac (production Glance and Chrome running); all runs were load-flagged
`INCONCLUSIVE` for timing, which does not change the memory evidence. Runs 1–2 used the first
harness build; run 3 used a rebuild of the same vsession sources after a sync (the app
executable was unchanged).

| Run | baseline | open | close10 | graphics |
|---|---:|---:|---:|---:|
| 1 | 25.20 | 43.77 | 42.44 | 0.00 |
| 2 | 22.42 | 41.92 | 40.72 | 0.00 |
| 3 | 22.33 | 42.03 | 40.94 | 0.00 |
| **spread** | 2.87 | **1.85** | **1.72** | 0.00 |

There is no same-build visible log for this branch, and no visible/away run was permitted. The
tool therefore reports `MEMORY_OFFSET unavailable=no-visible-reference`: the offset is unknown
for this build, not zero. The hidden runs are at the same level as the v1.3.3 hidden runs
(41–44 MB open, 40–42 MB closed), so there is no evidence that the overhead shrank; a
user-approved away run is the only way to pair these numbers with a visible reference for this
build. The hidden gate's own output stated the tier on each run:
`GATE_MEMORY certified=none tier=hidden deferred=visible memory_deferred=4`.

## Why the offset exists

The hidden tier keeps the below-wallpaper window band and overrides occlusion, so the product
never enters its occluded/release path; the capture and per-pixel routing paths allocate
full-window bitmaps; and the hidden enforcer samples the window list. The audit's 10-F4 lists the
sites (`vp_hidden.m`, `vp_route_ws.m`, `vp_capture.m`). Removing the overhead is the only way
hidden memory could certify; until then the visible tier is the certifier.

## What is not claimed

- No certified hidden overhead and no new ceiling. `release.toml` is unchanged; the approved
  Settings memory ceilings stay visible-only.
- No hidden memory pass. A hidden run can pass its functional/timing contract with memory
  deferred; it cannot certify memory.
- The audit's +18.2/+21.4 and this document's +15.0/+16.3 are different pairs. Neither is a
  certified number; the paired table names its build, date and range.
