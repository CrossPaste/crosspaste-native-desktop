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

## Unit Tests

```bash
./apps/macos/scripts/gen-bindings.sh debug
(cd apps/macos && swift test)
```

## Controls

- **Global hotkey**: `⌥⇧V` (Option + Shift + V) — toggle the non-activating floating panel
- **Menu bar icon**: Open History / Sync status / Accessibility Settings / Quit CrossPaste
- **Keyboard inside panel**:
  - `↑` / `↓`: move selection
  - `↵` (Return): paste selected item (`⇧↵` for primary representation only)
  - `Esc`: close panel and restore previous app focus
  - CJK / Japanese IME composition is preserved (`hasMarkedText()` prevents accidental navigation/close)
