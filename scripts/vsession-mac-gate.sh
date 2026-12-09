#!/bin/sh
# REG-T148-1: see docs/regressions.md
# Virtual-session Mac gate (#85). Hidden mode only; test builds only.
#
# REG-155: cooperative activation refusal was a blind spot of the first virtual-session evidence.
# This gate runs the activation scenario against a scratch copy of the fixed build whose
# activateIgnoringOtherApps: selector is patched to the old cooperative activate; the scenario
# must FAIL on the canary and PASS on the fixed build.
set -eu
# The whole gate is the hidden tier. Reject visible mode and the matrix fixture override so a
# leaked environment cannot turn any step into an on-screen run.
[ -z "${GLANCE_SETTINGS_VISIBLE:-}" ] || {
    echo "refusing hidden gate with GLANCE_SETTINGS_VISIBLE set" >&2
    exit 64
}
[ -z "${VSESSION_MATRIX_BIN:-}" ] || {
    echo "refusing hidden gate with the matrix fixture binary" >&2
    exit 64
}
ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
VS="$ROOT/tools/vsession"
# REG-155 path guard: the four user-path scenarios must not fall back to a direct menu action.
python3 - "$VS/scenario/Sources/Scenarios.swift" <<'PY'
import re, sys
source = open(sys.argv[1]).read()
for name in ["scenarioHiddenFlow", "scenarioReg027", "scenarioReg076", "scenarioMenuSettings"]:
    match = re.search(r"func " + name + r"\(.*?\n}\n", source, re.S)
    if not match:
        raise SystemExit(f"missing {name}")
    body = match.group(0)
    if "menuAction(" in body or "axPressMenuItem(" in body:
        raise SystemExit(f"{name} uses a direct action for a declared user path")
PY

FIXED=${VSESSION_FIXED:?VSESSION_FIXED is required (the fixed .dev test app path)}
# The canaries are pinned by bundle id and binary hash in tools/vsession/canaries/identity.json.
# A guessed `$HOME/dev/glance-v13/...` path would compare whatever an old checkout happens to
# hold, so each one is required and refused by name when unset or empty.
CANARY027=${VSESSION_CANARY027:?VSESSION_CANARY027 is required (the REG-027 canary .app path)}
PRE076=${VSESSION_PRE076:?VSESSION_PRE076 is required (the REG-076 canary .app path)}
CANARY_ACT=${VSESSION_CANARY_ACT:?VSESSION_CANARY_ACT is required (the activation canary .app path)}

case "$FIXED" in /Applications/*) echo "refusing production app path" >&2; exit 64;; esac
[ -d "$FIXED" ] || { echo "missing app: $FIXED" >&2; exit 1; }
IDENTITY="$VS/canaries/identity.json"
canary_identity() {
    app=$1; key=$2
    expected_bid=$(python3 -c 'import json,sys;print(json.load(open(sys.argv[1]))[sys.argv[2]]["bundle_id"])' "$IDENTITY" "$key")
    expected_hash=$(python3 -c 'import json,sys;print(json.load(open(sys.argv[1]))[sys.argv[2]]["sha256"])' "$IDENTITY" "$key")
    "$ROOT/scripts/vsession-canary-identity.sh" "$app" "$expected_bid" "$expected_hash"
}
canary_identity "$CANARY027" canary027
canary_identity "$PRE076" e2e_pre076
canary_identity "$CANARY_ACT" activation
BID=$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$FIXED/Contents/Info.plist")
[ "$BID" != "com.heyimteee.glance" ] || { echo "refusing production bundle id" >&2; exit 64; }

# Rebuild from this checkout; the dylib is copied fresh into every run directory by vsessionctl.
"$VS/dylib/build.sh" >/dev/null
"$VS/dylib/build.sh" test
"$VS/ctl/build.sh" >/dev/null
"$VS/scenario/build.sh" >/dev/null
S="$VS/build/vsession-scenario"

if [ -x "$HOME/dev/glance-v13/focusprobe" ]; then
    "$HOME/dev/glance-v13/focusprobe"
fi

run() {
    name=$1
    shift
    echo "--- $name"
    "$@"
}

"$ROOT/scripts/vsession-hidden-consistency.sh"
run "hidden-flow fixed" "$S" hidden-flow --app "$FIXED" --activation-debug immediate --id gate-hidden-flow
# REG-T104-1 blank-capture canary (C8): GLANCE_VCAPTUREBLANK makes every capture's statistics
# those of a blank opaque window (coverage 1.0, luminance 255, stddev 0). The content check must
# fail hidden_settings_captured and nothing else; --expect-fail passes only on exactly that set,
# so a capture certified by opacity alone fails this gate instead of passing silently.
run "hidden-flow blank-capture canary" "$S" hidden-flow --app "$FIXED" \
    --activation-debug immediate --id gate-hidden-flow-blank-canary \
    --env GLANCE_VCAPTUREBLANK=1 --expect-fail=hidden_settings_captured
run "reg027 fixed" "$S" reg027 --app "$FIXED" --activation-debug immediate --id gate-reg027-fixed
run "reg027 canary" "$S" reg027 --app "$CANARY027" --activation-debug immediate --id gate-reg027-canary --expect-fail=hover_opens_with_settings_behind_another_app
run "reg076 fixed" "$S" reg076 --app "$FIXED" --activation-debug immediate --id gate-reg076-fixed
run "reg076 canary" "$S" reg076 --app "$PRE076" --activation-debug immediate --id gate-reg076-canary --expect-fail=routed_click_changes_toggle
run "menu to Settings" "$S" menu-settings --app "$FIXED" --activation-debug immediate --id gate-menu
# REG-T155-1: with another app frontmost, a user-open Settings must not take the keyboard; the
# first click is still delivered, only then may the panel key, and closing activates nothing.
run "settings inactive keys" "$S" reg-t155 --app "$FIXED" --no-settings-qa --id gate-reg-t155
# REG-195: the shipped non-activating panel must request no activation on close.
run "settings close focus" "$S" settings-close-focus --app "$FIXED" --id gate-settings-close-focus
run "activation fixed" "$S" activation --app "$FIXED" --activation-debug immediate --id gate-act-fixed
run "activation canary" "$S" activation --app "$CANARY_ACT" --activation-debug immediate --id gate-act-canary --expect-fail=settings_activation_grants_active,settings_becomes_key
run "preflight" "$S" preflight --app "$FIXED" --activation-debug immediate --id gate-preflight


# Phase B: routed Settings scroll, fixed 3× and the REG-076 placeholder canary 3×. The page
# shell must move; the canary's placeholder above the active pane must not.
for i in 1 2 3; do
    run "Settings scroll fixed $i" "$S" settings-scroll --app "$FIXED" \
        --activation-debug immediate --id "gate-scroll-fixed-$i"
    run "Settings scroll canary $i" "$S" settings-scroll --app "$PRE076" \
        --activation-debug immediate --id "gate-scroll-canary-$i" --expect-fail=page_scroll_moves_page
done

# Settings default size and reopen (#92): the window must open at 720×620 with every General
# row inside the document, and a size the user chose by resizing must survive reopen().
run "Settings size" "$S" settings-size --app "$FIXED" \
    --activation-debug immediate --id gate-settings-size

# Typed Settings seam: the hidden tier drives the same surface through snapshot/act/wait and
# fails on any page-completeness, visibility or focus violation after each step. The script
# builds its own harness-feature dev bundle; the release bundle does not enable it.
run "Settings typed seam" "$ROOT/scripts/vsession-settings-seam.sh"

# Settings clipping (REG-T105-1, REG-T106-1): the seeded minimal explorer opens and closes
# Settings through the typed seam and fails on any page-completeness violation. A cold open is
# the smallest sequence that reproduced the stale pane scroll; this is the user's clipping bug.
run "Settings clipping explorer" env \
    VSESSION_REPRO_SEQUENCE=minimal VSESSION_REPRO_CYCLES="${VSESSION_CLIPPING_CYCLES:-24}" \
    VSESSION_REPRO_SEED="${VSESSION_CLIPPING_SEED:-105}" \
    "$ROOT/scripts/vsession-settings-clipping-repro.sh"

# The interaction matrix was a no-op before #104 (09-F3). It now runs every deterministic
# scenario in its own process *inside the virtual session* (#148): below-wallpaper window,
# virtual focus, and a WindowServer guard that fails on any on-screen test window or activation.
run "Settings interaction matrix" "$ROOT/scripts/settings-interaction-matrix.sh"

# Phase B: in-process Carbon Cmd+V. The dylib interposes RegisterEventHotKey, never claims the
# user's chord, and delivers the pressed/released event for a tagged matching key. The fixed
# must stage a private pasteboard item and release after pointer-leave; the leak and
# not-registered canaries must fail the same scenario.
for i in 1 2 3; do
    run "Shelf hotkey fixed $i" "$S" shelf-hotkey --app "$FIXED" \
        --activation-debug immediate --id "gate-hotkey-fixed-$i"
    run "Shelf hotkey leak canary $i" "$S" shelf-hotkey --app "$FIXED" \
        --activation-debug immediate --id "gate-hotkey-leak-$i" \
        --env GLANCE_VHOTKEYLEAK=1 --expect-fail=hotkey_released_after_reset
    run "Shelf hotkey off canary $i" "$S" shelf-hotkey --app "$FIXED" \
        --activation-debug immediate --id "gate-hotkey-off-$i" \
        --env GLANCE_VHOTKEY=0 --expect-fail=hotkey_registered_when_expanded,shelf_cmd_v_stages_private_item
done

# REG-157 negative control: one cold hover, no retry; the override-off build must fail both
# target checks 3/3. The positive guard above and this negative are one pair.
for i in 1 2 3; do
    run "REG-157 override-off negative $i" "$S" gear-click-right-after-wake-negative \
        --app "$FIXED" --activation-debug immediate --env GLANCE_VOCCLUSION=0 \
        --expect-fail=occlusion_override_on_regions_expanded,occlusion_override_on_gear_opens \
        --id "gate-reg157-negative-$i"
done

# REG-157 harness guard: hidden windows sit below the wallpaper, so AppKit reports the Rune
# panel occluded and Rune's draw gate freezes the grow spring. The hidden-mode occlusion
# override keeps the draw path identical to a visible session; `GLANCE_VOCCLUSION=0` reproduces
# the frozen spring, where this scenario fails 3/3.
run "REG-157 cold first hover gear" "$S" gear-click-right-after-wake --app "$FIXED" \
    --activation-debug immediate --id gate-reg157-cold-first-hover

if [ -x "$HOME/dev/glance-v13/focusprobe" ]; then
    "$HOME/dev/glance-v13/focusprobe"
fi
echo "vsession gate: PASS (hidden tier; visible fidelity pending an away window)"
