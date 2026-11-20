# CrossPaste Windows Shell Prototype (`apps/windows`)

Minimal native C# + WinUI 3 prototype for CrossPaste Desktop on Windows, wired to `crosspaste-ffi` via pinned UniFFI C# bindings (`uniffi-bindgen-cs`).

## Pinned Toolchain

| Component | Version |
|---|---|
| `uniffi` (Rust, `crates/crosspaste-ffi`) | `0.32` |
| `uniffi-bindgen-cs` | `v0.12.0+v0.32.0` (`NordSecurity/uniffi-bindgen-cs`) |
| `Microsoft.WindowsAppSDK` | `1.8.260921001` |
| `Microsoft.Windows.SDK.BuildTools` | `10.0.28000.2957` |
| `Microsoft.Windows.CsWinRT` | `2.2.0` (with `CsWinRTAotOptimizerEnabled=true`) |
| `WindowsSdkPackageVersion` | `10.0.22621.38` |
| .NET SDK | `.NET 8` (`net8.0-windows10.0.22621.0`) |

## Prerequisites (Windows 10 1809+ / Windows 11)

- Rust toolchain (`cargo`, MSVC target `x86_64-pc-windows-msvc` or `aarch64-pc-windows-msvc`)
- .NET 8 SDK (`dotnet`)
- Visual Studio 2022 Build Tools with **Desktop development with C++** (required for Rust MSVC linking and `.NET NativeAOT` builds)
- Pinned `uniffi-bindgen-cs`:

```powershell
cargo install uniffi-bindgen-cs --git https://github.com/NordSecurity/uniffi-bindgen-cs --tag v0.12.0+v0.32.0 --locked
```

## Build, Test & Publish

```powershell
# 1. Generate C# bindings and stage crosspaste_ffi.dll (debug or release)
.\apps\windows\scripts\gen-bindings.ps1 -Profile release -InstallBindgen

# 2. Run unit tests + live crosspaste_ffi.dll FFI smoke test
dotnet test .\apps\windows\tests\CrossPaste.Core.Tests\CrossPaste.Core.Tests.csproj -c Release

# 3. Publish self-contained Release WinUI 3 build (regular .NET + Windows App Runtime)
.\apps\windows\scripts\build.ps1 -Configuration Release -Platform x64 -PublishMode SelfContained

# 4. Publish NativeAOT Release WinUI 3 build for AOT compatibility and footprint comparison
.\apps\windows\scripts\build.ps1 -Configuration Release -Platform x64 -PublishMode NativeAot
```

Outputs are written to `apps/windows/dist/selfcontained-win-x64/` and `apps/windows/dist/nativeaot-win-x64/`.

## Controls

- **Global hotkey**: `Alt+Shift+V` — toggle the always-on-top floating history panel
- **System tray icon**: left-click to toggle panel, right-click for Open / Sync status / Quit
- **Keyboard inside panel**:
  - `Up` / `Down`: move selection
  - `Enter`: paste selected item (`Shift+Enter` for primary representation only)
  - `Esc`: hide panel and restore focus to the previously foreground window
- **CLI flags**:
  - `--minimize`: start host and tray icon silently without opening the panel

## Clean Target Machine Verification Checklist

Per `docs/rewrite/ui-architecture.md`, verify both `selfcontained-win-x64` and `nativeaot-win-x64` builds on a clean Windows machine:

1. **Rust DLL loading**: launch `CrossPaste.Windows.exe` directly from the published folder (no Visual Studio or .NET runtime pre-installed) and confirm `crosspaste_ffi.dll` loads without missing-DLL errors.
2. **Lifecycle & single-instance lock**: launch a second instance and confirm the `AlreadyRunning` diagnostic appears; quit from the tray menu and confirm relaunch succeeds (`app.lock` released).
3. **Async commands & callback delivery/cancellation**: type in the search box to exercise monotonic generation tracking, close/reopen the panel with `Alt+Shift+V` and `Esc` to verify `HistoryListener` subscription cancellation and re-attachment without stale callbacks or crashes.
4. **Panel focus restoration**: focus Notepad or another app, press `Alt+Shift+V`, press `Esc`, and confirm focus returns to the previous window.
5. **Paste fallback**: press `Enter` on an item and confirm clean error/fallback messaging until the Phase 6 Windows `Pasteboard` adapter is implemented in `crosspaste-platform`.
6. **Footprint comparison**: record published folder size, cold startup time, and idle/panel-open working set for both `SelfContained` and `NativeAot` builds before committing to NativeAOT.
