# v1.3.3 FINAL-2 evidence

Merge `24fa61f` (`fix/v133-focus2` 5f8ffb9). Clean build identity PASS, unsigned executables
`24edaf9485469fd8`; binary `ec5f25805735aa1b`; `CAShapeLayer` and `makeFirstResponder:` present.
Hidden gate: exit 0, 200 PASS, 22 expected canary/negative FAIL; fixed settings-scroll 3/3 PASS.
Soak: 10 runs, 420 checks, 0 flakes.
Audit: 62 PNGs in `/home/tristan/dev/glance-v13-work/audit/v133-release2/`.
Calibration blocked: real gate exit 5 no_go at `(111,828)`, WS owner Discord pid 56809 layer 3,
even with Settings above-user env. No record. Focus check not run (probe removed in focus2).
Final `--final --hidden`: exit 65 calibration required.
Production Glance relaunched pid 28453; Discord front; no session.
