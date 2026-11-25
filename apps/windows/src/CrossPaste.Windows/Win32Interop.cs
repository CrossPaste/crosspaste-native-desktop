using System.Collections.Concurrent;
using System.Diagnostics;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using CrossPaste.Core;

namespace CrossPaste.Windows;

/// <summary>
/// Source-generated, NativeAOT-compatible Win32 interop for global hotkey registration,
/// active monitor bounds/DPI, Win11 blur backdrop, floating panel focus tracking/restoration,
/// Ctrl+V paste injection, and the system tray icon.
/// </summary>
internal static unsafe partial class Win32Interop
{
    public const int GwlExStyle = -20;
    public const nint WsExToolWindow = 0x00000080;

    public const uint ModAlt = 0x0001;
    public const uint ModControl = 0x0002;
    public const uint ModShift = 0x0004;
    public const uint ModNoRepeat = 0x4000;
    public const uint VkV = 0x56;
    public const ushort VkControl = 0x11;

    public const uint WmNull = 0x0000;
    public const uint WmHotkey = 0x0312;
    public const uint WmUser = 0x0400;
    public const uint WmTrayIcon = WmUser + 0x101;
    public const uint WmLButtonUp = 0x0202;
    public const uint WmRButtonUp = 0x0205;
    public const uint WmContextMenu = 0x007B;

    public const int SwHide = 0;
    public const int SwShow = 5;

    private const uint MonitorDefaultToNearest = 2;
    private const int MdtEffectiveDpi = 0;
    private const uint ProcessQueryLimitedInformation = 0x1000;

    private const int DwmwaUseImmersiveDarkMode = 20;
    private const int DwmwaSystemBackdropType = 38;
    private const int DwmsbtTransientWindow = 3;

    private const uint InputKeyboard = 1;
    private const uint KeyeventfKeyup = 0x0002;

    private const uint NimAdd = 0x00000000;
    private const uint NimModify = 0x00000001;
    private const uint NimDelete = 0x00000002;
    private const uint NifMessage = 0x00000001;
    private const uint NifIcon = 0x00000002;
    private const uint NifTip = 0x00000004;

    private const uint MfString = 0x00000000;
    private const uint MfGrayed = 0x00000001;
    private const uint MfSeparator = 0x00000800;
    private const uint TpmReturnCmd = 0x0100;
    private const uint TpmRightButton = 0x0002;
    private const uint MbOk = 0x00000000;
    private const uint MbIconError = 0x00000010;
    private const uint MbIconInformation = 0x00000040;
    private const uint MbSetForeground = 0x00010000;

    private const nint IdiApplication = 32512;
    private const uint ImageIcon = 1;
    private const uint LrLoadFromFile = 0x0010;
    private const int SmCxSmIcon = 49;
    private const int SmCySmIcon = 50;

    private static readonly ConcurrentDictionary<nint, Func<uint, nuint, nint, bool>> SubclassHandlers = new();
    private const nuint SubclassId = 0x4350_0001;
    private static nint _ownedTrayIcon;

    public static bool SupportsWindows11Blur =>
        OperatingSystem.IsWindowsVersionAtLeast(10, 0, 22621);

    [LibraryImport("user32.dll")]
    public static partial uint GetDpiForWindow(nint hWnd);

    [LibraryImport("user32.dll", EntryPoint = "RegisterWindowMessageW", StringMarshalling = StringMarshalling.Utf16)]
    public static partial uint RegisterWindowMessage(string lpString);

    [LibraryImport("user32.dll", EntryPoint = "MessageBoxW", StringMarshalling = StringMarshalling.Utf16)]
    private static partial int MessageBox(nint hWnd, string lpText, string lpCaption, uint uType);

    public static void ShowInfoMessageBox(nint ownerHwnd, string title, string message)
    {
        _ = MessageBox(ownerHwnd, message, title, MbOk | MbIconInformation | MbSetForeground);
    }

    public static void ShowErrorMessageBox(nint ownerHwnd, string title, string message)
    {
        _ = MessageBox(ownerHwnd, message, title, MbOk | MbIconError | MbSetForeground);
    }

    [LibraryImport("user32.dll")]
    public static partial nint GetForegroundWindow();

    [LibraryImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    public static partial bool SetForegroundWindow(nint hWnd);

    [LibraryImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    public static partial bool IsWindow(nint hWnd);

    [LibraryImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    public static partial bool ShowWindow(nint hWnd, int nCmdShow);

    [LibraryImport("user32.dll", EntryPoint = "GetWindowLongPtrW")]
    public static partial nint GetWindowLongPtr(nint hWnd, int nIndex);

    [LibraryImport("user32.dll", EntryPoint = "SetWindowLongPtrW")]
    public static partial nint SetWindowLongPtr(nint hWnd, int nIndex, nint dwNewLong);

    [LibraryImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    public static partial bool RegisterHotKey(nint hWnd, int id, uint fsModifiers, uint vk);

    [LibraryImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    public static partial bool UnregisterHotKey(nint hWnd, int id);

    [LibraryImport("user32.dll")]
    private static partial uint SendInput(uint cInputs, Input* pInputs, int cbSize);

    [LibraryImport("comctl32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool SetWindowSubclass(
        nint hWnd,
        delegate* unmanaged[Stdcall]<nint, uint, nuint, nint, nuint, nuint, nint> pfnSubclass,
        nuint uIdSubclass,
        nuint dwRefData);

    [LibraryImport("comctl32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool RemoveWindowSubclass(
        nint hWnd,
        delegate* unmanaged[Stdcall]<nint, uint, nuint, nint, nuint, nuint, nint> pfnSubclass,
        nuint uIdSubclass);

    [LibraryImport("comctl32.dll")]
    private static partial nint DefSubclassProc(nint hWnd, uint uMsg, nuint wParam, nint lParam);

    [LibraryImport("shell32.dll", EntryPoint = "Shell_NotifyIconW")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool ShellNotifyIcon(uint dwMessage, NotifyIconDataW* lpData);

    [LibraryImport("user32.dll", EntryPoint = "LoadIconW")]
    private static partial nint LoadIcon(nint hInstance, nint lpIconName);

    [LibraryImport("user32.dll", EntryPoint = "LoadImageW", StringMarshalling = StringMarshalling.Utf16)]
    private static partial nint LoadImage(nint hInst, string name, uint type, int cx, int cy, uint fuLoad);

    [LibraryImport("user32.dll")]
    private static partial int GetSystemMetrics(int nIndex);

    [LibraryImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool DestroyIcon(nint hIcon);

    [LibraryImport("user32.dll", EntryPoint = "PostMessageW")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool PostMessage(nint hWnd, uint msg, nuint wParam, nint lParam);

    [LibraryImport("user32.dll")]
    private static partial nint CreatePopupMenu();

    [LibraryImport("user32.dll", EntryPoint = "AppendMenuW", StringMarshalling = StringMarshalling.Utf16)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool AppendMenu(nint hMenu, uint uFlags, nuint uIDNewItem, string? lpNewItem);

    [LibraryImport("user32.dll")]
    private static partial uint TrackPopupMenu(
        nint hMenu,
        uint uFlags,
        int x,
        int y,
        int nReserved,
        nint hWnd,
        nint prcRect);

    [LibraryImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool DestroyMenu(nint hMenu);

    [LibraryImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool GetCursorPos(out Point lpPoint);

    [LibraryImport("user32.dll")]
    private static partial nint MonitorFromPoint(Point pt, uint dwFlags);

    [LibraryImport("user32.dll", EntryPoint = "GetMonitorInfoW")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool GetMonitorInfo(nint hMonitor, ref MonitorInfo lpmi);

    [LibraryImport("shcore.dll")]
    private static partial int GetDpiForMonitor(nint hMonitor, int dpiType, out uint dpiX, out uint dpiY);

    [LibraryImport("dwmapi.dll")]
    private static partial int DwmSetWindowAttribute(nint hWnd, int dwAttribute, void* pvAttribute, int cbAttribute);

    [LibraryImport("user32.dll")]
    private static partial uint GetWindowThreadProcessId(nint hWnd, out uint lpdwProcessId);

    [LibraryImport("kernel32.dll")]
    private static partial nint OpenProcess(uint dwDesiredAccess, [MarshalAs(UnmanagedType.Bool)] bool bInheritHandle, uint dwProcessId);

    [LibraryImport("kernel32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool CloseHandle(nint hObject);

    [LibraryImport("kernel32.dll", EntryPoint = "QueryFullProcessImageNameW")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool QueryFullProcessImageName(nint hProcess, uint dwFlags, char* lpExeName, ref uint lpdwSize);

    [LibraryImport("user32.dll", EntryPoint = "GetWindowTextW")]
    private static partial int GetWindowText(nint hWnd, char* lpString, int nMaxCount);

    [LibraryImport("shell32.dll", StringMarshalling = StringMarshalling.Utf16)]
    private static partial int SHParseDisplayName(string pszName, nint pbc, out nint ppidl, uint sfgaoIn, out uint psfgaoOut);

    [LibraryImport("shell32.dll")]
    private static partial int SHOpenFolderAndSelectItems(nint pidlFolder, uint cidl, nint apidl, uint dwFlags);

    [LibraryImport("ole32.dll")]
    private static partial void CoTaskMemFree(nint pv);

    public static (PixelRect MonitorBounds, double DpiScale) GetActiveDisplayMetrics(nint fallbackHwnd)
    {
        if (!GetCursorPos(out var pt))
        {
            pt = default;
        }

        var monitor = MonitorFromPoint(pt, MonitorDefaultToNearest);
        if (monitor != 0)
        {
            var info = new MonitorInfo { cbSize = (uint)sizeof(MonitorInfo) };
            if (GetMonitorInfo(monitor, ref info))
            {
                var bounds = new PixelRect(
                    X: info.rcMonitor.Left,
                    Y: info.rcMonitor.Top,
                    Width: info.rcMonitor.Right - info.rcMonitor.Left,
                    Height: info.rcMonitor.Bottom - info.rcMonitor.Top);

                double scale = 1.0;
                if (GetDpiForMonitor(monitor, MdtEffectiveDpi, out var dpiX, out _) == 0 && dpiX > 0)
                {
                    scale = dpiX / 96.0;
                }
                else
                {
                    var winDpi = GetDpiForWindow(fallbackHwnd);
                    if (winDpi > 0)
                    {
                        scale = winDpi / 96.0;
                    }
                }

                return (bounds, scale);
            }
        }

        var fallbackDpi = GetDpiForWindow(fallbackHwnd);
        var fallbackScale = fallbackDpi > 0 ? fallbackDpi / 96.0 : 1.0;
        return (new PixelRect(0, 0, 1920, 1080), fallbackScale);
    }

    public static void ApplyWindowsBlurBackdrop(nint hWnd, bool isDark)
    {
        var darkValue = isDark ? 1 : 0;
        _ = DwmSetWindowAttribute(hWnd, DwmwaUseImmersiveDarkMode, &darkValue, sizeof(int));

        if (SupportsWindows11Blur)
        {
            var backdrop = DwmsbtTransientWindow;
            _ = DwmSetWindowAttribute(hWnd, DwmwaSystemBackdropType, &backdrop, sizeof(int));
        }
    }

    public static string? GetWindowAppName(nint hWnd)
    {
        if (hWnd == 0 || !IsWindow(hWnd))
        {
            return null;
        }

        _ = GetWindowThreadProcessId(hWnd, out var pid);
        if (pid != 0)
        {
            var process = OpenProcess(ProcessQueryLimitedInformation, false, pid);
            if (process != 0)
            {
                try
                {
                    var buffer = stackalloc char[512];
                    uint size = 512;
                    if (QueryFullProcessImageName(process, 0, buffer, ref size) && size > 0)
                    {
                        var path = new string(buffer, 0, (int)size);
                        var name = Path.GetFileNameWithoutExtension(path);
                        if (!string.IsNullOrWhiteSpace(name))
                        {
                            return name;
                        }
                    }
                }
                finally
                {
                    CloseHandle(process);
                }
            }
        }

        var titleBuf = stackalloc char[256];
        var len = GetWindowText(hWnd, titleBuf, 256);
        if (len > 0)
        {
            var title = new string(titleBuf, 0, len).Trim();
            if (!string.IsNullOrWhiteSpace(title))
            {
                return title;
            }
        }

        return null;
    }

    public static void OpenShellTarget(string target)
    {
        if (string.IsNullOrWhiteSpace(target))
        {
            return;
        }

        try
        {
            Process.Start(new ProcessStartInfo(target) { UseShellExecute = true });
        }
        catch
        {
            // Ignore shell launch errors for invalid/missing targets.
        }
    }

    /// <summary>
    /// Opens Windows Explorer with <paramref name="fullPath"/> selected without executing it.
    /// </summary>
    public static void RevealFileInExplorer(string fullPath)
    {
        if (string.IsNullOrWhiteSpace(fullPath))
        {
            return;
        }

        nint pidl = 0;
        try
        {
            var normalized = Path.GetFullPath(fullPath);
            if (SHParseDisplayName(normalized, 0, out pidl, 0, out _) == 0 && pidl != 0)
            {
                _ = SHOpenFolderAndSelectItems(pidl, 0, 0, 0);
            }
        }
        catch
        {
            // Ignore invalid or inaccessible paths.
        }
        finally
        {
            if (pidl != 0)
            {
                CoTaskMemFree(pidl);
            }
        }
    }

    public static void ApplyToolWindowStyle(nint hWnd)
    {
        var exStyle = GetWindowLongPtr(hWnd, GwlExStyle);
        SetWindowLongPtr(hWnd, GwlExStyle, exStyle | WsExToolWindow);
    }

    public static bool InstallWindowMessageHook(nint hWnd, Func<uint, nuint, nint, bool> handler)
    {
        SubclassHandlers[hWnd] = handler;
        return SetWindowSubclass(hWnd, &WindowSubclassProc, SubclassId, 0);
    }

    public static void RemoveWindowMessageHook(nint hWnd)
    {
        SubclassHandlers.TryRemove(hWnd, out _);
        RemoveWindowSubclass(hWnd, &WindowSubclassProc, SubclassId);
    }

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvStdcall)])]
    private static nint WindowSubclassProc(
        nint hWnd,
        uint uMsg,
        nuint wParam,
        nint lParam,
        nuint uIdSubclass,
        nuint dwRefData)
    {
        if (SubclassHandlers.TryGetValue(hWnd, out var handler) && handler(uMsg, wParam, lParam))
        {
            return 0;
        }
        return DefSubclassProc(hWnd, uMsg, wParam, lParam);
    }

    public static string? ResolveTrayIconPath()
    {
        var candidate = Path.Combine(AppContext.BaseDirectory, "Assets", "Icons", "crosspaste.ico");
        return File.Exists(candidate) ? candidate : null;
    }

    public static bool AddTrayIcon(nint hWnd, uint id, string tooltip)
    {
        var data = CreateNotifyIconData(hWnd, id, tooltip, includeIcon: true);
        return ShellNotifyIcon(NimAdd, &data);
    }

    public static bool UpdateTrayIconTooltip(nint hWnd, uint id, string tooltip)
    {
        var data = CreateNotifyIconData(hWnd, id, tooltip, includeIcon: false);
        data.uFlags = NifTip;
        return ShellNotifyIcon(NimModify, &data);
    }

    public static void RemoveTrayIcon(nint hWnd, uint id)
    {
        var data = new NotifyIconDataW
        {
            cbSize = (uint)sizeof(NotifyIconDataW),
            hWnd = hWnd,
            uID = id
        };
        ShellNotifyIcon(NimDelete, &data);
        DestroyOwnedTrayIcon();
    }

    public static uint ShowTrayContextMenu(
        nint hWnd,
        string openLabel,
        string syncStatusLabel,
        string quitLabel,
        uint openCmdId,
        uint quitCmdId)
    {
        var menu = CreatePopupMenu();
        if (menu == 0)
        {
            return 0;
        }

        try
        {
            AppendMenu(menu, MfString, openCmdId, openLabel);
            AppendMenu(menu, MfString | MfGrayed, 0, syncStatusLabel);
            AppendMenu(menu, MfSeparator, 0, null);
            AppendMenu(menu, MfString, quitCmdId, quitLabel);

            GetCursorPos(out var pt);
            SetForegroundWindow(hWnd);
            var cmd = TrackPopupMenu(menu, TpmReturnCmd | TpmRightButton, pt.X, pt.Y, 0, hWnd, 0);
            PostMessage(hWnd, WmNull, 0, 0);
            return cmd;
        }
        finally
        {
            DestroyMenu(menu);
        }
    }

    public static bool SendCtrlV()
    {
        var inputs = stackalloc Input[4];

        inputs[0] = CreateKeyInput(VkControl, keyUp: false);
        inputs[1] = CreateKeyInput((ushort)VkV, keyUp: false);
        inputs[2] = CreateKeyInput((ushort)VkV, keyUp: true);
        inputs[3] = CreateKeyInput(VkControl, keyUp: true);

        return SendInput(4, inputs, sizeof(Input)) == 4;
    }

    private static Input CreateKeyInput(ushort vk, bool keyUp)
    {
        var input = new Input { type = InputKeyboard };
        input.u.ki = new KeybdInput
        {
            wVk = vk,
            wScan = 0,
            dwFlags = keyUp ? KeyeventfKeyup : 0,
            time = 0,
            dwExtraInfo = 0
        };
        return input;
    }

    private static nint LoadTrayIcon()
    {
        DestroyOwnedTrayIcon();

        var iconPath = ResolveTrayIconPath();
        if (iconPath is not null)
        {
            var cx = GetSystemMetrics(SmCxSmIcon);
            var cy = GetSystemMetrics(SmCySmIcon);
            var loaded = LoadImage(0, iconPath, ImageIcon, cx > 0 ? cx : 16, cy > 0 ? cy : 16, LrLoadFromFile);
            if (loaded != 0)
            {
                _ownedTrayIcon = loaded;
                return loaded;
            }
        }

        return LoadIcon(0, IdiApplication);
    }

    private static void DestroyOwnedTrayIcon()
    {
        if (_ownedTrayIcon != 0)
        {
            DestroyIcon(_ownedTrayIcon);
            _ownedTrayIcon = 0;
        }
    }

    private static NotifyIconDataW CreateNotifyIconData(nint hWnd, uint id, string tooltip, bool includeIcon)
    {
        var data = new NotifyIconDataW
        {
            cbSize = (uint)sizeof(NotifyIconDataW),
            hWnd = hWnd,
            uID = id,
            uFlags = includeIcon ? (NifMessage | NifIcon | NifTip) : NifTip,
            uCallbackMessage = WmTrayIcon,
            hIcon = includeIcon ? LoadTrayIcon() : 0
        };

        var span = tooltip.AsSpan();
        var maxLen = Math.Min(span.Length, 127);
        for (var i = 0; i < maxLen; i++)
        {
            data.szTip[i] = span[i];
        }
        data.szTip[maxLen] = '\0';
        return data;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct Point
    {
        public int X;
        public int Y;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct Rect
    {
        public int Left;
        public int Top;
        public int Right;
        public int Bottom;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct MonitorInfo
    {
        public uint cbSize;
        public Rect rcMonitor;
        public Rect rcWork;
        public uint dwFlags;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct Input
    {
        public uint type;
        public InputUnion u;
    }

    [StructLayout(LayoutKind.Explicit)]
    private struct InputUnion
    {
        [FieldOffset(0)] public MouseInput mi;
        [FieldOffset(0)] public KeybdInput ki;
        [FieldOffset(0)] public HardwareInput hi;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct MouseInput
    {
        public int dx;
        public int dy;
        public uint mouseData;
        public uint dwFlags;
        public uint time;
        public nuint dwExtraInfo;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct KeybdInput
    {
        public ushort wVk;
        public ushort wScan;
        public uint dwFlags;
        public uint time;
        public nuint dwExtraInfo;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct HardwareInput
    {
        public uint uMsg;
        public ushort wParamL;
        public ushort wParamH;
    }

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    private struct NotifyIconDataW
    {
        public uint cbSize;
        public nint hWnd;
        public uint uID;
        public uint uFlags;
        public uint uCallbackMessage;
        public nint hIcon;
        public fixed char szTip[128];
        public uint dwState;
        public uint dwStateMask;
        public fixed char szInfo[256];
        public uint uTimeoutOrVersion;
        public fixed char szInfoTitle[64];
        public uint dwInfoFlags;
        public Guid guidItem;
        public nint hBalloonIcon;
    }
}

internal sealed class WindowsPasteKeystrokeDispatcher : IPasteKeystrokeDispatcher
{
    public bool SendCtrlV() => Win32Interop.SendCtrlV();
}
