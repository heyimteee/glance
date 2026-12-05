# v1.3.3 FINAL-2 clean evidence (24fa61f)

Merge `24fa61f` (`fix/v133-focus2` 5f8ffb9). Clean build in fresh
`glance-target-v133-final2`: `.dev` + `GlanceProduction.app`; identity PASS unsigned
`56902b54e5a84afa`.
Hidden gate: exit 0, 200 PASS, 22 expected canary/negative FAIL; fixed scroll 3/3 PASS.
Soak: 10 runs, 420 checks, 0 flakes.
RAISED mode implemented in dylib: pure mapping tests 69/69; level-only injection; peer level
base. Real calibration attempts: first blocked by stale audit app pid 33091 (killed), then a
concurrent hidden audit agent switched the vsession current session during the visible oracle
at 06:22 (our session ended). No calibration record. Focus probe removed by focus2; no focus
numbers. Final `--final --hidden` not reached; no record -> 65.
Production Glance relaunched pid 37498; Discord front.
