#!/usr/bin/env bash
set -euo pipefail

# End-to-end verification for packaged CrossPaste Linux artifacts (`.tar.gz`, `.deb`, `.rpm`, `.AppImage`).
#
# Usage:
#   apps/linux/scripts/verify-package.sh [--install] [--skip-xvfb] <package-path>
#
# By default, validates archive metadata/layout, AppStream XML, Desktop Entry, CLI help/version,
# `--probe-session` across X11 / GNOME Wayland / KDE Plasma Wayland environments, and (when Xvfb
# and dbus-run-session are available) boots `crosspaste-linux --minimize` with an isolated
# `CROSSPASTE_USER_DATA_DIR`, verifies live `crosspaste --json status` IPC readiness, sends
# `SIGTERM` to the GUI process, asserts exit status 0, and confirms `crosspaste.pid` removal.
#
# Pass `--install` inside a disposable Debian/Ubuntu or Fedora/RHEL container to perform a real
# system install and uninstall check as well.

DO_INSTALL=0
SKIP_XVFB=0
PKG_PATH=""

for arg in "$@"; do
    case "${arg}" in
        --install)
            DO_INSTALL=1
            ;;
        --skip-xvfb)
            SKIP_XVFB=1
            ;;
        -h|--help)
            sed -n '3,18p' "${BASH_SOURCE[0]}"
            exit 0
            ;;
        *)
            if [[ -n "${PKG_PATH}" ]]; then
                echo "error: unexpected argument: ${arg}" >&2
                exit 1
            fi
            PKG_PATH="${arg}"
            ;;
    esac
done

if [[ -z "${PKG_PATH}" || ! -f "${PKG_PATH}" ]]; then
    echo "error: package file not found: ${PKG_PATH:-<missing>}" >&2
    exit 1
fi

PKG_PATH="$(realpath "${PKG_PATH}")"
WORK_DIR="$(mktemp -d)"
XVFB_PID=""
APP_PID=""

cleanup() {
    if [[ -n "${APP_PID}" ]]; then
        kill "${APP_PID}" 2>/dev/null || true
        wait "${APP_PID}" 2>/dev/null || true
    fi
    if [[ -n "${XVFB_PID}" ]]; then
        kill "${XVFB_PID}" 2>/dev/null || true
        wait "${XVFB_PID}" 2>/dev/null || true
    fi
    rm -rf "${WORK_DIR}"
}
trap cleanup EXIT

validate_xml() {
    local xml_file="$1"
    test -f "${xml_file}"
    if command -v python3 >/dev/null 2>&1; then
        python3 - "${xml_file}" <<'PY'
import sys, xml.etree.ElementTree as ET
tree = ET.parse(sys.argv[1])
root = tree.getroot()
assert root.tag == "component", f"unexpected root tag: {root.tag}"
comp_id = root.findtext("id")
assert comp_id == "com.crosspaste.desktop", f"unexpected component id: {comp_id}"
launchable = root.find("launchable")
assert launchable is not None and launchable.text == "com.crosspaste.desktop.desktop"
PY
    fi
}

validate_desktop() {
    local desktop_file="$1"
    test -f "${desktop_file}"
    grep -q '^Type=Application$' "${desktop_file}"
    grep -q '^Name=CrossPaste$' "${desktop_file}"
    grep -q '^Icon=com\.crosspaste\.desktop$' "${desktop_file}"
    if command -v desktop-file-validate >/dev/null 2>&1; then
        desktop-file-validate "${desktop_file}"
    fi
}

assert_session_probe() {
    local expected="$1"
    shift
    local output
    output="$("$@")"
    if [[ "${output}" != *"${expected}"* ]]; then
        echo "error: session probe output did not contain expected text: ${expected}" >&2
        printf '%s\n' "${output}" >&2
        exit 1
    fi
}

run_session_probes() {
    local gui_bin="$1"
    local extra_env=("${@:2}")
    echo "==> Checking --probe-session across X11, GNOME Wayland, and KDE Plasma Wayland..."
    assert_session_probe 'Display server:      X11' \
        env -i PATH="${PATH}" "${extra_env[@]}" DISPLAY=:0 XDG_SESSION_TYPE=x11 XDG_CURRENT_DESKTOP=XFCE \
        "${gui_bin}" --probe-session
    assert_session_probe 'Desktop environment: GNOME' \
        env -i PATH="${PATH}" "${extra_env[@]}" WAYLAND_DISPLAY=wayland-0 XDG_SESSION_TYPE=wayland XDG_CURRENT_DESKTOP=ubuntu:GNOME \
        "${gui_bin}" --probe-session
    assert_session_probe 'Desktop environment: KDE Plasma' \
        env -i PATH="${PATH}" "${extra_env[@]}" WAYLAND_DISPLAY=wayland-0 XDG_SESSION_TYPE=wayland XDG_CURRENT_DESKTOP=KDE \
        "${gui_bin}" --probe-session
}

run_cli_smoke() {
    local cli_bin="$1"
    echo "==> Checking CLI binary smoke (${cli_bin})..."
    APPIMAGE_EXTRACT_AND_RUN=1 "${cli_bin}" --help >/dev/null
    APPIMAGE_EXTRACT_AND_RUN=1 "${cli_bin}" version >/dev/null
}

run_xvfb_gui_cli_e2e() {
    local gui_bin="$1"
    local cli_bin="$2"
    local expected_autostart_target="${3:-}"
    if [[ "${SKIP_XVFB}" -eq 1 ]]; then
        echo "==> Skipping Xvfb E2E check (--skip-xvfb)"
        return 0
    fi
    if ! command -v Xvfb >/dev/null 2>&1 || ! command -v dbus-run-session >/dev/null 2>&1; then
        echo "==> Skipping Xvfb E2E check (Xvfb or dbus-run-session not installed)"
        return 0
    fi

    echo "==> Running Xvfb + D-Bus GUI↔CLI live E2E startup and graceful shutdown check..."
    local e2e_home="${WORK_DIR}/e2e-home"
    local e2e_data="${WORK_DIR}/e2e-data"
    local runtime_dir="${WORK_DIR}/e2e-runtime"
    mkdir -p "${e2e_home}" "${e2e_data}" "${runtime_dir}"
    chmod 0700 "${runtime_dir}"

    local display_num=$((90 + ($$ % 100)))
    local display=":${display_num}"
    Xvfb "${display}" -screen 0 1280x800x24 > "${WORK_DIR}/xvfb.log" 2>&1 &
    XVFB_PID=$!
    sleep 1
    kill -0 "${XVFB_PID}"

    local start_ms
    start_ms="$(date +%s%3N 2>/dev/null || printf '0')"

    APPIMAGE_EXTRACT_AND_RUN=1 \
        HOME="${e2e_home}" \
        XDG_CONFIG_HOME="${e2e_home}/.config" \
        XDG_DATA_HOME="${e2e_home}/.local/share" \
        XDG_CACHE_HOME="${e2e_home}/.cache" \
        XDG_RUNTIME_DIR="${runtime_dir}" \
        CROSSPASTE_USER_DATA_DIR="${e2e_data}" \
        XDG_SESSION_TYPE=x11 \
        DISPLAY="${display}" \
        G_SLICE=always-malloc \
        dbus-run-session -- "${gui_bin}" --minimize > "${WORK_DIR}/gui.log" 2>&1 &
    APP_PID=$!

    local ready=0
    local ready_ms="0"
    for _ in $(seq 1 60); do
        if APPIMAGE_EXTRACT_AND_RUN=1 \
            HOME="${e2e_home}" \
            XDG_CONFIG_HOME="${e2e_home}/.config" \
            XDG_DATA_HOME="${e2e_home}/.local/share" \
            XDG_RUNTIME_DIR="${runtime_dir}" \
            CROSSPASTE_USER_DATA_DIR="${e2e_data}" \
            "${cli_bin}" --json status > "${WORK_DIR}/status.json" 2>/dev/null; then
            ready=1
            ready_ms="$(date +%s%3N 2>/dev/null || printf '0')"
            break
        fi
        if ! kill -0 "${APP_PID}" 2>/dev/null; then
            break
        fi
        sleep 0.25
    done

    if [[ "${ready}" -ne 1 ]]; then
        echo "error: packaged crosspaste-linux did not become CLI-ready on Xvfb" >&2
        cat "${WORK_DIR}/gui.log" >&2 || true
        exit 1
    fi

    if [[ "${start_ms}" != "0" && "${ready_ms}" != "0" ]]; then
        echo "    Ready in $((ready_ms - start_ms)) ms"
    fi
    cat "${WORK_DIR}/status.json"
    echo ""

    # Confirm the real PID file exists inside CROSSPASTE_USER_DATA_DIR and points to the live GUI.
    local pid_file="${e2e_data}/crosspaste.pid"
    if [[ ! -s "${pid_file}" ]]; then
        echo "error: expected non-empty PID file at ${pid_file}" >&2
        cat "${WORK_DIR}/gui.log" >&2 || true
        exit 1
    fi
    local gui_pid
    gui_pid="$(tr -d '[:space:]' < "${pid_file}")"
    if [[ ! "${gui_pid}" =~ ^[0-9]+$ ]] || ! kill -0 "${gui_pid}" 2>/dev/null; then
        echo "error: PID file ${pid_file} does not reference a running GUI process (${gui_pid})" >&2
        exit 1
    fi

    if [[ -r "/proc/${gui_pid}/status" ]]; then
        awk '/^VmRSS:/ { print "    Idle " $0 }' "/proc/${gui_pid}/status" || true
    fi

    # If verifying an AppImage or specific launcher, confirm any generated autostart desktop entry
    # references the persistent outer path (and preserves `--appimage-extract-and-run` when
    # launched in extract-and-run mode) rather than an ephemeral /tmp mount/extraction directory.
    local autostart_file="${e2e_home}/.config/autostart/crosspaste.desktop"
    if [[ -n "${expected_autostart_target}" && -f "${autostart_file}" ]]; then
        if ! grep -Fq "${expected_autostart_target}" "${autostart_file}"; then
            echo "error: autostart entry ${autostart_file} does not reference ${expected_autostart_target}" >&2
            cat "${autostart_file}" >&2
            exit 1
        fi
        if ! grep -Fq -- "--appimage-extract-and-run" "${autostart_file}"; then
            echo "error: autostart entry ${autostart_file} did not preserve --appimage-extract-and-run" >&2
            cat "${autostart_file}" >&2
            exit 1
        fi
    fi

    # Send SIGTERM directly to the GUI process (handled gracefully by GLib unix signal handler)
    # and require dbus-run-session to exit cleanly with status 0.
    kill -TERM "${gui_pid}"
    local exited=0
    for _ in $(seq 1 40); do
        if ! kill -0 "${APP_PID}" 2>/dev/null; then
            exited=1
            break
        fi
        sleep 0.25
    done
    if [[ "${exited}" -ne 1 ]]; then
        echo "error: crosspaste-linux did not exit within 10s after SIGTERM" >&2
        cat "${WORK_DIR}/gui.log" >&2 || true
        exit 1
    fi

    local exit_code=0
    wait "${APP_PID}" || exit_code=$?
    APP_PID=""
    if [[ "${exit_code}" -ne 0 ]]; then
        echo "error: crosspaste-linux exited with non-zero status ${exit_code} after SIGTERM" >&2
        cat "${WORK_DIR}/gui.log" >&2 || true
        exit 1
    fi

    kill "${XVFB_PID}" 2>/dev/null || true
    wait "${XVFB_PID}" 2>/dev/null || true
    XVFB_PID=""

    if [[ -e "${pid_file}" ]]; then
        echo "error: ${pid_file} was left behind after graceful shutdown" >&2
        exit 1
    fi
}

case "${PKG_PATH}" in
    *.tar.gz)
        echo "==> Verifying portable tarball: ${PKG_PATH}"
        EXTRACT_DIR="${WORK_DIR}/tar"
        mkdir -p "${EXTRACT_DIR}"
        tar -xzf "${PKG_PATH}" -C "${EXTRACT_DIR}"
        BUNDLE_ROOT="$(find "${EXTRACT_DIR}" -mindepth 1 -maxdepth 1 -type d | head -n 1)"
        test -n "${BUNDLE_ROOT}"
        test -x "${BUNDLE_ROOT}/bin/crosspaste-linux"
        test -x "${BUNDLE_ROOT}/bin/crosspaste"
        test -x "${BUNDLE_ROOT}/bin/start.sh"
        test -x "${BUNDLE_ROOT}/install-user.sh"
        test -f "${BUNDLE_ROOT}/LICENSE"
        test -f "${BUNDLE_ROOT}/LICENSE-material-symbols.txt"
        validate_desktop "${BUNDLE_ROOT}/share/applications/com.crosspaste.desktop.desktop"
        validate_xml "${BUNDLE_ROOT}/share/metainfo/com.crosspaste.desktop.metainfo.xml"

        # Exercise install-user.sh in a completely isolated HOME + XDG_DATA_HOME.
        INSTALL_HOME="${WORK_DIR}/install-home"
        INSTALL_DATA_HOME="${INSTALL_HOME}/.local/share"
        mkdir -p "${INSTALL_HOME}" "${INSTALL_DATA_HOME}"
        HOME="${INSTALL_HOME}" XDG_DATA_HOME="${INSTALL_DATA_HOME}" "${BUNDLE_ROOT}/install-user.sh"
        validate_desktop "${INSTALL_DATA_HOME}/applications/com.crosspaste.desktop.desktop"
        validate_xml "${INSTALL_DATA_HOME}/metainfo/com.crosspaste.desktop.metainfo.xml"
        test -L "${INSTALL_HOME}/.local/bin/crosspaste-linux"
        test -L "${INSTALL_HOME}/.local/bin/crosspaste"

        run_cli_smoke "${INSTALL_HOME}/.local/bin/crosspaste"
        run_session_probes "${INSTALL_HOME}/.local/bin/crosspaste-linux"
        run_xvfb_gui_cli_e2e "${INSTALL_HOME}/.local/bin/crosspaste-linux" "${INSTALL_HOME}/.local/bin/crosspaste"
        echo "PASS: portable tarball verified (${PKG_PATH})"
        ;;

    *.deb)
        echo "==> Verifying Debian package: ${PKG_PATH}"
        DEB_INFO="$(dpkg-deb --info "${PKG_PATH}")"
        printf '%s\n' "${DEB_INFO}"
        if ! printf '%s\n' "${DEB_INFO}" | grep -Eq '^ Depends:.*\bcurl\b'; then
            echo "error: .deb Depends is missing curl" >&2
            exit 1
        fi
        CONTENTS="$(dpkg-deb --contents "${PKG_PATH}")"
        for required in \
            "./usr/lib/crosspaste/bin/crosspaste-linux" \
            "./usr/lib/crosspaste/bin/crosspaste" \
            "./usr/lib/crosspaste/bin/start.sh" \
            "./usr/bin/crosspaste-linux" \
            "./usr/bin/crosspaste" \
            "./usr/share/applications/com.crosspaste.desktop.desktop" \
            "./usr/share/metainfo/com.crosspaste.desktop.metainfo.xml" \
            "./usr/share/icons/hicolor/512x512/apps/com.crosspaste.desktop.png" \
            "./usr/share/doc/crosspaste/copyright"; do
            printf '%s\n' "${CONTENTS}" | grep -Fq "${required}" || {
                echo "error: .deb missing required entry: ${required}" >&2
                exit 1
            }
        done

        if [[ "${DO_INSTALL}" -eq 1 ]]; then
            dpkg -i "${PKG_PATH}"
            validate_desktop /usr/share/applications/com.crosspaste.desktop.desktop
            validate_xml /usr/share/metainfo/com.crosspaste.desktop.metainfo.xml
            run_cli_smoke /usr/bin/crosspaste
            run_session_probes /usr/bin/crosspaste-linux
            run_xvfb_gui_cli_e2e /usr/bin/crosspaste-linux /usr/bin/crosspaste
            dpkg -r crosspaste
            test ! -e /usr/bin/crosspaste-linux
            test ! -e /usr/bin/crosspaste
            test ! -e /usr/lib/crosspaste/bin/crosspaste-linux
        else
            UNPACK="${WORK_DIR}/deb-unpack"
            mkdir -p "${UNPACK}"
            dpkg-deb -x "${PKG_PATH}" "${UNPACK}"
            validate_desktop "${UNPACK}/usr/share/applications/com.crosspaste.desktop.desktop"
            validate_xml "${UNPACK}/usr/share/metainfo/com.crosspaste.desktop.metainfo.xml"
            run_cli_smoke "${UNPACK}/usr/lib/crosspaste/bin/crosspaste"
            run_session_probes "${UNPACK}/usr/lib/crosspaste/bin/crosspaste-linux"
            run_xvfb_gui_cli_e2e "${UNPACK}/usr/lib/crosspaste/bin/crosspaste-linux" "${UNPACK}/usr/lib/crosspaste/bin/crosspaste"
        fi
        echo "PASS: Debian package verified (${PKG_PATH})"
        ;;

    *.rpm)
        echo "==> Verifying RPM package: ${PKG_PATH}"
        rpm -qp --info "${PKG_PATH}"
        RPM_REQUIRES="$(rpm -qp --requires "${PKG_PATH}")"
        printf '%s\n' "${RPM_REQUIRES}"
        if ! printf '%s\n' "${RPM_REQUIRES}" | grep -Fxq "curl"; then
            echo "error: .rpm Requires is missing curl" >&2
            exit 1
        fi
        RPM_FILES="$(rpm -qp --list "${PKG_PATH}")"
        for required in \
            "/usr/lib/crosspaste/bin/crosspaste-linux" \
            "/usr/lib/crosspaste/bin/crosspaste" \
            "/usr/lib/crosspaste/bin/start.sh" \
            "/usr/bin/crosspaste-linux" \
            "/usr/bin/crosspaste" \
            "/usr/share/applications/com.crosspaste.desktop.desktop" \
            "/usr/share/metainfo/com.crosspaste.desktop.metainfo.xml" \
            "/usr/share/icons/hicolor/512x512/apps/com.crosspaste.desktop.png"; do
            printf '%s\n' "${RPM_FILES}" | grep -Fxq "${required}" || {
                echo "error: .rpm missing required entry: ${required}" >&2
                exit 1
            }
        done

        if [[ "${DO_INSTALL}" -eq 1 ]]; then
            if command -v dnf >/dev/null 2>&1; then
                dnf -y install "${PKG_PATH}"
            else
                rpm -ivh "${PKG_PATH}"
            fi
            rpm -V crosspaste
            validate_desktop /usr/share/applications/com.crosspaste.desktop.desktop
            validate_xml /usr/share/metainfo/com.crosspaste.desktop.metainfo.xml
            run_cli_smoke /usr/bin/crosspaste
            run_session_probes /usr/bin/crosspaste-linux
            run_xvfb_gui_cli_e2e /usr/bin/crosspaste-linux /usr/bin/crosspaste
            if command -v dnf >/dev/null 2>&1; then
                dnf -y remove crosspaste
            else
                rpm -e crosspaste
            fi
            test ! -e /usr/bin/crosspaste-linux
            test ! -e /usr/bin/crosspaste
            test ! -e /usr/lib/crosspaste
        fi
        echo "PASS: RPM package verified (${PKG_PATH})"
        ;;

    *.AppImage)
        echo "==> Verifying AppImage: ${PKG_PATH}"
        test -x "${PKG_PATH}"
        CLI_LINK_DIR="${WORK_DIR}/appimage-cli"
        mkdir -p "${CLI_LINK_DIR}"
        ln -s "${PKG_PATH}" "${CLI_LINK_DIR}/crosspaste"

        # Verify both ARGV0 symlink dispatch and explicit `--cli` dispatch.
        run_cli_smoke "${CLI_LINK_DIR}/crosspaste"
        APPIMAGE_EXTRACT_AND_RUN=1 "${PKG_PATH}" --cli version >/dev/null

        # Verify GUI runtime startup (works on hosts without system GTK4).
        run_session_probes "${PKG_PATH}" APPIMAGE_EXTRACT_AND_RUN=1
        run_xvfb_gui_cli_e2e "${PKG_PATH}" "${CLI_LINK_DIR}/crosspaste" "${PKG_PATH}"
        echo "PASS: AppImage verified (${PKG_PATH})"
        ;;

    *)
        echo "error: unsupported package format: ${PKG_PATH} (expected .tar.gz, .deb, .rpm, or .AppImage)" >&2
        exit 1
        ;;
esac
