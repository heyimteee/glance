#!/usr/bin/env bash
# Fast, unshipped test app for `glance-gate quick`. This is a thin wrapper: the packaging stays
# in bundle-macos.sh, whose default release path is unchanged. The output is
# dist-quick/GlanceQuick.app with the `quick-app` cargo profile, a distinct bundle id and a
# Contents/Resources/GlanceBuildKind marker. Never use it for memory, latency, a release or a
# shipped artifact.
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

export GLANCE_QUICK_APP_NAME="${GLANCE_QUICK_APP_NAME:-GlanceQuick}"
export GLANCE_QUICK_BUNDLE_ID="${GLANCE_QUICK_BUNDLE_ID:-com.heyimteee.glance.quick}"

exec "${ROOT_DIR}/scripts/bundle-macos.sh" --quick "$@"
