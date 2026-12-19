#!/usr/bin/env bash
# Fail-closed one-command release wrapper (#174). It publishes only a prepared,
# certified build, and only after every guard below passes; any refusal exits 64
# with zero publish actions (nothing is tagged, pushed, copied or overwritten).
#
#   scripts/glance-release.sh --version vX.Y.Z --prepared-dir DIR \
#       --downloads-dir DIR [--dry-run]
#
# --dry-run prints the exact ACTION list and executes no git/tag/push/cp command.
# Without --dry-run it additionally requires GLANCE_RELEASE_ALLOW_PUBLISH=1.
# GLANCE_RELEASE_RUNNER, when set, receives each publish command as its arguments
# instead of the wrapper running it (the Linux tests stub it that way).
#
# Prepared-dir contract (produced by the prepare/away/final/package steps):
#   prepare.passed away.passed check-release.passed final.passed package-dmg.passed
#   certified-commit.txt          one hex commit line
#   binary.sha256                 prepared binary SHA-256
#   certified-binary.sha256       the calibration record's app_code_sha256
#   dmg-embedded-binary.sha256    binary inside the DMG
#   dmg.sha256                    DMG SHA-256 (package-dmg.sh output)
#   Glance-vX.Y.Z-arm64.dmg       the packaged DMG to install
#   evidence.env                  key=value certified numbers (never sourced):
#                                 open_ms first_frame_ms memory_open_mb close10_mb
#                                 graphics_mb real_cursor_rounds
#                                 required_real_cursor_rounds hidden_proof_run
#                                 release_date [rune_rev]
#   tag-message.txt               contains the version, gate commit and DMG SHA-256
#   release-notes.txt             contains dmg_sha256= and binary_sha256= lines
#
# Guards, in order: version form; all five step markers; the three binary hashes
# present, well-formed and identical; DMG hash well-formed; every evidence key
# present and valid (unknown or duplicate keys refuse); HEAD == certified commit
# and a clean tree; the DMG present; tag/notes naming the same hashes; neither
# Downloads destination existing. A signal during the guards refuses the release;
# publishing itself is sequential and cannot be made atomic by a shell script.
set -uo pipefail

refuse() {
    echo "REFUSED: $*" >&2
    exit 64
}

trap 'echo "REFUSED: interrupted; nothing further was published" >&2; exit 130' INT
trap 'echo "REFUSED: terminated; nothing further was published" >&2; exit 143' TERM

VERSION=""
PREPARED_DIR=""
DOWNLOADS_DIR=""
DRY_RUN=0

while [[ $# -gt 0 ]]; do
    case "$1" in
        --version)
            [[ $# -ge 2 ]] || refuse "--version needs a value (vX.Y.Z)"
            VERSION="$2"; shift 2 ;;
        --prepared-dir)
            [[ $# -ge 2 ]] || refuse "--prepared-dir needs a value"
            PREPARED_DIR="$2"; shift 2 ;;
        --downloads-dir)
            [[ $# -ge 2 ]] || refuse "--downloads-dir needs a value"
            DOWNLOADS_DIR="$2"; shift 2 ;;
        --dry-run)
            DRY_RUN=1; shift ;;
        *)
            refuse "unknown argument: $1" ;;
    esac
done

[[ -n "${VERSION}" ]] || refuse "--version vX.Y.Z is required"
[[ -n "${PREPARED_DIR}" ]] || refuse "--prepared-dir DIR is required"
[[ -n "${DOWNLOADS_DIR}" ]] || refuse "--downloads-dir DIR is required"

# Same version form as the Rust engine: vMAJOR.MINOR.PATCH or MAJOR.MINOR.PATCH.
BARE_VERSION="${VERSION#v}"
if [[ ! "${BARE_VERSION}" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
    refuse "version '${VERSION}' is not vMAJOR.MINOR.PATCH"
fi
TAG="v${BARE_VERSION}"
DMG_NAME="Glance-v${BARE_VERSION}-arm64.dmg"

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

[[ -d "${PREPARED_DIR}" ]] || refuse "prepared dir not found: ${PREPARED_DIR}"
mkdir -p "${DOWNLOADS_DIR}" || refuse "cannot create downloads dir: ${DOWNLOADS_DIR}"

for step in prepare away check-release final package-dmg; do
    [[ -f "${PREPARED_DIR}/${step}.passed" ]] \
        || refuse "prior step '${step}' has not passed (missing ${PREPARED_DIR}/${step}.passed)"
done

first_line() {
    # $1 = file; prints the first line, trimmed. Empty when unreadable.
    [[ -f "$1" ]] || return 0
    head -n 1 "$1" 2>/dev/null | sed 's/^[[:space:]]*//; s/[[:space:]]*$//'
}

is_sha256() {
    [[ "$1" =~ ^[0-9a-f]{64}$ ]]
}

PREPARED_SHA="$(first_line "${PREPARED_DIR}/binary.sha256")"
CERTIFIED_SHA="$(first_line "${PREPARED_DIR}/certified-binary.sha256")"
EMBEDDED_SHA="$(first_line "${PREPARED_DIR}/dmg-embedded-binary.sha256")"
DMG_SHA="$(first_line "${PREPARED_DIR}/dmg.sha256")"
for pair in "binary.sha256:${PREPARED_SHA}" "certified-binary.sha256:${CERTIFIED_SHA}" \
    "dmg-embedded-binary.sha256:${EMBEDDED_SHA}" "dmg.sha256:${DMG_SHA}"; do
    is_sha256 "${pair#*:}" || refuse "${pair%%:*} is not a lowercase SHA-256 digest"
done
[[ "${PREPARED_SHA}" == "${CERTIFIED_SHA}" ]] \
    || refuse "prepared binary SHA-256 ${PREPARED_SHA} != certified ${CERTIFIED_SHA}"
[[ "${EMBEDDED_SHA}" == "${CERTIFIED_SHA}" ]] \
    || refuse "DMG-embedded binary SHA-256 ${EMBEDDED_SHA} != certified ${CERTIFIED_SHA}"

# evidence.env is parsed, never sourced. Unknown or duplicate keys refuse.
EVIDENCE_FILE="${PREPARED_DIR}/evidence.env"
[[ -f "${EVIDENCE_FILE}" ]] || refuse "missing ${EVIDENCE_FILE}"
OPEN_MS=""; FIRST_FRAME_MS=""; MEMORY_OPEN_MB=""; CLOSE10_MB=""; GRAPHICS_MB=""
REAL_ROUNDS=""; REQUIRED_ROUNDS=""; HIDDEN_PROOF_RUN=""; RELEASE_DATE=""; RUNE_REV=""
seen_keys=""
while IFS='=' read -r key value || [[ -n "${key}" ]]; do
    case "${key}" in
        ''|'#'*) continue ;;
    esac
    case ",${seen_keys}," in
        *",${key},"*) refuse "evidence.env repeats key '${key}'" ;;
    esac
    seen_keys="${seen_keys:+${seen_keys},}${key}"
    case "${key}" in
        open_ms) OPEN_MS="${value}" ;;
        first_frame_ms) FIRST_FRAME_MS="${value}" ;;
        memory_open_mb) MEMORY_OPEN_MB="${value}" ;;
        close10_mb) CLOSE10_MB="${value}" ;;
        graphics_mb) GRAPHICS_MB="${value}" ;;
        real_cursor_rounds) REAL_ROUNDS="${value}" ;;
        required_real_cursor_rounds) REQUIRED_ROUNDS="${value}" ;;
        hidden_proof_run) HIDDEN_PROOF_RUN="${value}" ;;
        release_date) RELEASE_DATE="${value}" ;;
        rune_rev) RUNE_REV="${value}" ;;
        *) refuse "evidence.env has unknown key '${key}'" ;;
    esac
done < "${EVIDENCE_FILE}"

for pair in "open_ms:${OPEN_MS}" "first_frame_ms:${FIRST_FRAME_MS}" \
    "memory_open_mb:${MEMORY_OPEN_MB}" "close10_mb:${CLOSE10_MB}" \
    "graphics_mb:${GRAPHICS_MB}" "real_cursor_rounds:${REAL_ROUNDS}" \
    "required_real_cursor_rounds:${REQUIRED_ROUNDS}" \
    "hidden_proof_run:${HIDDEN_PROOF_RUN}" "release_date:${RELEASE_DATE}"; do
    [[ -n "${pair#*:}" ]] || refuse "evidence.env is missing '${pair%%:*}'"
done
for value in "${OPEN_MS}" "${FIRST_FRAME_MS}" "${REAL_ROUNDS}" "${REQUIRED_ROUNDS}"; do
    [[ "${value}" =~ ^[0-9]+$ ]] || refuse "evidence.env integer metric '${value}' is malformed"
done
for value in "${MEMORY_OPEN_MB}" "${CLOSE10_MB}" "${GRAPHICS_MB}"; do
    [[ "${value}" =~ ^[0-9]+(\.[0-9]+)?$ ]] \
        || refuse "evidence.env MB metric '${value}' is malformed"
done
[[ "${REQUIRED_ROUNDS}" -ge 3 ]] \
    || refuse "required_real_cursor_rounds=${REQUIRED_ROUNDS} is below the floor of 3"
[[ "${REAL_ROUNDS}" -ge "${REQUIRED_ROUNDS}" ]] \
    || refuse "real_cursor_rounds=${REAL_ROUNDS} is below required ${REQUIRED_ROUNDS}"

CERTIFIED_COMMIT="$(first_line "${PREPARED_DIR}/certified-commit.txt")"
[[ "${CERTIFIED_COMMIT}" =~ ^[0-9a-f]{7,40}$ ]] \
    || refuse "certified-commit.txt is not a hex commit"

HEAD_COMMIT="$(git -C "${ROOT_DIR}" rev-parse HEAD 2>/dev/null)" \
    || refuse "git rev-parse HEAD failed"
[[ "${HEAD_COMMIT}" == "${CERTIFIED_COMMIT}" ]] \
    || refuse "HEAD ${HEAD_COMMIT} is not the certified commit ${CERTIFIED_COMMIT}"
STATUS_OUT="$(git -C "${ROOT_DIR}" status --porcelain 2>/dev/null)" \
    || refuse "git status failed"
[[ -z "${STATUS_OUT}" ]] || refuse "working tree is not clean"

[[ -s "${PREPARED_DIR}/${DMG_NAME}" ]] \
    || refuse "packaged DMG missing or empty: ${PREPARED_DIR}/${DMG_NAME}"

TAG_MESSAGE_FILE="${PREPARED_DIR}/tag-message.txt"
[[ -f "${TAG_MESSAGE_FILE}" ]] || refuse "missing ${TAG_MESSAGE_FILE}"
grep -qF "${TAG}" "${TAG_MESSAGE_FILE}" || refuse "tag message does not name ${TAG}"
grep -qF "${CERTIFIED_COMMIT}" "${TAG_MESSAGE_FILE}" \
    || refuse "tag message does not name the certified commit"
grep -qF "${DMG_SHA}" "${TAG_MESSAGE_FILE}" \
    || refuse "tag message does not name the DMG SHA-256"

NOTES_FILE="${PREPARED_DIR}/release-notes.txt"
[[ -f "${NOTES_FILE}" ]] || refuse "missing ${NOTES_FILE}"
grep -qF "dmg_sha256=${DMG_SHA}" "${NOTES_FILE}" \
    || refuse "release notes do not name the DMG SHA-256"
grep -qF "binary_sha256=${CERTIFIED_SHA}" "${NOTES_FILE}" \
    || refuse "release notes do not name the certified binary SHA-256"

DMG_DEST="${DOWNLOADS_DIR}/${DMG_NAME}"
SHA_DEST="${DOWNLOADS_DIR}/${DMG_NAME}.sha256"
[[ ! -e "${DMG_DEST}" ]] || refuse "${DMG_DEST} already exists; refusing to overwrite it"
[[ ! -e "${SHA_DEST}" ]] || refuse "${SHA_DEST} already exists; refusing to overwrite it"

if [[ "${DRY_RUN}" -ne 1 ]]; then
    [[ "${GLANCE_RELEASE_ALLOW_PUBLISH:-0}" == "1" ]] \
        || refuse "publishing requires --dry-run or GLANCE_RELEASE_ALLOW_PUBLISH=1"
fi

echo "ACTION 1 git tag -a ${TAG} -F ${TAG_MESSAGE_FILE}"
echo "ACTION 2 git push origin ${TAG}"
echo "ACTION 3 cp ${PREPARED_DIR}/${DMG_NAME} ${DMG_DEST}"
echo "ACTION 4 write ${SHA_DEST} content=\"${DMG_SHA}  ${DMG_NAME}\""

if [[ "${DRY_RUN}" -eq 1 ]]; then
    echo "DRY-RUN: no git, tag, push or copy command was executed"
    exit 0
fi

run_publish() {
    if [[ -n "${GLANCE_RELEASE_RUNNER:-}" ]]; then
        "${GLANCE_RELEASE_RUNNER}" "$@"
    else
        "$@"
    fi
}

run_publish git -C "${ROOT_DIR}" tag -a "${TAG}" -F "${TAG_MESSAGE_FILE}" \
    || refuse "git tag failed; nothing further was published"
run_publish git -C "${ROOT_DIR}" push origin "${TAG}" \
    || refuse "git push failed; nothing further was published"
[[ ! -e "${DMG_DEST}" ]] || refuse "${DMG_DEST} appeared during publishing; refusing to overwrite it"
run_publish cp "${PREPARED_DIR}/${DMG_NAME}" "${DMG_DEST}" \
    || refuse "DMG copy failed"
[[ ! -e "${SHA_DEST}" ]] || refuse "${SHA_DEST} appeared during publishing; refusing to overwrite it"
printf '%s  %s\n' "${DMG_SHA}" "${DMG_NAME}" > "${SHA_DEST}" \
    || refuse "writing ${SHA_DEST} failed"

echo "PUBLISHED: ${TAG} (DMG SHA-256 ${DMG_SHA})"
