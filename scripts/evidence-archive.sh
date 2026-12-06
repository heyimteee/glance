# shellcheck shell=sh
# Small shell wrapper around scripts/evidence_archive.py (#142).
#
# The caller sets ROOT (or ROOT_DIR) to the repository root. Evidence is created outside the
# checkout; the Python helper owns the path, the run metadata and the three-runs-per-tier
# retention.

evidence_archive_py() {
    repo=${ROOT:-${ROOT_DIR:?ROOT or ROOT_DIR must point at the repository}}
    printf '%s/scripts/evidence_archive.py' "${repo}"
}

evidence_root() {
    python3 "$(evidence_archive_py)" root
}

evidence_new_run() {
    python3 "$(evidence_archive_py)" new-run --tier "$1" --label "${2:-run}"
}

evidence_prune() {
    python3 "$(evidence_archive_py)" prune --keep "${1:-3}" >/dev/null
}
