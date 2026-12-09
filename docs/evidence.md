# Evidence — generated records live outside the checkout

Glance's gate logs, captures, soak output and one-off run dumps are **generated evidence**, not
source. They are not committed. The repository keeps authored documents, the frozen audit and the
small red proofs the regression ledger cites.

## Live evidence root

`scripts/evidence_archive.py` is the one owner of the path. The harness writes each run into:

```
<root>/runs/<tier>/<UTC timestamp>-<label>/
```

Each run directory carries `run.json` (`schema`, `tier`, `label`, `created_at`, `repository`).
Retention keeps the **newest three runs per tier**; `prune` only removes directories that contain
`run.json`, so a hand-written file under the root is never deleted.

Defaults:

| Host | Root |
|---|---|
| macOS | `~/Library/Developer/Glance/Evidence` |
| other Unix | `${XDG_STATE_HOME:-~/.local/state}/glance/evidence` |

Set `GLANCE_EVIDENCE_ROOT` to move the root (for example a larger disk). The root must be outside
the checkout; the defaults are.

Tiers are the four test tiers (`hidden`, `visible`, `real-cursor`, `real-display-perf`) plus
`nightly`, the archive tier for nightly repeats. Nightly keeps its own newest three runs, so it
never prunes the hidden gate's evidence. The standalone soak still writes under `hidden` (it is a
hidden-tier process) and therefore competes with the hidden gate; moving it would edit
`scripts/vsession-soak.sh`, which is in the no-edit list until v1.3.5 is out.

```sh
python3 scripts/evidence_archive.py root                  # print the live root
python3 scripts/evidence_archive.py new-run --tier hidden --label gate
python3 scripts/evidence_archive.py archive --tier visible --label away --source <run-dir>
python3 scripts/evidence_archive.py prune --keep 3
```

The harness entry points already use it: `verify-release-gate.sh` (hidden gate, soak,
real-display memory log), `vsession-soak.sh` (standalone soak), `vsession-away-bundle.sh`
(visible + real-cursor bundle, stored under `real-cursor` because the calibration is the
decisive record) and `gate-settings.sh` (hidden artifacts / visible log). An
explicit `VSESSION_SOAK_OUT`, `GLANCE_AWAY_OUT`, `GLANCE_GATE_OUT` or `GLANCE_GATE_ARTIFACTS`
still wins for a deliberate local run.

A `--final --visible-only` run does not start the hidden tier. `glance-gate proved` must print
exactly one `GLANCE_PROOF {json}` line; `scripts/vsession-proof-check.py` checks its schema, one
run id, lanes and slots 1, the app and runner hashes, the proving journal hash and exactly the
hidden stages in `scripts/glance-proof-stages.txt`. The script copies the checked output to
`real-display-perf/<run>/hidden-proof.txt` beside the visible memory log, and the final verdict
repeats it. The proof itself lives in the runner's verdict store
(`target/glance-gate/verdicts` by default, or `--store DIR`), not in the evidence archive.

## What stays in the repository

- `docs/audit/2026-12/` — the frozen grand audit. It is authored audit material, not a gate run.
- `docs/red-proof/reg157/`, `docs/red-proof/reg170-killed-loop-red.txt` and
  `docs/red-proof/reg195-close-focus-red.txt` — the small red proofs cited by the ledger and
  `tools/vsession/EVIDENCE.md`.
- `tools/vsession/EVIDENCE.md` — the authored narrative that explains the runs.
- `tools/vsession/calibration/` — local, gitignored calibration records (JSON plus their `.d`
  evidence). These are certification state, not a run archive. `scripts/check-release.sh` and
  `vsession-calibration.py` still resolve them from the repository root; setting
  `GLANCE_EVIDENCE_ROOT` does not move them.

## Pre-renewal dump (git history and a host-local copy)

The evidence committed through v1.3.3 was deleted from the tree. **Git history is the canonical
restore source:** the last commit that contains those files is `renewal/integration` at
`c9d1ea5`. Restore any file from there:

```sh
git show c9d1ea5:tools/vsession/evidence/chain-30-2026-12-04.txt > /tmp/chain-30-2026-12-04.txt
```

For convenience, a byte-identical copy also exists on the current storage host at:

```
/home/tristan/dev/glance-v13-work/evidence-archive/2026-12-06-pre-renewal/
```

That copy preserves the repository-relative paths (`tools/vsession/evidence/...`, `docs/...`),
has a `README.md` with provenance, and a `MANIFEST.sha256` covering all 140 files. It is a
host-local convenience, not a repository contract: it may move or be removed, and restores never
depend on it. Live runs go to the evidence root above; this repository does not write to a
read-only archive store.

## Why

The audit measured 39,654 lines / 1.5 MB of committed evidence under `tools/vsession/evidence/`
and 460 KB in `docs/*.txt` (10-F24, 13-F11). The repo read as if every historical run were
current. Moving the dumps out and keeping three runs per tier makes "evidence" mean the run you
can still inspect, not every run ever taken.
