using CrossPaste.FFI;

namespace CrossPaste.Core;

/// <summary>
/// Thin testable facade over the UniFFI-generated <see cref="AppHost"/>.
/// </summary>
public interface ICrossPasteHost : IDisposable
{
    string AppInstanceId();
    SyncStatus SyncStatus();
    bool IsRunning();
    HistorySnapshot QueryHistoryPage(HistoryQuery query);
    ISubscriptionHandle SubscribeHistory(HistoryQuery initialQuery, HistoryListener listener);
    PasteWriteOutcome CopyPaste(long pasteId, PasteWriteMode mode, bool updateCreateTime);
    PasteWriteOutcome PasteSelected(long pasteId, PasteWriteMode mode);
    void Shutdown();
}

/// <summary>
/// Production <see cref="ICrossPasteHost"/> backed by <c>crosspaste_ffi.dll</c>.
/// </summary>
public sealed class FfiCrossPasteHost : ICrossPasteHost
{
    private readonly AppHost _inner;

    public FfiCrossPasteHost(AppHost inner)
    {
        _inner = inner;
    }

    public static ICrossPasteHost Start() => new FfiCrossPasteHost(AppHost.Start());

    public string AppInstanceId() => _inner.AppInstanceId();
    public SyncStatus SyncStatus() => _inner.SyncStatus();
    public bool IsRunning() => _inner.IsRunning();
    public HistorySnapshot QueryHistoryPage(HistoryQuery query) => _inner.QueryHistoryPage(query);

    public ISubscriptionHandle SubscribeHistory(HistoryQuery initialQuery, HistoryListener listener)
        => _inner.SubscribeHistory(initialQuery, listener);

    public PasteWriteOutcome CopyPaste(long pasteId, PasteWriteMode mode, bool updateCreateTime)
        => _inner.CopyPaste(pasteId, mode, updateCreateTime);

    public PasteWriteOutcome PasteSelected(long pasteId, PasteWriteMode mode)
        => _inner.PasteSelected(pasteId, mode);

    public void Shutdown() => _inner.Shutdown();
    public void Dispose() => _inner.Dispose();
}

public static class FfiErrorFormatter
{
    public static string Describe(CrossPasteException error) => error switch
    {
        CrossPasteException.AlreadyRunning ar when !string.IsNullOrEmpty(ar.runningPid)
            => $"Another CrossPaste instance is already running (PID {ar.runningPid}).",
        CrossPasteException.AlreadyRunning
            => "Another CrossPaste instance is already running.",
        CrossPasteException.StartupFailed sf
            => $"CrossPaste failed to start: {sf.message}",
        CrossPasteException.HostStopped
            => "CrossPaste host is stopped.",
        CrossPasteException.Database db
            => $"Database error: {db.message}",
        CrossPasteException.PasteNotFound nf
            => $"Paste item {nf.pasteId} was not found.",
        CrossPasteException.PasteboardUnavailable
            => "System clipboard backend is not yet available on this platform.",
        CrossPasteException.ClipboardWriteFailed wf
            => $"Failed to write to clipboard: {wf.message}",
        _ => error.Message
    };
}
