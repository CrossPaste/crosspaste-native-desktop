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

internal sealed class FakeHost : ICrossPasteHost
{
    public string InstanceId { get; set; } = "win-proto-instance-001";
    public SyncStatus CurrentSyncStatus { get; set; } = new SyncStatus.Running(Port: 14567);
    public bool Running { get; set; } = true;
    public int ShutdownCount { get; private set; }
    public int DisposeCount { get; private set; }

    public HistoryListener? LastListener { get; private set; }
    public FakeSubscriptionHandle? LastSubscription { get; private set; }
    public Func<HistoryQuery, HistorySnapshot>? OnQueryPage { get; set; }
    public Func<long, PasteWriteMode, PasteWriteOutcome>? OnPasteSelected { get; set; }

    public string AppInstanceId() => InstanceId;
    public SyncStatus SyncStatus() => CurrentSyncStatus;
    public bool IsRunning() => Running;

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
        notifications = 0;

        // Burst 5 snapshots before the UI thread drains once.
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

        // Queue one more snapshot, then detach before UI drains: queued snapshot must be dropped.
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

        // Update search -> generation advances to 2; stale items must not be actionable until gen 2 arrives.
        store.UpdateSearchText("hello");
        Assert.Equal(2UL, store.CurrentGeneration);
        Assert.False(store.HasCurrentGenerationResults);
        Assert.Null(store.SelectedPasteId);
        Assert.False(store.HasMore);

        // Late response from generation 1 must be ignored.
        host.LastListener!.OnSnapshot(new HistorySnapshot(
            Revision: 99,
            QueryGeneration: 1,
            Items: [MakeCard(999, 999, "stale")],
            NextCursor: new HistoryCursor(CreatedAtMs: 999, Id: 999),
            HasMore: true));

        Assert.Equal(2, store.Items.Count);
        Assert.False(store.HasCurrentGenerationResults);
        Assert.Null(store.SelectedPasteId);

        // Fresh response for generation 2 containing item 20 restores actionability and preserves selection on 20.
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

        // Changing query invalidates cursor/actionability so LoadMoreAsync cannot mix new query with old cursor.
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

        // When focus cannot be confirmed, degrade to manual paste without sending Ctrl+V.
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

        // When OS rejects SendInput (e.g. UIPI / elevated target), degrade to manual paste.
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

        // When Rust clipboard backend is unavailable, report a clean failure.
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
