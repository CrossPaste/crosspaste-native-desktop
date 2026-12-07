# CrossPaste Native Desktop

A native Rust rewrite of [CrossPaste Desktop](https://github.com/CrossPaste/crosspaste-desktop) (`v3.0.0`), delivering native install size, fast startup, and low idle memory on macOS, Windows, and Linux while remaining 100% wire- and data-compatible with existing CrossPaste clients.

## Architecture

- **Shared Rust core**: `crosspaste-core` (protocol & paste model), `crosspaste-crypto` (identity, encryption & pairing v3), `crosspaste-storage` (SQLite + FTS5, compatible with legacy Kotlin schemas), `crosspaste-platform` (native macOS/Windows/Linux clipboard, image codecs, icons & key stores), `crosspaste-app` (lifecycle, sync engine, MCP server, plugins & `crosspaste` CLI), and `crosspaste-ui-core` (presentation snapshots, commands & 10-locale Fluent i18n).
- **Native desktop shells**:
  - **macOS** ([`apps/macos`](apps/macos/README.md)): SwiftUI + AppKit over `crosspaste-ffi` (UniFFI Swift bindings), Developer ID signing/notarization, DMG & Sparkle 2 updates.
  - **Windows** ([`apps/windows`](apps/windows/README.md)): C# + WinUI 3 (NativeAOT) over `crosspaste-ffi` (pinned `uniffi-bindgen-cs`), Inno Setup installer, Portable ZIP, Microsoft Store MSIX & NetSparkle 3 updates.
  - **Linux** ([`apps/linux`](apps/linux/README.md)): GTK4 (`gtk4-rs`) calling `crosspaste-ui-core` directly, Wayland & X11 support, `.deb`/`.rpm`/`.AppImage`/tarball packaging & signed APT/DNF repositories.
- **Wire & data compatibility**: Reads existing Kotlin `2.3.x` databases, `appConfig.json`, and trusted peer keys without re-pairing.

## First release scope

The first native release (`3.0.0`) supports **pairing protocol v3** for desktop and mobile clients. Existing peers already paired with Kotlin Desktop keep their trust automatically on upgrade. Browser extension LAN sync is deferred until Cloud Clipboard ships (see [docs/REWRITE.md](docs/REWRITE.md#first-release-scope)).

## Building & Running

### Rust Core & CLI

Requires Rust `1.89+` (see root [Cargo.toml](Cargo.toml)).

```bash
# Build, test, and lint shared crates
cargo build
cargo test
cargo clippy --all-targets

# Start the headless sync daemon (debug builds use isolated .dev-data/)
cargo run -p crosspaste-app -- --headless

# Query the running daemon or desktop app via CLI
cargo run -p crosspaste-app -- status
```

### Desktop Shells

- **macOS**: `./apps/macos/scripts/build.sh debug` — see [apps/macos/README.md](apps/macos/README.md).
- **Windows**: `pwsh apps/windows/scripts/build.ps1` — see [apps/windows/README.md](apps/windows/README.md).
- **Linux**: `./apps/linux/scripts/build.sh debug` — see [apps/linux/README.md](apps/linux/README.md).

## Documentation

- **User & Contributor Docs**
  - [Command-Line Interface](doc/en/CLI.md) ([中文](doc/zh/CLI.md))
  - [Plugins Guide](doc/plugins/README.md)
  - [Concepts](doc/en/Concepts.md) ([中文](doc/zh/Concepts.md))
  - [FAQ](doc/en/FQA.md) ([中文](doc/zh/FQA.md))
  - [Contributing](doc/en/Contributing.md) ([中文](doc/zh/Contributing.md))
  - [Commit Message Guide](doc/en/CommitMessage.md) ([中文](doc/zh/CommitMessage.md))
  - [i18n Style Guide](doc/en/I18nStyleGuide.md)
  - [Roadmap](doc/en/Roadmap.md) ([中文](doc/zh/Roadmap.md))
  - [Changelog](CHANGELOG.md)
- **Engineering & Release Docs**
  - [Rewrite Architecture & Progress](docs/REWRITE.md) (and [`docs/rewrite/`](docs/rewrite/plan.md))
  - [Release & OSS Publishing Runbook](docs/release.md)
  - [Third-Party Licensing](docs/LICENSING.md)

## License

AGPL-3.0. See [LICENSE](LICENSE).
