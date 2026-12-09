# Pre-Cutover `native-preview` 3-Platform Release Drill Runbook

This runbook captures the end-to-end pre-cutover verification drill tracked in [#163](https://github.com/CrossPaste/crosspaste-native-desktop/issues/163). It exercises real signed 3-platform packaging, isolated OSS staging/publishing, rollback, in-place Kotlin `2.3.x -> Native 3.0.0` upgrades, and the remaining real-device acceptance matrix **without exposing anything to live Kotlin production users**.

For architecture and production cutover rules, see [release.md](release.md).

---

## 1. Production Safety & User-Zero-Impact Guarantees

Running this drill does **not** publish a release to users and does **not** touch live Kotlin production infrastructure:

| Surface | Live Kotlin Production | `native-preview` Drill | Touches Live Users? |
|---|---|---|---|
| Workflow triggers | Manual / production repo | `workflow_dispatch` only (never on `push` / `tag`) | No |
| GitHub Releases / Tags | Public release page | **Not created** — artifacts stay inside Actions run artifacts | No |
| Versioned download archive | `oss://crosspaste-desktop/<ver>/` | `oss://crosspaste-desktop/native-releases/<ver>/` | No |
| Staged update site | `oss://crosspaste-desktop/site-staging/<ver>/` | `oss://crosspaste-desktop/site-staging-native/<ver>/` | No |
| Live update feeds & repos | `https://oss.crosspaste.com/site/` | `https://oss.crosspaste.com/site-native/` | No |
| Alibaba Cloud DCDN refresh | `site/` | `site-native/` only | No |
| Apple Developer ID notarization | Gatekeeper ticket only | Gatekeeper ticket only (not App Store) | No |
| Installed desktop auto-updaters | Poll `site/` by default | Poll `site-native/` **only** when test env vars / test repo URLs are set explicitly | No |

### Hard Guardrails During the Drill

1. **Do NOT dispatch `.github/workflows/windows-msstore-publish.yml`.** That workflow submits directly to Microsoft Partner Center. To verify MSIX upgrades during the drill, build the signed `.msix` via `windows-release.yml` and sideload it locally on a Windows test machine (or use a private Partner Center Package Flight only when ready).
2. **Do NOT create a GitHub Release or release tag.**
3. **Keep `channel=native-preview`** on both `stage-release.yml` and `publish-release.yml`. Switching to `channel=production` is blocked unless you explicitly type `STAGE-PRODUCTION` or `PUBLISH-PRODUCTION-SITE` in `confirm_production`.
4. **Stage 1 writes zero bytes to OSS.** You can validate all three signed platform builds and full unified staging (`upload_to_oss=false`) before touching OSS at all.

---

## 2. Secrets Configuration Matrix

Configure secrets on `CrossPaste/crosspaste-native-desktop` in two tiers (verify current state with `gh secret list`):

### Tier A — Required for Stage 1 (Zero-OSS Signed Packaging & Dry-Run Staging)

| Platform | Secret Name | Purpose / Notes |
|---|---|---|
| macOS | `DEVELOPER_ID_APPLICATION` | Base64 Developer ID Application `.p12` certificate (reused from `crosspaste-desktop`) |
| macOS | `APPLE_ASP` | Password for `DEVELOPER_ID_APPLICATION` `.p12` (reused) |
| macOS | `AUTH_KEY` | App Store Connect API `.p8` key for `xcrun notarytool` (reused) |
| macOS | `KEY_ID` | App Store Connect API Key ID (reused) |
| macOS | `ISSUER_ID` | App Store Connect API Issuer ID (reused) |
| macOS | `MACOS_SPARKLE_PRIVATE_ED_KEY` | Sparkle 2 Ed25519 private key for signing `appcast-macos.xml` |
| macOS | `MACOS_SPARKLE_PUBLIC_ED_KEY` | Optional override matching `MACOS_SPARKLE_PRIVATE_ED_KEY` |
| macOS | `LEGACY_CONVEYOR_SPARKLE_PRIVATE_ED_KEY` | Exported 96-byte Conveyor `sparkle.key` (`conveyor keys export`) so existing macOS `2.3.x` Conveyor installs accept `appcast-{aarch64,amd64}.rss` |
| Windows | `WINDOWS_SPARKLE_PRIVATE_ED_KEY` | Ed25519 private key for `appcast-windows.xml` & `appcast-windows-portable.xml` |
| Windows | `WINDOWS_SPARKLE_PUBLIC_ED_KEY` | Matching Ed25519 public key embedded into native binaries (`NetSparkle_Ed25519.pub`) |
| Windows | `WINDOWS_SIGN_PFX_BASE64` | Authenticode `.pfx` certificate (Base64) for signing EXE / DLL / installer / MSIX |
| Windows | `WINDOWS_SIGN_CERT_PASSWORD` | Password for `WINDOWS_SIGN_PFX_BASE64` |
| Windows | `WINDOWS_TIMESTAMP_URL` | Optional RFC 3161 timestamp server URL override |
| Linux | `APT_SIGNING_KEY` | ASCII-armored GPG private key for signing Debian/Ubuntu `InRelease` / `Release.gpg` |
| Linux | `RPM_SIGNING_KEY` | ASCII-armored GPG private key for signing `.rpm` packages and `repomd.xml.asc` (reused) |

### Tier B — Required for Stage 2 (Isolated `native-preview` OSS Upload & Publish)

| Scope | Secret Name | Purpose / Notes |
|---|---|---|
| OSS + DCDN | `ALIYUN_ACCESSKEY_ID` | Alibaba Cloud access key ID for `oss://crosspaste-desktop` & DCDN refresh (reused) |
| OSS + DCDN | `ALIYUN_ACCESSKEY_SECRET` | Alibaba Cloud access key secret (reused) |

### Deferred Until Formal Cutover (Do NOT Trigger During Drill)

- `MSSTORE_TENANT_ID`, `MSSTORE_SELLER_ID`, `MSSTORE_CLIENT_ID`, `MSSTORE_CLIENT_SECRET`, `WINDOWS_STORE_ID` (used only by `.github/workflows/windows-msstore-publish.yml`).

---

## 3. Stage 1 — Zero-OSS Signed 3-Platform Build & Dry-Run Audit

This stage validates real code signing, Apple notarization, Sparkle/NetSparkle Ed25519 feeds, signed APT/DNF repositories, and unified staging assembly **without uploading anything to OSS**.

### 3.1 Dispatch the 3 Platform Packaging Workflows (`3.0.0.1`)

```bash
VER="3.0.0"
REV="1"
FULL_VER="${VER}.${REV}"
PREVIEW_DL_URL="https://oss.crosspaste.com/native-releases/${FULL_VER}"

# 1. macOS Universal signed + notarized + Sparkle 2 + legacy Conveyor RSS
gh workflow run macos-release.yml \
  -f version="${VER}" \
  -f revision="${REV}" \
  -f arch_mode=universal \
  -f download_base_url="${PREVIEW_DL_URL}" \
  -f emit_legacy_rss=true \
  -f notarize=true

# 2. Windows x64 signed Portable ZIP + Inno Setup installer + Store MSIX + appcasts
gh workflow run windows-release.yml \
  -f version="${VER}" \
  -f revision="${REV}" \
  -f publish_mode=SelfContained \
  -f build_arm64=false \
  -f download_base_url="${PREVIEW_DL_URL}" \
  -f run_installer_e2e=true

# 3. Linux x64 + ARM64 signed DEB/RPM + signed APT/DNF repos pointing at site-native/
gh workflow run linux-release.yml \
  -f version="${VER}" \
  -f revision="${REV}" \
  -f build_arm64=true \
  -f apt_repo_url="https://oss.crosspaste.com/site-native/debian" \
  -f rpm_repo_url="https://oss.crosspaste.com/site-native/rpm/"
```

Wait for all three runs to succeed and record their GitHub Actions run IDs:

```bash
gh run list --workflow macos-release.yml --limit 3
gh run list --workflow windows-release.yml --limit 3
gh run list --workflow linux-release.yml --limit 3
```

### 3.2 Run Unified Staging Dry-Run (`upload_to_oss=false`)

```bash
MACOS_RUN="<run-id>"
WINDOWS_RUN="<run-id>"
LINUX_RUN="<run-id>"

gh workflow run stage-release.yml \
  -f version="${VER}" \
  -f revision="${REV}" \
  -f channel=native-preview \
  -f macos_run_id="${MACOS_RUN}" \
  -f windows_run_id="${WINDOWS_RUN}" \
  -f linux_run_id="${LINUX_RUN}" \
  -f upload_to_oss=false
```

### 3.3 Stage 1 Audit Checklist

Download the `release-staging-native-preview-3.0.0.1` artifact from the `stage-release.yml` run and verify:

- [ ] `macos-release.yml`: Developer ID signing, `xcrun notarytool` notarization, `stapler`, and `spctl` succeeded; `appcast-macos.xml`, `appcast-aarch64.rss`, and `appcast-amd64.rss` all reference `https://oss.crosspaste.com/native-releases/3.0.0.1/...` and carry valid Ed25519 signatures.
- [ ] `windows-release.yml`: Authenticode signatures applied, silent Inno Setup install/uninstall E2E passed, and `appcast-windows.xml`, `appcast-windows-portable.xml`, `crosspaste-3.0.0-1-windows-amd64.zip`, `CrossPaste-3.0.0-windows-x64-setup.exe`, and `crosspaste-3.0.0-store.x64.msix` are present with valid Ed25519 signatures.
- [ ] `linux-release.yml`: `.deb`, `.rpm`, `.tar.gz`, `.AppImage` built for `amd64` + `arm64`; APT `InRelease`/`Release.gpg` and DNF `repomd.xml.asc` signed with `APT_SIGNING_KEY` / `RPM_SIGNING_KEY` and embedded repo configs point at `site-native/`.
- [ ] `stage-release.yml` dry-run: `release/checksum.txt`, `site-staging/meta/metadata.properties`, and `site-staging/meta/manifest.json` (`channel == "native-preview"`, all 3 platforms listed) pass `assemble_release.py verify-staging`.

---

## 4. Stage 2 — Isolated `native-preview` OSS Upload, Publish & Rollback Drill

Only proceed after Stage 1 passes cleanly and Tier B OSS secrets are configured.

### 4.1 Pre-Flight Check: Preserve Legacy Kotlin Production Rollback Snapshot

Before uploading anything, verify both:
1. Production `site/metadata.properties` is currently serving Kotlin `2.3.x`.
2. The latest Kotlin staged snapshot (`site-staging/2.3.x.<rev>/staging-complete` and `meta/metadata.properties`) is intact on OSS so future production cutover has instant `allow_legacy_rollback=true` safety.

```bash
# Record live production metadata before the drill
curl -fsSL https://oss.crosspaste.com/site/metadata.properties
```

### 4.2 Stage and Publish `3.0.0.1` to `site-native/`

```bash
# Upload assembled 3.0.0.1 artifacts to native-releases/3.0.0.1/ and site-staging-native/3.0.0.1/
gh workflow run stage-release.yml \
  -f version="3.0.0" \
  -f revision="1" \
  -f channel=native-preview \
  -f macos_run_id="${MACOS_RUN}" \
  -f windows_run_id="${WINDOWS_RUN}" \
  -f linux_run_id="${LINUX_RUN}" \
  -f upload_to_oss=true

# Publish site-staging-native/3.0.0.1/ -> site-native/ (two-pass copy + DCDN refresh)
gh workflow run publish-release.yml \
  -f full_version="3.0.0.1" \
  -f channel=native-preview \
  -f refresh_cdn=true
```

### 4.3 Verify Live `site-native/` & Unchanged Production `site/`

```bash
# Verify preview endpoints are live
curl -fsSL https://oss.crosspaste.com/site-native/metadata.properties
curl -fsSI https://oss.crosspaste.com/site-native/appcast-macos.xml
curl -fsSI https://oss.crosspaste.com/site-native/appcast-aarch64.rss
curl -fsSI https://oss.crosspaste.com/site-native/appcast-amd64.rss
curl -fsSI https://oss.crosspaste.com/site-native/appcast-windows.xml
curl -fsSI https://oss.crosspaste.com/site-native/appcast-windows-portable.xml
curl -fsSI https://oss.crosspaste.com/site-native/debian/InRelease
curl -fsSI https://oss.crosspaste.com/site-native/rpm/repodata/repomd.xml.asc

# Confirm live Kotlin production metadata is byte-for-byte unchanged
curl -fsSL https://oss.crosspaste.com/site/metadata.properties
```

### 4.4 Publish Second Preview Snapshot (`3.0.0.2`) & Verify Rollback to `3.0.0.1`

To exercise native `3.0.0.1 -> 3.0.0.2` self-updates and atomic rollback without leaving stale feeds:

1. Repeat Section 3.1 + 4.2 with `REV="2"` (`full_version=3.0.0.2`, `download_base_url=https://oss.crosspaste.com/native-releases/3.0.0.2`).
2. Complete the native-to-native self-update checks in Section 5 below (`3.0.0.1 -> 3.0.0.2`).
3. Roll `site-native/` back to `3.0.0.1`:
   ```bash
   gh workflow run publish-release.yml \
     -f full_version="3.0.0.1" \
     -f channel=native-preview \
     -f refresh_cdn=true
   ```
4. Confirm `https://oss.crosspaste.com/site-native/metadata.properties` reports `3.0.0.1` again and no stale feeds remain.

---

## 5. Stage 3 — Real-Machine Kotlin `2.3.x -> Native 3.0.0` In-Place Upgrade Matrix

Back up each test machine's user data directory before running upgrade checks.

### 5.1 macOS (Apple Silicon & Intel)

- [ ] Starting from installed Kotlin `2.3.x` (Conveyor build), point Sparkle at `https://oss.crosspaste.com/site-native/appcast-aarch64.rss` (Apple Silicon) / `appcast-amd64.rss` (Intel) and run in-place upgrade to `3.0.0.1`.
- [ ] Verify `spctl -a -vv /Applications/CrossPaste.app` passes Gatekeeper notarization without quarantine warnings.
- [ ] Verify existing history, `appConfig.json`, Keychain identity (`appInstanceId` unchanged, paired devices remain `CONNECTED` without re-pairing), and launch-at-login setting are preserved.
- [ ] Verify native Sparkle 2 self-update `3.0.0.1 -> 3.0.0.2`:
  ```bash
  CROSSPASTE_SPARKLE_APPCAST_URL="https://oss.crosspaste.com/site-native/appcast-macos.xml" \
    /Applications/CrossPaste.app/Contents/MacOS/CrossPaste
  ```

### 5.2 Windows Portable ZIP

- [ ] Starting from Kotlin `2.3.x` Portable ZIP, trigger `WindowsZipUpdater.kt` against `crosspaste-3.0.0-1-windows-amd64.zip` and verify in-place upgrade succeeds cleanly.
- [ ] Verify desktop/taskbar shortcuts, autostart, `<install_dir>\app\bin` user `PATH` (`crosspaste-cli.exe`), DPAPI keys, history, and paired devices are preserved.
- [ ] Verify native Ed25519-signed Portable ZIP self-update `3.0.0.1 -> 3.0.0.2` (and rollback on tampered ZIP if tested):
  ```powershell
  $env:CROSSPASTE_SPARKLE_APPCAST_URL = "https://oss.crosspaste.com/site-native/appcast-windows-portable.xml"
  & "C:\path\to\CrossPaste\bin\CrossPaste.exe"
  ```

### 5.3 Windows Inno Setup & Sideloaded Store MSIX

- [ ] Install `CrossPaste-3.0.0-windows-x64-setup.exe` (Authenticode publisher verified), run NetSparkle 3 update `3.0.0.1 -> 3.0.0.2`, then verify clean uninstall:
  ```powershell
  $env:CROSSPASTE_SPARKLE_APPCAST_URL = "https://oss.crosspaste.com/site-native/appcast-windows.xml"
  & "$env:LOCALAPPDATA\Programs\CrossPaste\CrossPaste.exe"
  ```
- [ ] Sideload signed `crosspaste-3.0.0-store.x64.msix` over an existing local Kotlin `2.3.x` Store installation (`Add-AppxPackage`) without submitting to Partner Center; verify user data, DPAPI keys, and paired devices survive intact.

### 5.4 Linux APT & DNF

- [ ] **Debian / Ubuntu (`apt upgrade`)**: On a test machine with Kotlin `2.3.x` `.deb` installed, point `/etc/apt/sources.list.d/crosspaste.sources` at `https://oss.crosspaste.com/site-native/debian` (with preview keyring), run `sudo apt update && sudo apt upgrade`, and verify GPG signature check, `secure.data` (`0600`) preservation, history, paired devices, and autostart.
- [ ] **Fedora / EL9 (`dnf upgrade`)**: On a test machine with Kotlin `2.3.x` `.rpm` installed, point `/etc/yum.repos.d/crosspaste.repo` at `https://oss.crosspaste.com/site-native/rpm/` (`gpgcheck=1`, `repo_gpgcheck=1`), run `sudo dnf upgrade crosspaste`, and verify RPM signature check, history, paired devices, and autostart.
- [ ] Verify update banner check against preview metadata:
  ```bash
  CROSSPASTE_UPDATE_BASE_URL="https://oss.crosspaste.com/site-native" crosspaste-linux
  ```

---

## 6. Stage 4 — Remaining Real-Device Acceptance (No Release Pipeline Needed)

These items from `#163` are independent of OSS/signing and can be executed at any time on local builds:

### 6.1 Physical iOS `2.3.1+` ↔ Native `3.0.0` Interop

- [ ] Mutual LAN mDNS discovery (`_crosspasteService._tcp`).
- [ ] Pairing v3 (SPAKE2) in both roles (Desktop initiator → iOS acceptor, and iOS initiator → Desktop acceptor), verifying immediate `CONNECTED` state and initial history pull.
- [ ] Encrypted bidirectional sync (`enableEncryptSync=true`) across UTF-8/CJK/emoji text, URLs, images, and multi-file payloads (>1 MiB chunked transfer, SHA-256 verified).
- [ ] Offline backfill after disconnect/reconnect and bidirectional device removal (`notify_remove`).

### 6.2 Linux GNOME Wayland & Pure X11 Sessions

KDE Plasma Wayland + XWayland has already been verified on physical Ubuntu 24.04 (`docs/rewrite/verification.md`). Remaining session matrix:

- [ ] **GNOME Wayland**: Clipboard capture/write (`zwlr-data-control-v1` / GTK fallback), Search & Main window focus/dismiss, AppIndicator tray menu, global shortcuts (`xdg-desktop-portal` GlobalShortcuts), paste simulation / clipboard fallback, HiDPI scaling, CJK IME.
- [ ] **Pure X11**: Clipboard capture/write (`x11rb`), `XTEST` auto-paste with focus restoration, global hotkey grabs & conflict detection, tray menu, HiDPI scaling, CJK IME.

---

## 7. Drill Sign-Off

When all stages above are verified:

1. Append dated evidence (versions, artifact sizes, upgrade paths, and interop results) to [docs/rewrite/verification.md](rewrite/verification.md).
2. Check off the corresponding items in [docs/release.md](release.md#kotlin-2x--native-300-direct-upgrade-pre-cutover-checklist) and close [#163](https://github.com/CrossPaste/crosspaste-native-desktop/issues/163).
3. Keep `channel=native-preview` until you explicitly decide to run the production cutover procedure in [docs/release.md](release.md).
