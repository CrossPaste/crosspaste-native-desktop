using CrossPaste.FFI;

namespace CrossPaste.Core;

internal sealed class NotificationListenerBridge : NotificationListener
{
    private readonly object _gate = new();
    private readonly IUiDispatcher _dispatcher;
    private readonly Action<UiNotification> _onDeliver;
    private bool _isActive = true;

    public NotificationListenerBridge(IUiDispatcher dispatcher, Action<UiNotification> onDeliver)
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

    public void OnNotification(UiNotification notification)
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

            _onDeliver(notification);
        });
    }
}

/// <summary>
/// Shared observable toast notification store backed by Rust's <c>NotificationService</c>,
/// mirroring Kotlin <c>NotificationHost.kt</c> and macOS <c>NotificationStore.swift</c>.
/// </summary>
public sealed class NotificationStore : IDisposable
{
    public const int MaxActiveToasts = 5;

    private readonly IUiDispatcher _dispatcher;
    private readonly Func<TimeSpan, CancellationToken, Task> _delayAsync;
    private readonly List<UiNotification> _activeToasts = new();
    private readonly Dictionary<ulong, CancellationTokenSource> _expiryTokens = new();

    private ICrossPasteHost? _host;
    private INotificationSubscriptionHandle? _subscription;
    private NotificationListenerBridge? _listenerBridge;
    private ulong _localIdSeed = 1_000_000;
    private bool _hasSavedNotifications;

    public NotificationStore(
        IUiDispatcher dispatcher,
        Func<TimeSpan, CancellationToken, Task>? delayAsync = null)
    {
        _dispatcher = dispatcher;
        _delayAsync = delayAsync ?? ((delay, ct) => Task.Delay(delay, ct));
    }

    public event Action? StateChanged;

    public IReadOnlyList<UiNotification> ActiveToasts => _activeToasts;

    public bool HasSavedNotifications
    {
        get => _hasSavedNotifications;
        set
        {
            if (_hasSavedNotifications != value)
            {
                _hasSavedNotifications = value;
                StateChanged?.Invoke();
            }
        }
    }

    public void Attach(ICrossPasteHost host)
    {
        Detach();
        _host = host;

        var bridge = new NotificationListenerBridge(_dispatcher, Enqueue);
        _listenerBridge = bridge;
        try
        {
            _subscription = host.SubscribeNotifications(bridge);
        }
        catch
        {
            // Keep store operational for local fallback notices even if host subscription fails.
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

        CancelAllExpiryTimers();
        _host = null;
    }

    public void Enqueue(UiNotification notification)
    {
        _activeToasts.RemoveAll(existing => existing.Id == notification.Id);
        _activeToasts.Insert(0, notification);
        while (_activeToasts.Count > MaxActiveToasts)
        {
            var evicted = _activeToasts[^1];
            _activeToasts.RemoveAt(_activeToasts.Count - 1);
            CancelExpiryTimer(evicted.Id);
        }

        if (notification.DurationMs is ulong durationMs && durationMs > 0)
        {
            ScheduleExpiry(notification.Id, durationMs);
        }
        else
        {
            CancelExpiryTimer(notification.Id);
        }

        StateChanged?.Invoke();
    }

    public void PushLocal(
        string title,
        string? message = null,
        NotificationMessageType messageType = NotificationMessageType.Info,
        ulong? durationMs = 3_000)
    {
        _localIdSeed++;
        Enqueue(new UiNotification(
            Id: _localIdSeed,
            Title: title,
            Message: message,
            MessageType: messageType,
            DurationMs: durationMs));
    }

    public void Dismiss(ulong id)
    {
        CancelExpiryTimer(id);
        var removed = _activeToasts.RemoveAll(t => t.Id == id);
        if (removed > 0)
        {
            StateChanged?.Invoke();
        }
    }

    private void ScheduleExpiry(ulong id, ulong durationMs)
    {
        CancelExpiryTimer(id);
        var cts = new CancellationTokenSource();
        _expiryTokens[id] = cts;

        var clampedMs = Math.Min(durationMs, (ulong)int.MaxValue);
        _ = ExpireAfterDelayAsync(id, TimeSpan.FromMilliseconds(clampedMs), cts);
    }

    private async Task ExpireAfterDelayAsync(ulong id, TimeSpan delay, CancellationTokenSource cts)
    {
        try
        {
            await _delayAsync(delay, cts.Token).ConfigureAwait(false);
        }
        catch (OperationCanceledException)
        {
            return;
        }

        if (cts.IsCancellationRequested)
        {
            return;
        }

        _dispatcher.TryEnqueue(() =>
        {
            if (_expiryTokens.TryGetValue(id, out var current) && ReferenceEquals(current, cts))
            {
                Dismiss(id);
            }
        });
    }

    private void CancelExpiryTimer(ulong id)
    {
        if (_expiryTokens.Remove(id, out var cts))
        {
            cts.Cancel();
            cts.Dispose();
        }
    }

    private void CancelAllExpiryTimers()
    {
        foreach (var cts in _expiryTokens.Values)
        {
            cts.Cancel();
            cts.Dispose();
        }
        _expiryTokens.Clear();
    }

    public void Dispose()
    {
        Detach();
    }
}
