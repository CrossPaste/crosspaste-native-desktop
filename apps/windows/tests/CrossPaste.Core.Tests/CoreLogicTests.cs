using System.Collections.Concurrent;
using CrossPaste.FFI;
using Xunit;

namespace CrossPaste.Core.Tests;

internal sealed class ManualUiDispatcher : IUiDispatcher
{
    private readonly ConcurrentQueue<Action> _queue = new();

    public int PendingCount => _queue.Count;

    public bool TryEnqueue(Action action)
    {
        _queue.Enqueue(action);
        return true;
    }

    public int DrainAll()
    {
        var count = 0;
        while (_queue.TryDequeue(out var action))
        {
            action();
            count++;
        }
        return count;
    }
}

internal sealed class FakeSubscriptionHandle : ISubscriptionHandle
{
    public List<HistoryQuery> Queries { get; } = new();
    public bool Cancelled { get; private set; }

    public void Cancel() => Cancelled = true;
    public bool IsCancelled() => Cancelled;
    public void SetQuery(HistoryQuery query) => Queries.Add(query);
}

internal sealed class FakeLocaleSubscriptionHandle : ILocaleSubscriptionHandle
{
    public bool Cancelled { get; private set; }
    public void Cancel() => Cancelled = true;
    public bool IsCancelled() => Cancelled;
}

internal sealed class FakeSettingsSubscriptionHandle : ISettingsSubscriptionHandle
{
    public bool Cancelled { get; private set; }
    public void Cancel() => Cancelled = true;
}

internal sealed class FakeHost : ICrossPasteHost
{
    public string InstanceId { get; set; } = "win-proto-instance-001";
    public string Version { get; set; } = "3.0.0";
    public uint WindowHeight { get; set; } = 332;
    public SyncStatus CurrentSyncStatus { get; set; } = new SyncStatus.Running(Port: 14567);
    public bool Running { get; set; } = true;
    public int ShutdownCount { get; private set; }
    public int DisposeCount { get; private set; }

    public List<PasteTagViewModel> StoredTags { get; } = new();
    public Dictionary<long, HashSet<long>> PasteTags { get; } = new();
    public List<ConnectedDeviceViewModel> ConnectedDevices { get; } = new();
    public List<long> DeletedPasteIds { get; } = new();
    public List<long> CancelledCutIds { get; } = new();

    public LocaleSnapshot ActiveLocale { get; set; } = new("en", "en", "English", LayoutDirection.LeftToRight, 1);
    public LocaleInfo[] Locales { get; set; } =
    [
        new LocaleInfo("en", "en", "English", LayoutDirection.LeftToRight),
        new LocaleInfo("zh", "zh", "中文", LayoutDirection.LeftToRight),
        new LocaleInfo("fa", "fa", "فارسی", LayoutDirection.RightToLeft),
    ];

    public HistoryListener? LastListener { get; private set; }
    public LocaleListener? LastLocaleListener { get; private set; }
    public SettingsListener? LastSettingsListener { get; private set; }
    public FakeSubscriptionHandle? LastSubscription { get; private set; }
    public Func<HistoryQuery, HistorySnapshot>? OnQueryPage { get; set; }
    public Func<long, PasteWriteMode, PasteWriteOutcome>? OnPasteSelected { get; set; }

    public string AppInstanceId() => InstanceId;
    public string AppVersion() => Version;
    public SyncStatus SyncStatus() => CurrentSyncStatus;
    public bool IsRunning() => Running;
    public uint SearchWindowHeight() => WindowHeight;

    public HistorySnapshot QueryHistoryPage(HistoryQuery query)
    {
        if (OnQueryPage is not null)
        {
            return OnQueryPage(query);
        }
        return new HistorySnapshot(1, query.Generation, Array.Empty<PasteCardViewModel>(), null, false);
    }

    public ISubscriptionHandle SubscribeHistory(HistoryQuery initialQuery, HistoryListener listener)
    {
        LastListener = listener;
        var handle = new FakeSubscriptionHandle();
        handle.Queries.Add(initialQuery);
        LastSubscription = handle;
        return handle;
    }

    public RelativeTime[] FormatRelativeTimes(long[] timestampsMs) =>
        timestampsMs.Select(_ => new RelativeTime(1, RelativeTimeUnit.Now, "Just now")).ToArray();

    public PasteDetailViewModel GetPasteDetail(long pasteId) => new(
        Id: pasteId,
        CreatedAtMs: 1000,
        Kind: PasteKind.Text,
        Title: null,
        SourceApp: "Notepad",
        SourceIconPath: null,
        FullText: $"Full text {pasteId}",
        Html: null,
        Rtf: null,
        Url: null,
        UrlTitle: null,
        ColorArgb: null,
        ImagePath: null,
        ImageWidth: null,
        ImageHeight: null,
        FilePaths: Array.Empty<string>(),
        SizeBytes: 12,
        Favorite: false,
        IsRemote: false,
        TagIds: Array.Empty<long>());

    public void UpdatePasteTitle(long pasteId, string title) { }
    public void DeletePaste(long pasteId) => DeletedPasteIds.Add(pasteId);

    public PasteWriteOutcome CopyPaste(long pasteId, PasteWriteMode mode, bool updateCreateTime) =>
        new(pasteId, WrittenToClipboard: true, ReadyToPaste: false);

    public PasteWriteOutcome PasteSelected(long pasteId, PasteWriteMode mode)
    {
        if (OnPasteSelected is not null)
        {
            return OnPasteSelected(pasteId, mode);
        }
        return new PasteWriteOutcome(pasteId, WrittenToClipboard: true, ReadyToPaste: true);
    }

    public PasteWriteOutcome CutPaste(long pasteId, long undoDelayMs) =>
        new(pasteId, WrittenToClipboard: true, ReadyToPaste: false);

    public void CancelCut(long pasteId) => CancelledCutIds.Add(pasteId);

    public PasteTagViewModel[] ListTags() => StoredTags.ToArray();

    public PasteTagViewModel CreateTag(string name, long color)
    {
        var nextId = StoredTags.Count == 0 ? 1L : StoredTags.Max(t => t.Id) + 1;
        var nextOrder = StoredTags.Count == 0 ? 1L : StoredTags.Max(t => t.SortOrder) + 1;
        var tag = new PasteTagViewModel(nextId, name, color, nextOrder);
        StoredTags.Add(tag);
        return tag;
    }

    public void RenameTag(long tagId, string name)
    {
        var idx = StoredTags.FindIndex(t => t.Id == tagId);
        if (idx >= 0)
        {
            StoredTags[idx] = StoredTags[idx] with { Name = name };
        }
    }

    public void UpdateTagColor(long tagId, long color)
    {
        var idx = StoredTags.FindIndex(t => t.Id == tagId);
        if (idx >= 0)
        {
            StoredTags[idx] = StoredTags[idx] with { Color = color };
        }
    }

    public void DeleteTag(long tagId) => StoredTags.RemoveAll(t => t.Id == tagId);

    public void ReorderTags(long[] orderedIds)
    {
        var byId = StoredTags.ToDictionary(t => t.Id);
        StoredTags.Clear();
        for (var i = 0; i < orderedIds.Length; i++)
        {
            if (byId.TryGetValue(orderedIds[i], out var tag))
            {
                StoredTags.Add(tag with { SortOrder = i + 1 });
            }
        }
    }

    public long[] GetPasteTags(long pasteId) =>
        PasteTags.TryGetValue(pasteId, out var set) ? set.ToArray() : Array.Empty<long>();

    public long[] TogglePasteTag(long pasteId, long tagId)
    {
        if (!PasteTags.TryGetValue(pasteId, out var set))
        {
            set = new HashSet<long>();
            PasteTags[pasteId] = set;
        }
        if (!set.Remove(tagId))
        {
            set.Add(tagId);
        }
        return set.ToArray();
    }

    public ConnectedDeviceViewModel[] ListConnectedDevices() => ConnectedDevices.ToArray();
    public void SyncPasteToDevice(long pasteId, string targetAppInstanceId) { }

    public LocaleSnapshot CurrentLocale() => ActiveLocale;

    public LocaleSnapshot SetLocale(string locale)
    {
        var matched = Locales.First(l => l.Code == locale || l.LegacyCode == locale);
        ActiveLocale = new LocaleSnapshot(matched.Code, matched.LegacyCode, matched.DisplayName, matched.LayoutDirection, ActiveLocale.Revision + 1);
        return ActiveLocale;
    }

    public LocaleInfo[] SupportedLocales() => Locales;
    public string Translate(string key, TextArg[] args) => $"{ActiveLocale.Locale}:{key}";

    public ILocaleSubscriptionHandle SubscribeLocale(LocaleListener listener)
    {
        LastLocaleListener = listener;
        return new FakeLocaleSubscriptionHandle();
    }

    public SettingsSnapshot CurrentSettings() => new(
        Revision: 1,
        AppVersion: Version,
        LanguageCode: ActiveLocale.Locale,
        Font: string.Empty,
        ThemeMode: ThemeMode.System,
        EnableAutoStartUp: false,
        EnableDebugMode: false,
        SearchWindowHeight: WindowHeight,
        ShowDockIcon: true,
        ShowPastePanelButton: false,
        PastePanelButtonSize: PastePanelButtonSize.Normal,
        EnablePasteboardListening: true,
        PastePrimaryTypeOnly: false,
        EnableUrlPreview: true,
        EnableSoundEffect: false,
        SourceExclusions: Array.Empty<string>(),
        SourceExclusionPatterns: Array.Empty<string>(),
        MaxNonFilePasteSizeMib: 10,
        MaxBackupFileSizeMib: 50,
        LargeFileDestinationPath: string.Empty,
        Port: 14567,
        EnableDiscovery: true,
        EnableEncryptSync: true,
        EnableClipboardRelay: true,
        EnableAutoPastePull: true,
        EnableAutoPullWriteClipboard: false,
        EnableRemoteShowPairingCode: true,
        EnableSyncText: true,
        EnableSyncUrl: true,
        EnableSyncHtml: true,
        EnableSyncRtf: true,
        EnableSyncImage: true,
        EnableSyncFile: true,
        EnableSyncColor: true,
        EnabledSyncFileSizeLimit: true,
        MaxSyncFileSizeMib: 50,
        UseDefaultStoragePath: true,
        StoragePath: string.Empty,
        EffectiveStoragePath: string.Empty,
        EnableExpirationCleanup: false,
        ImageCleanTimeIndex: 0,
        FileCleanTimeIndex: 0,
        EnableThresholdCleanup: false,
        MaxStorageMib: 1024,
        CleanupPercentage: 80,
        ShowTutorial: false,
        LastSeenChangelogVersion: Version);

    public ISettingsSubscriptionHandle SubscribeSettings(SettingsListener listener)
    {
        LastSettingsListener = listener;
        return new FakeSettingsSubscriptionHandle();
    }

    public void Shutdown()
    {
        ShutdownCount++;
        Running = false;
    }

    public void Dispose()
    {
        DisposeCount++;
    }
}

internal sealed class FakeKeystrokeDispatcher : IPasteKeystrokeDispatcher
{
    public bool ShouldSucceed { get; set; } = true;
    public int CtrlVCount { get; private set; }
    public bool SendCtrlV()
    {
        CtrlVCount++;
        return ShouldSucceed;
    }
}

public sealed class CoreLogicTests
{
    private static PasteCardViewModel MakeCard(long id, long createdAtMs, string preview) =>
        new(
            Id: id,
            CreatedAtMs: createdAtMs,
            Kind: PasteKind.Text,
            Preview: preview,
            Title: null,
            SourceApp: "Notepad",
            SourceIconPath: null,
            ThumbnailPath: null,
            ColorArgb: null,
            FileCount: null,
            CharCount: (uint)preview.Length,
            UrlTitle: null,
            UrlRaw: null,
            PrimaryFileName: null,
            PrimaryFilePath: null,
            ExternalFolderName: null,
            IsRefFiles: false,
            ImageWidth: null,
            ImageHeight: null,
            RichBackgroundArgb: null,
            RichPreviewHtml: null,
            RichPreviewRtf: null,
            SizeBytes: preview.Length,
            Favorite: false,
            IsRemote: false,
            IsLoading: false);

    [Fact]
    public void LaunchOptions_ParsesMinimizeFlag()
    {
        Assert.False(LaunchOptions.Parse(Array.Empty<string>()).StartMinimized);
        Assert.True(LaunchOptions.Parse(["--minimize"]).StartMinimized);
        Assert.True(LaunchOptions.Parse(["--MINIMIZE"]).StartMinimized);
    }

    [Fact]
    public void ColorFormatting_HandlesOpaqueAndTranslucentArgb()
    {
        Assert.Equal("#FF8000", ColorFormatting.ToHexString(unchecked((int)0xFFFF8000)));
        Assert.Equal("#80FF8000", ColorFormatting.ToHexString(unchecked((int)0x80FF8000)));
    }

    [Fact]
    public void SearchWindowMetrics_ComputesKotlinParityDimensionsAndBottomDockedRect()
    {
        var defaultMetrics = new SearchWindowMetrics();
        Assert.Equal(332.0, defaultMetrics.WindowHeight);
        Assert.Equal(252.0, defaultMetrics.CardSize);
        Assert.Equal(60.0, defaultMetrics.CardTitleHeight, precision: 4);
        Assert.Equal(192.0, defaultMetrics.CardContentHeight, precision: 4);

        Assert.Equal(250.0, SearchWindowMetrics.ClampHeight(100));
        Assert.Equal(420.0, SearchWindowMetrics.ClampHeight(900));

        // 150% DPI on secondary monitor starting at X=1920
        var rect = SearchWindowMetrics.BottomDockedPixelRect(
            new PixelRect(1920, 0, 2560, 1440),
            dpiScale: 1.5,
            searchWindowHeight: 332);
        Assert.Equal(1920, rect.X);
        Assert.Equal(2560, rect.Width);
        Assert.Equal(498, rect.Height);
        Assert.Equal(1440 - 498, rect.Y);

        var (wideSide, wideSearch) = SearchWindowMetrics.TopBarColumnWidths(2560);
        Assert.Equal(800.0, wideSearch);
        Assert.Equal(880.0, wideSide);

        var (midSide, midSearch) = SearchWindowMetrics.TopBarColumnWidths(1440);
        Assert.Equal(600.0, midSearch);
        Assert.Equal(420.0, midSide);

        var (narrowSide, narrowSearch) = SearchWindowMetrics.TopBarColumnWidths(1000);
        Assert.True(narrowSide >= 160.0);
        Assert.True(narrowSearch >= 240.0);
        Assert.Equal(1000.0, narrowSide * 2 + narrowSearch, precision: 4);
    }

    [Fact]
    public void TagChipPalette_FlattensPastelContainersOpaqueOverSurface()
    {
        var light = TagChipPalette.Resolve(0xFF00_7AFF, isDark: false, surfaceArgb: 0xFFFD_FCFFu);
        var dark = TagChipPalette.Resolve(0xFF00_7AFF, isDark: true, surfaceArgb: 0xFF1A_1C1Eu);

        // Container fills must be fully opaque (alpha == 0xFF)
        Assert.Equal(0xFFu, (light.ContainerArgb >> 24) & 0xFF);
        Assert.Equal(0xFFu, (light.SelectedContainerArgb >> 24) & 0xFF);
        Assert.Equal(0xFFu, (dark.ContainerArgb >> 24) & 0xFF);
        Assert.NotEqual(light.ContainerArgb, light.SelectedContainerArgb);
        Assert.Equal(0xE000_0000u, SearchWindowMetrics.BestTextColorArgb(0xFFFF_FFFFu));
        Assert.Equal(0xFFFF_FFFFu, SearchWindowMetrics.BestTextColorArgb(0xFF00_0000u));
    }

    [Fact]
    public void SearchWindowKeyRouter_MatchesKotlin5ZoneNavigationAndRtl()
    {
        // Tab order: SearchInput -> TypeFilter -> TagBar -> Settings -> PasteList -> SearchInput
        var tab = new SearchKeyStroke(SearchKeyCode.Tab);
        var shiftTab = new SearchKeyStroke(SearchKeyCode.Tab, IsShiftPressed: true);

        Assert.Equal(SearchWindowKeyAction.FocusTypeFilter,
            SearchWindowKeyRouter.Resolve(SearchKeyPhase.Preview, new SearchKeyState(SearchFocusZone.SearchInput), tab));
        Assert.Equal(SearchWindowKeyAction.FocusTagBar,
            SearchWindowKeyRouter.Resolve(SearchKeyPhase.Preview, new SearchKeyState(SearchFocusZone.TypeFilter), tab));
        Assert.Equal(SearchWindowKeyAction.FocusSettings,
            SearchWindowKeyRouter.Resolve(SearchKeyPhase.Preview, new SearchKeyState(SearchFocusZone.TagBar), tab));
        Assert.Equal(SearchWindowKeyAction.FocusPasteList,
            SearchWindowKeyRouter.Resolve(SearchKeyPhase.Preview, new SearchKeyState(SearchFocusZone.Settings), tab));
        Assert.Equal(SearchWindowKeyAction.FocusSearchInput,
            SearchWindowKeyRouter.Resolve(SearchKeyPhase.Preview, new SearchKeyState(SearchFocusZone.PasteList), tab));

        // Shift+Tab from Settings enters TagBar at end ('+' chip)
        Assert.Equal(SearchWindowKeyAction.FocusTagBarEnd,
            SearchWindowKeyRouter.Resolve(SearchKeyPhase.Preview, new SearchKeyState(SearchFocusZone.Settings), shiftTab));

        // Right arrow in SearchInput leaves only when caret is at end
        Assert.Equal(SearchWindowKeyAction.FocusTypeFilter,
            SearchWindowKeyRouter.Resolve(SearchKeyPhase.Preview, new SearchKeyState(SearchFocusZone.SearchInput, IsSearchCaretAtEnd: true), new SearchKeyStroke(SearchKeyCode.Right)));
        Assert.Null(
            SearchWindowKeyRouter.Resolve(SearchKeyPhase.Preview, new SearchKeyState(SearchFocusZone.SearchInput, IsSearchCaretAtEnd: false), new SearchKeyStroke(SearchKeyCode.Right)));

        // Ctrl+N / Ctrl+P select next / prev card in bubble phase
        Assert.Equal(SearchWindowKeyAction.SelectNext,
            SearchWindowKeyRouter.Resolve(SearchKeyPhase.Bubble, new SearchKeyState(SearchFocusZone.PasteList), new SearchKeyStroke(SearchKeyCode.LetterN, IsCtrlPressed: true)));
        Assert.Equal(SearchWindowKeyAction.SelectPrev,
            SearchWindowKeyRouter.Resolve(SearchKeyPhase.Bubble, new SearchKeyState(SearchFocusZone.PasteList), new SearchKeyStroke(SearchKeyCode.LetterP, IsCtrlPressed: true)));

        // RTL flips Left/Right for card selection
        Assert.Equal(SearchWindowKeyAction.SelectNext,
            SearchWindowKeyRouter.Resolve(SearchKeyPhase.Bubble, new SearchKeyState(SearchFocusZone.PasteList, IsRightToLeft: true), new SearchKeyStroke(SearchKeyCode.Left)));

        // Modified arrows in Bubble phase must not hijack text selection/word navigation
        Assert.Null(
            SearchWindowKeyRouter.Resolve(SearchKeyPhase.Bubble, new SearchKeyState(SearchFocusZone.SearchInput), new SearchKeyStroke(SearchKeyCode.Left, IsShiftPressed: true)));
        Assert.Null(
            SearchWindowKeyRouter.Resolve(SearchKeyPhase.Bubble, new SearchKeyState(SearchFocusZone.SearchInput), new SearchKeyStroke(SearchKeyCode.Right, IsCtrlPressed: true)));

        // Shift+Enter must still trigger default paste in both SearchInput and PasteList
        Assert.Equal(SearchWindowKeyAction.Paste,
            SearchWindowKeyRouter.Resolve(SearchKeyPhase.Bubble, new SearchKeyState(SearchFocusZone.SearchInput), new SearchKeyStroke(SearchKeyCode.Enter, IsShiftPressed: true)));
        Assert.Equal(SearchWindowKeyAction.Paste,
            SearchWindowKeyRouter.Resolve(SearchKeyPhase.Bubble, new SearchKeyState(SearchFocusZone.PasteList), new SearchKeyStroke(SearchKeyCode.Enter, IsShiftPressed: true)));
    }

    [Fact]
    public async Task TitleEditCommitter_PreventsDoubleCommitAndRevertsBlank()
    {
        var committer = new TitleEditCommitter();
        var reverted = false;
        await committer.CommitAsync(
            text: "   ",
            originalTitle: "Text",
            updateNameAsync: _ => Task.FromResult(true),
            onRevert: () => reverted = true,
            onSaved: _ => Assert.Fail("Should not save blank"),
            onFailure: () => Assert.Fail("Should not fail blank"));
        Assert.True(reverted);

        var gate = new TaskCompletionSource<bool>();
        var calls = 0;
        string? saved = null;
        var first = committer.CommitAsync(
            text: "New Title",
            originalTitle: "Text",
            updateNameAsync: _ =>
            {
                calls++;
                return gate.Task;
            },
            onRevert: () => { },
            onSaved: value => saved = value,
            onFailure: () => { });

        // Concurrent commit while first is in flight is ignored
        await committer.CommitAsync(
            text: "Second Title",
            originalTitle: "Text",
            updateNameAsync: _ =>
            {
                calls++;
                return Task.FromResult(true);
            },
            onRevert: () => { },
            onSaved: _ => { },
            onFailure: () => { });

        gate.SetResult(true);
        await first;
        Assert.Equal(1, calls);
        Assert.Equal("New Title", saved);
    }

    [Fact]
    public void LocaleStore_TracksLocaleAndRtlLayoutDirection()
    {
        var host = new FakeHost();
        using var store = new LocaleStore(ImmediateUiDispatcher.Instance);
        store.Attach(host);

        Assert.False(store.IsRightToLeft);
        Assert.Equal("en:text", store.PasteKindTitle(PasteKind.Text));

        store.SetLocale("fa");
        Assert.True(store.IsRightToLeft);
        Assert.Equal("fa:link", store.PasteKindTitle(PasteKind.Url));
    }

    [Fact]
    public async Task HistoryStore_SupportsTypeFilterTagFilterAndCutUndo()
    {
        var host = new FakeHost();
        using var store = new HistoryStore(ImmediateUiDispatcher.Instance);
        store.Attach(host);

        store.SetSelectedKind(PasteKind.Image);
        Assert.Equal(PasteKind.Image, store.SelectedKind);
        Assert.Equal([PasteKind.Image], host.LastSubscription!.Queries.Last().KindFilter);

        store.BeginDraftNewTag("Work");
        Assert.True(store.IsEditingTag);
        var created = await store.CommitDraftNewTagAsync("Work");
        Assert.True(created);
        Assert.Single(store.Tags);

        var tagId = store.Tags[0].Id;
        store.ToggleTagFilter(tagId);
        Assert.Equal(tagId, store.SelectedTagId);
        Assert.Equal(tagId, host.LastSubscription!.Queries.Last().TagId);

        var cutErr = await store.CutPasteAsync(42);
        Assert.Null(cutErr);
        Assert.Equal(42L, store.PendingCutPasteId);

        await store.CancelCutAsync();
        Assert.Null(store.PendingCutPasteId);
        Assert.Contains(42L, host.CancelledCutIds);
    }

    [Fact]
    public async Task HistoryStore_RenameTagWithUnchangedNameNotifiesToExitEditMode()
    {
        var host = new FakeHost();
        using var store = new HistoryStore(ImmediateUiDispatcher.Instance);
        store.Attach(host);

        store.BeginDraftNewTag("Work");
        await store.CommitDraftNewTagAsync("Work");
        var tagId = store.Tags[0].Id;

        store.EditingTagId = tagId;
        Assert.True(store.IsEditingTag);

        var notifications = 0;
        store.StateChanged += () => notifications++;

        // Confirming with the exact same name must still notify so the inline TextBox exits.
        var renamed = await store.RenameTagAsync(tagId, "Work");
        Assert.True(renamed);
        Assert.False(store.IsEditingTag);
        Assert.Null(store.EditingTagId);
        Assert.True(notifications >= 1);
    }

    [Fact]
    public async Task HistoryStore_LoadConnectedDevicesAsyncReturnsFreshList()
    {
        var host = new FakeHost();
        using var store = new HistoryStore(ImmediateUiDispatcher.Instance);
        store.Attach(host);

        Assert.Empty(await store.LoadConnectedDevicesAsync());

        host.ConnectedDevices.Add(new ConnectedDeviceViewModel("peer-1", "MacBook Pro"));
        var refreshed = await store.LoadConnectedDevicesAsync();
        Assert.Single(refreshed);
        Assert.Equal("MacBook Pro", refreshed[0].DisplayName);
        Assert.Single(store.ConnectedDevices);
    }

    [Fact]
    public void OpenTargetResolver_RevealsExecutablesAndOpensOnlyPreviewableMediaOrHttpUrls()
    {
        var exeCard = MakeCard(1, 100, "setup.exe") with
        {
            Kind = PasteKind.File,
            PrimaryFilePath = @"C:\Downloads\setup.exe",
        };
        var exeTarget = OpenTargetResolver.Resolve(exeCard, fileExists: _ => true, directoryExists: _ => false);
        Assert.Equal(OpenTargetKind.RevealFileInExplorer, exeTarget.Kind);

        var scriptCard = MakeCard(2, 100, "run.ps1") with
        {
            Kind = PasteKind.File,
            PrimaryFilePath = @"C:\Scripts\run.ps1",
        };
        var scriptTarget = OpenTargetResolver.Resolve(scriptCard, fileExists: _ => true, directoryExists: _ => false);
        Assert.Equal(OpenTargetKind.RevealFileInExplorer, scriptTarget.Kind);

        var pngCard = MakeCard(3, 100, "photo.png") with
        {
            Kind = PasteKind.File,
            PrimaryFilePath = @"C:\Pictures\photo.png",
        };
        var pngTarget = OpenTargetResolver.Resolve(pngCard, fileExists: _ => true, directoryExists: _ => false);
        Assert.Equal(OpenTargetKind.OpenFileDirect, pngTarget.Kind);

        var mp4Card = MakeCard(4, 100, "clip.mp4") with
        {
            Kind = PasteKind.File,
            PrimaryFilePath = @"C:\Videos\clip.mp4",
        };
        var mp4Target = OpenTargetResolver.Resolve(mp4Card, fileExists: _ => true, directoryExists: _ => false);
        Assert.Equal(OpenTargetKind.OpenFileDirect, mp4Target.Kind);

        var urlCard = MakeCard(5, 100, "https://crosspaste.com") with
        {
            Kind = PasteKind.Url,
            UrlRaw = "https://crosspaste.com",
        };
        var urlTarget = OpenTargetResolver.Resolve(urlCard);
        Assert.Equal(OpenTargetKind.OpenUrl, urlTarget.Kind);

        var mailtoCard = MakeCard(7, 100, "mailto:support@crosspaste.com") with
        {
            Kind = PasteKind.Url,
            UrlRaw = "mailto:support@crosspaste.com",
        };
        Assert.Equal(OpenTargetKind.OpenUrl, OpenTargetResolver.Resolve(mailtoCard).Kind);

        var ftpCard = MakeCard(8, 100, "ftp://files.example.com/pub") with
        {
            Kind = PasteKind.Url,
            UrlRaw = "ftp://files.example.com/pub",
        };
        Assert.Equal(OpenTargetKind.OpenUrl, OpenTargetResolver.Resolve(ftpCard).Kind);

        var badUrlCard = MakeCard(6, 100, "file:///C:/Windows/notepad.exe") with
        {
            Kind = PasteKind.Url,
            UrlRaw = "file:///C:/Windows/notepad.exe",
        };
        var badUrlTarget = OpenTargetResolver.Resolve(badUrlCard);
        Assert.Equal(OpenTargetKind.None, badUrlTarget.Kind);
    }

    [Fact]
    public async Task AppLifecycleController_StartsAndShutsDownCleanly()
    {
        var fakeHost = new FakeHost
        {
            CurrentSyncStatus = new SyncStatus.Unavailable("port already in use")
        };
        var tcs = new TaskCompletionSource<HostLifecycleState>();
        using var controller = new AppLifecycleController(ImmediateUiDispatcher.Instance, () => fakeHost);

        controller.Start(state =>
        {
            if (state is not HostLifecycleState.Starting)
            {
                tcs.TrySetResult(state);
            }
        });

        var finalState = await tcs.Task.WaitAsync(TimeSpan.FromSeconds(5));
        var running = Assert.IsType<HostLifecycleState.Running>(finalState);
        Assert.Equal("win-proto-instance-001", running.AppInstanceId);
        var unavailable = Assert.IsType<SyncStatus.Unavailable>(running.SyncStatus);
        Assert.Equal("port already in use", unavailable.Reason);

        controller.ShutdownSynchronously();
        controller.ShutdownSynchronously(); // idempotent

        Assert.Equal(1, fakeHost.ShutdownCount);
        Assert.Equal(1, fakeHost.DisposeCount);
        Assert.Null(controller.ActiveHost);
    }

    [Fact]
    public async Task AppLifecycleController_ReportsAlreadyRunningDiagnostic()
    {
        var tcs = new TaskCompletionSource<HostLifecycleState>();
        using var controller = new AppLifecycleController(
            ImmediateUiDispatcher.Instance,
            () => throw new CrossPasteException.AlreadyRunning("4242"));

        controller.Start(state =>
        {
            if (state is not HostLifecycleState.Starting)
            {
                tcs.TrySetResult(state);
            }
        });

        var finalState = await tcs.Task.WaitAsync(TimeSpan.FromSeconds(5));
        var already = Assert.IsType<HostLifecycleState.AlreadyRunning>(finalState);
        Assert.Equal("4242", already.RunningPid);
    }

    [Fact]
    public void HistoryStore_CoalescesRapidSnapshotsAndDropsUpdatesAfterDetach()
    {
        var dispatcher = new ManualUiDispatcher();
        var host = new FakeHost();
        using var store = new HistoryStore(dispatcher);

        var notifications = 0;
        store.StateChanged += () => notifications++;

        store.Attach(host);
        Assert.NotNull(host.LastListener);
        Assert.Equal(1UL, store.CurrentGeneration);
        // Drain background tag/device attach callbacks before testing snapshot coalescing.
        Thread.Sleep(50);
        dispatcher.DrainAll();
        notifications = 0;

        for (ulong rev = 1; rev <= 5; rev++)
        {
            host.LastListener!.OnSnapshot(new HistorySnapshot(
                Revision: rev,
                QueryGeneration: 1,
                Items: [MakeCard((long)rev, 1000 + (long)rev, $"rev-{rev}")],
                NextCursor: null,
                HasMore: false));
        }

        Assert.Equal(1, dispatcher.PendingCount);
        dispatcher.DrainAll();

        Assert.Equal(1, notifications);
        Assert.Equal(5UL, store.LatestRevision);
        Assert.Single(store.Items);
        Assert.Equal("rev-5", store.Items[0].Preview);

        host.LastListener!.OnSnapshot(new HistorySnapshot(
            Revision: 6,
            QueryGeneration: 1,
            Items: [MakeCard(6, 2000, "should-be-dropped")],
            NextCursor: null,
            HasMore: false));

        store.Detach();
        Assert.True(host.LastSubscription!.Cancelled);

        notifications = 0;
        dispatcher.DrainAll();
        Assert.Equal(0, notifications);
        Assert.Equal("rev-5", store.Items[0].Preview);
    }

    [Fact]
    public void HistoryStore_DropsLateOlderGenerationSnapshotsAndPreservesStableSelection()
    {
        var host = new FakeHost();
        using var store = new HistoryStore(ImmediateUiDispatcher.Instance);
        store.Attach(host);

        host.LastListener!.OnSnapshot(new HistorySnapshot(
            Revision: 1,
            QueryGeneration: 1,
            Items: [MakeCard(10, 300, "first"), MakeCard(20, 200, "second")],
            NextCursor: null,
            HasMore: false));

        Assert.Equal(10L, store.SelectedPasteId);
        store.MoveSelection(+1);
        Assert.Equal(20L, store.SelectedPasteId);

        store.UpdateSearchText("hello");
        Assert.Equal(2UL, store.CurrentGeneration);
        Assert.False(store.HasCurrentGenerationResults);
        Assert.Null(store.SelectedPasteId);
        Assert.False(store.HasMore);

        host.LastListener!.OnSnapshot(new HistorySnapshot(
            Revision: 99,
            QueryGeneration: 1,
            Items: [MakeCard(999, 999, "stale")],
            NextCursor: new HistoryCursor(CreatedAtMs: 999, Id: 999),
            HasMore: true));

        Assert.Equal(2, store.Items.Count);
        Assert.False(store.HasCurrentGenerationResults);
        Assert.Null(store.SelectedPasteId);

        host.LastListener!.OnSnapshot(new HistorySnapshot(
            Revision: 1,
            QueryGeneration: 2,
            Items: [MakeCard(30, 400, "hello new"), MakeCard(20, 200, "second")],
            NextCursor: null,
            HasMore: false));

        Assert.True(store.HasCurrentGenerationResults);
        Assert.Equal(20L, store.SelectedPasteId);
    }

    [Fact]
    public async Task HistoryStore_BlocksLoadMoreUntilNewGenerationFirstPageArrives()
    {
        var queryPageCalls = 0;
        var host = new FakeHost
        {
            OnQueryPage = query =>
            {
                queryPageCalls++;
                return new HistorySnapshot(1, query.Generation, Array.Empty<PasteCardViewModel>(), null, false);
            }
        };

        using var store = new HistoryStore(ImmediateUiDispatcher.Instance, pageLimit: 2);
        store.Attach(host);

        host.LastListener!.OnSnapshot(new HistorySnapshot(
            Revision: 1,
            QueryGeneration: 1,
            Items: [MakeCard(1, 200, "first"), MakeCard(2, 100, "second")],
            NextCursor: new HistoryCursor(CreatedAtMs: 100, Id: 2),
            HasMore: true));

        Assert.True(store.HasCurrentGenerationResults);
        Assert.True(store.HasMore);

        store.UpdateSearchText("filtered");
        Assert.False(store.HasCurrentGenerationResults);
        Assert.False(store.HasMore);

        await store.LoadMoreAsync();
        Assert.Equal(0, queryPageCalls);
    }

    [Fact]
    public async Task HistoryStore_PaginatesWithCursorAndDeduplicates()
    {
        var host = new FakeHost
        {
            OnQueryPage = query =>
            {
                Assert.NotNull(query.After);
                Assert.Equal(100L, query.After!.CreatedAtMs);
                Assert.Equal(2L, query.After!.Id);
                return new HistorySnapshot(
                    Revision: 1,
                    QueryGeneration: query.Generation,
                    Items: [MakeCard(2, 100, "dup"), MakeCard(3, 50, "third")],
                    NextCursor: null,
                    HasMore: false);
            }
        };

        using var store = new HistoryStore(ImmediateUiDispatcher.Instance, pageLimit: 2);
        store.Attach(host);

        host.LastListener!.OnSnapshot(new HistorySnapshot(
            Revision: 1,
            QueryGeneration: 1,
            Items: [MakeCard(1, 200, "first"), MakeCard(2, 100, "second")],
            NextCursor: new HistoryCursor(CreatedAtMs: 100, Id: 2),
            HasMore: true));

        await store.LoadMoreAsync();

        Assert.False(store.HasMore);
        Assert.Equal([1L, 2L, 3L], store.Items.Select(i => i.Id).ToArray());
    }

    [Fact]
    public async Task PasteActionController_SendsCtrlVWhenTargetFocusConfirmedAndDegradesOtherwise()
    {
        var host = new FakeHost();
        var keys = new FakeKeystrokeDispatcher();
        var controller = new PasteActionController(
            ImmediateUiDispatcher.Instance,
            keys,
            focusRestoreDelay: TimeSpan.Zero,
            focusPollInterval: TimeSpan.FromMilliseconds(5),
            focusRestoreTimeout: TimeSpan.FromMilliseconds(30));

        var tcs1 = new TaskCompletionSource<PasteDispatchResult>();
        Assert.True(controller.PerformPaste(
            pasteId: 7,
            mode: PasteWriteMode.Default,
            host: host,
            onBeforeFocusRestore: () => { },
            restoreFocus: () => true,
            isTargetForeground: () => true,
            onComplete: r => tcs1.TrySetResult(r)));

        var res1 = await tcs1.Task.WaitAsync(TimeSpan.FromSeconds(5));
        Assert.Equal(new PasteDispatchResult.PastedAutomatically(7), res1);
        Assert.Equal(1, keys.CtrlVCount);

        var tcs2 = new TaskCompletionSource<PasteDispatchResult>();
        Assert.True(controller.PerformPaste(
            pasteId: 8,
            mode: PasteWriteMode.PrimaryOnly,
            host: host,
            onBeforeFocusRestore: () => { },
            restoreFocus: () => true,
            isTargetForeground: () => false,
            onComplete: r => tcs2.TrySetResult(r)));

        var res2 = await tcs2.Task.WaitAsync(TimeSpan.FromSeconds(5));
        Assert.Equal(new PasteDispatchResult.CopiedManualPasteRequired(8), res2);
        Assert.Equal(1, keys.CtrlVCount);

        keys.ShouldSucceed = false;
        var tcs2b = new TaskCompletionSource<PasteDispatchResult>();
        Assert.True(controller.PerformPaste(
            pasteId: 88,
            mode: PasteWriteMode.Default,
            host: host,
            onBeforeFocusRestore: () => { },
            restoreFocus: () => true,
            isTargetForeground: () => true,
            onComplete: r => tcs2b.TrySetResult(r)));

        var res2b = await tcs2b.Task.WaitAsync(TimeSpan.FromSeconds(5));
        Assert.Equal(new PasteDispatchResult.CopiedManualPasteRequired(88), res2b);
        Assert.Equal(2, keys.CtrlVCount);
        keys.ShouldSucceed = true;

        host.OnPasteSelected = (_, _) => throw new CrossPasteException.PasteboardUnavailable();
        var tcs3 = new TaskCompletionSource<PasteDispatchResult>();
        Assert.True(controller.PerformPaste(
            pasteId: 9,
            mode: PasteWriteMode.Default,
            host: host,
            onBeforeFocusRestore: () => { },
            restoreFocus: () => true,
            isTargetForeground: () => true,
            onComplete: r => tcs3.TrySetResult(r)));

        var res3 = await tcs3.Task.WaitAsync(TimeSpan.FromSeconds(5));
        Assert.IsType<PasteDispatchResult.Failed>(res3);
    }
}
