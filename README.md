# CrossPaste Native Desktop

A native rewrite of [CrossPaste Desktop](https://github.com/CrossPaste/crosspaste-desktop), aiming for native-level install size and memory footprint on macOS, Windows, and Linux.

## Status

Early exploration. Not usable yet.

## Direction

- Rust core (sync protocol, encryption, pairing, storage, discovery)
- Slint for the cross-platform UI
- Thin per-platform layers calling system APIs directly (objc2 / windows-rs / x11rb + Wayland)
- Wire-compatible with the existing desktop, mobile, and browser extension clients — the network protocol does not change

## License

AGPL-3.0. See [LICENSE](LICENSE).
