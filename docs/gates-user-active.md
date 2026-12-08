# The user is active during a hidden run

The hidden Gate must keep its power: the harness must never move the real cursor or change the
front app. It must also let the user keep using the Mac. HIDIdleTime cannot tell the two apart,
because our own synthetic events reset it; that is why a user move used to be blamed on the
harness (`attribution: harness`, `real_events: 0`).

## The rule

One `user-input-detect --watch-out FILE` runs for the whole hidden run. It is listen-only, posts
nothing and needs no window; if it cannot start (Accessibility/Input Monitoring), no stage gets a
watch file and attribution stays exactly as strict as today.

A cursor or front-app change is the user's only if the detector recorded an untagged foreign
event inside that stage's time window: for a cursor move a movement event whose end position
fits the new cursor position, and for a front-app change a click or key event that can actually
change the front app. An untagged event from the scenario or the test app is a harness bug, even
when the user is also moving; anything else stays a harness violation.

An attempt invalidated only by such user-caused safety checks is neither passed nor failed. The
runner repeats the same stage, up to three attempts in total, records every attempt in the
journal and the report, and keeps every other failure immediate and unrepeated. After three
invalid attempts the run ends as environment and asks the user to leave the mouse alone for a
minute, with an estimated remaining time. A canary still has to show all of its expected
failures in the valid attempt. `proved` accepts a stage whose last attempt is a valid pass and
whose earlier attempts are invalid only for this reason.

## What is covered

- `tools/vsession/scenario` uses the detector for `real_cursor_unchanged` and
  `front_app_unchanged`, including canary stages.
- The runner starts the detector once per hidden run, passes `GLANCE_USER_INPUT_WATCH` to every
  stage, and retries only the scenario stages.
- Without the detector, the old dylib/HIDIdle attribution remains; a user move is then a
  harness violation, as before.

## Whole-script stages

`vsession-hidden-consistency.sh`, `vsession-settings-seam.sh` and
`vsession-settings-clipping-repro.sh` have no cursor/front check of their own. A user move during
them does not fail them, and the runner does not retry them.

`settings-interaction-matrix.sh` samples the real WindowServer frontmost app and on-screen window
list. It fails only when the test process becomes the real frontmost app, which is a harness
violation; the endpoint-equality check is behind `GLANCE_SETTINGS_STRICT_FOCUS` and is not set by
the Gate. A user moving the pointer or switching apps is therefore already tolerated by the
matrix.

`vsession-soak.sh` runs 100 scenario runs (10 chained in the Gate) and counts any scenario safety
failure as a flake. The scenario inside it does see the detector, but the soak summary only names
`real_cursor_unchanged`/`front_app_unchanged`; it does not expose the attribution. The script can
run one chained run (`VSESSION_SOAK_MODE=chained vsession-soak.sh 1`), but it cannot resume the
other nine or merge that result honestly into the ten-run proof. Repeating the whole soak would
cost another five minutes per attempt and would not be the requested one-run retry. This needs a
script change (record the invalid run and resume the chain); until then a user move during the
soak still fails the soak stage.

## What stays undetectable

The detector records an untagged event's pid, so the scenario and the test app are known harness
pids and are rejected even while the user moves. An untagged event from a different harness
process that is not tagged and not in that list would look exactly like user input; the current
harness processes tag their posts (`vsession` local/global/raw and the real-input gate). A
harness move that ends at the same position as a user move in the same window is also
indistinguishable by position alone. For a front-app change, a user click/key in the window can
mask a simultaneous harness front change; the detector proves that the user acted, not which
process changed the front app.
