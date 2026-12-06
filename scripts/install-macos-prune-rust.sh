#!/usr/bin/env bash
# Install the weekly macOS LaunchAgent that prunes stale Glance Rust artifacts.
#
# The job runs:
#   scripts/prune-rust-artifacts.sh --apply --age-days 7 \
#     --keep glance-target-v12-base --keep glance-target-v133-final3 --quiet
# every Sunday at 03:30 local time.
#
# It never touches source, .git, dist, the current/active target, recent targets, the
# final glance-target-v12-base/glance-target-v133-final3 caches, or the Rune checkout pinned
# in the repo Cargo.toml/Cargo.lock. It logs to ~/Library/Logs/glance-prune-rust.log.

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SOURCE="$ROOT/scripts/prune-rust-artifacts.sh"
LABEL="com.heyimteee.glance.prune-rust"
PLIST="$HOME/Library/LaunchAgents/${LABEL}.plist"
LOG="$HOME/Library/Logs/glance-prune-rust.log"
# Install a stable copy outside the worktree: release worktrees and branches come
# and go, but the weekly job must keep working.
INSTALL_DIR="$HOME/Library/Application Support/com.heyimteee.glance"
SCRIPT="$INSTALL_DIR/prune-rust-artifacts.sh"

if [ ! -f "$SOURCE" ]; then
    echo "missing $SOURCE" >&2
    exit 1
fi
chmod +x "$SOURCE"

mkdir -p "$HOME/Library/LaunchAgents" "$HOME/Library/Logs" "$INSTALL_DIR"
cp "$SOURCE" "$SCRIPT"
chmod +x "$SCRIPT"

cat > "$PLIST" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>${LABEL}</string>
    <key>ProgramArguments</key>
    <array>
        <string>/bin/bash</string>
        <string>${SCRIPT}</string>
        <string>--apply</string>
        <string>--age-days</string>
        <string>7</string>
        <string>--keep</string>
        <string>glance-target-v12-base</string>
        <string>--keep</string>
        <string>glance-target-v133-final3</string>
        <string>--quiet</string>
    </array>
    <key>StartCalendarInterval</key>
    <dict>
        <key>Weekday</key>
        <integer>0</integer>
        <key>Hour</key>
        <integer>3</integer>
        <key>Minute</key>
        <integer>30</integer>
    </dict>
    <key>RunAtLoad</key>
    <false/>
    <key>ProcessType</key>
    <string>Background</string>
    <key>LowPriorityIO</key>
    <true/>
    <key>Nice</key>
    <integer>10</integer>
    <key>StandardOutPath</key>
    <string>${LOG}</string>
    <key>StandardErrorPath</key>
    <string>${LOG}</string>
</dict>
</plist>
PLIST

launchctl bootout "gui/$(id -u)" "$PLIST" >/dev/null 2>&1 || true
launchctl bootstrap "gui/$(id -u)" "$PLIST"
launchctl enable "gui/$(id -u)/${LABEL}" >/dev/null 2>&1 || true

echo "installed ${LABEL}"
echo "  schedule: Sunday 03:30 local"
echo "  source:   ${SOURCE}"
echo "  script:   ${SCRIPT}"
echo "  log:      ${LOG}"
echo "  dry-run:  ${SCRIPT} --dry-run"
