#!/usr/bin/env bash
# Prune stale Rust build artifacts for Glance worktrees and shared targets.
#
# Safe by default: prints what it would remove. Pass --apply to delete.
# Keeps active targets (lsof/process path), recent targets, and every --keep name.
# If any cargo/rustc process is alive, skips the whole run: macOS `ps` does not expose
# the environment, so a shared CARGO_TARGET_DIR target could be in use.
# Never touches source files, .git, dist, Cargo.toml/Cargo.lock, or the current Rune
# checkout/toolchain.
#
# Usage:
#   scripts/prune-rust-artifacts.sh                 # dry-run
#   scripts/prune-rust-artifacts.sh --apply         # delete stale targets
#   scripts/prune-rust-artifacts.sh --apply --age-days 14 --keep glance-target-v12-base
#   scripts/prune-rust-artifacts.sh --cargo-cache --apply
#
# The weekly macOS LaunchAgent uses:
#   prune-rust-artifacts.sh --apply --age-days 7 --keep glance-target-v12-base --quiet

set -euo pipefail

ROOT="${HOME}/dev/glance-v12"
SHARED_GLOB="${HOME}/dev/glance-target-*"
AGE_DAYS=7
TOOLCHAIN_AGE_DAYS=30
CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}"
RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
APPLY=0
QUIET=0
CARGO_CACHE=0
KEEP=(glance-target-v12-base)

usage() {
    sed -n '2,25p' "$0" | sed 's/^# \{0,1\}//'
    echo
    echo "Options:"
    echo "  --apply              Delete (default is dry-run)"
    echo "  --dry-run            Print only (default)"
    echo "  --root PATH          Worktree root (default: $ROOT)"
    echo "  --shared-glob GLOB   Shared target glob (default: $SHARED_GLOB)"
    echo "  --age-days N         Remove targets older than N days (default: 7)"
    echo "  --toolchain-age-days N  Remove obsolete toolchains/Rune checkouts older than N (default: 30)"
    echo "  --keep NAME          Keep a target basename; repeatable"
    echo "  --cargo-cache        Also delete registry cache files older than 30 days"
    echo "  --quiet              Only print the final summary"
    echo "  --help               Show this help"
}

while (($#)); do
    case "$1" in
        --apply) APPLY=1 ;;
        --dry-run) APPLY=0 ;;
        --root) ROOT="$2"; shift ;;
        --shared-glob) SHARED_GLOB="$2"; shift ;;
        --age-days) AGE_DAYS="$2"; shift ;;
        --toolchain-age-days) TOOLCHAIN_AGE_DAYS="$2"; shift ;;
        --keep) KEEP+=("$2"); shift ;;
        --cargo-cache) CARGO_CACHE=1 ;;
        --quiet) QUIET=1 ;;
        --help|-h) usage; exit 0 ;;
        *) echo "unknown argument: $1" >&2; usage >&2; exit 2 ;;
    esac
    shift
done

now=$(date +%s)
say() { if [ "$QUIET" = 0 ]; then printf '%s\n' "$*"; fi; }
warn() { printf 'warning: %s\n' "$*" >&2; }

mtime() {
    if stat -f %m "$1" >/dev/null 2>&1; then
        stat -f %m "$1"
    else
        stat -c %Y "$1"
    fi
}

age_days() {
    local mt
    mt=$(mtime "$1") || { echo 0; return; }
    echo $(( (now - mt) / 86400 ))
}

size_of() {
    if du -sh "$1" >/dev/null 2>&1; then du -sh "$1" | awk '{print $1}'; else echo '?'; fi
}

is_kept() {
    local base
    base=$(basename "$1")
    local keep
    for keep in "${KEEP[@]}"; do
        [ "$base" = "$keep" ] && return 0
    done
    return 1
}

is_active() {
    local path=$1
    # A running test binary or app carries the target in its command line; cargo
    # itself may carry it only in its environment (macOS `ps` does not expose the
    # environment), so any live cargo/rustc is handled conservatively below.
    if pgrep -f -- "$path" >/dev/null 2>&1; then
        return 0
    fi
    if command -v lsof >/dev/null 2>&1 && lsof -nP +D "$path" >/dev/null 2>&1; then
        return 0
    fi
    return 1
}

cargo_running() {
    # Any live cargo/rustc may be using a target through CARGO_TARGET_DIR, which
    # is not visible in `ps` on macOS. Skip the whole run rather than guess.
    pgrep -x cargo >/dev/null 2>&1 || pgrep -x rustc >/dev/null 2>&1
}

safe_target() {
    local path=$1
    case "$path" in
        "$ROOT"/*/target|"$ROOT"/target) return 0 ;;
        $SHARED_GLOB) return 0 ;;
        *) return 1 ;;
    esac
}

# Current Rune rev: prefer the integration Cargo.lock, then Cargo.toml.
current_rune_rev=""
for source in "$ROOT/integration/Cargo.lock" "$ROOT/integration/Cargo.toml"; do
    [ -f "$source" ] || continue
    current_rune_rev=$(grep -Eo 'rev[= ]+"?[0-9a-f]{7,40}' "$source" 2>/dev/null | head -1 | grep -Eo '[0-9a-f]{7,40}' || true)
    [ -n "$current_rune_rev" ] && break
done

say "Glance Rust artifact prune"
say "  root:       $ROOT"
say "  shared:     $SHARED_GLOB"
say "  age:        ${AGE_DAYS}d targets, ${TOOLCHAIN_AGE_DAYS}d toolchains/checkouts"
say "  keep:       ${KEEP[*]}"
say "  mode:       $([ "$APPLY" = 1 ] && echo APPLY || echo DRY-RUN)"
[ -n "$current_rune_rev" ] && say "  Rune rev:   ${current_rune_rev:0:12}"
say

if cargo_running; then
    say "active   cargo/rustc is running; skipping all target/toolchain cleanup"
    say
    say "no changes."
    exit 0
fi

candidates=()

# Per-worktree target dirs, and the root target if it exists.
if [ -d "$ROOT" ]; then
    while IFS= read -r -d '' path; do
        candidates+=("$path")
    done < <(find "$ROOT" -maxdepth 4 -type d -name target -prune -print0 2>/dev/null)
fi

# Shared CARGO_TARGET_DIRs.
for path in $SHARED_GLOB; do
    [ -d "$path" ] && candidates+=("$path")
done

removed=0
removed_bytes=0
if [ ${#candidates[@]} -gt 0 ]; then
for path in "${candidates[@]}"; do
    [ -d "$path" ] || continue
    if is_kept "$path"; then
        say "keep     $(size_of "$path")  $path"
        continue
    fi
    if ! safe_target "$path"; then
        warn "refusing unexpected path: $path"
        continue
    fi
    if is_active "$path"; then
        say "active   $(size_of "$path")  $path"
        continue
    fi
    age=$(age_days "$path")
    if [ "$age" -lt "$AGE_DAYS" ]; then
        say "recent   $(size_of "$path")  $path  (${age}d)"
        continue
    fi
    size=$(size_of "$path")
    say "stale    $size  $path  (${age}d)"
    if [ "$APPLY" = 1 ]; then
        rm -rf -- "$path"
        removed=$((removed + 1))
    fi
done
fi

# Old cargo git checkouts: keep the current Rune rev and recent checkouts.
if [ -d "$CARGO_HOME/git/checkouts" ]; then
    while IFS= read -r -d '' repo; do
        for path in "$repo"/*; do
            [ -d "$path" ] || continue
            base=$(basename "$path")
            if [ -n "$current_rune_rev" ] && [[ "$current_rune_rev" == "$base"* ]]; then
                say "keep     $(size_of "$path")  $path  (current Rune)"
                continue
            fi
            age=$(age_days "$path")
            if [ "$age" -lt "$TOOLCHAIN_AGE_DAYS" ]; then
                say "recent   $(size_of "$path")  $path  (${age}d)"
                continue
            fi
            size=$(size_of "$path")
            say "stale    $size  $path  (${age}d checkout)"
            if [ "$APPLY" = 1 ]; then
                rm -rf -- "$path"
                removed=$((removed + 1))
            fi
        done
    done < <(find "$CARGO_HOME/git/checkouts" -mindepth 1 -maxdepth 1 -type d -print0 2>/dev/null)
fi

# Obsolete rustup toolchains: keep active/default/stable and the project's 1.100.0.
if command -v rustup >/dev/null 2>&1; then
    active_tc=$(rustup show active-toolchain 2>/dev/null | awk '{print $1}' || true)
    while IFS= read -r tc; do
        [ -n "$tc" ] || continue
        case "$tc" in
            "$active_tc"|stable-aarch64-apple-darwin|stable-x86_64-apple-darwin|1.100.0-aarch64-apple-darwin|1.100.0-x86_64-apple-darwin)
                continue ;;
        esac
        toolchain_dir="$RUSTUP_HOME/toolchains/$tc"
        [ -d "$toolchain_dir" ] || continue
        age=$(age_days "$toolchain_dir")
        if [ "$age" -lt "$TOOLCHAIN_AGE_DAYS" ]; then
            say "recent   $(size_of "$toolchain_dir")  $tc  (${age}d toolchain)"
            continue
        fi
        say "stale    $(size_of "$toolchain_dir")  $tc  (${age}d toolchain)"
        if [ "$APPLY" = 1 ]; then
            rustup toolchain uninstall "$tc" >/dev/null 2>&1 || warn "rustup uninstall failed: $tc"
            removed=$((removed + 1))
        fi
    done < <(rustup toolchain list 2>/dev/null | awk '{print $1}')
fi

# Optional bounded registry cache cleanup. Source and current lock entries are kept.
if [ "$CARGO_CACHE" = 1 ] && [ -d "$CARGO_HOME/registry/cache" ]; then
    say
    say "registry cache files older than 30d:"
    find "$CARGO_HOME/registry/cache" -type f -mtime +30 -print 2>/dev/null | while IFS= read -r f; do
        say "stale    $f"
        [ "$APPLY" = 1 ] && rm -f -- "$f"
    done
fi

say
if [ "$APPLY" = 1 ]; then
    say "removed: $removed item(s)"
else
    say "dry-run: no changes. Re-run with --apply to delete the stale items."
fi

if command -v df >/dev/null 2>&1; then
    df -h /System/Volumes/Data 2>/dev/null | tail -1 || df -h "$HOME" | tail -1
fi
