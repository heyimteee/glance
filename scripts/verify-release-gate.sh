#!/usr/bin/env bash
# REG-091, REG-092, REG-096, REG-112: see docs/regressions.md
set -euo pipefail

# Automated Apple M4 v1.3.5 memory footprint, idle CPU, Settings GPU release, and 10-cycle
# churn release gate against the real bundled `dist/Glance.app/Contents/MacOS/Glance`.
# Cross-checks `procwatch::snapshot()` against macOS `/usr/bin/footprint --pid <pid>`.
# Settings, compact and expanded are measured on the settled late plateau (>= 14 s, two readings
# within 1 MB, and zero notch presents between the early reading and the plateau), because their
# first-paint Glance-owned graphics/IOAccelerator pool (up to ~55 MB on Settings, 43-82 MB on
# compact, 56-58 MB on expanded) releases by 10-14 s. The early 6 s / 9.4 s readings are kept only
# as `GATE_SETTLE`/`GATE_SETTLE_CATEGORY` diagnostic evidence, never as retention. A read-only
# observer must not present a frame inside the window: that frame is what keeps the pool resident
# on the visible display (#152, REG-T152-1).
#
# #48 modes:
#   --functional (default)  runs every stage in Background mode and reports all memory
#                           evidence; no memory ceiling or settle plateau is certified.
#   --final                 the quiet-host release acceptance; every ceiling must pass and
#                           the bound calibration record is verified, never re-run.
#   --recalibrate           one user-approved away run that writes a new calibration record;
#                           mutually exclusive with --final and never part of it.
# Both modes assert GATE_FOCUS/GATE_CURSOR unchanged, zero forwarded overlay key requests,
# zero forwarded hover-paste shortcut registrations, and background show-only Settings.

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=scripts/data-root.sh
source "${ROOT_DIR}/scripts/data-root.sh"
# shellcheck source=scripts/evidence-archive.sh
source "${ROOT_DIR}/scripts/evidence-archive.sh"
glance_data_root_init glance-release-gate
APP_BIN="${GLANCE_APP_BIN:-${ROOT_DIR}/dist/Glance.app/Contents/MacOS/Glance}"
VERBOSE=0
REBUILD=0
HIDDEN=0
RECALIBRATE=0
VISIBLE_ONLY=0
MEMORY_ONLY=0
STOP_AFTER_PROOF=0
MODE=functional
SOAK_MINUTES="${GLANCE_SOAK_MINUTES:-20}"
APPROVAL=""
ARGS=()
while [[ $# -gt 0 ]]; do
  case "$1" in
    --user-approved-away)
      [[ $# -ge 2 ]] || { echo "missing --user-approved-away token" >&2; exit 64; }
      APPROVAL="$2"; shift 2 ;;
    *) ARGS+=("$1"); shift ;;
  esac
done
if [[ ${#ARGS[@]} -gt 0 ]]; then
    set -- "${ARGS[@]}"
else
    set --
fi

for arg in "$@"; do
  case "${arg}" in
    --functional) MODE=functional ;;
    --final) MODE=final ;;
    --soak) MODE=soak ;;
    --soak-minutes=*) SOAK_MINUTES="${arg#--soak-minutes=}" ;;
    --verbose) VERBOSE=1 ;;
    --build) REBUILD=1 ;;
    --hidden) HIDDEN=1 ;;
    --recalibrate) RECALIBRATE=1 ;;
    --visible-only) VISIBLE_ONLY=1 ;;
    --memory-only) MEMORY_ONLY=1 ;;
    --stop-after-proof) STOP_AFTER_PROOF=1 ;;
    *)
      echo "usage: $0 [--functional|--final|--soak [--soak-minutes=N]|--recalibrate] [--hidden] [--visible-only [--stop-after-proof]] [--memory-only] [--build] [--verbose]" >&2
      exit 2
      ;;
  esac
done

# --memory-only runs exactly the hidden memory stages of a functional hidden run and skips the
# mac-gate and the ten-run soak. It is the preparation's memory evidence, never a release
# certification and never a visible run.
if [[ "${MEMORY_ONLY}" -eq 1 ]]; then
  if [[ "${MODE}" != "functional" || "${HIDDEN}" -ne 1 || "${VISIBLE_ONLY}" -ne 0 || "${RECALIBRATE}" -ne 0 ]]; then
    echo "ABORT: --memory-only is only valid as --functional --hidden --memory-only" >&2
    exit 2
  fi
fi

if [[ "${MODE}" == "final" && "${RECALIBRATE}" -eq 1 ]]; then
  echo "ABORT: --final and --recalibrate are mutually exclusive: --final verifies the record and never re-runs the away tier" >&2
  exit 2
fi

# --visible-only replaces the hidden tier of a final run with the stored proof that the complete
# hidden gate (including the ten-run soak) passed for exactly this app. It is not a way to skip
# the final checks, and it never combines with a hidden or recalibration path.
if [[ "${VISIBLE_ONLY}" -eq 1 ]]; then
  if [[ "${MODE}" != "final" ]]; then
    echo "ABORT: --visible-only is only valid with --final (it replaces the hidden tier of a final run)" >&2
    exit 2
  fi
  if [[ "${HIDDEN}" -eq 1 ]]; then
    echo "ABORT: --visible-only and --hidden are mutually exclusive" >&2
    exit 2
  fi
  if [[ "${RECALIBRATE}" -eq 1 ]]; then
    echo "ABORT: --visible-only and --recalibrate are mutually exclusive" >&2
    exit 2
  fi
  if [[ -z "${GLANCE_GATE_BIN:-}" ]]; then
    echo "ABORT: --visible-only requires GLANCE_GATE_BIN (the glance-gate binary that runs proved)" >&2
    exit 64
  fi
  if [[ ! -x "${GLANCE_GATE_BIN}" ]]; then
    echo "ABORT: GLANCE_GATE_BIN is not executable: ${GLANCE_GATE_BIN}" >&2
    exit 64
  fi
fi

if [[ "${STOP_AFTER_PROOF}" -eq 1 ]]; then
  if [[ "${MODE}" != "final" || "${VISIBLE_ONLY}" -ne 1 ]]; then
    echo "ABORT: --stop-after-proof is only valid with --final --visible-only" >&2
    exit 2
  fi
fi

if [[ "${MODE}" == "final" && "${HIDDEN}" -eq 0 && -z "${APPROVAL}" ]]; then
  echo "ABORT: visible --final requires --user-approved-away <token> (manual away tier)" >&2
  exit 64
fi

if [[ "${RECALIBRATE}" -eq 1 && -z "${APPROVAL}" ]]; then
  echo "ABORT: --recalibrate requires --user-approved-away <token> (manual away tier)" >&2
  exit 64
fi
if [[ "${MODE}" == "final" ]]; then
  # ADR 0006: a final run reads release.toml and cannot be talked out of a ceiling.
  if [[ -n "${GLANCE_GATE_OPEN_MB:-}" ]]; then
    echo "ABORT: GLANCE_GATE_OPEN_MB is not allowed in --final; ceilings come from release.toml (ADR 0006)" >&2
    exit 64
  fi
  if [[ -n "${GLANCE_GATE_CLOSE_MB:-}" ]]; then
    echo "ABORT: GLANCE_GATE_CLOSE_MB is not allowed in --final; ceilings come from release.toml (ADR 0006)" >&2
    exit 64
  fi
fi

# #164: the real-cursor rounds switch, default strictly 10. GLANCE_REAL_CURSOR_ROUNDS
# forwards to check-release.sh below; below 3 (or non-numeric) is refused here, before
# the macOS stage, exactly like the ceiling-override refusals above.
REAL_CURSOR_ROUNDS="${GLANCE_REAL_CURSOR_ROUNDS:-10}"
if [[ ! "${REAL_CURSOR_ROUNDS}" =~ ^[0-9]+$ ]]; then
  echo "ABORT: GLANCE_REAL_CURSOR_ROUNDS must be a number of at least 3 (default 10): ${GLANCE_REAL_CURSOR_ROUNDS}" >&2
  exit 64
fi
if [[ $((10#${REAL_CURSOR_ROUNDS})) -lt 3 ]]; then
  echo "ABORT: GLANCE_REAL_CURSOR_ROUNDS must be at least 3 (default 10): ${GLANCE_REAL_CURSOR_ROUNDS}" >&2
  exit 64
fi

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "error: scripts/verify-release-gate.sh must run on macOS" >&2
  exit 1
fi

echo "==> Regression ledger coverage"
"${ROOT_DIR}/scripts/check-regressions.sh"

# A final release needs the one-time real-cursor calibration for this macOS build and tool
# version. The record is written only by the away bundle; hidden runs cannot create it.
PROOF_LOG=""
PROOF_EVIDENCE=""
PROOF_SUMMARY=""
FIXED_APP=""
FIXED_COMMIT=""
FIXED_SHA=""
if [[ "${MODE}" == "final" ]]; then
  if [[ ! -x "${APP_BIN}" ]]; then
    GLANCE_BUNDLE_ID="com.heyimteee.glance.dev" GLANCE_APP_NAME="Glance" \
      "${ROOT_DIR}/scripts/bundle-macos.sh" >/dev/null
  fi
  APP_DIR="$(cd "$(dirname "${APP_BIN}")/../.." && pwd)"
  if [[ "${VISIBLE_ONLY}" -eq 1 ]]; then
    # The proved app is the fixed test app the hidden gate ran ("Glance Dev"); the measured app
    # is dist/Glance.app. They are separate bundles, so compare their code before the proof and
    # again against the production app below.
    if [[ -n "${GLANCE_HIDDEN_DEV_APP:-}" ]]; then
      export VSESSION_FIXED="${GLANCE_HIDDEN_DEV_APP}"
    else
      GLANCE_BUNDLE_ID="com.heyimteee.glance.dev" GLANCE_APP_NAME="Glance Dev" \
        "${ROOT_DIR}/scripts/bundle-macos.sh" >/dev/null
      export VSESSION_FIXED="${ROOT_DIR}/dist/Glance Dev.app"
    fi
    FIXED_APP="${VSESSION_FIXED}"
    case "${FIXED_APP}" in /Applications/*)
      echo "ABORT: the proved app must not be under /Applications" >&2; exit 66;; esac
    if [[ ! -d "${FIXED_APP}" ]]; then
      echo "ABORT: missing fixed test app for the hidden proof: ${FIXED_APP}" >&2
      exit 66
    fi
    FIXED_BID=$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "${FIXED_APP}/Contents/Info.plist")
    case "${FIXED_BID}" in com.heyimteee.glance.dev*) ;;
      *) echo "ABORT: the proved app is not a .dev build: ${FIXED_BID}" >&2; exit 66;; esac
    FIXED_NAME=$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "${FIXED_APP}/Contents/Info.plist")
    FIXED_BIN="${FIXED_APP}/Contents/MacOS/${FIXED_NAME}"
    if [[ ! -x "${FIXED_BIN}" ]]; then
      echo "ABORT: missing fixed test executable: ${FIXED_BIN}" >&2
      exit 66
    fi
    FIXED_COMMIT="$(cat "${FIXED_APP}/Contents/Resources/GlanceCommit" 2>/dev/null || true)"
    if [[ -z "${FIXED_COMMIT}" ]]; then
      echo "ABORT: the proved app has no GlanceCommit; it cannot be the recorded app" >&2
      exit 66
    fi
    FIXED_SHA="$(shasum -a 256 "${FIXED_BIN}" | awk '{print $1}')"
    if [[ -z "${FIXED_SHA}" ]]; then
      echo "ABORT: could not hash the proved app executable" >&2
      exit 66
    fi
  fi
  echo "==> Final record verification (release.toml ceilings + bound calibration record)"
  if [[ "${VISIBLE_ONLY}" -eq 1 ]]; then
    # The record's provenance must name the same app that will be proved: a stored pass for a
    # different build is exactly the shortcut FAST-135 forbids.
    if ! "${ROOT_DIR}/scripts/check-release.sh" --root "${ROOT_DIR}" \
        --real-cursor-rounds "${REAL_CURSOR_ROUNDS}" \
        --require-live-app --app-commit "${FIXED_COMMIT}" --app-code-sha256 "${FIXED_SHA}"; then
      if [[ "${STOP_AFTER_PROOF}" -eq 1 ]]; then
        # A check before the away run can't have this run's record yet. It goes on to the proof
        # step and still ends with 70, never with a pass.
        echo "NOTE: no valid record yet (expected before the away run); checking the proof step" >&2
      else
      echo "ABORT: calibration required (record invalid or recorded for a different app; see the reason above)" >&2
      exit 65
      fi
    fi
  elif ! "${ROOT_DIR}/scripts/check-release.sh" --root "${ROOT_DIR}" --real-cursor-rounds "${REAL_CURSOR_ROUNDS}"; then
    echo "ABORT: calibration required (record invalid; see the reason above)" >&2
    exit 65
  fi
  PROD_APP="${GLANCE_PRODUCTION_APP:-${ROOT_DIR}/dist/GlanceProduction.app}"
  # `strings | grep -q` under pipefail reports SIGPIPE as a missing marker on large
  # binaries; materialise the strings once and grep the file.
  mkdir -p ${GLANCE_TMP_ROOT:-/tmp/opencode}
  FOCUS_STRINGS=$(mktemp ${GLANCE_TMP_ROOT:-/tmp/opencode}/glance-focus-strings.XXXXXX)
  trap 'rm -f "$FOCUS_STRINGS"' EXIT
  strings "${APP_BIN}" > "$FOCUS_STRINGS"
  if ! grep -q "CAShapeLayer" "$FOCUS_STRINGS"; then
    echo "ABORT: focus-ring code missing from the certified binary (stale build)" >&2
    exit 66
  fi
  if ! grep -q "makeFirstResponder:" "$FOCUS_STRINGS"; then
    echo "ABORT: makeFirstResponder focus override missing from the certified binary" >&2
    exit 66
  fi
  if ! python3 "${ROOT_DIR}/scripts/vsession-app-identity.py" \
      --dev-app "${APP_DIR}" --prod-app "${PROD_APP}" \
      --out "${GLANCE_TMP_ROOT:-/tmp/opencode}/glance-app-identity.json"; then
    echo "ABORT: production app identity required (same code after removing signatures)" >&2
    exit 66
  fi
  if [[ "${VISIBLE_ONLY}" -eq 1 ]]; then
    if ! python3 "${ROOT_DIR}/scripts/vsession-app-identity.py" \
        --dev-app "${FIXED_APP}" --prod-app "${APP_DIR}" --pair dev-dev \
        --out "${GLANCE_TMP_ROOT:-/tmp/opencode}/glance-proved-app-identity.json"; then
      echo "ABORT: the proved app and the measured app are not the same code" >&2
      exit 66
    fi
    mkdir -p ${GLANCE_TMP_ROOT:-/tmp/opencode}
    PROOF_LOG="$(mktemp ${GLANCE_TMP_ROOT:-/tmp/opencode}/glance-hidden-proof.XXXXXX)"
    RUNNER_SHA="$(shasum -a 256 "${GLANCE_GATE_BIN}" | awk '{print $1}')"
    if [[ -z "${RUNNER_SHA}" ]]; then
      echo "ABORT: could not hash GLANCE_GATE_BIN" >&2
      exit 67
    fi
    echo "==> Hidden tier proof: glance-gate proved --root ${ROOT_DIR} --app ${FIXED_APP}"
    PROOF_ARGS=(proved --root "${ROOT_DIR}" --app "${FIXED_APP}" --expect-runner "${RUNNER_SHA}")
    if [[ -n "${GLANCE_GATE_STORE:-}" ]]; then
      PROOF_ARGS+=(--store "${GLANCE_GATE_STORE}")
    fi
    PROOF_RC=0
    "${GLANCE_GATE_BIN}" ${PROOF_ARGS[@]+"${PROOF_ARGS[@]}"} >"${PROOF_LOG}" 2>&1 || PROOF_RC=$?
    if [[ "${PROOF_RC}" -ne 0 ]]; then
      cat "${PROOF_LOG}" >&2
      echo "ABORT: the hidden tier is not proved for ${FIXED_APP} (glance-gate proved exit ${PROOF_RC}); nothing visible was started" >&2
      exit 67
    fi
    # `/bin/echo` exits 0 and prints arguments. Only one exact GLANCE_PROOF line, bound to this
    # app, this runner, one serial lane and the committed stage list is a proof.
    PROOF_SUMMARY=""
    if ! PROOF_SUMMARY="$(python3 "${ROOT_DIR}/scripts/vsession-proof-check.py" \
        --proof "${PROOF_LOG}" \
        --stages "${ROOT_DIR}/scripts/glance-proof-stages.txt" \
        --app-sha "${FIXED_SHA}" \
        --runner-sha "${RUNNER_SHA}" \
        --journal-dir "${ROOT_DIR}/target/glance-gate")"; then
      echo "ABORT: glance-gate proved did not print a complete proof for ${FIXED_APP}; nothing visible was started" >&2
      exit 67
    fi
    echo "${PROOF_SUMMARY}"
    if [[ "${STOP_AFTER_PROOF}" -eq 1 ]]; then
      echo "STOPPED AFTER PROOF: hidden tier proved for ${FIXED_APP}; no visible stage was started"
      sed 's/^/    /' "${PROOF_LOG}"
      glance_data_root_cleanup
      exit 70
    fi
  fi
fi

# Tier steps (enforced by regression_guards.rs):
#   headless            check-regressions.sh (cargo regression_guards)
#   hidden              vsession-mac-gate.sh; VSESSION_SOAK_MODE=chained vsession-soak.sh 10
#                       --final --visible-only replaces this with `glance-gate proved`, which
#                       requires a stored pass for every hidden stage, including the soak
#   visible             vsession-away-bundle.sh via --recalibrate (visible oracle + fidelity)
#                       --final --visible-only runs the same visible memory stages as --final
#   real-cursor         vsession-away-bundle.sh via --recalibrate (10 current real-cursor
#                       rounds; the old-build REG-154 rounds left the away run, FAST-135)
#   real-display-perf   this script's /usr/bin/footprint + GATE_ memory stages
echo "==> Dev test bundle"
# Only --visible-only keeps the app it proved above; every other mode sets the app itself, so an
# exported VSESSION_FIXED can never put an older build under test.
if [[ "${VISIBLE_ONLY}" -ne 1 ]]; then
  if [[ -n "${GLANCE_HIDDEN_DEV_APP:-}" ]]; then
    export VSESSION_FIXED="${GLANCE_HIDDEN_DEV_APP}"
  else
    GLANCE_BUNDLE_ID="com.heyimteee.glance.dev" GLANCE_APP_NAME="Glance Dev" \
      "${ROOT_DIR}/scripts/bundle-macos.sh"
    export VSESSION_FIXED="${ROOT_DIR}/dist/Glance Dev.app"
  fi
fi

if [[ "${RECALIBRATE}" -eq 1 ]]; then
  echo "==> Recalibrate: one user-approved away run, writing a new environment-bound record"
  echo "    This is never part of --final; a final run only verifies the record."
  AWAY_STATUS=0
  "${ROOT_DIR}/scripts/vsession-away-bundle.sh" --user-approved-away "${APPROVAL}" || AWAY_STATUS=$?
  glance_data_root_cleanup
  exit "${AWAY_STATUS}"
fi

if [[ "${VISIBLE_ONLY}" -eq 1 ]]; then
  echo "==> Hidden tier: proved from stored verdicts (glance-gate proved); not re-run"
  echo "RECORD VERIFIED: the away tier is not re-run; --recalibrate writes a new record"
  echo "HIDDEN TIER PROVED: every hidden stage, including the ten-run soak, has a stored pass for this app"
elif [[ "${MEMORY_ONLY}" -eq 1 ]]; then
  echo "==> Hidden memory only: the hidden gate and the ten-run soak are NOT run (--memory-only)"
else
  echo "==> Hidden tier: hidden gate and 10-run chained soak"
  # The Mac gate requires the three canary apps by name (it no longer guesses them) and verifies
  # every canary's exact bundle id and binary hash against tools/vsession/canaries/identity.json.
  # Resolve them once from GLANCE_CANARY_ROOT so a plain checkout can start the documented hidden
  # tier; an explicit VSESSION_* path still wins. The identity helper refuses a canary outside
  # that root, so an override must live under the same root (or the root must be set to cover it).
  export GLANCE_CANARY_ROOT="${GLANCE_CANARY_ROOT:-${HOME}/dev/glance-v13}"
  export VSESSION_CANARY027="${VSESSION_CANARY027:-${GLANCE_CANARY_ROOT}/canary027/dist/GlanceCanary027.app}"
  export VSESSION_PRE076="${VSESSION_PRE076:-${GLANCE_CANARY_ROOT}/e2e-pre076/dist/GlanceE2EPre076.app}"
  export VSESSION_CANARY_ACT="${VSESSION_CANARY_ACT:-${GLANCE_CANARY_ROOT}/t85-canary-activation/GlanceActivationCanary.app}"
  HIDDEN_EVIDENCE="$(evidence_new_run hidden release-gate)"
  "${ROOT_DIR}/scripts/vsession-mac-gate.sh" 2>&1 | tee "${HIDDEN_EVIDENCE}/mac-gate.log"
  VSESSION_SOAK_MODE=chained VSESSION_SOAK_OUT="${HIDDEN_EVIDENCE}/soak" \
    "${ROOT_DIR}/scripts/vsession-soak.sh" 10 2>&1 | tee "${HIDDEN_EVIDENCE}/soak.log"
  if [[ "${MODE}" == "final" ]]; then
    echo "RECORD VERIFIED: the away tier is not re-run; --recalibrate writes a new record"
  elif [[ "${MODE}" == "functional" ]]; then
    echo "AWAY PENDING: a valid calibration record is mandatory before a --final release certification"
  fi
fi

if [[ "${MODE}" == "soak" ]]; then
  echo "==> SOAK mode: ${SOAK_MINUTES} min long-session malloc soak (advisory evidence only)."
else
  if [[ "${MODE}" == "final" ]]; then
    echo "==> FINAL mode: quiet-host release acceptance with every v1 ceiling."
  elif [[ "${MEMORY_ONLY}" -eq 1 ]]; then
    echo "==> FUNCTIONAL memory-only mode: hidden memory evidence only; the hidden tier was not run."
  else
    echo "==> FUNCTIONAL mode: all stages, memory evidence only (not release certification)."
  fi
fi

if [[ "${REBUILD}" -eq 1 ]] || [[ ! -x "${APP_BIN}" ]]; then
  "${ROOT_DIR}/scripts/bundle-macos.sh"
fi

# One numeric footprint column (MB) by exact category name; the soak's advisory cross-check.
soak_fp_column_mb() {
  local file="$1" category="$2"
  [[ -f "${file}" ]] || { echo "n/a"; return 0; }
  awk -v cat="${category}" '
    {
      name = $8
      for (i = 9; i <= NF; i++) name = name " " $i
      if (name == cat) {
        v = $1; u = $2;
        if (u == "GB") v *= 1024; else if (u == "KB") v /= 1024;
        printf "%.2f", v; found = 1; exit
      }
    }
    END { if (!found) printf "n/a" }
  ' "${file}"
}

# Advisory long-session malloc soak (#64): replays the user's hover/tab/calendar/media/Settings
# pattern for N minutes and prints the app's per-cycle `SOAK_CYCLE` zone statistics plus an
# exact `/usr/bin/footprint` Malloc Small / owned-graphics reading per cycle. No ceiling is
# enforced; the soak is evidence for future allocator work.
run_malloc_soak() {
  local minutes="$1"
  local log fp_dir app_pid caffeinate_pid="" seen=0 total line cycle
  if [[ -n "${GLANCE_SOAK_KEEP_DIR:-}" ]]; then
    mkdir -p "${GLANCE_SOAK_KEEP_DIR}"
    log="${GLANCE_SOAK_KEEP_DIR}/soak.log"
    fp_dir="${GLANCE_SOAK_KEEP_DIR}/footprint"
    mkdir -p "${fp_dir}"
    : >"${log}"
  else
    log="$(mktemp "${TMPDIR:-/tmp}/glance-soak.XXXXXX.log")"
    fp_dir="$(mktemp -d "${TMPDIR:-/tmp}/glance-soak-fp.XXXXXX")"
  fi
  if command -v caffeinate >/dev/null 2>&1; then
    caffeinate -di &
    caffeinate_pid=$!
  fi
  MallocSpaceEfficient="${MallocSpaceEfficient:-1}" \
    GLANCE_SOAK=1 GLANCE_BACKGROUND=1 GLANCE_SOAK_MINUTES="${minutes}" \
    GLANCE_SOAK_ARTWORK="${ROOT_DIR}/assets/app-icon.png:${ROOT_DIR}/assets/logo.png" \
    "${APP_BIN}" --glance-harness=soak >"${log}" 2>&1 &
  app_pid=$!
  echo "==> Malloc soak pid=${app_pid} minutes=${minutes} (per-cycle /usr/bin/footprint sampling)"
  local rows="${fp_dir}/rows.txt"
  : > "${rows}"
  while kill -0 "${app_pid}" 2>/dev/null; do
    if [[ -f "${log}" ]]; then
      total="$(wc -l < "${log}" | tr -d ' ')"
      if (( total > seen )); then
        tail -n +$((seen + 1)) "${log}" | head -n $((total - seen)) > "${fp_dir}/new.txt"
        while IFS= read -r line; do
          case "${line}" in
            SOAK_START*) echo "${line}" ;;
            SOAK_DONE*) echo "${line}" ;;
            SOAK_SETTLED*)
              echo "${line}"
              /usr/bin/footprint --pid "${app_pid}" >"${fp_dir}/settled.txt" 2>&1 || true
              echo "SOAK_SETTLED_FOOTPRINT malloc_small_mb=$(soak_fp_column_mb "${fp_dir}/settled.txt" 'Malloc Small') owned_graphics_mb=$(soak_fp_column_mb "${fp_dir}/settled.txt" 'Owned physical footprint (unmapped) (graphics)')"
              ;;
            SOAK_CYCLE*)
              echo "${line}"
              cycle="$(printf '%s\n' "${line}" | sed -n 's/.*cycle=\([0-9]*\).*/\1/p')"
              /usr/bin/footprint --pid "${app_pid}" >"${fp_dir}/cycle-${cycle}.txt" 2>&1 || true
              local malloc_small gfx zone_line
              malloc_small="$(soak_fp_column_mb "${fp_dir}/cycle-${cycle}.txt" 'Malloc Small')"
              gfx="$(soak_fp_column_mb "${fp_dir}/cycle-${cycle}.txt" 'Owned physical footprint (unmapped) (graphics)')"
              zone_line="$(grep -m1 'DefaultMallocZone_' "${fp_dir}/cycle-${cycle}.txt" || true)"
              echo "SOAK_FOOTPRINT cycle=${cycle} malloc_small_mb=${malloc_small} owned_graphics_mb=${gfx} ${zone_line}"
              printf '%s %s %s\n' "${cycle}" "${malloc_small}" "${gfx}" >>"${rows}"
              ;;
          esac
        done <"${fp_dir}/new.txt"
        seen="${total}"
      fi
    fi
    sleep 0.1
  done
  set +e
  wait "${app_pid}"
  local soak_exit=$?
  set -e
  [[ -n "${caffeinate_pid}" ]] && kill "${caffeinate_pid}" 2>/dev/null || true
  echo ""
  echo "=== Soak Malloc Small / owned graphics per cycle (advisory) ==="
  awk '{ if ($2 != "n/a") { if (first == "") first = $2; last = $2; if (max == "" || $2 > max) max = $2 } } END { printf "SOAK_FOOTPRINT_SUMMARY malloc_small_first_mb=%s malloc_small_last_mb=%s malloc_small_max_mb=%s\n", (first == "" ? "n/a" : first), (last == "" ? "n/a" : last), (max == "" ? "n/a" : max) }' "${rows}"
  grep '^SOAK_DONE ' "${log}" || echo "  (missing SOAK_DONE: soak ended early)"
  if [[ "${soak_exit}" -ne 0 ]]; then
    echo "  SOAK FAILED (exit=${soak_exit}); log tail:" >&2
    tail -n 20 "${log}" >&2
  fi
  if [[ -z "${GLANCE_SOAK_KEEP_DIR:-}" ]]; then
    rm -f "${log}"
    rm -rf "${fp_dir}"
  fi
  return "${soak_exit}"
}

if [[ "${MODE}" == "soak" ]]; then
  SOAK_EVIDENCE="$(evidence_new_run real-display-perf soak)"
  if [[ -z "${GLANCE_SOAK_KEEP_DIR:-}" ]]; then
    export GLANCE_SOAK_KEEP_DIR="${SOAK_EVIDENCE}/soak"
  fi
  run_malloc_soak "${SOAK_MINUTES}"
  soak_status=$?
  echo "soak evidence: ${SOAK_EVIDENCE}"
  glance_data_root_cleanup
  exit "${soak_status}"
fi

prune_rust_artifacts() {
  local prune="${ROOT_DIR}/scripts/prune-rust-artifacts.sh"
  if [[ -x "${prune}" ]]; then
    # Pin the root to this checkout so the pinned Rune rev is always read, and keep both
    # final-gate caches. The script re-checks that a Rune checkout is never removed.
    "${prune}" --apply --age-days 7 --root "${ROOT_DIR}" \
      --keep glance-target-v12-base --keep glance-target-v133-final3 --quiet >/dev/null 2>&1 || true
  fi
}

EVIDENCE_RUN="$(evidence_new_run real-display-perf "${MODE}")"
LOG_FILE="${EVIDENCE_RUN}/gate.log"
FP_DIR="${EVIDENCE_RUN}/footprint"
mkdir -p "${FP_DIR}"
if [[ -n "${PROOF_LOG:-}" && -f "${PROOF_LOG}" ]]; then
  cp "${PROOF_LOG}" "${EVIDENCE_RUN}/hidden-proof.txt" 2>/dev/null || true
  PROOF_EVIDENCE="${EVIDENCE_RUN}/hidden-proof.txt"
fi
collect_gate_evidence() {
  if [[ "${HIDDEN_SESSION:-0}" -eq 1 && -f "${LOG_FILE}" ]]; then
    cp "${LOG_FILE}" "${EVIDENCE_RUN}/gate.log" 2>/dev/null || true
  fi
  if [[ -n "${LOAD_LOG:-}" && -f "${LOAD_LOG}" ]]; then
    cp "${LOAD_LOG}" "${EVIDENCE_RUN}/load.log" 2>/dev/null || true
  fi
}
trap 'collect_gate_evidence; prune_rust_artifacts; glance_data_root_cleanup' EXIT

echo "==> Running Apple M4 v1.3.5 memory release gate (${MODE}) against ${APP_BIN}..."

# Keep display/idle sleep awake during automated gate sampling so macOS battery App Nap /
# display dim does not stall Apple Silicon AGXMetalG16G background pool reclamation.
# A Stage host (GLANCE_STAGE=1, a hidden test session) must not hold a display assertion: it is
# machine-wide and would keep the console user's display awake. Stage's job runner already holds
# an idle-sleep assertion (caffeinate -i) for the job's lifetime.
CAFFEINATE_PID=""
if [ "${GLANCE_STAGE:-}" != "1" ] && command -v caffeinate >/dev/null 2>&1; then
  caffeinate -di &
  CAFFEINATE_PID=$!
fi
HIDDEN_V=""
HIDDEN_SESSION=0
LOAD_PID=""
LOAD_LOG=""
trap 'collect_gate_evidence; [[ -n "${CAFFEINATE_PID}" ]] && kill "${CAFFEINATE_PID}" 2>/dev/null || true; [[ -n "${LOAD_PID}" ]] && kill "${LOAD_PID}" 2>/dev/null || true; [[ -n "${HIDDEN_V}" ]] && "${HIDDEN_V}" stop >/dev/null 2>&1 || true; prune_rust_artifacts; glance_data_root_cleanup' EXIT

# Run Glance.app in automated gate mode, reading checkpoints live to run `/usr/bin/footprint`.
# Background mode is explicit and also implied by GLANCE_RELEASE_GATE; `GLANCE_GATE_MODE`
# selects functional evidence vs the final quiet-host certification.
# Direct exec must measure the same allocator Finder/Login Item get from LSEnvironment.
# An explicit MallocSpaceEfficient in the caller's environment wins.
APP_PID=""
if [[ "${HIDDEN}" -eq 1 ]]; then
  HIDDEN_V="${ROOT_DIR}/tools/vsession/build/vsessionctl"
  [[ -x "${HIDDEN_V}" ]] || { echo "error: missing ${HIDDEN_V}" >&2; exit 1; }
  if [[ -s "${HOME}/Library/Caches/glance-vsession/current" ]]; then
    echo "ABORT: a current virtual session exists" >&2
    exit 1
  fi
  START=$(MallocSpaceEfficient="${MallocSpaceEfficient:-1}" "${HIDDEN_V}" start \
    --app "${ROOT_DIR}/dist/Glance.app" --id release-gate-hidden \
    --env GLANCE_BACKGROUND=1 --env GLANCE_RELEASE_GATE=1 \
    --env "GLANCE_GATE_MODE=functional" --env GLANCE_GATE_HOLD_MS=1200 \
    --arg --glance-harness=release-gate) || {
    echo "error: hidden release-gate session failed to start" >&2; exit 1; }
  APP_PID=$(printf '%s' "${START}" | python3 -c 'import json,sys; print(json.load(sys.stdin)["session"]["pid"])')
  RUN_DIR=$(printf '%s' "${START}" | python3 -c 'import json,sys; print(json.load(sys.stdin)["session"]["runDir"])')
  LOG_FILE="${RUN_DIR}/app.log"
  HIDDEN_SESSION=1
  LOAD_LOG="${FP_DIR}/hidden-load.log"
  STOP_LOAD="${FP_DIR}/stop-load"
  python3 "${ROOT_DIR}/scripts/vsession-load.py" --pid "${APP_PID}" --out "${LOAD_LOG}" \
    --stop-file "${STOP_LOAD}" &
  LOAD_PID=$!
  echo "==> Hidden release-gate pid ${APP_PID} run=${RUN_DIR}"
else
  MallocSpaceEfficient="${MallocSpaceEfficient:-1}" \
    GLANCE_BACKGROUND=1 GLANCE_RELEASE_GATE=1 GLANCE_GATE_MODE="${MODE}" GLANCE_GATE_HOLD_MS=1200 \
    "${APP_BIN}" --glance-harness=release-gate >"${LOG_FILE}" 2>&1 &
  APP_PID=$!
fi

SAMPLED_STAGES=""
PEAK_STAGES=""
CHURN_FAST_SEEN=""
CHURN_FAST_PIDS=""
SCAN_DEADLINE=$((SECONDS + 900))
while kill -0 "${APP_PID}" 2>/dev/null && [[ "${SECONDS}" -lt "${SCAN_DEADLINE}" ]]; do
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
      # Stage-local peak crossing: capture the category breakdown while the transient is live.
      if [[ "${line}" == GATE_PEAK_ALERT\ * ]]; then
        stage="$(echo "${line}" | sed -n 's/.*stage=\([^ ]*\).*/\1/p')"
        if [[ -n "${stage}" ]] && [[ "${PEAK_STAGES}" != *" ${stage} "* ]]; then
          PEAK_STAGES="${PEAK_STAGES} ${stage} "
          if kill -0 "${APP_PID}" 2>/dev/null; then
            /usr/bin/footprint --pid "${APP_PID}" >"${FP_DIR}/peak-${stage}.txt" 2>&1 || true
          fi
        fi
      fi
      # Fast churn: capture Malloc Small after every cycle, in parallel with the app, so the
      # 10-cycle loop itself stays under 10 s.
      if [[ "${line}" == GATE_CHURN_FAST_BASELINE\ * ]]; then
        if [[ "${CHURN_FAST_SEEN}" != *"|baseline|"* ]] && kill -0 "${APP_PID}" 2>/dev/null; then
          CHURN_FAST_SEEN="${CHURN_FAST_SEEN}|baseline|"
          /usr/bin/footprint --pid "${APP_PID}" >"${FP_DIR}/churn-fast-baseline.txt" 2>&1 &
          CHURN_FAST_PIDS="${CHURN_FAST_PIDS} $!"
        fi
      fi
      if [[ "${line}" == GATE_CHURN_FAST\ * ]]; then
        cycle="$(echo "${line}" | sed -n 's/^GATE_CHURN_FAST cycle=\([0-9]*\).*/\1/p')"
        if [[ -n "${cycle}" ]] && [[ "${CHURN_FAST_SEEN}" != *"|${cycle}|"* ]] && kill -0 "${APP_PID}" 2>/dev/null; then
          CHURN_FAST_SEEN="${CHURN_FAST_SEEN}|${cycle}|"
          /usr/bin/footprint --pid "${APP_PID}" >"${FP_DIR}/churn-fast-${cycle}.txt" 2>&1 &
          CHURN_FAST_PIDS="${CHURN_FAST_PIDS} $!"
        fi
      fi
      if [[ "${line}" == GATE_CHURN_FAST_REST\ * ]]; then
        if [[ "${CHURN_FAST_SEEN}" != *"|rest|"* ]] && kill -0 "${APP_PID}" 2>/dev/null; then
          CHURN_FAST_SEEN="${CHURN_FAST_SEEN}|rest|"
          /usr/bin/footprint --pid "${APP_PID}" >"${FP_DIR}/churn-fast-rest.txt" 2>&1 &
          CHURN_FAST_PIDS="${CHURN_FAST_PIDS} $!"
        fi
      fi
    done < "${LOG_FILE}"
  fi
  sleep 0.05
done
for churn_pid in ${CHURN_FAST_PIDS}; do
  wait "${churn_pid}" 2>/dev/null || true
done

set +e
if [[ "${HIDDEN_SESSION}" -eq 1 ]]; then
  for _ in $(seq 1 100); do
    grep -q '^GATE_SUMMARY ' "${LOG_FILE}" 2>/dev/null && break
    kill -0 "${APP_PID}" 2>/dev/null || break
    sleep 0.1
  done
  sleep 0.5
  "${HIDDEN_V}" stop >/dev/null 2>&1 || true
  HIDDEN_V=""
  if [[ -n "${LOAD_PID:-}" ]]; then
    touch "${STOP_LOAD}" 2>/dev/null || true
    wait "${LOAD_PID}" 2>/dev/null || true
  fi
  if grep -q '^GATE_SUMMARY passed=true ' "${LOG_FILE}" 2>/dev/null; then
    GATE_EXIT=0
  else
    GATE_EXIT=1
  fi
else
  wait "${APP_PID}"
  GATE_EXIT=$?
fi
set -e

echo ""
echo "=== procwatch Release Gate Output ==="
cat "${LOG_FILE}"

echo ""
echo "=== /usr/bin/footprint Cross-Check ==="
# procwatch's own reading per stage, for an independent cross-check (bash 3.2 on macOS).
PROC_MB_FILE="${FP_DIR}/procwatch-mb.txt"
sed -n 's/^GATE_STAGE stage=\([a-z_]*\) .*footprint_mb=\([0-9.]*\).*/\1 \2/p' "${LOG_FILE}" > "${PROC_MB_FILE}"

# Reads one numeric column (in MB) from the /usr/bin/footprint category table.
# $1 = file, $2 = exact category name (for example `Malloc Small`), $3 = value column
# (1 = dirty, 5 = reclaimable). Categories are compared field-wise so `Malloc Small (empty)`
# and the graphics variants never alias each other.
fp_column_mb() {
  local file="$1" category="$2" col="${3:-1}"
  [[ -f "${file}" ]] || { echo "n/a"; return 0; }
  awk -v cat="${category}" -v col="${col}" '
    {
      name = $8
      for (i = 9; i <= NF; i++) name = name " " $i
      if (name == cat) {
        v = $col; u = $(col + 1);
        if (u == "GB") v *= 1024; else if (u == "KB") v /= 1024;
        printf "%.2f", v; found = 1; exit
      }
    }
    END { if (!found) printf "n/a" }
  ' "${file}"
}

# Prints the settled category breakdown (heap is in the app's GATE_SETTLE line; these are the
# /usr/bin/footprint categories) so a transient graphics pool is distinguishable from a stable
# overage without changing any ceiling.
emit_settle_categories() {
  local stage="$1"
  local file="${FP_DIR}/${stage}.txt"
  [[ -f "${file}" ]] || return 0
  local fp ios acc acc_recl gfx gfx_recl malloc_small
  fp="$(sed -n 's/.*phys_footprint: \([0-9][0-9]*\) MB.*/\1/p' "${file}" | head -n 1)"
  ios="$(fp_column_mb "${file}" 'IOSurface')"
  acc="$(fp_column_mb "${file}" 'IOAccelerator (graphics)' 1)"
  acc_recl="$(fp_column_mb "${file}" 'IOAccelerator (graphics)' 5)"
  gfx="$(fp_column_mb "${file}" 'Owned physical footprint (unmapped) (graphics)' 1)"
  gfx_recl="$(fp_column_mb "${file}" 'Owned physical footprint (unmapped) (graphics)' 5)"
  malloc_small="$(fp_column_mb "${file}" 'Malloc Small')"
  echo "GATE_SETTLE_CATEGORY stage=${stage} phys_footprint_mb=${fp:-n/a} iosurface_mb=${ios} ioaccelerator_mb=${acc} ioaccelerator_reclaimable_mb=${acc_recl} owned_graphics_dirty_mb=${gfx} owned_graphics_reclaimable_mb=${gfx_recl} malloc_small_mb=${malloc_small}"
}

# DefaultMallocZone fragmentation percentage from the malloc-zone table (`50%` -> `50`).
fp_malloc_zone_frag_pct() {
  local file="$1"
  [[ -f "${file}" ]] || { echo "n/a"; return 0; }
  awk '/DefaultMallocZone_/ { gsub("%", "", $9); print $9; found = 1; exit } END { if (!found) print "n/a" }' "${file}"
}

# First-crossing category evidence for a stage peak. This is advisory: no peak ceiling is
# enforced yet (the leader sets them with the user after the memory fixes land).
emit_peak_categories() {
  local stage="$1"
  local file="${FP_DIR}/peak-${stage}.txt"
  if [[ ! -f "${file}" ]]; then
    echo "GATE_PEAK_CATEGORY stage=${stage} capture=missing"
    return 0
  fi
  local fp ios acc acc_recl gfx gfx_recl malloc_small frag
  fp="$(sed -n 's/.*Physical footprint: *\([0-9][0-9.]*\)M.*/\1/p' "${file}" | head -n 1)"
  ios="$(fp_column_mb "${file}" 'IOSurface')"
  acc="$(fp_column_mb "${file}" 'IOAccelerator (graphics)' 1)"
  acc_recl="$(fp_column_mb "${file}" 'IOAccelerator (graphics)' 5)"
  gfx="$(fp_column_mb "${file}" 'Owned physical footprint (unmapped) (graphics)' 1)"
  gfx_recl="$(fp_column_mb "${file}" 'Owned physical footprint (unmapped) (graphics)' 5)"
  malloc_small="$(fp_column_mb "${file}" 'Malloc Small')"
  frag="$(fp_malloc_zone_frag_pct "${file}")"
  echo "GATE_PEAK_CATEGORY stage=${stage} phys_footprint_mb=${fp:-n/a} iosurface_mb=${ios} ioaccelerator_mb=${acc} ioaccelerator_reclaimable_mb=${acc_recl} owned_graphics_dirty_mb=${gfx} owned_graphics_reclaimable_mb=${gfx_recl} malloc_small_mb=${malloc_small} default_malloc_zone_frag_pct=${frag}"
}

CROSSCHECK_FAILED=0
for stage in warm_dormant deep_dormant compact_music compact_playing compact_music_warm expanded deep_dormant_pre_settings settings_open settings_open_warm settings_closed settings_closed_warm post_churn_deep_dormant; do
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
      warm_dormant|deep_dormant|compact_music|compact_music_warm|compact_playing|expanded|settings_open|settings_open_warm|settings_closed|settings_closed_warm|post_churn_deep_dormant)
        if ! ceiling="$(python3 "${ROOT_DIR}/scripts/release_ceilings.py" --root "${ROOT_DIR}" --stage-ceiling "${stage}")"; then
          echo "  CROSS-CHECK FAILED: release.toml has no ceiling for stage ${stage}" >&2
          CROSSCHECK_FAILED=1
          ceiling=""
        fi
        ;;
    esac
    # Functional mode reports all memory readings but does not certify any ceiling; only the
    # quiet-host --final run may fail them.
    if [[ "${MODE}" != "final" || "${HIDDEN}" -eq 1 ]]; then
      ceiling=""
    fi
    if [[ "${HIDDEN}" -eq 1 ]]; then
      echo "GATE_MEMORY deferred=visible certified=none tier=hidden stage=${stage} (hidden numbers are evidence only)"
    fi
    if [[ -n "${ceiling}" && -n "${fp_mb}" ]] && (( fp_mb > ceiling )); then
      echo "  CROSS-CHECK FAILED: ${stage} /usr/bin/footprint ${fp_mb} MB exceeds ${ceiling} MB" >&2
      CROSSCHECK_FAILED=1
    fi
    if [[ "${MODE}" == "final" && "${HIDDEN}" -eq 0 && ( "${stage}" == "settings_open" || "${stage}" == "settings_open_warm" ) ]]; then
      # Footprint category cross-check, not the certified accelerated-pool ceiling: the latter
      # is release.toml's settings.memory.graphics_mb, enforced by the product gate. Here the
      # visible Settings window's driver pages are dormant/reclaimable once the on-demand
      # sample settles; fail only on dirty graphics pages, since reclaimable ones are not a leak.
      gfx_mb="$(awk '$NF == "(graphics)" && /Owned physical footprint/ { v=$1; if ($2=="KB") v/=1024; else if ($2=="GB") v*=1024; if (v>max) max=v } END { printf "%.0f", max }' "${FP_DIR}/${stage}.txt")"
      if [[ -n "${gfx_mb}" ]] && (( gfx_mb > 15 )); then
        echo "  CROSS-CHECK FAILED: ${stage} dirty graphics ${gfx_mb} MB exceeds 15 MB" >&2
        CROSSCHECK_FAILED=1
      fi
    fi
    if [[ "${MODE}" == "final" && "${HIDDEN}" -eq 0 && ( "${stage}" == "deep_dormant" || "${stage}" == "settings_closed" || "${stage}" == "post_churn_deep_dormant" ) ]]; then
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

echo ""
echo "=== Settled Category Diagnostic ==="
for stage in warm_dormant deep_dormant compact_music_early compact_music compact_playing expanded_early expanded settings_open_early settings_open settings_open_warm_early settings_open_warm post_churn_deep_dormant; do
  emit_settle_categories "${stage}"
done
if grep -q "^GATE_HOST_BASELINE " "${LOG_FILE}"; then
  grep "^GATE_HOST_BASELINE " "${LOG_FILE}"
else
  echo "  (missing GATE_HOST_BASELINE: host deep/warm baseline not recorded)" >&2
fi

# v1.3 memory spike: stage-local peaks and the fast churn are reported as advisory evidence.
# They are deliberately NOT ceilings yet; the leader sets those with the user after the fixes.
echo ""
echo "=== Stage Peak (advisory, no ceiling enforced) ==="
if grep -q "^GATE_STARTUP_PEAK " "${LOG_FILE}"; then
  grep "^GATE_STARTUP_PEAK " "${LOG_FILE}"
else
  echo "  (missing GATE_STARTUP_PEAK: startup transient not captured)"
fi
if grep -q "^GATE_PEAK " "${LOG_FILE}"; then
  grep "^GATE_PEAK " "${LOG_FILE}"
else
  echo "  (no GATE_PEAK lines)"
fi

# #63 reveal latency is advisory: warm retained shell vs the product's short GPU release.
grep "^GATE_REVEAL_LATENCY " "${LOG_FILE}" || echo "  (no GATE_REVEAL_LATENCY line)"
for stage in ${PEAK_STAGES}; do
  emit_peak_categories "${stage}"
done

echo ""
echo "=== Fast Churn Malloc Small (advisory, no ceiling enforced) ==="
grep "^GATE_CHURN_FAST_SUMMARY " "${LOG_FILE}" || echo "  (no GATE_CHURN_FAST_SUMMARY line)"
FAST_SUMMARY="$(grep '^GATE_CHURN_FAST_SUMMARY ' "${LOG_FILE}" | tail -n 1 || true)"
FAST_WITHIN_10S="$(echo "${FAST_SUMMARY}" | sed -n 's/.*within_10s=\([^ ]*\).*/\1/p')"
FAST_BASE_MALLOC="$(fp_column_mb "${FP_DIR}/churn-fast-baseline.txt" 'Malloc Small')"
FAST_REST_MALLOC="$(fp_column_mb "${FP_DIR}/churn-fast-rest.txt" 'Malloc Small')"
FAST_PREV=""
FAST_MAX_DELTA="0"
for cycle in 0 1 2 3 4 5 6 7 8 9; do
  file="${FP_DIR}/churn-fast-${cycle}.txt"
  malloc_mb="$(fp_column_mb "${file}" 'Malloc Small')"
  delta_mb="n/a"
  if [[ "${malloc_mb}" =~ ^[0-9]+([.][0-9]+)?$ ]] && [[ "${FAST_PREV}" =~ ^[0-9]+([.][0-9]+)?$ ]]; then
    delta_mb="$(awk -v a="${malloc_mb}" -v b="${FAST_PREV}" 'BEGIN { printf "%.2f", a - b }')"
    FAST_MAX_DELTA="$(awk -v a="${FAST_MAX_DELTA}" -v b="${delta_mb}" 'BEGIN { printf "%.2f", (b > a ? b : a) }')"
  fi
  echo "GATE_CHURN_FAST_MALLOC cycle=${cycle} malloc_small_mb=${malloc_mb} delta_mb=${delta_mb}"
  FAST_PREV="${malloc_mb}"
done
FAST_TOTAL_DELTA="n/a"
if [[ "${FAST_BASE_MALLOC}" =~ ^[0-9]+([.][0-9]+)?$ ]] && [[ "${FAST_REST_MALLOC}" =~ ^[0-9]+([.][0-9]+)?$ ]]; then
  FAST_TOTAL_DELTA="$(awk -v a="${FAST_REST_MALLOC}" -v b="${FAST_BASE_MALLOC}" 'BEGIN { printf "%.2f", a - b }')"
fi
echo "GATE_CHURN_FAST_ADVISORY baseline_malloc_small_mb=${FAST_BASE_MALLOC} rest_malloc_small_mb=${FAST_REST_MALLOC} total_delta_mb=${FAST_TOTAL_DELTA} max_cycle_delta_mb=${FAST_MAX_DELTA} within_10s=${FAST_WITHIN_10S:-n/a}"

# The settled-sample contract is part of the gate: a late plateau at >= 14 s with two readings
# within 1 MB and no notch frame presented between the early and settled readings. Checking it
# before the exit status keeps a transient measurement race visibly distinct from the
# retention/ceiling failures recorded by GATE_SUMMARY. The category evidence above is printed
# even when a known post-churn ceiling failure aborts the run (#43).
# REG-T152-1: see docs/regressions.md
SETTLE_CONTRACT_FAILED=0
for stage in compact_music expanded settings_open settings_open_warm; do
  if [[ "${HIDDEN}" -eq 1 ]]; then
    echo "GATE_MEMORY deferred=visible certified=none tier=hidden settle_stage=${stage}"
    continue
  fi
  if ! grep -q "^GATE_SETTLE stage=${stage} .* settled=true" "${LOG_FILE}"; then
    if [[ "${MODE}" == "final" ]]; then
      echo "  CROSS-CHECK FAILED: ${stage} never reached a settled plateau (>= 14 s, two readings within 1 MB, 0 notch presents)" >&2
      SETTLE_CONTRACT_FAILED=1
    else
      echo "  FUNCTIONAL: ${stage} did not reach a settled plateau; its memory reading is evidence only"
    fi
  fi
done
if ! grep -q "^GATE_HOST_BASELINE host=" "${LOG_FILE}"; then
  echo "  CROSS-CHECK FAILED: host deep/warm baseline was not recorded" >&2
  SETTLE_CONTRACT_FAILED=1
fi

# Compact playing (#54): the left wing is native. Zero Rune/Metal presents, at most one app
# wake per displayed second, three window-server synth bars, and (final only) idle CPU <0.05%.
COMPACT_PLAYING_FAILED=0
COMPACT_PLAYING_LINE="$(grep '^GATE_COMPACT_PLAYING ' "${LOG_FILE}" | tail -n 1 || true)"
if [[ -z "${COMPACT_PLAYING_LINE}" ]]; then
  if [[ "${MODE}" == "final" ]]; then
    echo "  CROSS-CHECK FAILED: compact_playing stage evidence is missing" >&2
    COMPACT_PLAYING_FAILED=1
  else
    echo "  FUNCTIONAL: compact_playing stage evidence is missing"
  fi
else
  cp_value() { echo "${COMPACT_PLAYING_LINE}" | sed -n "s/.* $1=\([^ ]*\).*/\1/p" | head -n 1; }
  cp_presents="$(cp_value presents)"
  cp_wakes="$(cp_value wakes)"
  cp_seconds="$(cp_value seconds)"
  cp_synth="$(cp_value synth_bars)"
  cp_compact="$(cp_value compact)"
  cp_visible="$(cp_value visible)"
  cp_cpu="$(cp_value idle_cpu_pct)"
  cp_mb="$(cp_value footprint_mb)"
  cp_ok="$(cp_value ok)"
  cp_timer="$(cp_value timer)"
  echo "GATE_COMPACT_PLAYING_EVIDENCE presents=${cp_presents:-?} wakes=${cp_wakes:-?} seconds=${cp_seconds:-?} idle_cpu_pct=${cp_cpu:-?} synth_bars=${cp_synth:-?} footprint_mb=${cp_mb:-?}"
  # Functional mode reports the compact-playing evidence; only the quiet-host --final run
  # enforces the left-wing contract (a busy host can inject unrelated Rune presents/wakes).
  if [[ "${MODE}" == "final" ]]; then
    if [[ "${cp_presents:-x}" != "0" ]]; then
      echo "  CROSS-CHECK FAILED: compact_playing presented ${cp_presents:-?} Rune/Metal frames; the left wing must cost zero presents" >&2
      COMPACT_PLAYING_FAILED=1
    fi
    if [[ "${cp_compact:-x}" != "true" || "${cp_visible:-x}" != "true" || "${cp_synth:-x}" != "3" ]]; then
      echo "  CROSS-CHECK FAILED: compact native left wing not attached (compact=${cp_compact:-?} visible=${cp_visible:-?} synth_bars=${cp_synth:-?})" >&2
      COMPACT_PLAYING_FAILED=1
    fi
    if [[ "${cp_ok:-x}" != "true" ]]; then
      echo "  CROSS-CHECK FAILED: compact_playing contract failed (${COMPACT_PLAYING_LINE})" >&2
      COMPACT_PLAYING_FAILED=1
    fi
    if [[ -n "${cp_wakes}" && -n "${cp_seconds}" ]] && ! awk -v w="${cp_wakes}" -v s="${cp_seconds}" 'BEGIN { exit !(w <= int(s) + 3) }'; then
      echo "  CROSS-CHECK FAILED: compact_playing armed ${cp_wakes} wakes over ${cp_seconds}s (more than one per displayed second)" >&2
      COMPACT_PLAYING_FAILED=1
    fi
    if [[ -n "${cp_cpu}" ]] && ! awk -v c="${cp_cpu}" 'BEGIN { exit !(c < 0.05) }'; then
      echo "  CROSS-CHECK FAILED: compact_playing idle CPU ${cp_cpu}% is not under 0.05%" >&2
      COMPACT_PLAYING_FAILED=1
    fi
    if [[ "${cp_timer:-x}" != "true" ]]; then
      echo "  CROSS-CHECK FAILED: compact_playing label timer was not armed" >&2
      COMPACT_PLAYING_FAILED=1
    fi
  else
    echo "  FUNCTIONAL: compact_playing evidence reported; left-wing presents/wakes/CPU are not certified on a busy host"
  fi
fi

if [[ "${CROSSCHECK_FAILED}" -ne 0 ]]; then
  echo ""
  echo "RELEASE GATE FAILED: /usr/bin/footprint cross-check disagreed with procwatch or a ceiling" >&2
  exit 1
fi

if [[ "${SETTLE_CONTRACT_FAILED}" -ne 0 ]]; then
  echo ""
  echo "RELEASE GATE FAILED: settled-sample contract unmet (measurement race, not a ceiling breach)" >&2
  exit 1
fi

if [[ "${COMPACT_PLAYING_FAILED}" -ne 0 ]]; then
  echo ""
  echo "RELEASE GATE FAILED: compact playing left-wing contract unmet (presents/wakes/synth/CPU)" >&2
  exit 1
fi

if [[ "${GATE_EXIT}" -ne 0 ]]; then
  echo ""
  echo "RELEASE GATE FAILED (exit=${GATE_EXIT})" >&2
  exit "${GATE_EXIT}"
fi

if ! grep -q "^GATE_MODE mode=${MODE} certified=" "${LOG_FILE}"; then
  echo ""
  echo "RELEASE GATE FAILED: app gate mode does not match the requested ${MODE} mode" >&2
  exit 1
fi

# #48 focus/cursor contract: every stage must leave the user's frontmost app, key window and
# pointer exactly as found, and Glance must never become active.
if ! grep -q "^GATE_FOCUS stage=start " "${LOG_FILE}"; then
  echo ""
  echo "RELEASE GATE FAILED: missing initial GATE_FOCUS evidence" >&2
  exit 1
fi
if ! grep -q "^GATE_CURSOR stage=start " "${LOG_FILE}"; then
  echo ""
  echo "RELEASE GATE FAILED: missing initial GATE_CURSOR evidence" >&2
  exit 1
fi
if ! grep -q "^GATE_FOCUS_SUMMARY unchanged=true " "${LOG_FILE}"; then
  echo ""
  echo "RELEASE GATE FAILED: focus evidence changed during a programmatic stage" >&2
  exit 1
fi
if grep -q "^GATE_FOCUS .*unchanged=false" "${LOG_FILE}"; then
  echo ""
  echo "RELEASE GATE FAILED: a stage changed the frontmost app, key window, or activation" >&2
  exit 1
fi
if grep -q "^GATE_CURSOR .*unchanged=false" "${LOG_FILE}"; then
  echo ""
  echo "RELEASE GATE FAILED: a stage moved the cursor" >&2
  exit 1
fi
if grep -q "^GATE_FOCUS .*active=true" "${LOG_FILE}"; then
  echo ""
  echo "RELEASE GATE FAILED: Glance activated during a background gate stage" >&2
  exit 1
fi
# The Shelf stage emits RequestOverlayKeys; background mode must drop it (suppressed>=1) and
# never forward one to the native overlay.
if ! grep -q "^GATE_KEYS forwarded=0 suppressed=[1-9][0-9]* unchanged=true" "${LOG_FILE}"; then
  echo ""
  echo "RELEASE GATE FAILED: background key suppression was not exercised or a key request was forwarded" >&2
  exit 1
fi
# #60 hover paste: the hover-expanded stage emits the scoped Cmd+V registration; background
# mode must drop it (suppressed>=1), never forward one, and leave no native registration.
if ! grep -q "^GATE_HOTKEYS forwarded=0 suppressed=[1-9][0-9]* registered=false unchanged=true" "${LOG_FILE}"; then
  echo ""
  echo "RELEASE GATE FAILED: the scoped Shelf paste shortcut was registered or not suppressed in background mode" >&2
  exit 1
fi

COMPACT_TIMER_FAILED=0
if [[ "${MODE}" == "final" ]]; then
  for stage in compact_cleared deep_dormant_pre_settings settings_closed post_churn_deep_dormant; do
    if ! grep -q "^GATE_COMPACT_TIMER stage=${stage} armed=false" "${LOG_FILE}"; then
      echo "  CROSS-CHECK FAILED: compact label timer was still armed at ${stage}" >&2
      COMPACT_TIMER_FAILED=1
    fi
  done
fi
if [[ "${COMPACT_TIMER_FAILED}" -ne 0 ]]; then
  echo ""
  echo "RELEASE GATE FAILED: the compact label timer survived hide/pause" >&2
  exit 1
fi

echo ""
echo "=== Memory ranges (floor is the build goal; the maximum only blocks a release) ==="
if grep -q "^GATE_RANGE " "${LOG_FILE}"; then
  grep "^GATE_RANGE " "${LOG_FILE}"
  RANGE_ROWS="$(grep '^GATE_RANGE ' "${LOG_FILE}" | sed -E 's/^GATE_RANGE name=([^ ]+).*/\1/' | sort -u | wc -l | tr -d ' ' || true)"
  ABOVE_FLOOR_ROWS="$(grep '^GATE_RANGE ' "${LOG_FILE}" | grep 'verdict=above_floor' | sed -E 's/^GATE_RANGE name=([^ ]+).*/\1/' | sort -u | wc -l | tr -d ' ' || true)"
  echo "GATE_RANGE_BLOCK rows=${RANGE_ROWS} above_floor=${ABOVE_FLOOR_ROWS}"
  grep '^GATE_RANGE ' "${LOG_FILE}" | grep 'verdict=above_floor' || true
else
  echo "  (no GATE_RANGE lines)"
fi

if [[ "${MODE}" == "final" && "${HIDDEN}" -eq 1 ]]; then
  if ! grep -q "^GATE_SUMMARY passed=true certified=false mode=functional " "${LOG_FILE}"; then
    echo ""
    echo "RELEASE GATE FAILED: missing hidden functional GATE_SUMMARY passed=true" >&2
    exit 1
  fi
  echo "GATE_MEMORY certified=visible-calibration certified_by=visible-record tier=visible deferred=hidden (the verified record's visible Settings log certifies memory; the hidden run is functional evidence)"
elif [[ "${MODE}" == "final" ]]; then
  if ! grep -q "^GATE_SUMMARY passed=true certified=true mode=final " "${LOG_FILE}"; then
    echo ""
    echo "RELEASE GATE FAILED: missing final GATE_SUMMARY passed=true certified=true" >&2
    exit 1
  fi
  echo "GATE_MEMORY certified=visible tier=visible source=this-run (the final visible Settings stages enforce release.toml)"
else
  if ! grep -q "^GATE_SUMMARY passed=true certified=false mode=functional " "${LOG_FILE}"; then
    echo ""
    echo "RELEASE GATE FAILED: missing functional GATE_SUMMARY passed=true certified=false" >&2
    exit 1
  fi
  if [[ "${HIDDEN}" -eq 1 ]]; then
    echo "GATE_MEMORY certified=none tier=hidden deferred=visible evidence-only=true"
  else
    echo "GATE_MEMORY certified=none tier=visible evidence-only=true"
  fi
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

if [[ "${MODE}" == "final" && "${HIDDEN}" -eq 0 ]] && grep -q "GATE_SETTINGS_DISPLAY displayed_mb=measuring" "${LOG_FILE}"; then
  echo ""
  echo "RELEASE GATE FAILED: Settings Memory tab was still measuring at the gate sample" >&2
  exit 1
fi

# #43: closing Settings must finish the Rune Host and drop its Runtime, not hide it. The Rune
# on_close hook sets SETTINGS_HOST_CLOSED and clears the slot; each close must run exactly one
# hook, and the same-turn close→reopen must create the next generation without a key collision.
for stage in settings_closed settings_closed_warm; do
  if ! grep -q "^GATE_SETTINGS_HOST stage=${stage} closed=true close_count=[0-9]* close_delta=1 slot_open=false " "${LOG_FILE}"; then
    echo ""
    echo "RELEASE GATE FAILED: ${stage} did not release the Settings Host/Runtime (or ran ${stage}'s close hook twice)" >&2
    exit 1
  fi
done
if ! grep -q "^GATE_SETTINGS_RAPID_REOPEN passed=true " "${LOG_FILE}"; then
  echo ""
  echo "RELEASE GATE FAILED: same-turn Settings close→reopen did not lazily recreate the host" >&2
  exit 1
fi
if ! grep -q "settings_host_released=true" "${LOG_FILE}"; then
  echo ""
  echo "RELEASE GATE FAILED: GATE_SUMMARY reports a retained Settings host after close" >&2
  exit 1
fi

if [[ "${HIDDEN_SESSION}" -eq 1 && -n "${LOAD_LOG}" && -f "${LOAD_LOG}" ]]; then
  grep -E "^GATE_LOAD_SUMMARY " "${LOAD_LOG}" || true
  if [[ "${MODE}" == "final" ]] && grep -q "busy=true" "${LOAD_LOG}" 2>/dev/null; then
    echo ""
    echo "RELEASE GATE LOAD-FLAGGED: host was busy; measurements are not certified (quiet host required)"
    exit 75
  fi
fi

if [[ "${MODE}" == "final" ]]; then
  echo ""
  echo "RELEASE GATE PASSED: All Glance v1.3.5 Apple M4 ceilings verified; focus/cursor/key contract unchanged."
  echo "CERTIFIED RECORD: the bound calibration record was verified, not re-run."
  if [[ "${VISIBLE_ONLY}" -eq 1 ]]; then
    echo "HIDDEN TIER PROVED: ${PROOF_SUMMARY}"
    echo "  proof (one GLANCE_PROOF line, checked against the committed stage list):"
    sed 's/^/    /' "${PROOF_LOG}"
    if [[ -n "${PROOF_EVIDENCE}" ]]; then
      echo "PROVED EVIDENCE: ${PROOF_EVIDENCE}"
    fi
  fi
else
  echo ""
  echo "FUNCTIONAL GATE PASSED: all stages and memory evidence reported; focus/cursor/key contract unchanged."
  echo "NOT A RELEASE CERTIFICATION: run --final on a quiet host for the memory ceilings."
fi
