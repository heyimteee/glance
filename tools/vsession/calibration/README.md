# One-time real-cursor calibration records

`scripts/vsession-calibration.py` writes `<macos-build>-<tool-hash>.json` here from the away
bundle only. The record is bound to the macOS build and the vession tool hash (dylib + driver +
routing model). `scripts/verify-release-gate.sh --final` requires a matching record; a missing,
stale-build or stale-tool record fails with `calibration required`. Records are local evidence
for the machine that produced them and are not committed.
