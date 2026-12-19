# The gate on a Stage Host

A **Stage Host** (Glossary) runs the gate from a second, non-admin macOS account whose session
nobody watches. The account, its daemon and its safety checks live in the internal Stage tool
(`heyimteee/stage`); this page is the Glance side: what runs there, what it proves, and what does
not change. `GLANCE_STAGE=1` marks the host (`HostProfile::Stage`).

## Running it

Stage's gate flow owns the test account's lifecycle: `stage up`, sync this checkout, run, then
`stage down` on every exit path (the logged-in account costs ~1.5-1.8 GB while up).

```sh
# from the Stage checkout (Linux host)
profiles/glance/run-gates.sh hidden   # the hidden gate (40 stages, ~16 min)
profiles/glance/run-gates.sh away     # prepare --for away, then the away run (~55 min)
GLANCE_GATE_AB_BASE_REF=<ref> profiles/glance/run-gates.sh away   # A/B against another baseline
profiles/glance/run-gates.sh ab-proof # ADR 0014 proofs (A/A, slow-raster, leak-close)
```

No approval words are typed: on a Stage Host `glance-gate` synthesizes the away approval
(`stage-host`), and its guard judges only that session (its own lock), not the console user's
Discord, devices, lock or input.

## What each tier proves there

| Tier | On a Stage Host | Notes |
| --- | --- | --- |
| Hidden | Same stages as the console, same verdicts | `scenario.reg157.negative.*` are not applicable (they prove the console hiding mechanism) |
| Visible / real-cursor | Every structural, routing, focus, order and fidelity check, absolute | Real input comes from Stage's `stage-input` (genuine HID events into that session); the hidden tier uses in-process delivery (`VSESSION_INJECT=inproc`) |
| Timing and memory | **Regression detection, not certification** (ADR 0014): `away.settings.ab` compares the candidate with a baseline build, interleaved | Absolute timing, absolute open/after footprint and close-cycle growth failures are evidence there; retained objects and graphics memory still block |
| Certification | Not applicable (`away.record.calibration`, `away.final`) | Only the reference host's physical panel certifies a release against `release.toml` |

`away.settings.ab` needs a baseline that speaks the A/B harness (`GATE_AB`). A baseline older than
ADR 0014 cannot measure itself the same way; the stage then fails as a harness error (exit 65)
and says so.

## Facts a Stage Host depends on

- The display is virtual (1800x1169 pt, 120 Hz) with a simulated notch
  (`GLANCE_SIMULATED_NOTCH`, harness builds only); it cannot prove the physical cutout,
  ProMotion pacing or the panel's GPU memory.
- The visible tier needs Stage's viewer connected for the session's whole up-time: without it the
  session's display is not presented, the notch does not expand and Settings does not open from
  the gear. Stage holds the viewer from up to down and resets a session whose viewer was dropped.
- CPU speed in the test session varies run to run (the same build's `pane_raster` ranged
  7.3-12.6 ms over one night); the pane stages are CPU-bound (`GATE build_stages_cpu`), which is
  why timing there is judged relatively.
- Scratch files go to the account's own temp dir (`harness_tmp`, `GLANCE_TMP_ROOT`); fixed `/tmp`
  paths belong to whichever account wrote them first.

## Where the pieces are

| Piece | Path |
| --- | --- |
| Host profile, N/A list, synthesized approval | `crates/glance-gate/src/plan.rs`, `catalog.rs`, `main.rs` |
| Relative Settings check, paired A/B stage | `crates/glance-gate/src/checks.rs` (`is_stage_relative_failure`), `away.rs` (`away.settings.ab`) |
| Quick A/B run, CPU time per stage | `crates/glance-app/src/main.rs` (`GLANCE_GATE_AB`), `crates/glance-macos/src/settings_window/gate.rs` (`StageClock`) |
| A/B tooling and canaries | `scripts/gate-ab*.sh`, `scripts/gate_ab_stats.py`, `tools/gate-ab/` |
| Decision | [ADR 0014](adr/0014-certification-vs-regression-detection.md) and its amendment |
