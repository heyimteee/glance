# Rehearsal: walk a release before the Mac does

`glance-gate rehearse --for away|release` walks the whole release path with a fake executor and
checks every input a Mac run would otherwise discover after the user has left. It starts no app
and no Gate tool, runs on Linux, and writes a token only when nothing is wrong.

```sh
# The away path, on the checkout that will run it.
glance-gate rehearse --for away \
    --away-words "I am away for coffee" --away-at-ms 1766000000000 \
    --root .

# The release path: hidden Gate, away run, record verification, visible final gate, DMG.
glance-gate rehearse --for release \
    --away-words "I am away for coffee" --away-at-ms 1766000000000 \
    --root .

# The same options a real run needs: --old-app/--old-app-sha, --app-commit, --app-sha,
# --quiet-seconds, --real-cursor-rounds, --remove-old-build-reg154,
# --remove-hidden-settings-gate, --ab-evidence, --away-out.
```

The command exits `0` when it finds no problem, `2` when it finds one, and prints one line per
problem with the fix. Every problem is reported in the same run; the walk never stops at the
first. `--json` prints the same result as a typed document. A fact the host cannot read is a
`host.*` note ("not checked here"), never a pass.

## What it walks

1. The plan: unique ids, contiguous sequence, the mode, the typed approval, every visible or
   real-cursor Stage.
2. Every preflight command and path. App bundle ids and canaries are checked by the apps pass,
   and the session marker by the runtime pass; the preflight's own runtime guards stay with the
   preflight.
3. Every Stage command: the program, every argument, the declared environment, the script's
   syntax and the variables it reads under `set -u`.
4. Every document check between the Stages: the file it reads must be produced by an earlier
   Stage.
5. The report and the record: the real runner is called with a fake executor and a virtual clock,
   so every Stage appears in a `Report` and a journal, and the calibration record stage is after
   the evidence it reads. No process is started.

The fake executor returns a synthetic handle and a typed scenario document; the shell and Python
checks use `sh -n`, `bash -n` and `compile`, because those are syntax checks, not the script's
work.

## What it checks

| Area | Check |
|---|---|
| Scripts | exists, is executable when run directly, has a shebang, valid `sh`/`bash`/Python syntax |
| Variables | every uppercase variable a script reads without a default, never assigns and its sources do not assign is declared by the Stage (`set -u`) |
| Portability | `"${ARRAY[@]}"` under `set -u` without a length check or a `${ARRAY[@]+...}` guard is a bash 3.2 failure (macOS `/bin/sh` is bash 3.2) |
| Outputs | every `Action::Check` path, and every path argument that is not an output argument, is produced by an earlier preflight or Stage; a Stage also produces the documents its command names as output arguments (`--out`, `--report-out`, a `cp` destination) and as environment values under the away out directory (`GLANCE_GATE_OUT`, `GLANCE_DATA_DIR`, ...) |
| Versions | `Cargo.toml`, every workspace entry in `Cargo.lock`, `scripts/bundle-macos.sh`, `scripts/package-dmg.sh`, the Settings label, the `verify-release-gate.sh` banners, the changelog section, the Info.plist template, the built app's plist, and the release tag |
| Record | the calibration record's `provenance.app_commit` matches the fixed app; a release needs a record |
| Approval | present, not older than 12 hours, not more than one minute in the future, and allowed to quit a running production Glance. `prepare --for away` walks the plan with a synthetic approval that permits the quit *for the rehearsal only*: prepare never quits, reopens or touches the user's Glance, and a real away run or a standalone `rehearse --for away` still enforces `approval.scope` |
| Session lock | `Library/Caches/glance-vsession/current` and `lock/id`: the session's pid is looked up; alive means another session, dead means a stale marker |
| Another Gate | a live `glance-gate run`, `vsession-mac-gate.sh`, `vsession-away-bundle.sh`, `verify-release-gate.sh`, matrix, soak or calibration process, with its pid |
| Disk | at least 2 GiB free on the data volume |
| Tools | every tool the path uses exists, and its binary is newer than its source unless the path rebuilds it |
| Real input | when a current `real-input-gate` exists, its pure `--reg-t156-fixtures` cursor test runs; a stale binary is rebuilt by the path |
| Apps | the fixed, old, release and canary apps the plan uses: path, production bundle id, and the fixed/release version label |

A label printed by the build or the Gate (the bundle and DMG `VERSION`, the Settings label, the
gate banners, the changelog and the Info.plist template) is a **finding for `--for release` and a
note for `--for away`**: a wrong string cannot spoil an away run. A stale `Cargo.lock`, a missing
`release.toml`, the wrong app plist or app commit against the plan and a stale calibration commit
are findings in both scopes; they can stop or invalidate the away run. A quick-marked
`GlanceBuildKind` in the fixed, old or release app is a finding in both scopes.

A host fact that Linux cannot answer (macOS build, hardware, display, apps, Mac binaries, the
record, processes) is a note. A rehearsal with any such note writes a token whose
`host_verified` is false.

## The token

A passing rehearsal writes `target/glance-gate/rehearsal-<scope>.json`. Its key is a blake3 digest
over the same content #160 keys a stored verdict on: the source tree, every script and tool the
plan names, every app bundle, the away settings, the lane settings (lanes, session slots and
session pointers) and the plan. The run id, the evidence directory
and the approval words are canonicalised so a new run does not invalidate a rehearsal; everything
that changes what is checked does. The digest helpers are the ones in `digest.rs`; the source-tree
digest also covers uncommitted and untracked files.

Before an away run starts, `run_away_command` calls `require_start(Scope::Away, ...)`. It:

1. reads the token, refuses a missing one, another scope, a different schema, a different key or
   `host_verified = false`;
2. re-reads the host facts that change between the rehearsal and the run: approval freshness,
   the user's Glance, the session lock, another Gate and free disk.

A different lane count, session-slot count or pointer switch changes the token. Release mode
(#174) calls the same function with `Scope::Release`. It should build its path with
`release_plan` (or an identical plan), because the token covers the plan, not only the checkout.
A token for one scope never covers the other. Today's shell scripts do not call the rehearsal;
they stay unchanged.

## Mistakes of 2026-12-07

The rehearsal targets the recorded mistakes, not a story. Each row names the source; a row marked
"not replayable" is not claimed as a replay.

| When | What was lost | Cause | Source | Replayed by |
|---|---|---|---|---|
| 05:03 | hidden Gate attempt 1 | `vsession-hidden-consistency.sh` compared a racing `ignore=` flag; the Gate stopped at its first step | `renewal/STATE.md` 203; issue #151 | **Not replayable** as a content race on Linux. A stale tool binary is caught by `tool.stale`; the race itself needs the hidden tier |
| 08:55 | away attempt 1 | the user's Glance (pid 1310) owned the notch; the real-cursor step aborted; `GLANCE_AWAY_ALLOW_PRODUCTION_GLANCE=1` only printed a note | `renewal/STATE.md` 210; `renewal/RELEASE-1.3.5.md` §3 | `approval.scope`, `lock.session-live` (the pid is checked) |
| 10:38-10:59 | the visible `--final` row | expanded notch 53.97 MB over 46 MB; product regression #152 | `renewal/STATE.md` 212 | **Product**, not a script/lock/version mistake; excluded |
| 16:35 | an armed away window | a video call started; the guard correctly refused to run | `renewal/STATE.md` 226 | **Not a mistake**; excluded |
| 17:25 | recal attempt 1, rc 128 | the wrapper dropped `GLANCE_453E07B_APP` and `GLANCE_WRAPPER_QUIET`; the bundle tried `git clone` and the Mac has no GitHub access | `renewal/STATE.md` 227 | `app.unset` for the old app; `script.env` for a Stage that omits a required variable |
| 17:47 | recal attempt 2, rc 1 | step 7 COMPARE failed all five rows; the `#155` keying rule was blamed, then the note says the diagnosis is doubtful and the evidence was pruned | `renewal/STATE.md` 228 and 241 | **Cause not established**; the producer/consumer walk passes today. Not invented as a replay |
| 18:35 | away attempt 3, step 8 | first switch 22 ms / 2 drops and close10 24.52 MB; product #155 key cost | `renewal/STATE.md` 230 | **Product**, not a script/lock/version mistake; excluded |
| 19:55 | the away run | `real_input_gate.swift` counted the WindowServer cursor as a user window (#156) | `renewal/STATE.md` 241; issue #156 | `tool.selftest` runs the recorded `--reg-t156-fixtures` when the gate is current; `tool.stale` catches an old gate |
| 20:35 | the visible Settings gate | first switch 33 ms / 2 drops; product #155 | `renewal/STATE.md` 234 | **Product**; excluded |
| 2026-12-07 | one of the 19 failed runs | a wrong version label; the count is from the day, the exact attempt is not in STATE | `design/fast-gates.md` §1; commits `9186711`, `593d813`, `c530ba5` | `version.*`; at this commit `scripts/verify-release-gate.sh:911` still says v1.3.4: a note for an away run and a finding for a release |
| 2026-12-06 | any dev bundle between #103 and #104 | `FEATURES=()` under `set -u` failed on macOS bash 3.2 | `renewal/STATE.md` 147; commit `1b222e7` | `script.bash32` |

The other failures in the day's 19-run count have no individual record in `STATE.md`; they are
not invented here. No stale session-file or stale `Cargo.lock` incident is recorded for
2026-12-07: the 1.3.5 bump changed `Cargo.lock` in the same commit. The stale-lock and stale-
session checks are guards, and their red proofs are fixtures, not claimed replays.

## Limits

- It cannot prove a timing race or a product measurement. #151's settled-input race and the
  visible memory rows need the Mac and the real Gate.
- It does not run a Stage command or start an app. The real-input fixture mode is the only Gate
  tool it runs, and only when that binary is current.
- Swift syntax is checked by the Mac build, not by the rehearsal.
- A Linux rehearsal cannot unlock a run: it reports the Mac facts as "not checked here" and writes
  a non-unlocking token.

## Measured

On the Linux worktree at `gates/162-rehearsal` (debug build, 2026-12-08):

| Path | Stages | Checks | Time |
|---|---|---|---|
| away | 26 | 7 | about 125 ms |
| release | 66 | 7 | about 170 ms |

Both are far below the 10 s budget. On the real tree at this commit the away rehearsal passes and
writes a non-unlocking token (18 host facts are unchecked on Linux); the release rehearsal stops
on the v1.3.4 gate banner. A clean fixture rehearsal is about 20 ms in the test suite.
