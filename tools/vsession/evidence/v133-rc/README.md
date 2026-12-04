# v1.3.3 RC evidence (2026-12-05)

Commit `644cae3` app; harness `1326998`. Mac front Discord(56809) throughout; no Discord input.

- Identity: `.dev` and production executables identical after `codesign --remove-signature`
  (`14e94b15a0e17ec86c60acf63dd937eb0430e6f8337659e40ff3291efb6c4937`); plist diff only bundle
  id/name keys. See `rc-identity.json`.
- Hidden gate (`rc-hidden-gate-x500.log`): 96 PASS, 6 FAIL = 4 expected canaries
  (reg027/reg076/activation) + 2 fixed `settings-scroll` failures
  (`page_scroll_moves_page after=0 before=0`). The gate stopped at fixed 2.
- Soak-lite: 10 runs, 420 checks, 0 flakes (`rc-soak10.log`).
- Hidden audit: 27 PNGs, light/dark General/Media/Memory at 720x500 and 1100x760 plus focus
  states, copied to `/home/tristan/dev/glance-v13-work/audit/v133-rc/`.
- Hidden release functional: Settings 38.88 MB, deep 21.70, compact 29.67, expanded 40.30 MB;
  47 focus stages and cursor unchanged; compact-playing idle CPU 0.1048% (busy host);
  memory deferred to visible. `hidden-release-summary.txt`.
- A/B 10 interleaved pairs: RC open +14.5 ms [12.7,18.1] p=0.0002; first frame +14.0
  [12.2,19.1] p=0.0004; Preview +8.5 [5.0,10.3] p=0.0015; Media visible -2.5 [-6.8,0.7]
  p=0.064 (ns); tab2 -2.0 p=0.226 (ns); drops/main-block no difference. `ab-summary.*`.
- Final `--final --hidden`: exit 65 `calibration required`; no record.
  `rc-final-verdict.log`.
- Calibration attempt at idle 251 s with approved 180 s override: oracle PASS 225/0/9;
  peer tie aborted before any real input because Discord's full-screen layer-0/3 window covers
  every WS point and the repo peer refuses to overlap it. `rc-away-1.log`.
