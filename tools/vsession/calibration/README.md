# One-time real-cursor calibration records

`scripts/vsession-calibration.py` writes `<macos-build>-<key-id>.json` here from the away
bundle only. The record key is the macOS build, the hardware model, the display profile, the
SHA-256 of every compiled harness binary (dylib, `vsessionctl`, `vsession-scenario`, the
user-input detector, the peer and the real-input gate) and the harness protocol version.
Source edits that do not change a compiled binary do not invalidate the record; a semantic
change that changes one does. The app commit and executable hash are provenance only, so an
app rebuild does not force a recalibration.

`scripts/verify-release-gate.sh --final` requires a matching record; a missing, stale or
legacy-record failure prints `calibration required` and the key field that changed. Records
are local evidence for the machine that produced them and are not committed. A record written
before the environment-bound key (schema 2) is refused; re-record it once with
`scripts/vsession-away-bundle.sh --user-approved-away <token>` during an approved away window.
