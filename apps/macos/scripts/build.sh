#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
MACOS_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"

PROFILE="${1:-debug}"
if [[ "${PROFILE}" != "debug" && "${PROFILE}" != "release" ]]; then
    echo "Usage: $0 [debug|release]" >&2
    exit 1
fi

if [[ -n "${CROSSPASTE_SPARKLE_PUBLIC_ED_KEY:-}" && -z "${CROSSPASTE_BUNDLE_VERSION:-}" ]]; then
    echo "error: CROSSPASTE_BUNDLE_VERSION must be set to a monotonically increasing build version when CROSSPASTE_SPARKLE_PUBLIC_ED_KEY is configured (Sparkle compares CFBundleVersion)" >&2
    exit 1
fi

"${SCRIPT_DIR}/gen-bindings.sh" "${PROFILE}"

REPO_ROOT="$(cd "${MACOS_DIR}/../.." && pwd)"
echo "==> Building Rust CLI binary (${PROFILE})..."
if [[ "${PROFILE}" == "release" ]]; then
    (cd "${REPO_ROOT}" && cargo build -p crosspaste-app --bin crosspaste --release)
else
    (cd "${REPO_ROOT}" && cargo build -p crosspaste-app --bin crosspaste)
fi
CLI_BIN_PATH="${REPO_ROOT}/target/${PROFILE}/crosspaste"

echo "==> Building SwiftPM package (${PROFILE})..."
(cd "${MACOS_DIR}" && swift build -c "${PROFILE}")

BIN_DIR="$(cd "${MACOS_DIR}" && swift build -c "${PROFILE}" --show-bin-path)"
BIN_PATH="${BIN_DIR}/CrossPaste"
APP_BUNDLE="${MACOS_DIR}/.build/${PROFILE}/CrossPaste.app"

rm -rf "${APP_BUNDLE}"
mkdir -p "${APP_BUNDLE}/Contents/MacOS" "${APP_BUNDLE}/Contents/Frameworks" "${APP_BUNDLE}/Contents/Resources/bin"
cp "${BIN_PATH}" "${APP_BUNDLE}/Contents/MacOS/CrossPaste"
cp "${CLI_BIN_PATH}" "${APP_BUNDLE}/Contents/Resources/bin/crosspaste-cli"
chmod +x "${APP_BUNDLE}/Contents/Resources/bin/crosspaste-cli"
cp "${MACOS_DIR}/Resources/Info.plist" "${APP_BUNDLE}/Contents/Info.plist"
cp "${MACOS_DIR}/../../assets/icons/app/crosspaste_mac.png" "${APP_BUNDLE}/Contents/Resources/crosspaste_mac.png"
cp "${MACOS_DIR}/../../assets/icons/app/crosspaste_mac_tray.png" "${APP_BUNDLE}/Contents/Resources/crosspaste_mac_tray.png"
cp "${MACOS_DIR}/../../assets/icons/material/LICENSE" "${APP_BUNDLE}/Contents/Resources/LICENSE-material-symbols.txt"

if [[ -n "${CROSSPASTE_SPARKLE_FEED_URL:-}" ]]; then
    /usr/libexec/PlistBuddy -c "Set :SUFeedURL ${CROSSPASTE_SPARKLE_FEED_URL}" "${APP_BUNDLE}/Contents/Info.plist"
fi
if [[ -n "${CROSSPASTE_SPARKLE_PUBLIC_ED_KEY:-}" ]]; then
    /usr/libexec/PlistBuddy -c "Set :SUPublicEDKey ${CROSSPASTE_SPARKLE_PUBLIC_ED_KEY}" "${APP_BUNDLE}/Contents/Info.plist"
fi
if [[ -n "${CROSSPASTE_APP_VERSION:-}" ]]; then
    /usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString ${CROSSPASTE_APP_VERSION}" "${APP_BUNDLE}/Contents/Info.plist"
else
    WORKSPACE_VERSION="$(awk -F'"' '/^version = / { print $2; exit }' "${REPO_ROOT}/Cargo.toml" || true)"
    if [[ -n "${WORKSPACE_VERSION}" ]]; then
        /usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString ${WORKSPACE_VERSION}" "${APP_BUNDLE}/Contents/Info.plist"
    fi
fi
if [[ -n "${CROSSPASTE_BUNDLE_VERSION:-}" ]]; then
    /usr/libexec/PlistBuddy -c "Set :CFBundleVersion ${CROSSPASTE_BUNDLE_VERSION}" "${APP_BUNDLE}/Contents/Info.plist"
fi

SPARKLE_FRAMEWORK=""
if [[ -d "${BIN_DIR}/Sparkle.framework" ]]; then
    SPARKLE_FRAMEWORK="${BIN_DIR}/Sparkle.framework"
else
    SPARKLE_FRAMEWORK="$(find "${MACOS_DIR}/.build/artifacts" -type d -name "Sparkle.framework" -path "*macos*" 2>/dev/null | head -n 1 || true)"
fi
if [[ -z "${SPARKLE_FRAMEWORK}" || ! -d "${SPARKLE_FRAMEWORK}" ]]; then
    echo "error: Sparkle.framework not found in SwiftPM build output or artifacts" >&2
    exit 1
fi
echo "==> Embedding Sparkle.framework..."
ditto "${SPARKLE_FRAMEWORK}" "${APP_BUNDLE}/Contents/Frameworks/Sparkle.framework"

build_app_icns() {
    local src_png="$1"
    local dst_icns="$2"
    (
        local tmp_dir
        tmp_dir="$(mktemp -d)"
        trap 'rm -rf "${tmp_dir}"' EXIT
        local iconset="${tmp_dir}/AppIcon.iconset"
        mkdir -p "${iconset}"

        local sizes=(16 32 128 256 512)
        for size in "${sizes[@]}"; do
            local retina=$((size * 2))
            sips -z "${size}" "${size}" "${src_png}" --out "${iconset}/icon_${size}x${size}.png" >/dev/null
            sips -z "${retina}" "${retina}" "${src_png}" --out "${iconset}/icon_${size}x${size}@2x.png" >/dev/null
        done

        iconutil -c icns "${iconset}" -o "${dst_icns}"
    )
}

echo "==> Generating macOS AppIcon.icns..."
build_app_icns \
    "${MACOS_DIR}/../../assets/icons/app/crosspaste_mac.png" \
    "${APP_BUNDLE}/Contents/Resources/AppIcon.icns"

# Strip any Finder metadata / extended attributes before codesign (otherwise real signing identities
# fail with "resource fork, Finder information, or similar detritus not allowed").
xattr -cr "${APP_BUNDLE}"

# Prefer a real local signing identity (stable Designated Requirement) so macOS Keychain
# ("Always Allow") and Accessibility permissions persist across rebuilds instead of
# re-prompting on every ad-hoc CDHash change. Override via CROSSPASTE_CODESIGN_IDENTITY
# (e.g. "-" to force ad-hoc signing).
resolve_codesign_identity() {
    if [[ -n "${CROSSPASTE_CODESIGN_IDENTITY:-}" ]]; then
        printf '%s\n' "${CROSSPASTE_CODESIGN_IDENTITY}"
        return
    fi
    local identities identity
    identities="$(security find-identity -v -p codesigning 2>/dev/null || true)"
    identity="$(printf '%s\n' "${identities}" \
        | awk -F'"' '/"Apple Development:/ { split($1, a, " "); print a[2]; exit }')"
    if [[ -z "${identity}" ]]; then
        identity="$(printf '%s\n' "${identities}" \
            | awk -F'"' '/"Developer ID Application:/ { split($1, a, " "); print a[2]; exit }')"
    fi
    if [[ -n "${identity}" ]]; then
        printf '%s\n' "${identity}"
    else
        printf '%s\n' "-"
    fi
}

sign_sparkle_framework() {
    local identity="$1"
    shift
    local fw="${APP_BUNDLE}/Contents/Frameworks/Sparkle.framework"
    local xpc_dir="${fw}/Versions/B/XPCServices"
    if [[ -d "${xpc_dir}/Downloader.xpc" ]]; then
        codesign --force "$@" --sign "${identity}" "${xpc_dir}/Downloader.xpc"
    fi
    if [[ -d "${xpc_dir}/Installer.xpc" ]]; then
        codesign --force "$@" --sign "${identity}" "${xpc_dir}/Installer.xpc"
    fi
    if [[ -f "${fw}/Versions/B/Autoupdate" ]]; then
        codesign --force "$@" --sign "${identity}" "${fw}/Versions/B/Autoupdate"
    fi
    if [[ -d "${fw}/Versions/B/Updater.app" ]]; then
        codesign --force "$@" --sign "${identity}" "${fw}/Versions/B/Updater.app"
    fi
    codesign --force "$@" --sign "${identity}" "${fw}"
}

SIGN_IDENTITY="$(resolve_codesign_identity)"
CLI_BUNDLE_BIN="${APP_BUNDLE}/Contents/Resources/bin/crosspaste-cli"
if [[ "${SIGN_IDENTITY}" == "-" ]]; then
    echo "==> Ad-hoc signing app bundle (Keychain/Accessibility may re-prompt after rebuilds; install an Apple Development cert or set CROSSPASTE_CODESIGN_IDENTITY for persistent trust)..."
    sign_sparkle_framework "-" >/dev/null 2>&1 || true
    codesign --force --sign - "${CLI_BUNDLE_BIN}" >/dev/null 2>&1 || true
    codesign --force --sign - "${APP_BUNDLE}" >/dev/null 2>&1 || true
else
    echo "==> Signing app bundle with identity ${SIGN_IDENTITY}..."
    if ! (sign_sparkle_framework "${SIGN_IDENTITY}" --timestamp=none && codesign --force --timestamp=none --sign "${SIGN_IDENTITY}" "${CLI_BUNDLE_BIN}" && codesign --force --timestamp=none --sign "${SIGN_IDENTITY}" "${APP_BUNDLE}"); then
        if [[ -n "${CROSSPASTE_CODESIGN_IDENTITY:-}" ]]; then
            echo "error: failed to sign with CROSSPASTE_CODESIGN_IDENTITY=${SIGN_IDENTITY}" >&2
            exit 1
        fi
        echo "warning: signing with ${SIGN_IDENTITY} failed; falling back to ad-hoc signing" >&2
        sign_sparkle_framework "-" >/dev/null 2>&1 || true
        codesign --force --sign - "${CLI_BUNDLE_BIN}" >/dev/null 2>&1 || true
        codesign --force --sign - "${APP_BUNDLE}" >/dev/null 2>&1 || true
    fi
fi

echo "==> Built app bundle: ${APP_BUNDLE}"
