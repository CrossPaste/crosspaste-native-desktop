#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
LINUX_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"
REPO_ROOT="$(cd "${LINUX_DIR}/../.." && pwd)"

PROFILE="release"
BUILD_TARBALL=0
BUILD_DEB=0
EXPLICIT_FORMAT=0

for arg in "$@"; do
    case "${arg}" in
        debug|release)
            PROFILE="${arg}"
            ;;
        --tarball)
            BUILD_TARBALL=1
            EXPLICIT_FORMAT=1
            ;;
        --deb)
            BUILD_DEB=1
            EXPLICIT_FORMAT=1
            ;;
        -h|--help)
            cat <<'EOF'
Usage: apps/linux/scripts/build.sh [debug|release] [--tarball] [--deb]

Builds the native Linux GTK4 GUI (`crosspaste-linux`) and CLI (`crosspaste`)
binaries and stages distributable archives under `apps/linux/dist/`:
  - `--tarball`: builds a self-contained portable `.tar.gz` bundle
  - `--deb`:     builds a Debian/Ubuntu `.deb` package (requires `dpkg-deb`)

When neither `--tarball` nor `--deb` is passed, builds `--tarball` and also
builds `--deb` if `dpkg-deb` is available on PATH.
EOF
            exit 0
            ;;
        *)
            echo "error: unknown argument: ${arg}" >&2
            exit 1
            ;;
    esac
done

if [[ "${EXPLICIT_FORMAT}" -eq 0 ]]; then
    BUILD_TARBALL=1
    if command -v dpkg-deb >/dev/null 2>&1; then
        BUILD_DEB=1
    fi
fi

if [[ "${BUILD_DEB}" -eq 1 ]] && ! command -v dpkg-deb >/dev/null 2>&1; then
    echo "error: --deb requested but dpkg-deb is not installed" >&2
    exit 1
fi

VERSION="${CROSSPASTE_APP_VERSION:-}"
if [[ -z "${VERSION}" ]]; then
    VERSION="$(awk -F'"' '/^version = / { print $2; exit }' "${REPO_ROOT}/Cargo.toml")"
fi
if [[ -z "${VERSION}" ]]; then
    echo "error: failed to determine workspace version from Cargo.toml" >&2
    exit 1
fi

UNAME_ARCH="$(uname -m)"
case "${UNAME_ARCH}" in
    x86_64|amd64)
        ARCH_LABEL="x86_64"
        DEB_ARCH="amd64"
        ;;
    aarch64|arm64)
        ARCH_LABEL="arm64"
        DEB_ARCH="arm64"
        ;;
    *)
        ARCH_LABEL="${UNAME_ARCH}"
        DEB_ARCH="${UNAME_ARCH}"
        ;;
esac

CARGO_FLAGS=()
if [[ "${PROFILE}" == "release" ]]; then
    CARGO_FLAGS+=(--release)
fi

echo "==> Building crosspaste-linux (${PROFILE})..."
(cd "${REPO_ROOT}" && cargo build -p crosspaste-linux "${CARGO_FLAGS[@]}")

echo "==> Building crosspaste CLI (${PROFILE})..."
(cd "${REPO_ROOT}" && cargo build -p crosspaste-app --bin crosspaste "${CARGO_FLAGS[@]}")

TARGET_ROOT="${CARGO_TARGET_DIR:-${REPO_ROOT}/target}"
GUI_BIN="${TARGET_ROOT}/${PROFILE}/crosspaste-linux"
CLI_BIN="${TARGET_ROOT}/${PROFILE}/crosspaste"

if [[ ! -f "${GUI_BIN}" || ! -f "${CLI_BIN}" ]]; then
    echo "error: expected built binaries at ${GUI_BIN} and ${CLI_BIN}" >&2
    exit 1
fi

DIST_DIR="${LINUX_DIR}/dist"
mkdir -p "${DIST_DIR}"

WORK_DIR="$(mktemp -d)"
trap 'rm -rf "${WORK_DIR}"' EXIT

if [[ "${BUILD_TARBALL}" -eq 1 ]]; then
    BUNDLE_NAME="crosspaste-${VERSION}-linux-${ARCH_LABEL}"
    STAGE="${WORK_DIR}/${BUNDLE_NAME}"
    mkdir -p \
        "${STAGE}/bin" \
        "${STAGE}/share/applications" \
        "${STAGE}/share/icons/hicolor/512x512/apps" \
        "${STAGE}/share/icons/hicolor/scalable/actions"

    install -m 755 "${GUI_BIN}" "${STAGE}/bin/crosspaste-linux"
    install -m 755 "${CLI_BIN}" "${STAGE}/bin/crosspaste"
    install -m 755 "${LINUX_DIR}/data/linux_start.sh" "${STAGE}/bin/start.sh"
    install -m 644 "${LINUX_DIR}/data/com.crosspaste.desktop.desktop" \
        "${STAGE}/share/applications/com.crosspaste.desktop.desktop"
    install -m 644 "${LINUX_DIR}/data/icons/hicolor/512x512/apps/com.crosspaste.desktop.png" \
        "${STAGE}/share/icons/hicolor/512x512/apps/com.crosspaste.desktop.png"
    cp "${LINUX_DIR}/data/icons/hicolor/scalable/actions/"*.svg \
        "${STAGE}/share/icons/hicolor/scalable/actions/"
    install -m 644 "${REPO_ROOT}/LICENSE" "${STAGE}/LICENSE"
    install -m 644 "${REPO_ROOT}/assets/icons/material/LICENSE" \
        "${STAGE}/LICENSE-material-symbols.txt"

    cat > "${STAGE}/install-user.sh" <<'EOF'
#!/bin/sh
# Installs the portable CrossPaste desktop entry, icons, and user-level bin symlinks into XDG
# directories so Wayland xdg-desktop-portal (>= 1.21 Registry / GlobalShortcuts) and desktop
# launchers can resolve `com.crosspaste.desktop`.
set -eu

SCRIPT_DIR="$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)"
DATA_HOME="${XDG_DATA_HOME:-${HOME}/.local/share}"
BIN_HOME="${HOME}/.local/bin"
GUI_BIN="${SCRIPT_DIR}/bin/crosspaste-linux"
CLI_BIN="${SCRIPT_DIR}/bin/crosspaste"

mkdir -p \
    "${DATA_HOME}/applications" \
    "${DATA_HOME}/icons/hicolor/512x512/apps" \
    "${DATA_HOME}/icons/hicolor/scalable/actions" \
    "${BIN_HOME}"

install -m 644 \
    "${SCRIPT_DIR}/share/icons/hicolor/512x512/apps/com.crosspaste.desktop.png" \
    "${DATA_HOME}/icons/hicolor/512x512/apps/com.crosspaste.desktop.png"
cp "${SCRIPT_DIR}/share/icons/hicolor/scalable/actions/"*.svg \
    "${DATA_HOME}/icons/hicolor/scalable/actions/"

# Escape GUI_BIN per Desktop Entry Exec quoting rules when rewriting Exec=.
escape_desktop_exec() {
    printf '%s' "$1" | sed -e 's/\\/\\\\/g' -e 's/"/\\"/g' -e 's/\$/\\$/g' -e 's/`/\\`/g' -e 's/%/%%/g'
}
EXEC_ESCAPED="$(escape_desktop_exec "${GUI_BIN}")"
DESKTOP_DEST="${DATA_HOME}/applications/com.crosspaste.desktop.desktop"
DESKTOP_TMP="${DESKTOP_DEST}.tmp.$$"
trap 'rm -f "${DESKTOP_TMP}"' EXIT
while IFS= read -r line || [ -n "${line}" ]; do
    case "${line}" in
        Exec=*)
            printf 'Exec="%s"\n' "${EXEC_ESCAPED}"
            ;;
        *)
            printf '%s\n' "${line}"
            ;;
    esac
done < "${SCRIPT_DIR}/share/applications/com.crosspaste.desktop.desktop" > "${DESKTOP_TMP}"
chmod 644 "${DESKTOP_TMP}"
mv "${DESKTOP_TMP}" "${DESKTOP_DEST}"

link_user_bin() {
    src="$1"
    dst="$2"
    if [ -e "${dst}" ] && [ ! -L "${dst}" ]; then
        printf 'Skipping %s (existing non-symlink file preserved)\n' "${dst}" >&2
        return 0
    fi
    ln -sfn "${src}" "${dst}"
}
link_user_bin "${GUI_BIN}" "${BIN_HOME}/crosspaste-linux"
link_user_bin "${CLI_BIN}" "${BIN_HOME}/crosspaste"

if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database -q "${DATA_HOME}/applications" || true
fi
if command -v gtk4-update-icon-cache >/dev/null 2>&1; then
    gtk4-update-icon-cache -q -t -f "${DATA_HOME}/icons/hicolor" || true
elif command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -q -t -f "${DATA_HOME}/icons/hicolor" || true
fi

printf 'Installed CrossPaste desktop entry to %s\n' "${DESKTOP_DEST}"
EOF
    chmod 755 "${STAGE}/install-user.sh"

    TARBALL_PATH="${DIST_DIR}/${BUNDLE_NAME}.tar.gz"
    tar -C "${WORK_DIR}" -czf "${TARBALL_PATH}" "${BUNDLE_NAME}"
    echo "==> Built portable tarball: ${TARBALL_PATH}"
fi

if [[ "${BUILD_DEB}" -eq 1 ]]; then
    DEB_ROOT="${WORK_DIR}/deb-root"
    mkdir -p \
        "${DEB_ROOT}/DEBIAN" \
        "${DEB_ROOT}/usr/bin" \
        "${DEB_ROOT}/usr/lib/crosspaste/bin" \
        "${DEB_ROOT}/usr/share/applications" \
        "${DEB_ROOT}/usr/share/doc/crosspaste" \
        "${DEB_ROOT}/usr/share/icons/hicolor/512x512/apps" \
        "${DEB_ROOT}/usr/share/icons/hicolor/scalable/actions"

    install -m 755 "${GUI_BIN}" "${DEB_ROOT}/usr/lib/crosspaste/bin/crosspaste-linux"
    install -m 755 "${CLI_BIN}" "${DEB_ROOT}/usr/lib/crosspaste/bin/crosspaste"
    install -m 755 "${LINUX_DIR}/data/linux_start.sh" "${DEB_ROOT}/usr/lib/crosspaste/bin/start.sh"
    ln -s ../lib/crosspaste/bin/crosspaste-linux "${DEB_ROOT}/usr/bin/crosspaste-linux"
    ln -s ../lib/crosspaste/bin/crosspaste "${DEB_ROOT}/usr/bin/crosspaste"

    install -m 644 "${LINUX_DIR}/data/com.crosspaste.desktop.desktop" \
        "${DEB_ROOT}/usr/share/applications/com.crosspaste.desktop.desktop"
    install -m 644 "${LINUX_DIR}/data/icons/hicolor/512x512/apps/com.crosspaste.desktop.png" \
        "${DEB_ROOT}/usr/share/icons/hicolor/512x512/apps/com.crosspaste.desktop.png"
    cp "${LINUX_DIR}/data/icons/hicolor/scalable/actions/"*.svg \
        "${DEB_ROOT}/usr/share/icons/hicolor/scalable/actions/"
    install -m 644 "${REPO_ROOT}/LICENSE" "${DEB_ROOT}/usr/share/doc/crosspaste/copyright"
    install -m 644 "${REPO_ROOT}/assets/icons/material/LICENSE" \
        "${DEB_ROOT}/usr/share/doc/crosspaste/LICENSE-material-symbols.txt"

    INSTALLED_KB="$(du -sk "${DEB_ROOT}/usr" | awk '{ print $1 }')"

    cat > "${DEB_ROOT}/DEBIAN/control" <<EOF
Package: crosspaste
Version: ${VERSION}
Section: utils
Priority: optional
Architecture: ${DEB_ARCH}
Installed-Size: ${INSTALLED_KB}
Depends: libgtk-4-1, libc6, libglib2.0-0, libdbus-1-3
Recommends: tesseract-ocr
Suggests: tesseract-ocr-eng, tesseract-ocr-chi-sim
Maintainer: CrossPaste <support@crosspaste.com>
Homepage: https://crosspaste.com
Description: Universal clipboard history and cross-device sync
 Native GTK4 desktop client and CLI for CrossPaste with end-to-end encrypted
 LAN synchronization, horizontal search strip, floating quick paste panel,
 native rich-text bubble editor, Wayland/X11 integration, and OCR.
EOF

    cat > "${DEB_ROOT}/DEBIAN/postinst" <<'EOF'
#!/bin/sh
set -e
if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database -q /usr/share/applications || true
fi
if command -v gtk4-update-icon-cache >/dev/null 2>&1; then
    gtk4-update-icon-cache -q -t -f /usr/share/icons/hicolor || true
elif command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor || true
fi
EOF
    chmod 755 "${DEB_ROOT}/DEBIAN/postinst"

    cat > "${DEB_ROOT}/DEBIAN/postrm" <<'EOF'
#!/bin/sh
set -e
if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database -q /usr/share/applications || true
fi
if command -v gtk4-update-icon-cache >/dev/null 2>&1; then
    gtk4-update-icon-cache -q -t -f /usr/share/icons/hicolor || true
elif command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor || true
fi
EOF
    chmod 755 "${DEB_ROOT}/DEBIAN/postrm"
    find "${DEB_ROOT}" -type d -exec chmod 0755 {} +

    DEB_PATH="${DIST_DIR}/crosspaste_${VERSION}_${DEB_ARCH}.deb"
    dpkg-deb --build --root-owner-group "${DEB_ROOT}" "${DEB_PATH}"
    echo "==> Built Debian package: ${DEB_PATH}"
fi
