using CrossPaste.FFI;

namespace CrossPaste.Core;

/// <summary>
/// Thread-safe bridge from Rust's background <see cref="LocaleListener"/> callbacks onto
/// <see cref="IUiDispatcher"/>.
/// </summary>
internal sealed class LocaleListenerBridge : LocaleListener
{
    private readonly object _gate = new();
    private readonly IUiDispatcher _dispatcher;
    private readonly Action<LocaleSnapshot> _onDeliver;
    private bool _isActive = true;

    public LocaleListenerBridge(IUiDispatcher dispatcher, Action<LocaleSnapshot> onDeliver)
    {
        _dispatcher = dispatcher;
        _onDeliver = onDeliver;
    }

    public void Invalidate()
    {
        lock (_gate)
        {
            _isActive = false;
        }
    }

    public void OnLocaleChanged(LocaleSnapshot snapshot)
    {
        lock (_gate)
        {
            if (!_isActive)
            {
                return;
            }
        }

        _dispatcher.TryEnqueue(() =>
        {
            lock (_gate)
            {
                if (!_isActive)
                {
                    return;
                }
            }
            _onDeliver(snapshot);
        });
    }
}

/// <summary>
/// Shared observable localization store backed by the Rust Fluent catalog (<c>crosspaste-ui-core</c>).
/// Publishes active locale and layout direction (<see cref="LayoutDirection.RightToLeft"/> for Persian)
/// so WinUI views and tray menus refresh together whenever the UI language changes.
/// </summary>
public sealed class LocaleStore : IDisposable
{
    private static readonly LocaleInfo DefaultEnglish = new(
        Code: "en",
        LegacyCode: "en",
        DisplayName: "English",
        LayoutDirection: LayoutDirection.LeftToRight);

    private readonly IUiDispatcher _dispatcher;
    private readonly Func<string, string, TextArg[], string>? _fallbackTranslator;

    private ICrossPasteHost? _host;
    private ILocaleSubscriptionHandle? _subscription;
    private LocaleListenerBridge? _listenerBridge;

    private LocaleSnapshot _snapshot;
    private LocaleInfo[] _supportedLocales;

    public LocaleStore(
        IUiDispatcher dispatcher,
        Func<string, string, TextArg[], string>? fallbackTranslator = null,
        LocaleInfo[]? initialSupportedLocales = null)
    {
        _dispatcher = dispatcher;
        _fallbackTranslator = fallbackTranslator;
        _supportedLocales = initialSupportedLocales ?? [DefaultEnglish];
        var initial = _supportedLocales.FirstOrDefault(l => l.Code == "en") ?? _supportedLocales[0];
        _snapshot = new LocaleSnapshot(
            Locale: initial.Code,
            LegacyCode: initial.LegacyCode,
            DisplayName: initial.DisplayName,
            LayoutDirection: initial.LayoutDirection,
            Revision: 0);
    }

    public event Action<LocaleSnapshot>? LocaleChanged;

    public LocaleSnapshot Snapshot => _snapshot;
    public IReadOnlyList<LocaleInfo> SupportedLocales => _supportedLocales;
    public bool IsRightToLeft => _snapshot.LayoutDirection == LayoutDirection.RightToLeft;

    public void Attach(ICrossPasteHost host)
    {
        Detach();
        _host = host;

        try
        {
            _supportedLocales = host.SupportedLocales();
            ApplySnapshot(host.CurrentLocale());

            var bridge = new LocaleListenerBridge(_dispatcher, ApplySnapshot);
            _listenerBridge = bridge;
            _subscription = host.SubscribeLocale(bridge);
        }
        catch
        {
            // Retain last known snapshot if host is shutting down.
        }
    }

    public void Detach()
    {
        _listenerBridge?.Invalidate();
        _listenerBridge = null;

        if (_subscription is not null)
        {
            try
            {
                _subscription.Cancel();
            }
            catch
            {
                // Best-effort cancellation during teardown.
            }

            if (_subscription is IDisposable disposable)
            {
                disposable.Dispose();
            }
            _subscription = null;
        }

        _host = null;
    }

    public LocaleSnapshot SetLocale(string code)
    {
        if (_host is not null)
        {
            var next = _host.SetLocale(code);
            ApplySnapshot(next);
            return next;
        }

        var matched = _supportedLocales.FirstOrDefault(l =>
            string.Equals(l.Code, code, StringComparison.OrdinalIgnoreCase)
            || string.Equals(l.LegacyCode, code, StringComparison.OrdinalIgnoreCase));
        if (matched is null)
        {
            throw new CrossPasteException.InvalidInput($"unsupported locale: {code}");
        }

        var localNext = new LocaleSnapshot(
            Locale: matched.Code,
            LegacyCode: matched.LegacyCode,
            DisplayName: matched.DisplayName,
            LayoutDirection: matched.LayoutDirection,
            Revision: _snapshot.Revision + 1);
        ApplySnapshot(localNext);
        return localNext;
    }

    public string T(string key, params (string Name, string Value)[] args)
    {
        var ffiArgs = args.Length == 0
            ? Array.Empty<TextArg>()
            : args.Select(pair => new TextArg(pair.Name, pair.Value)).ToArray();

        if (_host is not null)
        {
            try
            {
                return _host.Translate(key, ffiArgs);
            }
            catch
            {
                // Fall through to offline fallback.
            }
        }

        if (_fallbackTranslator is not null)
        {
            return _fallbackTranslator(_snapshot.Locale, key, ffiArgs);
        }

        return FallbackEnglish(key, args);
    }

    public string PasteKindTitle(PasteKind kind) => kind switch
    {
        PasteKind.Text => T("text"),
        PasteKind.Html => T("html"),
        PasteKind.Url => T("link"),
        PasteKind.Rtf => T("rtf"),
        PasteKind.Image => T("image"),
        PasteKind.File => T("file"),
        PasteKind.Color => T("color"),
        _ => T("unknown"),
    };

    private void ApplySnapshot(LocaleSnapshot next)
    {
        var changed = !string.Equals(next.Locale, _snapshot.Locale, StringComparison.Ordinal)
            || next.Revision != _snapshot.Revision;
        _snapshot = next;
        if (changed)
        {
            LocaleChanged?.Invoke(next);
        }
    }

    private static string FallbackEnglish(string key, (string Name, string Value)[] args) => key switch
    {
        "all" => "All",
        "text" => "Text",
        "html" => "HTML",
        "rtf" => "RTF",
        "link" => "URL",
        "image" => "Image",
        "file" => "File",
        "color" => "Color",
        "unknown" => "Unknown",
        "search_clipboard" => "Search clipboard...",
        "paste_to" => "Paste to",
        "double_click" => "Double Click",
        "cancel_cut" => "Cancel Cut",
        "copy" => "Copy",
        "cut" => "Cut",
        "paste" => "Paste",
        "open" => "Open",
        "quick_preview" => "Quick preview",
        "cancel" => "Cancel",
        "edit" => "Edit",
        "delete" => "Delete",
        "rename" => "Rename",
        "tags" => "Tags",
        "no_tags" => "No tags",
        "sync_to" => "Sync to",
        "no_connected_devices" => "No connected devices",
        "unnamed" => "Unnamed",
        "settings" => "Settings",
        "devices" => "Devices",
        "pairing_code" => "Pairing code",
        "extension" => "Extension",
        "import" => "Import",
        "export" => "Export",
        "shortcut_keys" => "Shortcuts",
        "shortcut_setting_title" => "Set shortcut",
        "shortcut_setting_desc" => "Press the key combination you want to use. Click Confirm without pressing anything to clear the shortcut.",
        "press_shortcut_keys" => "Waiting for key press...",
        "shortcut_invalid_combination" => "Include a modifier key with a regular key, or use a function key (F1-F20).",
        "shortcut_reserved_for_paste" => "This shortcut is reserved for the system paste action and can't be assigned to another action.",
        "shortcut_already_assigned" when args.Length > 0 => $"This shortcut is already assigned to \"{args[0].Value}\"",
        "paste_action" => "Paste actions",
        "paste_plain_text" => "Paste as plain text",
        "paste_primary_type" => "Paste primary type only",
        "paste_local_last" => "Paste latest local item",
        "paste_remote_last" => "Paste latest remote item",
        "toggle_window" => "Window",
        "show_main" => "Show main window",
        "show_search" => "Show or hide search window",
        "show_paste_panel" => "Show or hide the paste panel button",
        "quick_action" => "Quick actions",
        "toggle_pasteboard_monitoring" => "Toggle clipboard monitoring",
        "toggle_encrypt" => "Toggle encryption",
        "unassigned" => "Not set",
        "confirm" => "Confirm",
        "copy_failed" => "Copy failed",
        "paste_manually_required" when args.Length > 0 => $"Press {args[0].Value} to paste",
        "share" => "Share",
        "about" => "About",
        "change_log" => "Change log",
        "check_for_updates" => "Check for updates",
        "quit" => "Quit",
        "faq" => "FAQ",
        "general" => "General",
        "pasteboard" => "Clipboard",
        "language" => "Language",
        "appearance_settings" => "Appearance",
        "launch_at_startup" => "Launch at startup",
        "pasteboard_settings" => "Recording",
        "source_control_settings" => "Source control",
        "network_settings" => "Sync",
        "storage_settings" => "Storage",
        "notification_center" => "Notifications",
        "always_on_top" => "Always on top",
        "hide_window" => "Hide window",
        "theme" => "Theme",
        "font" => "Font",
        "search_window" => "Search window",
        "search_window_height" => "Search window height",
        "paste_panel" => "Paste panel",
        "show_paste_panel_button" => "Show floating button",
        "paste_panel_button_size" => "Button size",
        "paste_panel_button_size_normal" => "Normal",
        "paste_panel_button_size_small" => "Small",
        "recording" => "What gets recorded",
        "clipboard_monitoring" => "Clipboard monitoring",
        "url_preview" => "Link preview",
        "sound_effect" => "Sounds",
        "pasting" => "Pasting",
        "paste_primary_type_only" => "Paste only the primary content type",
        "add" => "Add",
        "copy_successful" => "Copied",
        "remove_blacklist" => "Unblock",
        "storage_directory" => "Storage directory",
        "notification_center_empty" => "No saved notifications",
        "allow_discovery_by_new_devices" => "Discoverable by new devices",
        "encrypted_sync" => "Encrypted sync",
        "auto_pull_missed_pastes" => "Fetch missed items on reconnect",
        "auto_pull_write_clipboard" => "Write latest fetched item to clipboard",
        "allow_remote_show_pairing_code" => "Let new devices open the pairing screen",
        "sync_file_size_limit" => "Don't sync files larger than",
        "character_count" when args.Length > 0 => $"{args[0].Value} characters",
        "in_folder" when args.Length > 0 => $"In {args[0].Value}",
        "no_pasteboard_activity_detected_yet" => "No clipboard activity detected yet",
        _ => key,
    };

    public void Dispose()
    {
        Detach();
    }
}
