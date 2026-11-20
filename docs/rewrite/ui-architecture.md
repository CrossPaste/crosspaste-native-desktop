# Native UI Architecture

This document specifies the abstraction boundary, reactive state model, internationalization design, and platform guardrails for CrossPaste's native desktop UIs on macOS, Windows, and Linux.

## Goals

- Keep all business logic, state machines, filtering/pagination, view-model formatting, and localization in shared Rust code so none of it is duplicated across three UI codebases.
- Keep each native UI shell thin, idiomatic, and declarative: rendering, window/panel behavior, system tray, drag-and-drop, IME, and on-demand native WebView HTML editing.
- Keep `--headless` and CLI workflows completely independent of any GUI framework.

## Layered Architecture

```text
+-------------------------------------------------------------------------+
| Native UI Shells (rendering, windows/panels, tray, drag-drop, WebView)  |
|   apps/macos    SwiftUI + AppKit              -> UniFFI Swift bindings  |
|   apps/windows  C# + WinUI 3 (.NET NativeAOT) -> UniFFI C# bindings     |
|   apps/linux    GTK4 (gtk4-rs, pure Rust)     -> direct crate dep       |
+------------------------------------+------------------------------------+
                                     | Commands / Scoped Snapshots & Deltas
+------------------------------------v------------------------------------+
| crates/crosspaste-ffi        Thin UniFFI export layer (no logic)        |
+-------------------------------------------------------------------------+
| crates/crosspaste-ui-core    Presentation layer: Scoped Stores,         |
|                              ViewModels, Commands, Deltas, Fluent i18n  |
+-------------------------------------------------------------------------+
| crates/crosspaste-app        Service wiring, headless/CLI binary        |
| crosspaste-core / crosspaste-crypto / crosspaste-storage / platform     |
+-------------------------------------------------------------------------+
```

### Platform Shell Choices

| Platform | UI Stack | Core Binding | HTML Editor |
|---|---|---|---|
| macOS | SwiftUI + AppKit (`NSPanel`, `NSStatusItem`) | `crosspaste-ffi` (UniFFI Swift bindings) | On-demand `WKWebView` |
| Windows | C# + WinUI 3 (.NET NativeAOT, `CsWin32` for Win32 interop) | `crosspaste-ffi` (UniFFI C# bindings; thin C ABI fallback if needed) | On-demand `WebView2` |
| Linux | GTK4 (`gtk4-rs`, pure Rust) | Direct Rust dependency on `crosspaste-ui-core` (no FFI) | On-demand `WebKitGTK` |

### Hard Rules for Core vs. UI Boundaries

- Native UI shells **never** access `crosspaste-storage`, `crosspaste-core`, `crosspaste-crypto`, `crosspaste-platform`, or `crosspaste-app` internals directly.
- All reads go through `crosspaste-ui-core` stores/queries; all mutations go through `crosspaste-ui-core` commands.
- `crosspaste-ffi` contains **zero business logic**—only UniFFI type conversions, async/callback glue, and handle management.

## Linux (`gtk4-rs`) Direct-Dependency Guardrails

Because `apps/linux` is written in Rust and links `crosspaste-ui-core` directly without an FFI boundary, four mandatory guardrails prevent architectural drift and build slowdowns:

1. **Cargo-enforced dependency boundary.** `apps/linux/Cargo.toml` may depend **only** on `crosspaste-ui-core` among workspace crates. It must **never** list `crosspaste-app`, `crosspaste-storage`, `crosspaste-core`, `crosspaste-crypto`, or `crosspaste-platform` as direct dependencies. Cargo enforces the same encapsulation that FFI enforces on macOS and Windows.
2. **Separate Cargo workspace.** `apps/linux` lives in its own Cargo workspace (excluded from the root `Cargo.toml` workspace) and references `../../crates/crosspaste-ui-core` by path. Heavy GTK4/GLib/WebKitGTK proc-macros and system libraries never slow down core `cargo build`, `cargo test`, or `cargo clippy --all-targets`.
3. **Strict event-loop isolation (GLib MainLoop vs. Tokio).** Core services run on the Tokio multi-threaded runtime; GTK widgets are mutated strictly on the GLib main thread. Store callbacks marshal updates onto the GLib main thread via `glib::MainContext::default().spawn_local` (or an async channel drained on the main context), symmetric with Swift's `@MainActor` and WinUI's `DispatcherQueue`.
4. **Single reactive contract across all three shells.** `apps/linux` consumes the same `subscribe(observer) -> SubscriptionHandle` store contract as macOS and Windows rather than introducing a parallel Rust-only presentation API inside `crosspaste-ui-core`.

## Reactive State Architecture

Avoid a single monolithic `AppState` pushed on every change. High-frequency clipboard captures and sync events would cause unnecessary serialization, list jitter, and scroll/focus loss.

Instead, `crosspaste-ui-core` exposes **unidirectional data flow** (`Command -> Core Service -> Scoped Store -> Snapshot / Delta`) split into domain-scoped stores:

### Scoped Stores

| Store | Responsibility | Update Strategy |
|---|---|---|
| `PasteListStore` | Main panel / search window: active filters (query, type, tag, device, favorite), paged items, selection state | Paged snapshot + incremental deltas |
| `PasteDetailStore` | On-demand full content for preview/editing (full text, HTML, file tree, tags, metadata) | On-demand snapshot by `paste_id` |
| `DeviceStore` | Paired devices, online/connection status, nearby devices (mDNS), pairing v3 state machine (PIN, step, error) | Full snapshot (small payload) |
| `SettingsStore` | Persisted preferences (theme, language, shortcuts, storage path, sync toggles, cleanup rules) | Full snapshot |
| `ActivityStore` | Notifications / permission prompts, active file transfer progress | Throttled full snapshot |
| `AppEventStream` | One-shot imperative events (not durable state): global hotkey toggle, remote pairing prompt, auto-hide after paste, open system settings | Broadcast event stream |

### Paste List Hot Path (Lightweight Cards + Incremental Deltas)

- **`PasteCardViewModel` stays small.** List cards carry only what is needed to render a row: `id`, paste kind, truncated preview text, RGBA color (for color pastes), local file paths to thumbnails and cached source-app icons, tag summaries, and `created_at_ms`. Never include full large text bodies or raw image bytes in list snapshots.
- **Incremental deltas preserve scroll position and selection.** High-frequency mutations emit fine-grained deltas instead of resending the full list:

  ```rust
  pub enum PasteListDelta {
      Reset { revision: u64, items: Vec<PasteCardViewModel>, total: u64, has_more: bool },
      Prepended { revision: u64, item: PasteCardViewModel },
      Updated   { revision: u64, item: PasteCardViewModel },
      Removed   { revision: u64, id: i64 },
  }
  ```

  Each native list primitive (SwiftUI `ForEach(id: \.id)`, WinUI `ObservableCollection<T>`, GTK `gio::ListStore`) applies deltas in O(1) without flickering or resetting scroll position.
- **No background ticks for relative timestamps.** Core sends `created_at_ms` (epoch milliseconds). Relative labels ("2 minutes ago") are formatted on demand by the UI shell (or via a lightweight core helper) rather than re-pushing the list on a timer.

### Subscription & Threading Semantics

- Internally, stores use `tokio::sync::watch` for coalesced state snapshots (bursty sync updates collapse automatically) and `tokio::sync::broadcast` for `AppEventStream`.
- Each store exposes `subscribe(observer) -> SubscriptionHandle`:
  - Immediately replays the current snapshot on subscribe to avoid initial-render races.
  - Dropping `SubscriptionHandle` automatically unsubscribes and releases the observer callback, preventing dangling references when a window or view closes.
  - Native observers immediately dispatch to their UI thread (`@MainActor`, `DispatcherQueue`, `glib::MainContext`) and assign immutable snapshot values to native reactive bindings (`@Observable`, `INotifyPropertyChanged`, GLib properties/list models).

## Internationalization (Mozilla Fluent `.ftl`)

Localization is owned by `crosspaste-ui-core` as the **single source of truth** using Mozilla Fluent (`fluent-bundle` / `fluent-templates`). Native shells do not maintain duplicate `.xcstrings`, `.resw`, or `.po` translation catalogs.

### Source Layout & Mobile Reuse

- Store `.ftl` files under `crates/crosspaste-ui-core/i18n/<locale>/` (all 10 existing locales from Kotlin: `en`, `zh`, `zh-Hant`, `ja`, `ko`, `de`, `es`, `fr`, `pt`, `fa`).
- Split catalogs by domain so translation sources can be shared cleanly with mobile clients (Android/iOS) without pulling desktop-only strings:
  - `common.ftl`: shared concepts (pairing, sync status, errors, generic actions, relative time units) — reusable by mobile via a Kotlin Fluent loader or build-time export to Android `strings.xml` / iOS `.strings`.
  - `desktop.ftl`: desktop-only strings (global shortcuts, tray menu, LaunchAgent/autostart, window/panel settings).
- Migrate the existing 10 Kotlin `.properties` catalogs via a one-time conversion script with round-trip verification so no translations are lost.

### Consumption, Live Switching, and RTL

- **Compile-time safety:** `build.rs` embeds `.ftl` bundles, verifies key/variable consistency against `en` fallback, and generates strongly typed `TextKey` identifiers.
- **Two-tier string ownership:**
  - **Dynamic/domain strings** (error messages, pairing status, notifications, file count/size summaries, localized dates) are formatted inside `crosspaste-ui-core` and delivered directly as translated `String` fields on ViewModels.
  - **Static chrome labels** (button titles, section headers, menu labels) are queried through `i18n.t(key)` / `i18n.t_args(key, args)`.
- **Restart-free language switching & RTL:** `I18nStore` exposes `{ locale: String, direction: LayoutDirection (Ltr | Rtl), revision: u64 }`.
  - Changing the locale in `SettingsStore` updates `I18nStore`, increments `revision`, and refreshes localized ViewModel fields immediately without restarting the app.
  - Root views bind `direction` (`fa` -> `Rtl`) to `.environment(\.layoutDirection, ...)` (SwiftUI), `FlowDirection` (WinUI 3), and `Widget::set_default_direction` (GTK4).
  - Native OS menus (macOS menu bar / tray menus) refresh custom item titles when `I18nStore` changes.

## Platform Responsibility Matrix

| Capability | Owner | Rationale |
|---|---|---|
| Keychain / DPAPI, single-instance lock, launch-at-login, clipboard capture & write | `crosspaste-platform` (Rust) | Must work identically in `--headless` and CLI modes |
| Non-activating floating panel (`NSPanel`, `WS_EX_NOACTIVATE`, GTK layer/popup), focus save/restore, multi-monitor placement | Native UI shell | Tightly coupled to OS window manager and main RunLoop |
| System tray icon & menu, global hotkey UI dispatch, context menus, drag-and-drop | Native UI shell (dispatches Commands to core) | Native UX and zero cross-platform wrapper quirks |
| Rich HTML editing | Native UI shell (`WKWebView` / `WebView2` / `WebKitGTK`) | Created on demand and destroyed when closed; zero idle memory |
| OS permission checks & settings deep-links (macOS Accessibility, Local Network) | Native UI shell + core prompt state | Calls OS permission APIs directly |

## Phase 7 Rollout Order

1. **`crosspaste-ui-core` foundation:** Scoped store traits/handles, `I18nService` with Fluent `.ftl` (migrated from the 10 Kotlin `.properties` catalogs), `PasteListStore` + `PasteCardViewModel` + `PasteListDelta`, and `SettingsStore`.
2. **`crosspaste-ffi` crate:** UniFFI scaffolding exporting stores, commands, observers, and `SubscriptionHandle` for Swift (and later C#).
3. **macOS vertical slice (`apps/macos`):** SwiftUI + AppKit shell with non-activating paste panel, search/filter list, and paste-on-select end-to-end.
4. **macOS feature completion:** Detail/editor (with on-demand `WKWebView`), settings (with live locale/RTL switch), pairing/devices, tray, global hotkey, and GUI `--minimize` / LaunchAgent startup wiring.
5. **Windows shell (`apps/windows`):** C# + WinUI 3 (.NET NativeAOT) consuming `crosspaste-ffi`.
6. **Linux shell (`apps/linux`):** Separate Cargo workspace using `gtk4-rs` directly over `crosspaste-ui-core` under the four guardrails above.
