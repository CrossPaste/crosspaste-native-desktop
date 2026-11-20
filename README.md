# CrossPaste Native Desktop

A native rewrite of [CrossPaste Desktop](https://github.com/CrossPaste/crosspaste-desktop), aiming for native-level install size and memory footprint on macOS, Windows, and Linux.

## Status

Early exploration. Not usable yet.

## First release scope

The first release targets desktop and mobile clients on pairing protocol v3. The browser extension's production build still advertises pairing v2, so it is out of scope until it ships v3.

Peers already paired with the Kotlin desktop keep their trust after migration. The extension's whole-file receive path stays implemented for already-trusted extensions and future v3 builds.

## Run

There is no UI yet. Start the headless service (logs go to stderr; set `RUST_LOG` to change the level):

```
cargo run -p crosspaste-app -- --headless
```

With `enableDiscovery` enabled, headless mode advertises its bound port over Bonjour and logs nearby CrossPaste devices with their advertised addresses and ports. `useNetworkInterfaces` controls which IPv4 interfaces it uses.

Keep the headless service running until the target peer shows as connected in the local database. In a second terminal, send an existing local file or image paste by its history ID and the peer's app instance ID.

```sh
cargo run -p crosspaste-app -- send-file <paste-id> <peer-id>
```

The command prefers push. If the peer reports that push preparation is unavailable, the command sends a pull notification. Keep the headless service running while the peer downloads the paste.

See [docs/REWRITE.md](docs/REWRITE.md) for the plan and progress, and `docs/rewrite/` for the details it links to.

## Direction

- Rust core (sync protocol, encryption, pairing, storage, discovery, clipboard services, shared presentation state & Fluent `.ftl` i18n)
- Native per-platform UI shells (SwiftUI + AppKit on macOS and C# + WinUI 3 .NET NativeAOT on Windows via UniFFI; GTK4 via `gtk4-rs` directly on Linux) calling only the shared `crosspaste-ui-core` presentation layer
- Thin per-platform layers calling system APIs directly (objc2 / windows-rs / x11rb + Wayland)
- Wire-compatible with the existing desktop, mobile, and browser extension clients — the network protocol does not change

## License

AGPL-3.0. See [LICENSE](LICENSE).
