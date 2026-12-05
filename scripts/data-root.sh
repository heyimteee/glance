#!/usr/bin/env bash
# Shared hard guard for gate/harness scripts (#84).
#
# Every harness must run against a fresh, non-production data root. If GLANCE_DATA_DIR is
# unset this creates a temporary one; either way it refuses to continue when the root is (or
# symlinks to) ~/Library/Application Support/Glance.

glance_data_root_init() {
    local label="${1:-glance-harness}"
    local production="${HOME}/Library/Application Support/Glance"

    if [[ -z "${GLANCE_DATA_DIR:-}" ]]; then
        GLANCE_DATA_DIR="$(mktemp -d "${TMPDIR:-/tmp}/${label}-data.XXXXXX")" || {
            echo "REFUSING: could not create a temporary data root" >&2
            exit 64
        }
        GLANCE_DATA_ROOT_CREATED=1
        export GLANCE_DATA_ROOT_CREATED
    fi

    case "${GLANCE_DATA_DIR}" in
        /*) ;;
        *)
            echo "REFUSING: GLANCE_DATA_DIR must be an absolute path: ${GLANCE_DATA_DIR}" >&2
            exit 64
            ;;
    esac

    local normalized="${GLANCE_DATA_DIR%/}"
    case "/${normalized}/" in
        */../*|*/./*)
            echo "REFUSING: GLANCE_DATA_DIR must not contain . or .. components: ${GLANCE_DATA_DIR}" >&2
            exit 64
            ;;
    esac
    if [[ "${normalized}" == "${production}" || "${normalized}" == "${production}/"* ]]; then
        echo "REFUSING: GLANCE_DATA_DIR=${GLANCE_DATA_DIR} is the production Glance data directory" >&2
        exit 64
    fi

    mkdir -p "${GLANCE_DATA_DIR}" || {
        echo "REFUSING: cannot create GLANCE_DATA_DIR=${GLANCE_DATA_DIR}" >&2
        exit 64
    }

    local actual production_actual
    actual="$(cd "${GLANCE_DATA_DIR}" && pwd -P)" || exit 64
    if production_actual="$(cd "${production}" 2>/dev/null && pwd -P)"; then
        if [[ "${actual}" == "${production_actual}" || "${actual}" == "${production_actual}/"* ]]; then
            echo "REFUSING: GLANCE_DATA_DIR resolves to the production Glance data directory (${actual})" >&2
            exit 64
        fi
    fi

    export GLANCE_DATA_DIR
    echo "==> Isolated data root: ${GLANCE_DATA_DIR} (production: ${production})"
}

glance_data_root_cleanup() {
    if [[ "${GLANCE_DATA_ROOT_CREATED:-0}" == "1" && -n "${GLANCE_DATA_DIR:-}" ]]; then
        rm -rf "${GLANCE_DATA_DIR}"
    fi
}
