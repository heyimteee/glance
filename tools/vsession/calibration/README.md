# One-time real-cursor calibration records

`scripts/vsession-calibration.py` writes `<macos-build>-<key-id>.json` here from the away
bundle only. The record key is the macOS build, the hardware model, the display profile, the
SHA-256 of every compiled harness binary (dylib, `vsessionctl`, `vsession-scenario`, the
user-input detector, the peer and the real-input gate) and the harness protocol version.
Source edits that do not change a compiled binary do not invalidate the record; a semantic
change that changes one does. The app commit and executable hash are provenance only, so an
app rebuild does not force a recalibration.

The record also stores the approved ceilings from `release.toml` (ADR 0006) and their digest.
`scripts/check-release.sh` compares that digest with the committed file, so a record measured
against a different limit is refused with `ceilings changed: <key>` and must be re-recorded.

`scripts/verify-release-gate.sh --final` verifies the record and never runs the away bundle. A
missing, stale, changed-ceiling or legacy-record failure prints `calibration required` and the
reason. Re-recording is a separate, explicitly approved action:
`scripts/verify-release-gate.sh --recalibrate --user-approved-away <token>` (which runs
`scripts/vsession-away-bundle.sh`) during an away window. Records are local evidence for the
machine that produced them and are not committed. A record written before the
environment-bound key (schema 2) or before the ceilings binding (schema 3) is refused; re-record
it once during an approved away window.
