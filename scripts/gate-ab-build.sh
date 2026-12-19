#!/bin/sh
# Build one arm of a paired A/B (ADR 0014): the "Glance Dev" bundle of REF, optionally with a
# canary PATCH applied, in its own git worktree and its own cargo target, so the candidate
# checkout is never touched. Cached by (commit, patch hash): a second call is free.
#
#   scripts/gate-ab-build.sh REF NAME [--patch FILE]
#
# Prints three lines: `app=<path>`, `commit=<sha>`, `sha256=<executable sha256>`.
# The arm keeps the dev bundle id, so it uses an isolated data root like every gate app.
set -eu
ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
REF=${1:?usage: gate-ab-build.sh REF NAME [--patch FILE]}
NAME=${2:?usage: gate-ab-build.sh REF NAME [--patch FILE]}
PATCH=""
if [ "${3:-}" = "--patch" ]; then
    PATCH=${4:?--patch needs a file}
    case "$PATCH" in /*) ;; *) PATCH="$ROOT/$PATCH" ;; esac
    [ -f "$PATCH" ] || { echo "no patch file $PATCH" >&2; exit 64; }
fi
case "$NAME" in *[!A-Za-z0-9._-]*|"") echo "NAME must be [A-Za-z0-9._-]+" >&2; exit 64 ;; esac

COMMIT=$(git -C "$ROOT" rev-parse --verify "$REF^{commit}") || { echo "unknown ref $REF" >&2; exit 64; }
KEY=$COMMIT
if [ -n "$PATCH" ]; then
    KEY="$COMMIT-$(shasum -a 256 "$PATCH" | cut -c1-12)"
fi
BASE="$ROOT/target/gate-ab"
SRC="$BASE/src-$NAME"
APPS="$BASE/apps/$NAME"
APP="$APPS/Glance Dev.app"
STAMP="$APPS/key"

exe_sha() {
    shasum -a 256 "$1/Contents/MacOS/$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "$1/Contents/Info.plist")" | cut -d' ' -f1
}

if [ -d "$APP" ] && [ "$(cat "$STAMP" 2>/dev/null)" = "$KEY" ]; then
    echo "app=$APP"; echo "commit=$COMMIT"; echo "sha256=$(exe_sha "$APP")"
    exit 0
fi

mkdir -p "$BASE"
# A clean worktree at the exact commit; a previous one for this NAME is replaced.
if [ -d "$SRC" ]; then
    git -C "$ROOT" worktree remove --force "$SRC" 2>/dev/null || rm -rf "$SRC"
fi
git -C "$ROOT" worktree prune
git -C "$ROOT" worktree add --detach "$SRC" "$COMMIT" >/dev/null
if [ -n "$PATCH" ]; then
    git -C "$SRC" apply --whitespace=nowarn "$PATCH"
fi

# Its own target dir: the candidate's incremental state is never invalidated by the baseline.
LOG="$BASE/build-$NAME.log"
( cd "$SRC" && CARGO_TARGET_DIR="$BASE/target" GLANCE_APP_NAME="Glance Dev" \
    GLANCE_BUNDLE_ID=com.heyimteee.glance.dev GLANCE_APP_COMMIT="$COMMIT" \
    nice -n 5 scripts/bundle-macos.sh ) > "$LOG" 2>&1 || {
    tail -20 "$LOG" >&2
    echo "build of $NAME at $COMMIT failed (log: $LOG)" >&2
    exit 1
}
[ -d "$SRC/dist/Glance Dev.app" ] || { echo "no dist/Glance Dev.app after the build" >&2; exit 1; }
rm -rf "$APPS"; mkdir -p "$APPS"
ditto "$SRC/dist/Glance Dev.app" "$APP"
printf '%s\n' "$KEY" > "$STAMP"
echo "app=$APP"; echo "commit=$COMMIT"; echo "sha256=$(exe_sha "$APP")"
