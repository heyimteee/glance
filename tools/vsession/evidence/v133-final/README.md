# v1.3.3 final RC evidence (2026-12-05)

Merge `a40ff00` (`fix/v133-audit` 7a18a28: badge contrast + focus rings). Mac front Discord(56809);
production `/Applications/Glance.app` running and never touched.

- Final RC `.dev` + `GlanceProduction.app` from the same commit; unsigned executables identical
  `b9e5d4e44f913a4760a7447853b6c780c653e1f59bfff68ee20bd290a21c77e0`; plist diff only
  bundle id/name keys. `final-identity.json`.
- Hidden gate: 79 PASS, 5 FAIL — 4 expected canaries + `settings-scroll` fixed
  `page_scroll_moves_page after=0 before=0`; gate stopped. `final-hidden-gate.log`.
- Soak-lite: 10 runs, 420 checks, 0 flakes. `final-soak10.log`.
- Hidden audit: 51 PNGs (27 Settings light/dark 720/1100 + focus states + 24 notch
  expanded/collapsed) under `/home/tristan/dev/glance-v13-work/audit/v133-final/`.
- Visible focus add-on: light 720 focused vs unfocused diff switch 13,446 px, preview 13,446 px;
  hidden vs visible 2,008/2,007 px (max channel 3/255). Memory/primary 432,306 vs 432,273
  (pane differs); hidden vs visible 14 px max 1/255. PNGs in `visible-focus/`.
- Calibration attempt (idle 203 s, approved 180 floor): visible oracle PASS 225/0/10; fidelity
  PASS; hidden chain PASS; real gate aborted `exit 5 no_go` before any user event at
  `(800,8)` owned by production Glance pid 45888 layer 27. Peer tie also fails its level-4 tie
  check. No record. `final-away-2.log`, `real-current.txt`.
- Final `verify-release-gate.sh --final --hidden`: exit **65 calibration required**
  (`26B131-f6ce4d77b43e2a5c`). `final-verdict2.log`.
- Scroll diagnosis: 32c1ea0 dylib and preview2 app both fail `settings-scroll` 3/3 under the
  current Discord full-screen environment; not a final-RC product regression.
- Fair external A/B: driver click -> first Settings state sample never appeared for either build
  (both timed out ~5 s); result not usable. `final-fair-ab3.*`.
