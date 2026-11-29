using CrossPaste.FFI;

namespace CrossPaste.Core;

public readonly record struct DraftNewTag(string Name, long Color, long SortOrder);

/// <summary>
/// Thread-safe latest-value coalescing bridge between Rust's background <see cref="HistoryListener"/>
/// callbacks and the shell's <see cref="IUiDispatcher"/>. Drops queued snapshots immediately once
/// <see cref="Invalidate"/> is called so a closed view never receives stale updates.
/// </summary>
public sealed class HistoryListenerBridge : HistoryListener
{
    private readonly object _gate = new();
    private readonly IUiDispatcher _dispatcher;
    private readonly Action<HistorySnapshot> _onDeliver;

    private HistorySnapshot? _pendingSnapshot;
    private bool _drainScheduled;
    private bool _isActive = true;

    public HistoryListenerBridge(IUiDispatcher dispatcher, Action<HistorySnapshot> onDeliver)
    {
        _dispatcher = dispatcher;
        _onDeliver = onDeliver;
    }

    public void Invalidate()
    {
        lock (_gate)
        {
            _isActive = false;
            _pendingSnapshot = null;
        }
    }

    public void OnSnapshot(HistorySnapshot snapshot)
    {
        bool shouldSchedule;
        lock (_gate)
        {
            if (!_isActive)
            {
                return;
            }
            _pendingSnapshot = snapshot;
            if (_drainScheduled)
            {
                return;
            }
            _drainScheduled = true;
            shouldSchedule = true;
        }

        if (!shouldSchedule)
        {
            return;
        }

        if (!_dispatcher.TryEnqueue(DrainOnUiThread))
        {
            lock (_gate)
            {
                _drainScheduled = false;
            }
        }
    }

    private void DrainOnUiThread()
    {
        while (true)
        {
            HistorySnapshot? next;
            lock (_gate)
            {
                if (!_isActive)
                {
                    _pendingSnapshot = null;
                    _drainScheduled = false;
                    return;
                }

                if (_pendingSnapshot is not null)
                {
                    next = _pendingSnapshot;
                    _pendingSnapshot = null;
                }
                else
                {
                    _drainScheduled = false;
                    return;
                }
            }

            _onDeliver(next);
        }
    }
}

internal sealed class SettingsListenerBridge : SettingsListener
{
    private readonly object _gate = new();
    private readonly IUiDispatcher _dispatcher;
    private readonly Action<SettingsSnapshot> _onDeliver;
    private bool _isActive = true;

    public SettingsListenerBridge(IUiDispatcher dispatcher, Action<SettingsSnapshot> onDeliver)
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

    public void OnSnapshot(SettingsSnapshot snapshot)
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
/// Owns bounded history/search state for the bottom-docked Search Window: monotonic query
/// generation tracking, watch-coalesced live subscriptions, type &amp; tag filters,
/// <c>(created_at_ms, id)</c> cursor pagination, relative time labels, tag CRUD, pending cut undo,
/// connected devices, and 5-zone keyboard navigation state.
/// </summary>
public sealed class HistoryStore : IDisposable
{
    public const uint DefaultPageLimit = 50;
    public const long CutUndoDelayMs = 60_000;

    private readonly IUiDispatcher _dispatcher;
    private readonly uint _pageLimit;

    private ICrossPasteHost? _host;
    private ISubscriptionHandle? _subscription;
    private HistoryListenerBridge? _listenerBridge;
    private ISettingsSubscriptionHandle? _settingsSubscription;
    private SettingsListenerBridge? _settingsBridge;
    private ISyncProgressSubscriptionHandle? _syncProgressSubscription;
    private SyncProgressListenerBridge? _syncProgressBridge;
    private ulong _latestSyncProgressRevision;
    private Dictionary<long, PasteSyncProgressItem> _syncProgressByPasteId = new();
    private CancellationTokenSource? _loadMoreCts;
    private CancellationTokenSource? _pendingCutCts;

    private ulong _subscriptionEpoch;
    private ulong _currentGeneration;
    private ulong _displayedGeneration;
    private ulong _latestRevision;

    private string _searchText = string.Empty;
    private PasteKind? _selectedKind;
    private long? _selectedTagId;
    private List<PasteCardViewModel> _items = new();
    private List<PasteTagViewModel> _tags = new();
    private List<ConnectedDeviceViewModel> _connectedDevices = new();
    private Dictionary<long, string> _relativeTimeLabels = new();
    private Dictionary<long, HashSet<long>> _pasteTagsByPasteId = new();

    private HistoryCursor? _nextCursor;
    private bool _hasMore;
    private bool _isLoadingMore;
    private long? _selectedPasteId;
    private long? _pendingCutPasteId;
    private string? _lastError;

    private double _searchWindowHeight = SearchWindowMetrics.DefaultHeight;
    private bool _searchWindowCoverTaskbar;
    private ThemeMode _themeMode = ThemeMode.System;

    private SearchFocusZone _focusedZone = SearchFocusZone.PasteList;
    private bool _isTypeMenuOpen;
    private int _highlightedTypeIndex;
    private int _highlightedTagIndex;
    private bool _isSearchCaretAtEnd = true;
    private bool _showTop9Badges;
    private long? _editingCardTitlePasteId;
    private long? _editingTagId;
    private DraftNewTag? _draftNewTag;

    public HistoryStore(IUiDispatcher dispatcher, uint pageLimit = DefaultPageLimit)
    {
        _dispatcher = dispatcher;
        _pageLimit = pageLimit == 0 ? DefaultPageLimit : pageLimit;
    }

    public event Action? StateChanged;
    public event Action? RelativeTimesChanged;
    public event Action? SettingsChanged;
    public event Action? SyncProgressChanged;

    public IReadOnlyList<PasteCardViewModel> Items => _items;
    public IReadOnlyList<PasteTagViewModel> Tags => _tags;
    public IReadOnlyList<ConnectedDeviceViewModel> ConnectedDevices => _connectedDevices;
    public IReadOnlyDictionary<long, string> RelativeTimeLabels => _relativeTimeLabels;
    public IReadOnlyDictionary<long, PasteSyncProgressItem> SyncProgressByPasteId => _syncProgressByPasteId;

    public PasteSyncProgressItem? GetSyncProgress(long pasteId) =>
        _syncProgressByPasteId.TryGetValue(pasteId, out var item) ? item : null;

    public string SearchText => _searchText;
    public PasteKind? SelectedKind => _selectedKind;
    public long? SelectedTagId => _selectedTagId;
    public ulong CurrentGeneration => _currentGeneration;
    public ulong DisplayedGeneration => _displayedGeneration;
    public bool HasCurrentGenerationResults => _currentGeneration > 0 && _displayedGeneration == _currentGeneration;
    public ulong LatestRevision => _latestRevision;
    public HistoryCursor? NextCursor => _nextCursor;
    public bool HasMore => HasCurrentGenerationResults && _hasMore;
    public bool IsLoadingMore => _isLoadingMore;
    public long? SelectedPasteId => HasCurrentGenerationResults ? _selectedPasteId : null;
    public long? PendingCutPasteId => _pendingCutPasteId;
    public string? LastError => _lastError;
    public bool IsAttached => _subscription is not null;

    public double SearchWindowHeight => _searchWindowHeight;
    public bool SearchWindowCoverTaskbar => _searchWindowCoverTaskbar;
    public ThemeMode ThemeMode => _themeMode;

    public SearchFocusZone FocusedZone
    {
        get => _focusedZone;
        set
        {
            if (_focusedZone != value)
            {
                _focusedZone = value;
                NotifyChanged();
            }
        }
    }

    public bool IsTypeMenuOpen
    {
        get => _isTypeMenuOpen;
        set
        {
            if (_isTypeMenuOpen != value)
            {
                _isTypeMenuOpen = value;
                NotifyChanged();
            }
        }
    }

    public int HighlightedTypeIndex
    {
        get => _highlightedTypeIndex;
        set
        {
            var clamped = Math.Clamp(value, 0, SearchWindowMetrics.FilterTypeChoices.Length - 1);
            if (_highlightedTypeIndex != clamped)
            {
                _highlightedTypeIndex = clamped;
                NotifyChanged();
            }
        }
    }

    public int HighlightedTagIndex
    {
        get => _highlightedTagIndex;
        set
        {
            var maxIndex = _tags.Count; // last index is the '+' add-tag button
            var clamped = Math.Clamp(value, 0, maxIndex);
            if (_highlightedTagIndex != clamped)
            {
                _highlightedTagIndex = clamped;
                NotifyChanged();
            }
        }
    }

    public bool IsSearchCaretAtEnd
    {
        get => _isSearchCaretAtEnd;
        set => _isSearchCaretAtEnd = value;
    }

    public bool ShowTop9Badges
    {
        get => _showTop9Badges;
        set
        {
            if (_showTop9Badges != value)
            {
                _showTop9Badges = value;
                NotifyChanged();
            }
        }
    }

    public long? EditingCardTitlePasteId
    {
        get => _editingCardTitlePasteId;
        set
        {
            if (_editingCardTitlePasteId != value)
            {
                _editingCardTitlePasteId = value;
                NotifyChanged();
            }
        }
    }

    public long? EditingTagId
    {
        get => _editingTagId;
        set
        {
            if (_editingTagId != value)
            {
                _editingTagId = value;
                NotifyChanged();
            }
        }
    }

    public DraftNewTag? DraftNewTag
    {
        get => _draftNewTag;
        set
        {
            if (_draftNewTag != value)
            {
                _draftNewTag = value;
                NotifyChanged();
            }
        }
    }

    public bool IsEditingTag => _draftNewTag.HasValue || _editingTagId.HasValue;

    public PasteCardViewModel? SelectedItem =>
        SelectedPasteId is long id ? _items.FirstOrDefault(item => item.Id == id) : null;

    public IReadOnlySet<long>? GetCachedPasteTags(long pasteId) =>
        _pasteTagsByPasteId.TryGetValue(pasteId, out var set) ? set : null;

    public string GetRelativeTimeLabel(long pasteId) =>
        _relativeTimeLabels.TryGetValue(pasteId, out var label) ? label : string.Empty;

    public void Attach(ICrossPasteHost host)
    {
        DetachInternal(notify: false);

        _host = host;
        _subscriptionEpoch++;
        var epoch = _subscriptionEpoch;
        _currentGeneration++;
        _latestRevision = 0;
        _lastError = null;

        try
        {
            _searchWindowHeight = SearchWindowMetrics.ClampHeight(host.SearchWindowHeight());
            var settings = host.CurrentSettings();
            ApplySettingsSnapshot(settings, notify: false);

            var settingsBridge = new SettingsListenerBridge(_dispatcher, s => ApplySettingsSnapshot(s, notify: true));
            _settingsBridge = settingsBridge;
            _settingsSubscription = host.SubscribeSettings(settingsBridge);
        }
        catch
        {
            // Non-fatal: keep default height/theme when settings aren't available.
        }

        try
        {
            _latestSyncProgressRevision = 0;
            _syncProgressByPasteId.Clear();
            var initialProgress = host.CurrentSyncProgress();
            ApplySyncProgressSnapshot(epoch, initialProgress, notify: false);

            var syncProgressBridge = new SyncProgressListenerBridge(_dispatcher, snapshot => ApplySyncProgressSnapshot(epoch, snapshot, notify: true));
            _syncProgressBridge = syncProgressBridge;
            _syncProgressSubscription = host.SubscribeSyncProgress(syncProgressBridge);
        }
        catch
        {
            // Non-fatal: LOADING cards fall back to shimmer skeleton when sync progress stream is unavailable.
        }

        var initialQuery = BuildQuery(_currentGeneration, _searchText, _selectedKind, _selectedTagId, after: null);
        var bridge = new HistoryListenerBridge(_dispatcher, snapshot => ApplyLiveSnapshot(epoch, snapshot));

        try
        {
            var handle = host.SubscribeHistory(initialQuery, bridge);
            _listenerBridge = bridge;
            _subscription = handle;
            NotifyChanged();
            _ = RefreshTagsAsync();
            _ = RefreshConnectedDevicesAsync();
        }
        catch (CrossPasteException error)
        {
            bridge.Invalidate();
            _host = null;
            _lastError = FfiErrorFormatter.Describe(error);
            NotifyChanged();
        }
        catch (Exception ex)
        {
            bridge.Invalidate();
            _host = null;
            _lastError = ex.Message;
            NotifyChanged();
        }
    }

    public void Detach()
    {
        DetachInternal(notify: true);
    }

    private void DetachInternal(bool notify)
    {
        _subscriptionEpoch++;
        CancelLoadMore();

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

        _settingsBridge?.Invalidate();
        _settingsBridge = null;

        if (_settingsSubscription is not null)
        {
            try
            {
                _settingsSubscription.Cancel();
            }
            catch
            {
                // Best-effort cancellation during teardown.
            }

            if (_settingsSubscription is IDisposable settingsDisposable)
            {
                settingsDisposable.Dispose();
            }
            _settingsSubscription = null;
        }

        _syncProgressBridge?.Invalidate();
        _syncProgressBridge = null;

        if (_syncProgressSubscription is not null)
        {
            try
            {
                _syncProgressSubscription.Cancel();
            }
            catch
            {
                // Best-effort cancellation during teardown.
            }

            if (_syncProgressSubscription is IDisposable syncDisposable)
            {
                syncDisposable.Dispose();
            }
            _syncProgressSubscription = null;
        }

        var hadSyncProgress = _syncProgressByPasteId.Count > 0;
        _syncProgressByPasteId.Clear();
        _latestSyncProgressRevision = 0;

        _host = null;
        _isLoadingMore = false;
        _showTop9Badges = false;
        _isTypeMenuOpen = false;
        _editingCardTitlePasteId = null;
        _editingTagId = null;
        _draftNewTag = null;

        if (notify)
        {
            if (hadSyncProgress)
            {
                SyncProgressChanged?.Invoke();
            }
            NotifyChanged();
        }
    }

    internal void ApplySyncProgressSnapshot(ulong epoch, SyncProgressSnapshot snapshot, bool notify)
    {
        if (epoch != _subscriptionEpoch)
        {
            return;
        }
        if (snapshot.Revision < _latestSyncProgressRevision)
        {
            return;
        }

        _latestSyncProgressRevision = snapshot.Revision;
        var next = new Dictionary<long, PasteSyncProgressItem>(snapshot.Items.Length);
        foreach (var item in snapshot.Items)
        {
            next[item.PasteId] = item;
        }

        var changed = next.Count != _syncProgressByPasteId.Count;
        if (!changed)
        {
            foreach (var (pasteId, item) in next)
            {
                if (!_syncProgressByPasteId.TryGetValue(pasteId, out var prev) || prev != item)
                {
                    changed = true;
                    break;
                }
            }
        }

        _syncProgressByPasteId = next;
        if (notify && changed)
        {
            SyncProgressChanged?.Invoke();
        }
    }

    /// <summary>
    /// Resets transient search text, filters, and focus state when the search window opens,
    /// matching Kotlin <c>SideSearchInputView</c> (<c>resetSearch()</c>) + <c>resetToTop()</c>.
    /// </summary>
    public void ResetForWindowOpen()
    {
        var queryChanged = !string.IsNullOrEmpty(_searchText)
            || _selectedKind is not null
            || _selectedTagId is not null;

        _searchText = string.Empty;
        _selectedKind = null;
        _selectedTagId = null;
        _highlightedTypeIndex = 0;
        _highlightedTagIndex = 0;
        _isTypeMenuOpen = false;
        _showTop9Badges = false;
        _editingCardTitlePasteId = null;
        _editingTagId = null;
        _draftNewTag = null;
        _focusedZone = SearchFocusZone.SearchInput;
        _isSearchCaretAtEnd = true;

        if (_items.Count > 0)
        {
            _selectedPasteId = _items[0].Id;
        }

        if (queryChanged)
        {
            SubmitCurrentQuery();
        }
        else
        {
            NotifyChanged();
        }

        RefreshRelativeTimes();
        _ = RefreshTagsAsync();
        _ = RefreshConnectedDevicesAsync();
    }

    public void UpdateSearchText(string newSearchText)
    {
        var normalized = newSearchText ?? string.Empty;
        if (string.Equals(_searchText, normalized, StringComparison.Ordinal))
        {
            return;
        }

        _searchText = normalized;
        SubmitCurrentQuery();
    }

    public void SetSelectedKind(PasteKind? kind)
    {
        if (_selectedKind == kind)
        {
            _isTypeMenuOpen = false;
            NotifyChanged();
            return;
        }

        _selectedKind = kind;
        _isTypeMenuOpen = false;
        var idx = Array.IndexOf(SearchWindowMetrics.FilterTypeChoices, kind);
        _highlightedTypeIndex = idx >= 0 ? idx : 0;
        SubmitCurrentQuery();
    }

    /// <summary>
    /// Opens the type-filter menu with keyboard highlight initialized to the currently active
    /// <see cref="SelectedKind"/> (index 0 for "All"), matching Kotlin <c>openTypeMenu()</c>.
    /// </summary>
    public void OpenTypeMenu()
    {
        var idx = Array.IndexOf(SearchWindowMetrics.FilterTypeChoices, _selectedKind);
        _highlightedTypeIndex = idx >= 0 ? idx : 0;
        _isTypeMenuOpen = true;
        NotifyChanged();
    }

    public void ToggleTagFilter(long tagId)
    {
        _selectedTagId = _selectedTagId == tagId ? null : tagId;
        SubmitCurrentQuery();
    }

    public void SelectById(long? pasteId)
    {
        if (_selectedPasteId == pasteId)
        {
            return;
        }
        _selectedPasteId = pasteId;
        NotifyChanged();
    }

    public void MoveSelection(int delta)
    {
        if (_items.Count == 0)
        {
            _selectedPasteId = null;
            NotifyChanged();
            return;
        }

        var currentIndex = _selectedPasteId is long id
            ? _items.FindIndex(item => item.Id == id)
            : -1;

        int nextIndex;
        if (currentIndex < 0)
        {
            nextIndex = delta >= 0 ? 0 : _items.Count - 1;
        }
        else
        {
            nextIndex = Math.Clamp(currentIndex + delta, 0, _items.Count - 1);
        }

        _selectedPasteId = _items[nextIndex].Id;
        NotifyChanged();
    }

    public PasteCardViewModel? GetTop9Item(int oneBasedIndex)
    {
        if (!HasCurrentGenerationResults)
        {
            return null;
        }
        var zeroBased = oneBasedIndex - 1;
        if (zeroBased < 0 || zeroBased >= _items.Count || zeroBased >= 9)
        {
            return null;
        }
        return _items[zeroBased];
    }

    public void RefreshRelativeTimes()
    {
        var host = _host;
        if (host is null || _items.Count == 0)
        {
            return;
        }

        var ids = _items.Select(i => i.Id).ToArray();
        var timestamps = _items.Select(i => i.CreatedAtMs).ToArray();
        var epoch = _subscriptionEpoch;

        _ = Task.Run(() =>
        {
            try
            {
                var formatted = host.FormatRelativeTimes(timestamps);
                var map = new Dictionary<long, string>(ids.Length);
                var count = Math.Min(ids.Length, formatted.Length);
                for (var i = 0; i < count; i++)
                {
                    map[ids[i]] = formatted[i].Label;
                }

                _dispatcher.TryEnqueue(() =>
                {
                    if (epoch != _subscriptionEpoch)
                    {
                        return;
                    }
                    _relativeTimeLabels = map;
                    RelativeTimesChanged?.Invoke();
                });
            }
            catch
            {
                // Ignore transient errors while shutting down.
            }
        });
    }

    public Task RefreshTagsAsync()
    {
        var host = _host;
        if (host is null)
        {
            return Task.CompletedTask;
        }

        var epoch = _subscriptionEpoch;
        return Task.Run(() =>
        {
            try
            {
                var tags = host.ListTags();
                _dispatcher.TryEnqueue(() =>
                {
                    if (epoch != _subscriptionEpoch)
                    {
                        return;
                    }
                    var changed = _tags.Count != tags.Length
                        || !_tags.SequenceEqual(tags);
                    _tags = tags.ToList();
                    if (_selectedTagId is long selectedId && _tags.All(t => t.Id != selectedId))
                    {
                        _selectedTagId = null;
                        SubmitCurrentQuery();
                        return;
                    }
                    if (changed)
                    {
                        NotifyChanged();
                    }
                });
            }
            catch
            {
                // Ignore transient errors.
            }
        });
    }

    public void BeginDraftNewTag(string defaultName)
    {
        var maxSort = _tags.Count == 0 ? 0L : _tags.Max(t => t.SortOrder);
        var color = SearchWindowMetrics.DefaultTagColorForNextSortOrder(maxSort);
        _editingTagId = null;
        _draftNewTag = new DraftNewTag(defaultName, color, maxSort + 1);
        NotifyChanged();
    }

    public void CancelDraftNewTag()
    {
        if (_draftNewTag.HasValue)
        {
            _draftNewTag = null;
            NotifyChanged();
        }
    }

    public async Task<bool> CommitDraftNewTagAsync(string name)
    {
        var host = _host;
        var draft = _draftNewTag;
        var trimmed = (name ?? string.Empty).Trim();
        DraftNewTag = null;

        if (host is null || draft is null || string.IsNullOrEmpty(trimmed))
        {
            return false;
        }

        try
        {
            await Task.Run(() => host.CreateTag(trimmed, draft.Value.Color));
            await RefreshTagsAsync();
            return true;
        }
        catch (CrossPasteException error)
        {
            _lastError = FfiErrorFormatter.Describe(error);
            NotifyChanged();
            return false;
        }
    }

    public async Task<bool> RenameTagAsync(long tagId, string newName)
    {
        var host = _host;
        var trimmed = (newName ?? string.Empty).Trim();
        EditingTagId = null;

        if (host is null || string.IsNullOrEmpty(trimmed))
        {
            return false;
        }

        try
        {
            await Task.Run(() => host.RenameTag(tagId, trimmed));
            await RefreshTagsAsync();
            return true;
        }
        catch (CrossPasteException error)
        {
            _lastError = FfiErrorFormatter.Describe(error);
            NotifyChanged();
            return false;
        }
    }

    public async Task UpdateTagColorAsync(long tagId, long colorArgb)
    {
        var host = _host;
        if (host is null)
        {
            return;
        }

        try
        {
            await Task.Run(() => host.UpdateTagColor(tagId, colorArgb));
            await RefreshTagsAsync();
        }
        catch (CrossPasteException error)
        {
            _lastError = FfiErrorFormatter.Describe(error);
            NotifyChanged();
        }
    }

    public async Task DeleteTagAsync(long tagId)
    {
        var host = _host;
        if (host is null)
        {
            return;
        }

        try
        {
            await Task.Run(() => host.DeleteTag(tagId));
            if (_selectedTagId == tagId)
            {
                _selectedTagId = null;
                SubmitCurrentQuery();
            }
            await RefreshTagsAsync();
        }
        catch (CrossPasteException error)
        {
            _lastError = FfiErrorFormatter.Describe(error);
            NotifyChanged();
        }
    }

    public async Task ReorderTagsAsync(long[] orderedIds)
    {
        var host = _host;
        if (host is null || orderedIds.Length == 0)
        {
            return;
        }

        try
        {
            await Task.Run(() => host.ReorderTags(orderedIds));
            await RefreshTagsAsync();
        }
        catch (CrossPasteException error)
        {
            _lastError = FfiErrorFormatter.Describe(error);
            NotifyChanged();
        }
    }

    public async Task<IReadOnlySet<long>> LoadPasteTagsAsync(long pasteId)
    {
        var host = _host;
        if (host is null)
        {
            return new HashSet<long>();
        }

        try
        {
            var tagIds = await Task.Run(() => host.GetPasteTags(pasteId));
            var set = new HashSet<long>(tagIds);
            _pasteTagsByPasteId[pasteId] = set;
            return set;
        }
        catch
        {
            return _pasteTagsByPasteId.TryGetValue(pasteId, out var existing)
                ? existing
                : new HashSet<long>();
        }
    }

    public async Task TogglePasteTagAsync(long pasteId, long tagId)
    {
        var host = _host;
        if (host is null)
        {
            return;
        }

        try
        {
            var updated = await Task.Run(() => host.TogglePasteTag(pasteId, tagId));
            _pasteTagsByPasteId[pasteId] = new HashSet<long>(updated);
            NotifyChanged();
        }
        catch (CrossPasteException error)
        {
            _lastError = FfiErrorFormatter.Describe(error);
            NotifyChanged();
        }
    }

    public async Task<IReadOnlyList<ConnectedDeviceViewModel>> LoadConnectedDevicesAsync()
    {
        var host = _host;
        if (host is null)
        {
            return Array.Empty<ConnectedDeviceViewModel>();
        }

        var epoch = _subscriptionEpoch;
        try
        {
            var devices = await Task.Run(() => host.ListConnectedDevices());
            var nextList = devices.ToList();
            if (epoch == _subscriptionEpoch)
            {
                _connectedDevices = nextList;
            }
            return nextList;
        }
        catch
        {
            return _connectedDevices;
        }
    }

    public Task RefreshConnectedDevicesAsync()
    {
        var host = _host;
        if (host is null)
        {
            return Task.CompletedTask;
        }

        var epoch = _subscriptionEpoch;
        return Task.Run(() =>
        {
            try
            {
                var devices = host.ListConnectedDevices();
                _dispatcher.TryEnqueue(() =>
                {
                    if (epoch != _subscriptionEpoch)
                    {
                        return;
                    }
                    var changed = _connectedDevices.Count != devices.Length
                        || !_connectedDevices.SequenceEqual(devices);
                    _connectedDevices = devices.ToList();
                    if (changed)
                    {
                        NotifyChanged();
                    }
                });
            }
            catch
            {
                // Non-fatal.
            }
        });
    }

    public async Task<string?> SyncPasteToDeviceAsync(long pasteId, string targetAppInstanceId)
    {
        var host = _host;
        if (host is null)
        {
            return "CrossPaste host is not running.";
        }

        try
        {
            await Task.Run(() => host.SyncPasteToDevice(pasteId, targetAppInstanceId));
            return null;
        }
        catch (CrossPasteException error)
        {
            return FfiErrorFormatter.Describe(error);
        }
    }

    public async Task<bool> UpdatePasteTitleAsync(long pasteId, string title)
    {
        var host = _host;
        if (host is null)
        {
            return false;
        }

        try
        {
            await Task.Run(() => host.UpdatePasteTitle(pasteId, title));
            return true;
        }
        catch (CrossPasteException error)
        {
            _lastError = FfiErrorFormatter.Describe(error);
            NotifyChanged();
            return false;
        }
    }

    public async Task<string?> CopyPasteAsync(long pasteId, PasteWriteMode mode = PasteWriteMode.Default)
    {
        var host = _host;
        if (host is null)
        {
            return "CrossPaste host is not running.";
        }

        try
        {
            await Task.Run(() => host.CopyPaste(pasteId, mode, updateCreateTime: false));
            return null;
        }
        catch (CrossPasteException error)
        {
            return FfiErrorFormatter.Describe(error);
        }
    }

    public async Task<string?> CutPasteAsync(long pasteId)
    {
        var host = _host;
        if (host is null)
        {
            return "CrossPaste host is not running.";
        }

        try
        {
            await Task.Run(() => host.CutPaste(pasteId, CutUndoDelayMs));
            SetPendingCut(pasteId);
            return null;
        }
        catch (CrossPasteException error)
        {
            return FfiErrorFormatter.Describe(error);
        }
    }

    public async Task CancelCutAsync()
    {
        var host = _host;
        var pasteId = _pendingCutPasteId;
        ClearPendingCut();
        if (host is null || pasteId is null)
        {
            return;
        }

        try
        {
            await Task.Run(() => host.CancelCut(pasteId.Value));
        }
        catch (CrossPasteException error)
        {
            _lastError = FfiErrorFormatter.Describe(error);
            NotifyChanged();
        }
    }

    public async Task DeletePasteAsync(long pasteId)
    {
        var host = _host;
        if (host is null)
        {
            return;
        }

        try
        {
            await Task.Run(() => host.DeletePaste(pasteId));
        }
        catch (CrossPasteException error)
        {
            _lastError = FfiErrorFormatter.Describe(error);
            NotifyChanged();
        }
    }

    public async Task<PasteDetailViewModel?> GetPasteDetailAsync(long pasteId)
    {
        var host = _host;
        if (host is null)
        {
            return null;
        }

        try
        {
            return await Task.Run(() => host.GetPasteDetail(pasteId));
        }
        catch (CrossPasteException error)
        {
            _lastError = FfiErrorFormatter.Describe(error);
            NotifyChanged();
            return null;
        }
    }

    public Task LoadMoreAsync()
    {
        if (!HasCurrentGenerationResults || _isLoadingMore || !_hasMore || _nextCursor is null || _host is null)
        {
            return Task.CompletedTask;
        }

        var host = _host;
        var epoch = _subscriptionEpoch;
        var generation = _currentGeneration;
        var cursor = _nextCursor;
        var search = _searchText;
        var kind = _selectedKind;
        var tagId = _selectedTagId;

        CancelLoadMore();
        var cts = new CancellationTokenSource();
        _loadMoreCts = cts;
        _isLoadingMore = true;
        _lastError = null;
        NotifyChanged();

        var query = BuildQuery(generation, search, kind, tagId, after: cursor);

        return Task.Run(() =>
        {
            if (cts.IsCancellationRequested)
            {
                return;
            }

            try
            {
                var page = host.QueryHistoryPage(query);
                if (cts.IsCancellationRequested)
                {
                    return;
                }

                _dispatcher.TryEnqueue(() => ApplyLoadedPage(epoch, generation, cts, page));
            }
            catch (CrossPasteException error)
            {
                var message = FfiErrorFormatter.Describe(error);
                _dispatcher.TryEnqueue(() => ApplyLoadMoreError(epoch, generation, cts, message));
            }
            catch (Exception ex)
            {
                _dispatcher.TryEnqueue(() => ApplyLoadMoreError(epoch, generation, cts, ex.Message));
            }
        });
    }

    private void SubmitCurrentQuery()
    {
        _currentGeneration++;
        _latestRevision = 0;
        _nextCursor = null;
        _hasMore = false;
        _lastError = null;
        CancelLoadMore();

        if (_subscription is not null)
        {
            var query = BuildQuery(_currentGeneration, _searchText, _selectedKind, _selectedTagId, after: null);
            try
            {
                _subscription.SetQuery(query);
            }
            catch (CrossPasteException error)
            {
                _lastError = FfiErrorFormatter.Describe(error);
            }
        }

        NotifyChanged();
    }

    private void ApplySettingsSnapshot(SettingsSnapshot settings, bool notify)
    {
        var nextHeight = SearchWindowMetrics.ClampHeight(settings.SearchWindowHeight);
        var changed = Math.Abs(nextHeight - _searchWindowHeight) > 0.01
            || _searchWindowCoverTaskbar != settings.SearchWindowCoverTaskbar
            || _themeMode != settings.ThemeMode;

        _searchWindowHeight = nextHeight;
        _searchWindowCoverTaskbar = settings.SearchWindowCoverTaskbar;
        _themeMode = settings.ThemeMode;

        if (notify && changed)
        {
            SettingsChanged?.Invoke();
            NotifyChanged();
        }
    }

    private void SetPendingCut(long pasteId)
    {
        ClearPendingCut(notify: false);
        _pendingCutPasteId = pasteId;
        var cts = new CancellationTokenSource();
        _pendingCutCts = cts;
        NotifyChanged();

        _ = Task.Delay((int)CutUndoDelayMs, cts.Token).ContinueWith(
            t =>
            {
                if (!t.IsCanceled)
                {
                    _dispatcher.TryEnqueue(() =>
                    {
                        if (_pendingCutPasteId == pasteId)
                        {
                            ClearPendingCut();
                        }
                    });
                }
            },
            TaskScheduler.Default);
    }

    private void ClearPendingCut(bool notify = true)
    {
        if (_pendingCutCts is not null)
        {
            _pendingCutCts.Cancel();
            _pendingCutCts.Dispose();
            _pendingCutCts = null;
        }
        var hadPending = _pendingCutPasteId.HasValue;
        _pendingCutPasteId = null;
        if (notify && hadPending)
        {
            NotifyChanged();
        }
    }

    private void ApplyLiveSnapshot(ulong epoch, HistorySnapshot snapshot)
    {
        if (epoch != _subscriptionEpoch)
        {
            return;
        }

        if (snapshot.QueryGeneration < _currentGeneration)
        {
            return;
        }

        if (snapshot.QueryGeneration == _currentGeneration && snapshot.Revision < _latestRevision)
        {
            return;
        }

        _displayedGeneration = snapshot.QueryGeneration;
        _latestRevision = snapshot.Revision;
        _lastError = null;
        CancelLoadMore();

        _items = snapshot.Items.ToList();
        _nextCursor = snapshot.NextCursor;
        _hasMore = snapshot.HasMore;
        ReconcileSelection();
        NotifyChanged();
        RefreshRelativeTimes();
    }

    private void ApplyLoadedPage(
        ulong epoch,
        ulong generation,
        CancellationTokenSource cts,
        HistorySnapshot page)
    {
        if (epoch != _subscriptionEpoch || generation != _currentGeneration || !ReferenceEquals(_loadMoreCts, cts))
        {
            return;
        }

        _isLoadingMore = false;
        _loadMoreCts = null;

        var seenIds = new HashSet<long>(_items.Select(item => item.Id));
        foreach (var item in page.Items)
        {
            if (seenIds.Add(item.Id))
            {
                _items.Add(item);
            }
        }

        _nextCursor = page.NextCursor;
        _hasMore = page.HasMore;
        ReconcileSelection();
        NotifyChanged();
        RefreshRelativeTimes();
    }

    private void ApplyLoadMoreError(
        ulong epoch,
        ulong generation,
        CancellationTokenSource cts,
        string message)
    {
        if (epoch != _subscriptionEpoch || generation != _currentGeneration || !ReferenceEquals(_loadMoreCts, cts))
        {
            return;
        }

        _isLoadingMore = false;
        _loadMoreCts = null;
        _lastError = message;
        NotifyChanged();
    }

    private void ReconcileSelection()
    {
        if (_items.Count == 0)
        {
            _selectedPasteId = null;
            return;
        }

        if (_selectedPasteId is long id && _items.Any(item => item.Id == id))
        {
            return;
        }

        _selectedPasteId = _items[0].Id;
    }

    private void CancelLoadMore()
    {
        if (_loadMoreCts is not null)
        {
            _loadMoreCts.Cancel();
            _loadMoreCts.Dispose();
            _loadMoreCts = null;
        }
        _isLoadingMore = false;
    }

    private HistoryQuery BuildQuery(
        ulong generation,
        string searchText,
        PasteKind? kind,
        long? tagId,
        HistoryCursor? after) =>
        new(
            Generation: generation,
            SearchText: searchText,
            KindFilter: kind is PasteKind k ? [k] : Array.Empty<PasteKind>(),
            LocalOnly: null,
            TagId: tagId,
            Limit: _pageLimit,
            After: after);

    private void NotifyChanged() => StateChanged?.Invoke();

    public void Dispose()
    {
        ClearPendingCut(notify: false);
        DetachInternal(notify: false);
    }
}
