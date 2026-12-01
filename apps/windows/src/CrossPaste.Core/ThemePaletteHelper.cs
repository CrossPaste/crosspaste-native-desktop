using CrossPaste.FFI;

namespace CrossPaste.Core;

/// <summary>
/// Resolves shared Rust <see cref="ThemePalette"/> tokens and paste-type colors for Windows UI,
/// matching Kotlin <c>CrossPasteColor.kt</c>, <c>AppUIColors.kt</c>, and <c>PasteTypeColors.kt</c>.
/// </summary>
public static class ThemePaletteHelper
{
    public static ThemePalette Resolve(ThemeMode mode, bool isSystemDark)
    {
        try
        {
            return CrosspasteFfiMethods.ResolveThemePalette(mode, isSystemDark);
        }
        catch (Exception ex) when (
            ex is DllNotFoundException
            || (ex is TypeInitializationException tie
                && tie.InnerException is DllNotFoundException or EntryPointNotFoundException))
        {
            var isDark = ResolveIsDark(mode, isSystemDark);
            return CreateFallbackPalette(isDark);
        }
    }

    public static bool ResolveIsDark(ThemeMode mode, bool isSystemDark) => mode switch
    {
        ThemeMode.Light => false,
        ThemeMode.Dark => true,
        _ => isSystemDark,
    };

    /// <summary>
    /// Microsoft's recommended luminance heuristic for Windows <c>UISettings.GetColorValue(UIColorType.Foreground)</c>:
    /// a light foreground color indicates the OS is currently in Dark mode.
    /// </summary>
    public static bool IsLightForegroundRgb(byte r, byte g, byte b) =>
        (5 * g + 2 * r + b) > (8 * 128);

    /// <summary>
    /// Interprets Windows registry <c>HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize\AppsUseLightTheme</c>:
    /// <c>0</c> means Dark mode, non-zero means Light mode, <c>null</c> means unknown.
    /// </summary>
    public static bool? IsAppsUseLightThemeDark(int? appsUseLightTheme) =>
        appsUseLightTheme.HasValue ? appsUseLightTheme.Value == 0 : null;

    public static uint HeaderBackgroundArgb(ThemePalette palette, PasteKind kind) => kind switch
    {
        PasteKind.Color => palette.PasteTypeSideBar.Color,
        PasteKind.File => palette.PasteTypeSideBar.File,
        PasteKind.Html => palette.PasteTypeSideBar.Html,
        PasteKind.Image => palette.PasteTypeSideBar.Image,
        PasteKind.Rtf => palette.PasteTypeSideBar.Rtf,
        PasteKind.Text => palette.PasteTypeSideBar.Text,
        PasteKind.Url => palette.PasteTypeSideBar.Url,
        _ => palette.IsDark ? 0xFF4A_5568u : 0xFFE2_E8F0u,
    };

    public static IconColorPair DefaultTypeIconColors(ThemePalette palette, PasteKind kind) => kind switch
    {
        PasteKind.Image => palette.PasteTypeIcons.Image,
        PasteKind.File => palette.PasteTypeIcons.File,
        PasteKind.Url => palette.PasteTypeIcons.Url,
        PasteKind.Color => palette.PasteTypeIcons.Color,
        PasteKind.Html => palette.PasteTypeIcons.Html,
        PasteKind.Rtf => palette.PasteTypeIcons.Rtf,
        _ => palette.PasteTypeIcons.Text,
    };

    /// <summary>
    /// Managed fallback palette matching <c>crosspaste-ui-core::theme</c> for offline unit tests
    /// running without <c>crosspaste_ffi.dll</c>.
    /// </summary>
    public static ThemePalette CreateFallbackPalette(bool isDark)
    {
        var scheme = isDark
            ? new ThemeColorScheme(
                Primary: 0xFF9E_CAFFu, OnPrimary: 0xFF00_3258u,
                PrimaryContainer: 0xFF00_497Du, OnPrimaryContainer: 0xFFD1_E4FFu,
                Secondary: 0xFFBB_C7DBu, OnSecondary: 0xFF25_3140u,
                SecondaryContainer: 0xFF3B_4858u, OnSecondaryContainer: 0xFFD7_E3F7u,
                Tertiary: 0xFFD6_BEE4u, OnTertiary: 0xFF3B_2948u,
                TertiaryContainer: 0xFF52_3F5Fu, OnTertiaryContainer: 0xFFF2_DAFFu,
                Error: 0xFFFF_B4ABu, OnError: 0xFF69_0005u,
                ErrorContainer: 0xFF93_000Au, OnErrorContainer: 0xFFFF_DAD6u,
                Background: 0xFF1A_1C1Eu, OnBackground: 0xFFE2_E2E6u,
                Surface: 0xFF1A_1C1Eu, OnSurface: 0xFFE2_E2E6u,
                SurfaceVariant: 0xFF43_474Eu, OnSurfaceVariant: 0xFFC3_C7CFu,
                Outline: 0xFF8D_9199u, OutlineVariant: 0xFF43_474Eu,
                Scrim: 0xFF00_0000u, InverseSurface: 0xFFE2_E2E6u,
                InverseOnSurface: 0xFF2F_3033u, InversePrimary: 0xFF00_61A4u,
                SurfaceDim: 0xFF12_1316u, SurfaceBright: 0xFF38_393Cu,
                SurfaceContainerLowest: 0xFF0C_0E11u, SurfaceContainerLow: 0xFF1A_1C1Eu,
                SurfaceContainer: 0xFF1E_2022u, SurfaceContainerHigh: 0xFF28_2A2Du,
                SurfaceContainerHighest: 0xFF33_3538u)
            : new ThemeColorScheme(
                Primary: 0xFF00_61A4u, OnPrimary: 0xFFFF_FFFFu,
                PrimaryContainer: 0xFFD1_E4FFu, OnPrimaryContainer: 0xFF00_1D36u,
                Secondary: 0xFF53_5F70u, OnSecondary: 0xFFFF_FFFFu,
                SecondaryContainer: 0xFFD7_E3F7u, OnSecondaryContainer: 0xFF10_1C2Bu,
                Tertiary: 0xFF6B_5778u, OnTertiary: 0xFFFF_FFFFu,
                TertiaryContainer: 0xFFF2_DAFFu, OnTertiaryContainer: 0xFF25_1431u,
                Error: 0xFFBA_1A1Au, OnError: 0xFFFF_FFFFu,
                ErrorContainer: 0xFFFF_DAD6u, OnErrorContainer: 0xFF41_0002u,
                Background: 0xFFFD_FCFFu, OnBackground: 0xFF1A_1C1Eu,
                Surface: 0xFFFD_FCFFu, OnSurface: 0xFF1A_1C1Eu,
                SurfaceVariant: 0xFFDF_E2EBu, OnSurfaceVariant: 0xFF43_474Eu,
                Outline: 0xFF73_777Fu, OutlineVariant: 0xFFC3_C7CFu,
                Scrim: 0xFF00_0000u, InverseSurface: 0xFF2F_3033u,
                InverseOnSurface: 0xFFF1_F0F4u, InversePrimary: 0xFF9E_CAFFu,
                SurfaceDim: 0xFFDD_D9E0u, SurfaceBright: 0xFFFD_FCFFu,
                SurfaceContainerLowest: 0xFFFF_FFFFu, SurfaceContainerLow: 0xFFF7_F5FAu,
                SurfaceContainer: 0xFFF1_EFF4u, SurfaceContainerHigh: 0xFFEB_E9EEu,
                SurfaceContainerHighest: 0xFFE5_E3E8u);

        var ui = isDark
            ? new AppUiColors(
                AppBackground: 0xFF18_1A1Du, ContentBackground: 0xFF1E_2024u,
                SectionCardBackground: 0xFF25_282Cu, SidebarBackground: 0xFF1A_1C1Eu,
                SectionCardBorder: 0xFF3A_3D42u, SectionTitleColor: 0xFF9E_A3ABu,
                GeneralBackground: 0xFF20_2225u, LightBorderColor: 0xFF3E_4147u,
                ImportantColor: 0xFF57_8FCAu, MenuBackground: 0xFF28_2A2Du,
                PasteBackground: 0xFF24_262Au, PasteShimmerColor: 0xFF33_3538u,
                SelectedMenuBackground: 0xFF33_3B46u, TopBackground: 0xFF2C_2E33u)
            : new AppUiColors(
                AppBackground: 0xFFF5_F6F8u, ContentBackground: 0xFFFF_FFFFu,
                SectionCardBackground: 0xFFFF_FFFFu, SidebarBackground: 0xFFF3_F4F6u,
                SectionCardBorder: 0xFFE2_E4E8u, SectionTitleColor: 0xFF6B_7280u,
                GeneralBackground: 0xFFF2_F3F5u, LightBorderColor: 0xFFD9_DCE1u,
                ImportantColor: 0xFF00_61A4u, MenuBackground: 0xFFFF_FFFFu,
                PasteBackground: 0xFFFF_FFFFu, PasteShimmerColor: 0xFFE5_E7EBu,
                SelectedMenuBackground: 0xFFE3_EEFCu, TopBackground: 0xFFF6_F7F9u);

        var sideBar = isDark
            ? new PasteTypeColorSet(
                Color: 0xFFF9_656Bu, File: 0xFFE3_B220u, Html: 0xFF71_58C4u,
                Image: 0xFF00_5F53u, Rtf: 0xFFE3_6A6Au, Text: 0xFF2C_5F9Au, Url: 0xFF23_6952u)
            : new PasteTypeColorSet(
                Color: 0xFFFF_E1E3u, File: 0xFFFB_EF92u, Html: 0xFFEF_D6FFu,
                Image: 0xFF9F_DB91u, Rtf: 0xFFFF_D6C9u, Text: 0xFFB6_DCF4u, Url: 0xFFB2_DAA8u);

        var sideIcon = new PasteTypeColorSet(
            Color: 0xFFFF_ABAEu, File: 0xFFFD_DB72u, Html: 0xFFC6_8EFDu,
            Image: 0xFF40_A578u, Rtf: 0xFFFF_9B9Bu, Text: 0xFF57_8FCAu, Url: 0xFF67_AE6Eu);

        var neutralPair = new IconColorPair(BgColor: ui.TopBackground, Color: scheme.Primary);
        var semantic = new SemanticColorGroup(scheme.Primary, scheme.OnPrimary, scheme.PrimaryContainer, scheme.OnPrimaryContainer, scheme.Surface);
        var warning = isDark
            ? new SemanticColorGroup(
                Color: 0xFFFB_BF24u,
                OnColor: 0xFF78_350Fu,
                Container: 0xFF78_350Fu,
                OnContainer: 0xFFFE_F3C7u,
                Surface: 0xFF45_1A03u)
            : new SemanticColorGroup(
                Color: 0xFFD9_7706u,
                OnColor: 0xFFFF_FFFFu,
                Container: 0xFFFE_F3C7u,
                OnContainer: 0xFF78_350Fu,
                Surface: 0xFFFF_FBEBu);

        return new ThemePalette(
            IsDark: isDark,
            Scheme: scheme,
            Ui: ui,
            Success: semantic,
            Info: semantic,
            Neutral: semantic,
            Warning: warning,
            IconColors: new IconColorSet(
                neutralPair, neutralPair, neutralPair, neutralPair, neutralPair,
                neutralPair, neutralPair, neutralPair, neutralPair, neutralPair),
            PasteTypeIcons: new PasteTypeIconColorSet(
                Text: new IconColorPair(BgColor: sideBar.Text, Color: sideIcon.Text),
                Image: new IconColorPair(BgColor: sideBar.Image, Color: sideIcon.Image),
                File: new IconColorPair(BgColor: sideBar.File, Color: sideIcon.File),
                Url: new IconColorPair(BgColor: sideBar.Url, Color: sideIcon.Url),
                Color: new IconColorPair(BgColor: sideBar.Color, Color: sideIcon.Color),
                Html: new IconColorPair(BgColor: sideBar.Html, Color: sideIcon.Html),
                Rtf: new IconColorPair(BgColor: sideBar.Rtf, Color: sideIcon.Rtf)),
            PasteTypeSideBar: sideBar,
            PasteTypeSideIcon: sideIcon,
            BrandGradient: new BrandGradient(0xFF4F_9CF9u, 0xFF3B_82F6u, 0xFF25_63EBu),
            MutedText: isDark ? 0xFF9C_A3AFu : 0xFF6B_7280u);
    }
}

/// <summary>
/// Tracks live OS dark-mode queries separately from the last-notified state so a synchronous
/// <see cref="QueryIsSystemDark"/> read before a queued <see cref="Refresh"/> never swallows
/// <see cref="SystemThemeChanged"/> for other subscribers.
/// </summary>
public sealed class SystemThemeTracker
{
    private readonly Func<bool> _queryLiveIsSystemDark;
    private bool _lastNotifiedIsSystemDark;

    public SystemThemeTracker(Func<bool> queryLiveIsSystemDark)
    {
        _queryLiveIsSystemDark = queryLiveIsSystemDark;
        _lastNotifiedIsSystemDark = _queryLiveIsSystemDark();
    }

    public event Action<bool>? SystemThemeChanged;

    public bool LastNotifiedIsSystemDark => _lastNotifiedIsSystemDark;

    /// <summary>
    /// Returns the live OS dark-mode state without modifying the last-notified baseline.
    /// </summary>
    public bool QueryIsSystemDark() => _queryLiveIsSystemDark();

    /// <summary>
    /// Re-queries the live OS dark-mode state and notifies subscribers iff it differs from the
    /// last published value.
    /// </summary>
    public bool Refresh()
    {
        var next = _queryLiveIsSystemDark();
        if (next == _lastNotifiedIsSystemDark)
        {
            return false;
        }

        _lastNotifiedIsSystemDark = next;
        SystemThemeChanged?.Invoke(next);
        return true;
    }
}
