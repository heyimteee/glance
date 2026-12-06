#!/usr/bin/env bash
# Prune stale Rust build artifacts for Glance worktrees and shared targets.
#
# Safe by default: prints what it would remove. Pass --apply to delete.
# Default roots are the current Mac layout: ~/dev/glance-v13 (worktrees) and
# ~/dev/glance (main checkout); repeatable --root overrides them.
# Keeps active targets (lsof/process path), recent targets, every --keep name
# (default: glance-target-v12-base and glance-target-v133-final3), and the Rune
# checkout whose short rev matches the rev pinned in a repo Cargo.toml/Cargo.lock
# under the roots. If a Rune checkout exists but no rev can be read, --apply refuses.
# If any cargo/rustc process is alive, skips the whole run: macOS `ps` does not expose
# the environment, so a shared CARGO_TARGET_DIR target could be in use.
# Never touches source files, .git, dist, Cargo.toml/Cargo.lock, or the current Rune
# checkout/toolchain.
#
# Usage:
#   scripts/prune-rust-artifacts.sh                 # dry-run
#   scripts/prune-rust-artifacts.sh --apply         # delete stale targets
#   scripts/prune-rust-artifacts.sh --apply --age-days 14 --keep glance-target-v12-base
#   scripts/prune-rust-artifacts.sh --root ~/dev/glance-v13 --apply
#   scripts/prune-rust-artifacts.sh --cargo-cache --apply
#
# The weekly macOS LaunchAgent uses:
#   prune-rust-artifacts.sh --apply --age-days 7 --keep glance-target-v12-base \
#     --keep glance-target-v133-final3 --quiet

set -euo pipefail

ROOTS=()
ROOTS_EXPLICIT=0
SHARED_GLOB="${HOME}/dev/glance-target-*"
AGE_DAYS=7
TOOLCHAIN_AGE_DAYS=30
CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}"
RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
APPLY=0
QUIET=0
CARGO_CACHE=0
KEEP=(glance-target-v12-base glance-target-v133-final3)

usage() {
    sed -n '2,/^$/p' "$0" | sed 's/^# \{0,1\}//'
    echo
    echo "Options:"
    echo "  --apply              Delete (default is dry-run)"
    echo "  --dry-run            Print only (default)"
    echo "  --root PATH          Worktree root; repeatable (default: ${HOME}/dev/glance-v13, ${HOME}/dev/glance)"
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
        --root) ROOTS+=("$2"); ROOTS_EXPLICIT=1; shift ;;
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

if [ "$ROOTS_EXPLICIT" = 0 ]; then
    ROOTS=("${HOME}/dev/glance-v13" "${HOME}/dev/glance")
fi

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
    local path=$1 root
    for root in "${ROOTS[@]}"; do
        case "$path" in
            "$root"/*/target|"$root"/target) return 0 ;;
        esac
    done
    case "$path" in
        $SHARED_GLOB) return 0 ;;
        *) return 1 ;;
    esac
}

# Pinned Rune revs: read every workspace Cargo.toml/Cargo.lock under the roots.
# Cargo.toml holds the pin; Cargo.lock records the resolved source line. Never hardcode
# the rev, and keep the union when several worktrees pin different revisions.
RUNE_REVS=()
add_rune_revs() {
    local file=$1 rev existing seen
    [ -f "$file" ] || return 0
    while IFS= read -r rev; do
        [ -n "$rev" ] || continue
        seen=0
        if [ ${#RUNE_REVS[@]} -gt 0 ]; then
            for existing in "${RUNE_REVS[@]}"; do
                [ "$existing" = "$rev" ] && seen=1 && break
            done
        fi
        [ "$seen" = 1 ] || RUNE_REVS+=("$rev")
    done < <(grep -E 'heyimteee/rune' "$file" 2>/dev/null \
        | grep -Eo 'rev[= ]+"?[0-9a-f]{7,40}' | grep -Eo '[0-9a-f]{7,40}' || true)
}

for root in "${ROOTS[@]}"; do
    [ -d "$root" ] || continue
    while IFS= read -r -d '' file; do
        add_rune_revs "$file"
    done < <(find "$root" -maxdepth 2 -type f \( -name Cargo.toml -o -name Cargo.lock \) -print0 2>/dev/null)
done

is_pinned_rune() {
    local base=$1 rev
    case "$base" in
        ''|*[!0-9a-f]*) return 1 ;;
    esac
    [ ${#base} -ge 7 ] || return 1
    if [ ${#RUNE_REVS[@]} -gt 0 ]; then
        for rev in "${RUNE_REVS[@]}"; do
            case "$rev" in
                "$base"*) return 0 ;;
            esac
            case "$base" in
                "$rev"*) return 0 ;;
            esac
        done
    fi
    return 1
}

has_rune_checkouts() {
    local path
    for path in "$CARGO_HOME"/git/checkouts/rune-*/*; do
        [ -d "$path" ] && return 0
    done
    return 1
}

rune_rev_known=1
if [ ${#RUNE_REVS[@]} -eq 0 ]; then
    rune_rev_known=0
fi

say "Glance Rust artifact prune"
say "  roots:      ${ROOTS[*]}"
say "  shared:     $SHARED_GLOB"
say "  age:        ${AGE_DAYS}d targets, ${TOOLCHAIN_AGE_DAYS}d toolchains/checkouts"
say "  keep:       ${KEEP[*]}"
say "  mode:       $([ "$APPLY" = 1 ] && echo APPLY || echo DRY-RUN)"
if [ "$rune_rev_known" = 1 ]; then
    rev_display=""
    for rev in "${RUNE_REVS[@]}"; do
        rev_display="${rev_display}${rev_display:+, }${rev:0:12}"
    done
    say "  Rune rev:   $rev_display"
else
    say "  Rune rev:   unknown"
fi
say

if cargo_running; then
    say "active   cargo/rustc is running; skipping all target/toolchain cleanup"
    say
    say "no changes."
    exit 0
fi

if [ "$rune_rev_known" = 0 ] && has_rune_checkouts; then
    if [ "$APPLY" = 1 ]; then
        echo "refusing --apply: cannot determine the pinned Rune revision from Cargo.toml/Cargo.lock under:" >&2
        for root in "${ROOTS[@]}"; do
            echo "  $root" >&2
        done
        exit 2
    fi
    warn "cannot determine the pinned Rune revision; checkout cleanup is disabled for this dry-run"
fi

candidates=()

# Per-worktree target dirs, and each root target if it exists.
for root in "${ROOTS[@]}"; do
    [ -d "$root" ] || continue
    while IFS= read -r -d '' path; do
        candidates+=("$path")
    done < <(find "$root" -maxdepth 4 -type d -name target -prune -print0 2>/dev/null)
done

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

# Old cargo git checkouts: keep the pinned Rune revs and recent checkouts.
if [ "$rune_rev_known" = 0 ]; then
    if [ -d "$CARGO_HOME/git/checkouts" ]; then
        say "skip     cargo git checkouts (no pinned Rune revision)"
    fi
elif [ -d "$CARGO_HOME/git/checkouts" ]; then
    while IFS= read -r -d '' repo; do
        for path in "$repo"/*; do
            [ -d "$path" ] || continue
            base=$(basename "$path")
            if is_pinned_rune "$base"; then
                say "keep     $(size_of "$path")  $path  (pinned Rune)"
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
