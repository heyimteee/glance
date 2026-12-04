# v1.3.3 FINAL clean-build evidence

FINAL merge `757a3ba` (`origin/fix/v133-focus` bde2f9d). Clean build: fresh
CARGO_TARGET_DIR `/Users/tristan/dev/glance-target-v133-final`, both `.dev` and
`GlanceProduction.app`. Identity PASS: unsigned executables identical
`ae48e53af09ccb08`; plist diff only bundle id/name. Binary hash `fce27a9c5a230d62`.
Release-gate now refuses a binary without `CAShapeLayer` (`3b7ccfd`).

- Hidden gate: 96 PASS, 6 FAIL = 4 expected canaries + 2 fixed `settings-scroll`
  `page_scroll_moves_page after=0 before=0`; gate stopped. Not clean.
- Hidden focus probe: switch PASS changed=740 contrast=3.55:1; preview FAIL changed=0
  (18.10:1 token); primary FAIL changed=0 (4.72:1 token). PNGs in
  `/home/tristan/dev/glance-v13-work/audit/v133-release/focus/`.
- Calibration: NOT RUN. Visible oracle at idle 198 s passed 225/0/11 but aborted on
  "too many transients 11" before peer/real; then user input returned. No record.
- Final `verify-release-gate.sh --final --hidden`: exit 65 calibration required
  (`26B131-59ad4ac67ab7a7a5`).
- Production Glance quit for final clean build/check, relaunched pid 96294; verified.
  Discord front; no current session.
