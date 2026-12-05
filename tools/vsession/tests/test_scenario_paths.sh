#!/bin/sh
# REG-167: status semantics, sidebar hover change, settings identity, and scenario safety.
set -eu
ROOT=${ROOT:?}
grep -q 'status_item_press_semantics' "$ROOT/tools/vsession/scenario/Sources/Scenarios.swift"
grep -q 'sidebar_hover_changes' "$ROOT/tools/vsession/scenario/Sources/Scenarios.swift"
grep -q 'key_window' "$ROOT/tools/vsession/scenario/Sources/Scenarios.swift"
grep -q 'real_cursor_unchanged' "$ROOT/tools/vsession/scenario/Sources/Scenarios.swift"
grep -q 'front_app_unchanged' "$ROOT/tools/vsession/scenario/Sources/Scenarios.swift"
if [ "$(uname -s)" = Darwin ]; then
    S="$ROOT/tools/vsession/build/vsession-scenario"
    APP="$HOME/dev/glance-v13/t84/dist/Glance.app"
    for sc in hidden-flow menu-settings; do
        "$S" "$sc" --app "$APP" --activation-debug immediate --id "review-$sc" >"$TMP/$sc.log" 2>&1
        grep -q 'real_cursor_unchanged' "$TMP/$sc.log"
        grep -q 'front_app_unchanged' "$TMP/$sc.log"
    done
    grep -q 'PASS sidebar_hover_changes' "$TMP/hidden-flow.log"
    grep -q 'PASS status_item_press_semantics' "$TMP/menu-settings.log"
fi
echo "scenario paths/safety PASS"
