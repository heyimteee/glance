# The user is active during a hidden run

The hidden Gate must keep its power: the harness must never move the real cursor or change the
front app. It must also let the user keep using the Mac. HIDIdleTime cannot tell the two apart,
because our own synthetic events reset it; that is why a user move used to be blamed on the
harness (`attribution: harness`, `real_events: 0`).

## The rule

One `user-input-detect --watch-out FILE` runs for the whole hidden run. It is listen-only, posts
nothing and needs no window; if it cannot start (Accessibility/Input Monitoring), the runner gets
no usable watch and attribution stays exactly as strict as today. A detector that started late or
died cannot vouch for a missing event, so the failure counts. A watch file that remains after its
detector process exited is not proof either: the runner checks the detector is still alive before
it excuses anything.

A cursor or front-app change is the user's only if the detector recorded a hardware event
(`eventSourceUnixProcessID == 0`) inside that stage's time window: for a cursor move a hardware
movement event whose end position fits the new cursor position, and for a front-app change a
hardware click or key event that can actually change the front app. Any process-posted event
(`pid != 0`) is a harness bug, even when hardware input also arrived, and even if it came from the
scenario or the test app. The harness tags its own posts and the detector drops them; an untagged
post is never proof. Anything else stays a harness violation.

Only a safety check whose detail says `user_input_source=detector` may be excused, and only while
the detector is alive. The old `dylib`/HIDIdleTime fallback is never proof: our own synthetic
events reset HIDIdleTime, so it cannot show that the user acted. A `dylib` attribution, a harness
attribution, a detector-sourced attribution after the detector exited, an unnameable typed
failure (the `fail` counter disagrees with the named checks), a reported scenario error, a missing
or passed canary target, or any other failed check counts at once and is never retried. The
scenario records an error and a canary mismatch as failed typed checks (`scenario_error`,
`canary_target`) precisely so this rule can see them.

An attempt invalidated only by such user-caused safety checks is neither passed nor failed. The
runner repeats the same stage, up to three attempts in total, records every attempt in the
journal and the report, and keeps every other failure immediate and unrepeated. Before it records
an invalid attempt it asks the guard whether the detector is still running; a detector that is
gone cannot vouch for the missing event, so the failure becomes a harness failure and is never
repeated. After three invalid attempts the run ends as environment and asks the user to leave the
mouse alone for a minute, with an estimated remaining time. A canary still has to show all of its
expected failures in the valid attempt. `proved` accepts a stage whose last attempt is a valid pass
and whose earlier attempts are invalid only for this reason.

## What is covered

- `tools/vsession/scenario` uses the detector for `real_cursor_unchanged` and
  `front_app_unchanged`, including canary stages.
- The runner starts the detector once per hidden run, passes `GLANCE_USER_INPUT_WATCH` to every
  stage, and retries only the scenario stages.
- Without the detector, the scenario's old dylib/HIDIdle attribution remains for the report, but a
  user-attributed change fails `real_cursor_unchanged`/`front_app_unchanged`; the runner and the
  soak never accept it as an excuse, so the failure counts and is never retried.

## Whole-script stages

`vsession-hidden-consistency.sh`, `vsession-settings-seam.sh` and
`vsession-settings-clipping-repro.sh` have no cursor/front check of their own. A user move during
them does not fail them, and the runner does not retry them.

`settings-interaction-matrix.sh` samples the real WindowServer frontmost app and on-screen window
list. It fails only when the test process becomes the real frontmost app, which is a harness
violation; the endpoint-equality check is behind `GLANCE_SETTINGS_STRICT_FOCUS` and is not set by
the Gate. A user moving the pointer or switching apps is therefore already tolerated by the
matrix.

`vsession-soak.sh` takes 100 runs by default, alternating one chained session with a fresh
four-session matrix (the Gate passes 10 and uses chained only). It now classifies each run's
typed checks, including the attribution. A disturbed chained run is invalid and replaced; a
product failure still fails the soak at once. See “The soak” below.

## What stays undetectable

The detector records the event's source pid. Real hardware HID events carry
`eventSourceUnixProcessID == 0`; every event posted by a process carries that process's pid.
Only pid 0 is proof. An untagged process-posted event from any process is rejected as a harness
violation even when hardware input also arrived, so a harness process that forgets its tag cannot
be mistaken for the user. A user-space input driver (a tablet driver, for example) also posts with
a pid; its input is treated as a harness violation, not as hardware proof. That direction is
deliberate: the gate fails a run it cannot prove, it never passes one. A harness move that ends at
the same position as a hardware move in the same window is still indistinguishable by position
alone. For a front-app change, a hardware click/key can mask a simultaneous harness front change;
the detector proves that hardware input arrived, not which process changed the front app.

**Cursor warps are invisible.** `CGWarpMouseCursorPosition` repositions the cursor without
posting a movement event, so the listen-only detector cannot see it and the scenario's
start/end comparison only sees the final position. A harness or Glance warp back to where the
cursor started is therefore undetectable; a harness warp that ends within 3 px of a user
movement looks exactly like that movement. The record says this beside every excuse it grants:
the soak note and every retried scenario's note carry “cursor warps that post no event are
invisible to the user-input detector and are not attributed”. The harness must still never warp;
this is a limit of the proof, not a permission.

## The soak

`vsession-soak.sh` counts valid chained runs, not attempts. A run whose only failed checks are
`real_cursor_unchanged`/`front_app_unchanged` with `attribution=user` and
`user_input_source=detector` is invalid: its file stays, it is listed in `invalid-runs.txt`, and
another run is added. A whole chained run is invalid if any scenario in it is disturbed: the
chained run is one session and one proof, so mixing a disturbed scenario with clean ones would be
dishonest. The same rule applies to a fresh four-session matrix. Any other failure exits at once:
a product or harness check, a `dylib` attribution, a typed run whose `fail` counter does not match
its named failures or names no checks, and a crash exit (only exit 1 can mean “checks failed”).

Two invalid runs are allowed; the third exits 75 with the same “leave the mouse alone for a
minute” message and an estimate. That is the runner's three-attempt cap applied to the soak, so a
disturbed soak never becomes a pass. The summary keeps `runs`, `fresh_matrices`, `chained`,
`checks` and `flake_runs` for the valid runs and adds `invalid_user_runs=N`. Without
`GLANCE_USER_INPUT_WATCH`, a user-attributed failure is treated as a product failure.

A soak report is only honest while the detector that attributed the repeats is still running.
The runner checks the guard's detector liveness when the soak finishes; if the detector is gone, a
reported `invalid_user_runs>0` is environment, not a pass, even when the script exited 0. The
report carries a failed `soak.user-input-alive` check for that case.

The runner reads the `SOAK ... invalid_user_runs=N` line, adds a `soak.invalid-user-runs` check
and a note to the stage result, and the journal carries both. The note also records the warp
limit above. The runner refuses an `N` above two as environment even if the script exited 0, so
a replaced or older script cannot hand the gate a fourth attempt. `proved` accepts the passing
soak stage; it does not need a new proof field.

## Hidden Settings, hidden memory, preparation chain and fidelity

- **Hidden Settings** (`settings.hidden`) uses the hidden virtual frontmost model
  (`peer_activated`), not the real WindowServer frontmost, and does not move or check the real
  cursor. A user moving the mouse or switching apps does not fail it; no retry is needed.
- **Hidden memory** (`release-gate.hidden-memory`) is evidence-only and never certifies memory.
  The app gate can record `GATE_CURSOR`/`GATE_FOCUS` changes, but those are in the app log, not in
  the stage's typed output, so the runner cannot honestly attribute them without a script change.
  A user move can make preparation not ready; it cannot produce a false pass. This stays strict
  until that stage gets a typed safety result.
- **Preparation's hidden chain** gets the same detector file and retries the chain up to 3
  times when its only failed checks are user safety checks from the detector; after 3 it reports
  the leave-the-mouse-alone message. The hidden gate starts one detector for its own stages;
  before the chain, preparation reuses that detector while it is alive and otherwise starts
  exactly one replacement at `target/glance-gate/watch/user-input-prepare-<run_id>.jsonl`, so
  the retry is reachable from the real `prepare --for away` command even when the hidden gate's
  tap exited. A live detector is never restarted (`SystemGuard::start_user_input` keeps the file
  the process was spawned with). The retry requires the guard's detector to still be alive: a
  document that claims detector proof after the detector exited fails the chain at once instead.
  The attempt's typed document is captured whatever its exit status (a failed attempt's document
  used to be discarded, so the retry could never fire), and the previous attempt's document is
  cleared before each try, so a timeout cannot be classified from a stale file. **The fidelity
  hidden half** has no real cursor/front check (`check_away` only reads HIDIdleTime as a
  baseline), so a user move does not fail it.
- **Preparation and a running user Glance.** `prepare --for away` runs while the user is at the
  Mac, so `/Applications/Glance.app` is naturally running and there is no real away approval
  token yet. Its rehearsal therefore uses a synthetic approval that permits quitting the user's
  Glance *for the walk only*: the plan is covered instead of failing `approval.scope`, and the
  token stays valid because the permission is canonicalised out of the key. Prepare compiles
  the quit helper but never starts it; it never quits, reopens or otherwise touches the user's
  Glance. The real `glance-gate run --mode away` and a standalone `rehearse --for away` with the
  user's approval still require the user's explicit permission and refuse `approval.scope` when
  a running Glance would have to be quit. Preparation also refreshes its app facts from the
  bundle it just built (commit, executable digest and bundle id), so the away run measures and
  records the app it actually built; the Settings ceilings and every other request fact are
  unchanged.

## Stored verdicts

Every scenario stage and the soak now key the listen-only detector binary
(`path.user-input-detect`) as well as the scenario and dylib. A change to the detector changes
attribution and retries, so a stored pass from the old detector is not reusable. A missing
detector input means no key, so the stage runs instead of trusting an old pass. `proved` also
refuses a journal with more than two invalid attempts for one stage (three repeats, then a pass),
which the runner never writes.
