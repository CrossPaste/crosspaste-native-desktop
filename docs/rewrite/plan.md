# Steps

Each phase has a gate that must pass before the next one starts.

| # | Phase | Scope | Gate | Status |
|---|---|---|---|---|
| — | Protocol objects and utilities | `crosspaste-core` (see the map above) | Golden fixtures pass | ✅ |
| 0 | Application skeleton | `crosspaste-app` binary with tokio, tracing (stderr), `--headless`. Other crates (crypto, storage, net, platform, ui) and `tools/interop` are added by the phase that brings their first code | A Rust process starts a headless service and logs | ✅ |
| 1 | Paths, config, `AppMetadata` | User directory per platform, storage root from config, `.metadata` with legacy migration and `.corrupt` quarantine, new identity from the machine id. Debug builds use `.dev-data/` | On a real Kotlin data directory, the `appInstanceId` read matches the Kotlin log | ✅ |
| 2 | Identity and crypto | `SecureKeyPair` container (BE-int32 length-prefixed DER sign + crypt key pairs), ECDH → AES-256-CBC, HMAC-SHA256 / HKDF domain strings, `secure.data` (`IV(16) ‖ AES-256-CBC(keyPair)`); key store: macOS Keychain (security-framework), Windows DPAPI, Linux plaintext file (0600) | Decrypt a Kotlin `secure.data`; public keys match what Kotlin reports; CBC round-trips both ways; `PeerAuthenticator` MACs equal Kotlin byte for byte | ✅ (macOS on real data; Windows/Linux to check on real machines) |
| 3 | Pairing v3 | Pure logic and key schedule first (`CanonicalWriter`, `TranscriptCodec`, `Transcript`, `PinGenerator`, `KeyFingerprint`, `KeySchedule`), then `Spake2P256` + `PakeEcOps` (p256), then both engines; a minimal axum server for `/sync/pairing/v3/{intent,offer,proof,commit,cancel}` | RFC 9382 vectors and Kotlin golden vectors pass; pair end to end with a peer running a Kotlin v3 implementation, in both roles | 🚧 (vectors pass. Initiator role: 2026-11-12, `crosspaste pair` paired with CrossPaste Android 2.3.1 (`pairingVersion` 3) on a Pixel 8a. Acceptor role: 2026-11-17, Kotlin Desktop 2.3.1's production `SyncClientApi.showPairingCode` and `PairingProtocolV3Service` initiator, with the OpenSSL SPAKE2 provider, paired with the Rust acceptor over macOS loopback (see below). Still to run with installed apps: Kotlin desktop as either role (needs a second machine: on one Mac both apps share the machine-derived `appInstanceId`), with the initiator finding this device over mDNS) |
| 4 | Storage | rusqlite port of the six `.sq` schemas and migrations, read and write, against a local copy of a real Kotlin database (see [Development database](#development-database)); confirm bundled SQLite has FTS5 | On the copy, the paste list, favorites, tags, and search match the Kotlin UI; the schema stays identical to Kotlin's | 🚧 (schema, migrations, secure DAO, paste reads, writes, and search, tags, the item reader, the task DAO, deleting pastes with their files, the sync runtime and plugin state DAOs; bundled SQLite has FTS5. A new database matches Kotlin's `sqlite_master`; the dev copy opens without migrating and its trusted keys read back. On the dev copy, with tag links added, the list, every type, local and remote, each tag, and 46 searches return the same rows in the same order as the Kotlin DAOs, given Kotlin's search words; the item reader gives Kotlin's text and search text for all 1635 items of its 905 rows, and every stored item and collection serializes back to its exact stored JSON) |
| 5 | Sync engine | Encrypted HTTP and connection layer → HTTP incremental pull → live HTTP receive → push (chunks + complete) → WebSocket (envelope, auth challenge/proof, relay) → mDNS → file/icon/large-file storage | Text/image/file sync both ways between Rust and Kotlin. Reconnect pulls one bounded recent window. The legacy DB stays intact. | 🚧 (encrypted HTTP, connection state machine, headless history pull, live non-file receive, chunked file and image push in both directions, and authenticated non-file WebSocket delivery, relay and liveness. A live receipt establishes the baseline for reconnect pulls. Bonjour advertises the bound port and tracks nearby devices on the selected IPv4 interfaces. Bonjour and telnet hints can refresh verified endpoints for paired devices. Rust serves and downloads HTTP file and image chunks for history pulls and live notifications, settling receipts after durable writes. HTTP file push and pull also transfer source application icons. HTTP pushes and pulls honor the large-file destination and the sender's `syncToDownload` flag. Paired devices exchange authenticated exit and removal notices over HTTP and WebSocket, and shutdown tells connected peers) |
| 6 | Platform | The macOS bundle must declare `NSLocalNetworkUsageDescription` (and its Bonjour services): without the Local Network permission, macOS answers every LAN connection with `EHOSTUNREACH`. macOS first: NSPasteboard read/write, changeCount, type detection, tray, global hotkey, single instance (taken before the key pair is loaded), launch at login; then Windows and Linux | Copying in a real app stores the item (verified headless too); selecting pastes it | 🚧 (macOS capture, writes, auto-sync, source app icon caching, single-instance `app.lock` + `crosspaste.pid`, and macOS launch-at-login LaunchAgent service (not yet wired; GUI startup wiring and `--minimize` acceptance pending); remaining macOS items: global hotkey, tray; see the [Phase 6 map](port-map/phase-6-pasteboard.md)) |
| 7 | UI (Native) | Native per-platform UI shells (macOS: SwiftUI + AppKit first; Windows: WinUI 3; Linux: GTK4) calling only `crosspaste-app` queries/commands through a thin FFI bridge (e.g. UniFFI), never net/storage directly. Order: FFI bridge + list/search → detail → settings → pairing/devices → tray | End to end usable | ⬜ |

For reconnect, `/pull/pasteBatchById` selects the newest rows above the receipt cursor by descending ID, with at most 50 rows before sender-policy and byte-budget filtering. As in Kotlin, the reconnect pull leaves older overflow behind once the receipt cursor advances.

Interop checks against real Kotlin builds are logged in [Verification](verification.md).

Why this order:

- **Identity before pairing.** The pairing sign key and the handshake crypt key both come from the identity. Peers recognize this device by `appInstanceId` + signing public key, so changing either forces a re-pair.
- **Paths/config before crypto.** The key store is addressed by `appInstanceId` (Keychain service `crosspaste-<env>-<appInstanceId>`), so the existing ID must be recovered first.
- **Pairing needs a minimal server early.** The v3 routes are pulled out ahead of the full networking phase; this is the only exception to strict bottom-up order.
- **Storage before sync.** Pull cursors, pending receives, and trusted peers live in the database.
- **UI last**, so it is not dragged along by service APIs that are still changing.

## Decisions

- **Reuse the existing identity.** The Rust app reads the Kotlin `appInstanceId`, `secure.data`, and the platform key store. No new identity, no forced re-pair.
- **Pairing v3 only for the first release.** v2 (SAS) fallback for older mobile apps and the browser extension is deferred; those clients pair with the Rust desktop once they ship v3. The browser extension is therefore not a first-release client: its production build advertises pairing v2, so a new extension pairing is refused (see [First release scope](../REWRITE.md#first-release-scope)).
- **Develop against a copy of the legacy database, never the live one.** Reads and writes go to the gitignored copy; breaking it is fine, re-copy it.
- **The schema stays identical to Kotlin's until migration is complete.** Same tables, columns, indexes, FTS setup, and `user_version`. Schema changes are allowed only after the Rust app has fully replaced the Kotlin desktop for existing users.
- **Extend golden fixtures to crypto.** The Kotlin generator also emits `secure.data` samples, key DER (to settle PKCS#8/SPKI vs SEC1 by bytes, not by guessing), CBC vectors, HMAC vectors, and SPAKE2 intermediates (scalar `w` reduction, M/N point encoding). Phase 2 and 3 gates run offline against these.
- **Shared Rust core + native per-platform UIs (replacing the earlier Slint choice).** All business logic, storage, crypto, discovery, sync, and clipboard services remain in the shared Rust crates (`crosspaste-core`, `crosspaste-crypto`, `crosspaste-storage`, `crosspaste-platform`, `crosspaste-app`). Each desktop OS gets a thin native UI shell bound to `crosspaste-app`'s query/command facade through an FFI bridge (macOS: SwiftUI + AppKit; Windows: WinUI 3; Linux: GTK4; on-demand HTML editing uses each platform's native WebView). Prototyping Slint on macOS showed ~274 MB of private graphics footprint from the bundled OpenGL/femtovg renderer while the Rust core itself took ~45 MB (debug); native UI frameworks live in the OS shared cache, keep idle and active memory in the ~15–70 MB range, and give first-class non-activating panels (`NSPanel`), IME, vibrancy, and drag-and-drop without cross-platform workarounds.

## Development database

Debug builds always use `.dev-data/` (gitignored) at the repository root as both the user directory and the storage root: a custom `storagePath` in the snapshot's `appConfig.json` is ignored with a warning, because it would point at the installed app's live data. Release builds use the platform directory and honor `storagePath`. It holds a snapshot of real Kotlin data, laid out like the Kotlin user directory. The installed Kotlin app is at schema `user_version` 8. To (re)create the snapshot on macOS (`.backup` is safe while CrossPaste is running):

```
src="$HOME/Library/Application Support/CrossPaste"
mkdir -p .dev-data/data
mkdir -p .dev-data/encrypt
cp "$src/.metadata" "$src/appConfig.json" .dev-data/
cp "$src/encrypt/secure.data" .dev-data/encrypt/
sqlite3 "$src/data/crosspaste.db" ".backup '.dev-data/data/crosspaste.db'"
```

The Kotlin app names the Keychain entry after its environment (`crosspaste-PRODUCTION-<appInstanceId>`, account = home directory name), so a debug build reads that production entry; macOS asks once per build for access (choose "Allow", not "Always Allow", since every rebuild is a new binary). Denying access stops startup without touching anything.

The full cost estimates and risks are in the maintainer notes (not tracked).
