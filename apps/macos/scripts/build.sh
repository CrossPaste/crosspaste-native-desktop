#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
MACOS_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"

PROFILE="${1:-debug}"
if [[ "${PROFILE}" != "debug" && "${PROFILE}" != "release" ]]; then
    echo "Usage: $0 [debug|release]" >&2
    exit 1
fi

"${SCRIPT_DIR}/gen-bindings.sh" "${PROFILE}"

echo "==> Building SwiftPM package (${PROFILE})..."
(cd "${MACOS_DIR}" && swift build -c "${PROFILE}")

BIN_PATH="$(cd "${MACOS_DIR}" && swift build -c "${PROFILE}" --show-bin-path)/CrossPaste"
APP_BUNDLE="${MACOS_DIR}/.build/${PROFILE}/CrossPaste.app"

rm -rf "${APP_BUNDLE}"
mkdir -p "${APP_BUNDLE}/Contents/MacOS" "${APP_BUNDLE}/Contents/Resources"
cp "${BIN_PATH}" "${APP_BUNDLE}/Contents/MacOS/CrossPaste"
cp "${MACOS_DIR}/Resources/Info.plist" "${APP_BUNDLE}/Contents/Info.plist"

# Ad-hoc sign the bundle so macOS tracks its identity consistently for permissions during local dev.
codesign --force --sign - "${APP_BUNDLE}" >/dev/null 2>&1 || true

echo "==> Built app bundle: ${APP_BUNDLE}"
