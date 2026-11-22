# CrossPaste macOS Shell (`apps/macos`)

Minimal native SwiftUI + AppKit vertical slice for CrossPaste Desktop on macOS.

## Prerequisites

- Rust toolchain (`cargo`)
- Xcode / Swift 5.10+ on macOS 14+

## Build & Run

```bash
# Build crosspaste-ffi (debug -> uses <repo>/.dev-data), generate UniFFI Swift bindings,
# build SwiftPM package, and assemble CrossPaste.app
./apps/macos/scripts/build.sh debug

# Launch normal (opens floating panel on start)
open apps/macos/.build/debug/CrossPaste.app

# Launch minimized to the menu bar (no panel on start)
apps/macos/.build/debug/CrossPaste.app/Contents/MacOS/CrossPaste --minimize
```

### Code Signing & Keychain Trust

`build.sh` automatically signs `CrossPaste.app` with your first valid `Apple Development` (or `Developer ID Application`) certificate from `security find-identity -v -p codesigning`, falling back to ad-hoc signing (`-`) only when none is installed. You can override this with `CROSSPASTE_CODESIGN_IDENTITY` (e.g. `CROSSPASTE_CODESIGN_IDENTITY="-"`).

With a real certificate, macOS attaches a stable Designated Requirement (`CFBundleIdentifier` + team/certificate) to the app bundle, so choosing **Always Allow** once on the login Keychain prompt persists across launches and rebuilds. Ad-hoc signatures bind Keychain ACLs to a single build's CDHash and will re-prompt after every rebuild.

## Unit Tests

```bash
./apps/macos/scripts/gen-bindings.sh debug
(cd apps/macos && swift test)
```

## Controls

- **Global hotkey**: `⌥⇧V` (Option + Shift + V) — toggle the bottom-docked full-width search window (default `332 pt` height, `252×252 pt` square cards matching Kotlin Desktop 1:1)
- **Menu bar icon**: Open History / Sync status / Accessibility Settings / Quit CrossPaste
- **Top bar**: `"Paste to <App>"` indicator, centered search field with type filter dropdown (`All`, `Text`, `HTML`, `RTF`, `URL`, `Image`, `Files`, `Color`), and horizontal tag filter / creation bar
- **Keyboard inside panel**:
  - `←` / `→` (or `↑` / `↓`, `Ctrl+P` / `Ctrl+N`): move horizontal card selection
  - `↵` (Return) or double-click card: paste selected item (`⇧↵` for primary category only — files vs. non-file flavors)
  - `Ctrl` (hold): show `#1`–`#9` badges; `Ctrl+1`…`Ctrl+9` quick-pastes directly
  - `⌘Y` (or right-click → Quick Preview): open on-demand detail sheet (full text, image + pixel dimensions, file list, tags)
  - `⌘⌫` (or right-click → Delete): delete selected item
  - `Esc`: close detail sheet (if open) or close panel and restore previous app focus
  - CJK / Japanese IME composition is preserved (`hasMarkedText()` prevents accidental navigation/close)
