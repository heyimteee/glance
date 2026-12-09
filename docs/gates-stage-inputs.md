# Stage inputs and the proof key

`proved` refuses a stored pass unless every input a stage reads has the same content it had in
the proving run. The inputs are typed on each stage (`Stage::inputs`) and resolved by
`ProcessExecutor::resolve`; a missing or unreadable path is an unreadable input, so the stage has
no key and the proof is refused rather than guessed.

## What each family reads

| Stage family | Inputs |
|---|---|
| Hidden scenario rows | `App(role)`, `Tool(Scenario)`, `Tool(Dylib)`, the scenario name, the app's environment constants |
| Hidden scripts (`vsession-mac-gate.sh` chain) | the script, its typed tool (`HiddenConsistency`, `SettingsSeam`, `SettingsClipping`, `SettingsMatrix`), `Tool(Ctl)`, `Tool(Dylib)`, `App(Fixed)`, the source tree and the toolchain |
| Hidden Settings | `App(Fixed)`, `scripts/gate-settings.sh`, `tools/vsession/user-input/build/user-input-detect`, host facts, ceilings, toolchain |
| Hidden memory | `App(Release)`, `Tool(Ctl)`, `Tool(VsSessionLoad)`, `Tool(Footprint)`, `scripts/verify-release-gate.sh`, `user-input-detect`, host facts |
| Soak | `App(Fixed)`, `Tool(Ctl)`, `Tool(Scenario)`, `Tool(Dylib)`, `scripts/vsession-soak.sh`, source tree, toolchain |
| Away quiet / Settings | `user-input-detect`, `scripts/gate-settings.sh` |
| Away real cursor / peer tie | the compiled `real-input-gate`, the built peer app, `user-input-detect`, the Python helper |
| Away oracle / fidelity / comparison / record / final | the Python helper, the compiled `settings-level-order`, `scripts/verify-release-gate.sh`, `user-input-detect`, the app roles and the release gate's tools |

Every script command also carries `VSESSION_FIXED`, `VSESSION_CTL`, `VSESSION_DYLIB` and
`VSESSION_SCENARIO` in its declared environment. The scripts' own `~/dev/glance-v13/t84/...`
defaults are never reachable from the runner.

## What the runner cannot see

`settings-interaction-matrix.sh` builds the `settings_interaction_live` test binary inside the
stage with `cargo test --no-run`. The binary's path contains a cargo metadata hash, so it does not
exist before the stage. Its source tree and toolchain are inputs; the binary itself is not a
separate path input. If a future change makes the matrix use a prebuilt binary, add it as
`Input::Path { key: "matrix.binary", path }`.

## Journals

The proving journal's `RunStarted` carries `lanes` and `session_slots`; a proof needs `1/1`.
Every `RunStarted.run_id` must equal the journal file stem. A later journal in the directory that
cannot be read cancels the proof, because an unreadable failure cannot be ruled out.
