# Paired A/B (ADR 0014)

A Stage Host judges Settings timing and open memory relatively: the candidate against a baseline
build, interleaved in one session. Absolute ceilings certify only on the reference host.

| File | Role |
| --- | --- |
| `scripts/gate-ab-build.sh REF NAME [--patch FILE]` | Builds one arm (the "Glance Dev" bundle of REF, optionally patched) in its own worktree and cargo target; cached by commit and patch hash |
| `scripts/gate-ab.sh` | Runs 2 warm-up + 24 pairs (ABBA) of the quick Settings run (`GLANCE_GATE_AB=1`), one fresh data root per repetition; extends once to 60 pairs when inconclusive |
| `scripts/gate_ab_stats.py` | The verdict: median pair ratio, bootstrap CI95, Wilcoxon signed-rank, ADR thresholds |
| `scripts/gate-ab-stage.sh` | `away.settings.ab` on a Stage Host: builds the baseline from `GLANCE_GATE_AB_BASE_REF` (default `origin/main`) and runs the A/B |
| `canaries/slow-raster.patch` | Red proof: +18% busy work on every page raster; an A/B against it must report a regression on `pane_raster` |
| `canaries/leak-close.patch` | Red proof: leaks 600 KB of written memory per Settings close; an A/B against it must report a regression on `close_heap_growth_kb` |

Both arms must speak the A/B harness (`GATE_AB` line). A baseline older than ADR 0014 cannot
measure itself the same way; the stage then fails as a harness error (exit 65) and says so.

Proofs: A/A (an arm against itself) must pass; candidate vs `slow-raster` must fail on
`pane_raster`; candidate vs `leak-close` must fail on `close_heap_growth_kb`.
