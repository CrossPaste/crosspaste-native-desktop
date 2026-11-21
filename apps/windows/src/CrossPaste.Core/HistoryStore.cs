using CrossPaste.FFI;

namespace CrossPaste.Core;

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

/// <summary>
/// Owns bounded history/search state for a single panel view: monotonic query generation tracking,
/// watch-coalesced live subscriptions, <c>(created_at_ms, id)</c> cursor pagination, and stable-ID
/// selection reconciliation.
/// </summary>
public sealed class HistoryStore : IDisposable
{
    public const uint DefaultPageLimit = 40;

    private readonly IUiDispatcher _dispatcher;
    private readonly uint _pageLimit;

    private ICrossPasteHost? _host;
    private ISubscriptionHandle? _subscription;
    private HistoryListenerBridge? _listenerBridge;
    private CancellationTokenSource? _loadMoreCts;

    private ulong _subscriptionEpoch;
    private ulong _currentGeneration;
    private ulong _displayedGeneration;
    private ulong _latestRevision;
    private string _searchText = string.Empty;
    private List<PasteCardViewModel> _items = new();
    private HistoryCursor? _nextCursor;
    private bool _hasMore;
    private bool _isLoadingMore;
    private long? _selectedPasteId;
    private string? _lastError;

    public HistoryStore(IUiDispatcher dispatcher, uint pageLimit = DefaultPageLimit)
    {
        _dispatcher = dispatcher;
        _pageLimit = pageLimit == 0 ? DefaultPageLimit : pageLimit;
    }

    public event Action? StateChanged;

    public IReadOnlyList<PasteCardViewModel> Items => _items;
    public string SearchText => _searchText;
    public ulong CurrentGeneration => _currentGeneration;
    public ulong DisplayedGeneration => _displayedGeneration;
    public bool HasCurrentGenerationResults => _currentGeneration > 0 && _displayedGeneration == _currentGeneration;
    public ulong LatestRevision => _latestRevision;
    public HistoryCursor? NextCursor => _nextCursor;
    public bool HasMore => HasCurrentGenerationResults && _hasMore;
    public bool IsLoadingMore => _isLoadingMore;
    public long? SelectedPasteId => HasCurrentGenerationResults ? _selectedPasteId : null;
    public string? LastError => _lastError;
    public bool IsAttached => _subscription is not null;

    public PasteCardViewModel? SelectedItem =>
        SelectedPasteId is long id ? _items.FirstOrDefault(item => item.Id == id) : null;

    public void Attach(ICrossPasteHost host)
    {
        Detach();

        _host = host;
        _subscriptionEpoch++;
        var epoch = _subscriptionEpoch;
        _currentGeneration++;
        _latestRevision = 0;
        _lastError = null;

        var initialQuery = BuildQuery(_currentGeneration, _searchText, after: null);
        var bridge = new HistoryListenerBridge(_dispatcher, snapshot => ApplyLiveSnapshot(epoch, snapshot));

        try
        {
            var handle = host.SubscribeHistory(initialQuery, bridge);
            _listenerBridge = bridge;
            _subscription = handle;
            NotifyChanged();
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

        _host = null;
        _isLoadingMore = false;
        if (notify)
        {
            NotifyChanged();
        }
    }

    public void UpdateSearchText(string newSearchText)
    {
        var normalized = newSearchText ?? string.Empty;
        if (string.Equals(_searchText, normalized, StringComparison.Ordinal))
        {
            return;
        }

        _searchText = normalized;
        _currentGeneration++;
        _latestRevision = 0;
        _nextCursor = null;
        _hasMore = false;
        _lastError = null;
        CancelLoadMore();

        if (_subscription is not null)
        {
            var query = BuildQuery(_currentGeneration, _searchText, after: null);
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

        CancelLoadMore();
        var cts = new CancellationTokenSource();
        _loadMoreCts = cts;
        _isLoadingMore = true;
        _lastError = null;
        NotifyChanged();

        var query = BuildQuery(generation, search, after: cursor);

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

    private void ApplyLiveSnapshot(ulong epoch, HistorySnapshot snapshot)
    {
        if (epoch != _subscriptionEpoch)
        {
            return;
        }

        // Discard late responses belonging to an older query generation.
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

    private HistoryQuery BuildQuery(ulong generation, string searchText, HistoryCursor? after) =>
        new(
            Generation: generation,
            SearchText: searchText,
            KindFilter: Array.Empty<PasteKind>(),
            LocalOnly: null,
            TagId: null,
            Limit: _pageLimit,
            After: after);

    private void NotifyChanged() => StateChanged?.Invoke();

    public void Dispose()
    {
        DetachInternal(notify: false);
    }
}
