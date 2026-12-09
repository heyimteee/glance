#!/usr/bin/env bash
# Verify the bound calibration record for a --final release (REG-197, ADR 0006).
#
# This is the only thing --final does with the away tier: it reads the hashed record that the
# one-time real-cursor run wrote. It never launches the away bundle, never needs an away window
# and never re-records anything. Re-recording is `verify-release-gate.sh --recalibrate`, which is
# a separate, explicitly approved action.
#
# It also enforces the other half of ADR 0006: a final run reads the ceilings from release.toml
# and refuses the GLANCE_GATE_OPEN_MB / GLANCE_GATE_CLOSE_MB environment overrides.
set -euo pipefail

SCRIPT_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DATA_ROOT="${SCRIPT_ROOT}"
CAL_ARGS=()
REQUIRE_LIVE_APP=0
LIVE_APP_COMMIT=""
LIVE_APP_SHA=""

usage() {
    echo "usage: $0 [--root DIR] [--macos-build BUILD] [--hw-model MODEL] [--display-json JSON] [--protocol N] [--real-cursor-rounds N] [--require-live-app --app-commit COMMIT --app-code-sha256 SHA256]" >&2
    exit 2
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --root) [[ $# -ge 2 ]] || usage; DATA_ROOT="$2"; shift 2 ;;
        --macos-build) [[ $# -ge 2 ]] || usage; CAL_ARGS+=(--macos-build "$2"); shift 2 ;;
        --hw-model) [[ $# -ge 2 ]] || usage; CAL_ARGS+=(--hw-model "$2"); shift 2 ;;
        --display-json) [[ $# -ge 2 ]] || usage; CAL_ARGS+=(--display-json "$2"); shift 2 ;;
        --protocol) [[ $# -ge 2 ]] || usage; CAL_ARGS+=(--protocol "$2"); shift 2 ;;
        --real-cursor-rounds)
            [[ $# -ge 2 ]] || usage
            # Default strictly 10 (no argument forwards nothing); an explicit switch
            # below 3 is refused here and again in the calibration check itself.
            if [[ ! "$2" =~ ^[0-9]+$ ]] || [[ $((10#$2)) -lt 3 ]]; then
                echo "RELEASE RECORD REFUSED: --real-cursor-rounds needs at least 3 (default 10)" >&2
                exit 64
            fi
            CAL_ARGS+=(--real-cursor-rounds "$2"); shift 2 ;;
        --require-live-app) REQUIRE_LIVE_APP=1; shift ;;
        --app-commit) [[ $# -ge 2 ]] || usage; LIVE_APP_COMMIT="$2"; shift 2 ;;
        --app-code-sha256) [[ $# -ge 2 ]] || usage; LIVE_APP_SHA="$2"; shift 2 ;;
        *) usage ;;
    esac
done

if [[ "${REQUIRE_LIVE_APP}" -eq 1 ]]; then
    if [[ -z "${LIVE_APP_COMMIT}" || -z "${LIVE_APP_SHA}" ]]; then
        echo "RELEASE RECORD REFUSED: --require-live-app needs --app-commit and --app-code-sha256" >&2
        exit 64
    fi
    CAL_ARGS+=(--require-live-app --app-commit "${LIVE_APP_COMMIT}" --app-code-sha256 "${LIVE_APP_SHA}")
fi

# A final certification has one ceiling owner. Receiving an override here is a refusal, not a
# warning: the run would otherwise be able to raise its own limit.
if [[ -n "${GLANCE_GATE_OPEN_MB:-}" ]]; then
    echo "RELEASE RECORD REFUSED: GLANCE_GATE_OPEN_MB is not allowed in --final; ceilings come from release.toml (ADR 0006)" >&2
    exit 64
fi
if [[ -n "${GLANCE_GATE_CLOSE_MB:-}" ]]; then
    echo "RELEASE RECORD REFUSED: GLANCE_GATE_CLOSE_MB is not allowed in --final; ceilings come from release.toml (ADR 0006)" >&2
    exit 64
fi

echo "==> Approved ceilings (release.toml, ADR 0006)"
if ! python3 "${SCRIPT_ROOT}/scripts/release_ceilings.py" --root "${DATA_ROOT}" --check; then
    echo "RELEASE RECORD REFUSED: the committed ceilings file is missing or malformed" >&2
    exit 66
fi
for key in \
    settings.memory.open_mb \
    settings.memory.open_floor_mb \
    settings.memory.closed_mb \
    settings.memory.closed_floor_mb \
    settings.memory.graphics_mb \
    settings.latency.first_switch_ms \
    settings.latency.first_switch_drops \
    settings.latency.preview_ms \
    settings.latency.preview_drops; do
    value="$(python3 "${SCRIPT_ROOT}/scripts/release_ceilings.py" --root "${DATA_ROOT}" --get "${key}")"
    printf '    %s=%s\n' "${key}" "${value}"
done

if ! python3 "${SCRIPT_ROOT}/scripts/vsession-calibration.py" check \
    --root "${DATA_ROOT}" ${CAL_ARGS[@]+"${CAL_ARGS[@]}"}; then
    echo "RELEASE RECORD REFUSED: calibration record invalid (the reason is above)" >&2
    exit 65
fi

echo "RELEASE RECORD VERIFIED: the bound environment, evidence and release.toml ceilings match; the away tier is not re-run"
