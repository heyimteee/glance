#!/usr/bin/env bash
set -euo pipefail

# Automated Apple M4 v1.1.0 memory footprint, idle CPU, Settings GPU release, and 10-cycle
# churn release gate against the real bundled `dist/Glance.app/Contents/MacOS/Glance`.
# Cross-checks `procwatch::snapshot()` against macOS `/usr/bin/footprint --pid <pid>`.
# Settings opens are sampled ~6.0 s in, after the one-shot settle frame's graphics pool has
# reclaimed, so the process footprint and dirty-graphics checks describe the settled window.

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
APP_BIN="${ROOT_DIR}/dist/Glance.app/Contents/MacOS/Glance"
VERBOSE=0
REBUILD=0

for arg in "$@"; do
  case "${arg}" in
    --verbose) VERBOSE=1 ;;
    --build) REBUILD=1 ;;
    *)
      echo "usage: $0 [--build] [--verbose]" >&2
      exit 2
      ;;
  esac
done

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "error: scripts/verify-release-gate.sh must run on macOS" >&2
  exit 1
fi

if [[ "${REBUILD}" -eq 1 ]] || [[ ! -x "${APP_BIN}" ]]; then
  "${ROOT_DIR}/scripts/bundle-macos.sh"
fi

LOG_FILE="$(mktemp "${TMPDIR:-/tmp}/glance-release-gate.XXXXXX.log")"
FP_DIR="$(mktemp -d "${TMPDIR:-/tmp}/glance-footprint.XXXXXX")"
trap 'rm -f "${LOG_FILE}"; rm -rf "${FP_DIR}"' EXIT

echo "==> Running Apple M4 v1.1.0 release gate against ${APP_BIN}..."

# Keep display/idle sleep awake during automated gate sampling so macOS battery App Nap /
# display dim does not stall Apple Silicon AGXMetalG16G background pool reclamation.
CAFFEINATE_PID=""
if command -v caffeinate >/dev/null 2>&1; then
  caffeinate -di &
  CAFFEINATE_PID=$!
fi
trap '[[ -n "${CAFFEINATE_PID}" ]] && kill "${CAFFEINATE_PID}" 2>/dev/null || true; rm -f "${LOG_FILE}"; rm -rf "${FP_DIR}"' EXIT

# Run Glance.app in automated gate mode, reading checkpoints live to run `/usr/bin/footprint`.
GLANCE_RELEASE_GATE=1 GLANCE_GATE_HOLD_MS=1200 "${APP_BIN}" >"${LOG_FILE}" 2>&1 &
APP_PID=$!

SAMPLED_STAGES=""
while kill -0 "${APP_PID}" 2>/dev/null; do
  if [[ -f "${LOG_FILE}" ]]; then
    while IFS= read -r line; do
      if [[ "${line}" == GATE_STAGE\ * ]]; then
        stage="$(echo "${line}" | sed -n 's/.*stage=\([^ ]*\).*/\1/p')"
        if [[ -n "${stage}" ]] && [[ "${SAMPLED_STAGES}" != *"|${stage}|"* ]]; then
          SAMPLED_STAGES="${SAMPLED_STAGES}|${stage}|"
          if kill -0 "${APP_PID}" 2>/dev/null; then
            /usr/bin/footprint --pid "${APP_PID}" >"${FP_DIR}/${stage}.txt" 2>&1 || true
          fi
        fi
      fi
    done < "${LOG_FILE}"
  fi
  sleep 0.25
done

set +e
wait "${APP_PID}"
GATE_EXIT=$?
set -e

echo ""
echo "=== procwatch Release Gate Output ==="
cat "${LOG_FILE}"

echo ""
echo "=== /usr/bin/footprint Cross-Check ==="
# procwatch's own reading per stage, for an independent cross-check (bash 3.2 on macOS).
PROC_MB_FILE="${FP_DIR}/procwatch-mb.txt"
sed -n 's/^GATE_STAGE stage=\([a-z_]*\) .*footprint_mb=\([0-9.]*\).*/\1 \2/p' "${LOG_FILE}" > "${PROC_MB_FILE}"

CROSSCHECK_FAILED=0
for stage in warm_dormant deep_dormant compact_music compact_music_warm expanded deep_dormant_pre_settings settings_open settings_open_warm settings_closed settings_closed_warm post_churn_deep_dormant; do
  if [[ -f "${FP_DIR}/${stage}.txt" ]]; then
    summary="$(grep -E 'phys_footprint:' "${FP_DIR}/${stage}.txt" | head -n 1 || true)"
    fp_mb="$(sed -n 's/.*phys_footprint: \([0-9][0-9]*\) MB.*/\1/p' "${FP_DIR}/${stage}.txt" | head -n 1)"
    proc_mb="$(awk -v s="${stage}" '$1 == s { print $2; exit }' "${PROC_MB_FILE}")"
    echo "  ${stage}: ${summary:-<process exited before sample>} (procwatch ${proc_mb:-?} MB)"
    if [[ -n "${fp_mb}" && -n "${proc_mb}" ]]; then
      delta="$(awk -v a="${fp_mb}" -v b="${proc_mb}" 'BEGIN { d=a-b; if (d<0) d=-d; printf "%.0f", d }')"
      if (( delta > 4 )); then
        echo "  CROSS-CHECK FAILED: ${stage} footprint ${fp_mb} MB vs procwatch ${proc_mb} MB" >&2
        CROSSCHECK_FAILED=1
      fi
    fi
    ceiling=""
    case "${stage}" in
      warm_dormant) ceiling=22 ;;
      deep_dormant) ceiling=18 ;;
      compact_music|compact_music_warm) ceiling=30 ;;
      expanded) ceiling=46 ;;
      settings_open|settings_open_warm) ceiling=55 ;;
      settings_closed|settings_closed_warm|post_churn_deep_dormant) ceiling=30 ;;
    esac
    if [[ -n "${ceiling}" && -n "${fp_mb}" ]] && (( fp_mb > ceiling )); then
      echo "  CROSS-CHECK FAILED: ${stage} /usr/bin/footprint ${fp_mb} MB exceeds ${ceiling} MB" >&2
      CROSSCHECK_FAILED=1
    fi
    if [[ "${stage}" == "settings_open" || "${stage}" == "settings_open_warm" ]]; then
      # The visible Settings window's driver pages are dormant/reclaimable once the on-demand
      # sample settles. Fail only on dirty graphics pages; reclaimable ones are not a leak.
      gfx_mb="$(awk '$NF == "(graphics)" && /Owned physical footprint/ { v=$1; if ($2=="KB") v/=1024; else if ($2=="GB") v*=1024; if (v>max) max=v } END { printf "%.0f", max }' "${FP_DIR}/${stage}.txt")"
      if [[ -n "${gfx_mb}" ]] && (( gfx_mb > 15 )); then
        echo "  CROSS-CHECK FAILED: ${stage} dirty graphics ${gfx_mb} MB exceeds 15 MB" >&2
        CROSSCHECK_FAILED=1
      fi
    fi
    if [[ "${stage}" == "deep_dormant" || "${stage}" == "settings_closed" || "${stage}" == "post_churn_deep_dormant" ]]; then
      # A hidden native window keeps a sub-megabyte backing surface; a live Metal drawable is
      # megabytes, so fail only when dirty IOSurface pages reach 1 MB.
      io_kb="$(awk '$NF == "IOSurface" { if ($2 == "MB") kb += $1 * 1024; else if ($2 == "KB") kb += $1; else kb += 0 } END { printf "%.0f", kb }' "${FP_DIR}/${stage}.txt")"
      if (( io_kb >= 1024 )); then
        echo "  CROSS-CHECK FAILED: ${stage} still holds ${io_kb} KB of IOSurface pages" >&2
        CROSSCHECK_FAILED=1
      fi
    fi
    if [[ "${VERBOSE}" -eq 1 ]] || [[ "${GATE_EXIT}" -ne 0 ]]; then
      if [[ "${stage}" == "deep_dormant" || "${stage}" == "warm_dormant" || "${stage}" == "expanded" || "${stage}" == "deep_dormant_pre_settings" || "${stage}" == "settings_open" || "${stage}" == "settings_open_warm" || "${stage}" == "settings_closed" || "${stage}" == "post_churn_deep_dormant" ]]; then
        echo "--- /usr/bin/footprint detail (${stage}) ---"
        head -n 38 "${FP_DIR}/${stage}.txt"
      fi
    fi
  fi
done
if [[ "${CROSSCHECK_FAILED}" -ne 0 ]]; then
  echo ""
  echo "RELEASE GATE FAILED: /usr/bin/footprint cross-check disagreed with procwatch or a ceiling" >&2
  exit 1
fi

if [[ "${GATE_EXIT}" -ne 0 ]]; then
  echo ""
  echo "RELEASE GATE FAILED (exit=${GATE_EXIT})" >&2
  exit "${GATE_EXIT}"
fi

if ! grep -q "GATE_SUMMARY passed=true" "${LOG_FILE}"; then
  echo ""
  echo "RELEASE GATE FAILED: missing GATE_SUMMARY passed=true" >&2
  exit 1
fi

if ! grep -q "GATE_SETTINGS_SETTLED .*pending_timer=false" "${LOG_FILE}"; then
  echo ""
  echo "RELEASE GATE FAILED: Settings window still has a pending telemetry timer after settle" >&2
  exit 1
fi

if ! grep -q "GATE_SETTINGS_DISPLAY displayed_mb=" "${LOG_FILE}"; then
  echo ""
  echo "RELEASE GATE FAILED: missing displayed Settings footprint readout" >&2
  exit 1
fi

if grep -q "GATE_SETTINGS_DISPLAY displayed_mb=measuring" "${LOG_FILE}"; then
  echo ""
  echo "RELEASE GATE FAILED: Settings Memory tab was still measuring at the gate sample" >&2
  exit 1
fi

echo ""
echo "RELEASE GATE PASSED: All Glance v1.1.0 Apple M4 ceilings verified!"
