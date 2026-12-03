# CrossPaste Desktop Release & OSS Publishing Runbook

This document describes the unified cross-platform release, OSS staging, atomic two-pass site publish, rollback, and future `CrossPaste/crosspaste-desktop` production cutover workflow.

## Isolation Guarantee (Safe Alongside Legacy Kotlin Production)

While `crosspaste-native-desktop` is developed alongside the active Kotlin `CrossPaste/crosspaste-desktop` production releases, all release workflows are **manual (`workflow_dispatch`-only)** and default to the isolated `native-preview` channel:

| Channel | Versioned Downloads (`max-age=2592000`) | Staged Site | Live Update Site (`meta/` `max-age=300`) | Affects Kotlin Production? |
|---|---|---|---|---|
| `native-preview` *(default)* | `oss://crosspaste-desktop/native-releases/<ver>/` | `oss://crosspaste-desktop/site-staging-native/<ver>/` | `oss://crosspaste-desktop/site-native/` | **No (zero prefix overlap)** |
| `production` *(cutover only)* | `oss://crosspaste-desktop/<ver>/` | `oss://crosspaste-desktop/site-staging/<ver>/` | `oss://crosspaste-desktop/site/` | Only on explicit typed confirmation |

Guardrails built into the workflows and [tools/release/assemble_release.py](../tools/release/assemble_release.py):
- `stage-release.yml` and `publish-release.yml` never trigger automatically on `push`, `pull_request`, `tags`, or `release`.
- Staging to `production` requires all 3 platform run IDs (`macos_run_id`, `windows_run_id`, `linux_run_id`), signed `appcast-macos.xml` + `appcast-windows.xml`, signed Linux APT/DNF repositories, matching enclosure URL prefixes (`https://oss.crosspaste.com/<full_version>/`), and typing `STAGE-PRODUCTION` into `confirm_production`.
- Publishing `production` requires typing `PUBLISH-PRODUCTION-SITE` into `confirm_production` and verifying `staging-complete`, `meta/metadata.properties`, and `meta/manifest.json` (`channel == "production"`, all 3 platforms present).

## End-to-End Release Flow

### 1. Build Platform Release Bundles

Run the three manual platform packaging workflows for the same `version` (matching root `Cargo.toml`) and canonical decimal `revision` (no leading zeros):

1. **macOS** (`.github/workflows/macos-release.yml`):
   - `arch_mode: universal` (or `split`)
   - `download_base_url`:
     - Preview: `https://oss.crosspaste.com/native-releases/<ver>.<rev>`
     - Production: leave empty (defaults to `https://oss.crosspaste.com/<ver>.<rev>`)
   - `emit_legacy_rss: true` (emits `appcast-aarch64.rss` and `appcast-amd64.rss` for upgrading existing Conveyor macOS installs)
2. **Windows** (`.github/workflows/windows-release.yml`):
   - `download_base_url`: match the target channel prefix above
   - Optional Microsoft Store submission via `.github/workflows/windows-msstore-publish.yml`
3. **Linux** (`.github/workflows/linux-release.yml`):
   - Preview: set `rpm_repo_url: https://oss.crosspaste.com/site-native/rpm/` and `apt_repo_url: https://oss.crosspaste.com/site-native/debian`
   - Production: leave defaults (`https://oss.crosspaste.com/site/rpm/` and `https://oss.crosspaste.com/site/debian`)

Record the three GitHub Actions Run IDs.

### 2. Stage Unified Release (Dry-Run or Upload to OSS)

Dispatch `.github/workflows/stage-release.yml`:
- Pass `version`, `revision`, `channel` (`native-preview` or `production`), and the platform run IDs.
- Leave `upload_to_oss: false` first to audit the assembled `release-staging-<channel>-<full_version>` GitHub artifact (`release/checksum.txt`, `site-staging/packages/`, `site-staging/meta/manifest.json`).
- Re-run with `upload_to_oss: true` to upload:
  1. `release/` → `oss://crosspaste-desktop/<release_prefix>/` (`Cache-Control: public, max-age=2592000`)
  2. `site-staging/packages/` → `oss://crosspaste-desktop/<staging_prefix>/packages/` (`Cache-Control: public, max-age=2592000`)
  3. `site-staging/meta/` → `oss://crosspaste-desktop/<staging_prefix>/meta/` (`Cache-Control: public, max-age=300`)
  4. `staging-complete` written last.

### 3. Publish Staged Update Site (or Roll Back)

Dispatch `.github/workflows/publish-release.yml`:
- Pass `full_version` (e.g. `3.0.0.1`) and `channel`.
- The workflow verifies `staging-complete`, `meta/metadata.properties`, and `meta/manifest.json`, then performs a two-pass server-side OSS copy:
  - **Pass 1**: `packages/` → `<live_prefix>/` (`max-age=2592000`)
  - **Pass 2**: `meta/` → `<live_prefix>/` (`max-age=300`)
- Verifies live `<live_prefix>/metadata.properties` and runs a best-effort Alibaba Cloud DCDN directory refresh.
- **Instant rollback**: re-dispatch `publish-release.yml` with any previously staged `full_version`.

## Local Dry-Run & Verification

```bash
# Run unified staging/publish unit tests (also runs in CI)
python3 -m unittest discover -s tools/release -p "test_*.py" -v

# Assemble and verify locally from downloaded platform bundles
python3 tools/release/assemble_release.py stage \
  --version 3.0.0 --revision 1 \
  --cargo-toml Cargo.toml \
  --channel native-preview \
  --macos-dir /path/to/macos-bundle \
  --windows-dir /path/to/windows-bundle \
  --linux-dir /path/to/linux-bundle \
  --require-all-platforms \
  --output-dir /tmp/crosspaste-staged --clean

python3 tools/release/assemble_release.py verify-staging \
  --staging-dir /tmp/crosspaste-staged/site-staging \
  --release-dir /tmp/crosspaste-staged/release \
  --version 3.0.0 --revision 1 \
  --channel native-preview \
  --require-all-platforms
```

## Secret Compatibility Checklist for `CrossPaste/crosspaste-desktop` Cutover

When migrating this repository into `CrossPaste/crosspaste-desktop` to replace the legacy Kotlin build:
- **Reused as-is**: `ALIYUN_ACCESSKEY_ID`, `ALIYUN_ACCESSKEY_SECRET`, `DEVELOPER_ID_APPLICATION`, `APPLE_ASP`, `AUTH_KEY`, `KEY_ID`, `ISSUER_ID`, `RPM_SIGNING_KEY`, `WINDOWS_CLIENT_ID`, `WINDOWS_CLIENT_SECRET`, `WINDOWS_TENANT_ID`, `WINDOWS_STORE_ID`, `WINDOWS_IDENTITY_NAME`, `WINDOWS_PUBLISHER`, `WINDOWS_PUBLISHER_DISPLAY_NAME`.
- **Additional native release secrets to configure**:
  - `MACOS_SPARKLE_PRIVATE_ED_KEY` (and/or `LEGACY_CONVEYOR_SPARKLE_PRIVATE_ED_KEY` exported from Conveyor's root mnemonic via `conveyor keys export` so existing macOS 2.x installs upgrade cleanly)
  - `WINDOWS_SPARKLE_PRIVATE_ED_KEY` (+ optional `WINDOWS_SPARKLE_PUBLIC_ED_KEY`, `WINDOWS_SIGN_PFX_BASE64`, `WINDOWS_SIGN_CERT_PASSWORD`)
  - `APT_SIGNING_KEY` (GPG signing key for Debian/Ubuntu APT repository)
