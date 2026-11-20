using CrossPaste.FFI;

namespace CrossPaste.Core;

public interface IPasteKeystrokeDispatcher
{
    /// <summary>
    /// Attempts to inject the full Ctrl+V keystroke sequence into the active foreground window.
    /// Returns <c>true</c> only if the OS accepted all keystroke events.
    /// </summary>
    bool SendCtrlV();
}

public abstract record PasteDispatchResult
{
    public sealed record PastedAutomatically(long PasteId) : PasteDispatchResult;
    public sealed record CopiedManualPasteRequired(long PasteId) : PasteDispatchResult;
    public sealed record Failed(string Message) : PasteDispatchResult;
}

/// <summary>
/// Coordinates writing a selected paste via <see cref="ICrossPasteHost.PasteSelected"/>, hiding
/// the floating panel, restoring focus to the previously foreground window, verifying that the
/// target window is active before posting <c>Ctrl+V</c>, and degrading cleanly when automatic
/// paste or clipboard writeback is unavailable.
/// </summary>
public sealed class PasteActionController
{
    private readonly IUiDispatcher _dispatcher;
    private readonly IPasteKeystrokeDispatcher _keystrokeDispatcher;
    private readonly TimeSpan _focusRestoreDelay;
    private readonly TimeSpan _focusPollInterval;
    private readonly TimeSpan _focusRestoreTimeout;

    private int _inFlight;

    public PasteActionController(
        IUiDispatcher dispatcher,
        IPasteKeystrokeDispatcher keystrokeDispatcher,
        TimeSpan? focusRestoreDelay = null,
        TimeSpan? focusPollInterval = null,
        TimeSpan? focusRestoreTimeout = null)
    {
        _dispatcher = dispatcher;
        _keystrokeDispatcher = keystrokeDispatcher;
        _focusRestoreDelay = focusRestoreDelay ?? TimeSpan.FromMilliseconds(40);
        _focusPollInterval = focusPollInterval ?? TimeSpan.FromMilliseconds(15);
        _focusRestoreTimeout = focusRestoreTimeout ?? TimeSpan.FromMilliseconds(250);
    }

    public bool IsPasteInFlight => Volatile.Read(ref _inFlight) != 0;

    public bool PerformPaste(
        long pasteId,
        PasteWriteMode mode,
        ICrossPasteHost host,
        Action onBeforeFocusRestore,
        Func<bool> restoreFocus,
        Func<bool> isTargetForeground,
        Action<PasteDispatchResult> onComplete)
    {
        if (Interlocked.CompareExchange(ref _inFlight, 1, 0) != 0)
        {
            return false;
        }

        _ = Task.Run(async () =>
        {
            try
            {
                var outcome = host.PasteSelected(pasteId, mode);
                if (!outcome.WrittenToClipboard)
                {
                    Complete(onComplete, new PasteDispatchResult.Failed("Failed to write item to clipboard."));
                    return;
                }

                var restoreTcs = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
                if (!_dispatcher.TryEnqueue(() =>
                {
                    try
                    {
                        onBeforeFocusRestore();
                        var restored = restoreFocus();
                        restoreTcs.TrySetResult(restored);
                    }
                    catch
                    {
                        restoreTcs.TrySetResult(false);
                    }
                }))
                {
                    Complete(onComplete, new PasteDispatchResult.CopiedManualPasteRequired(pasteId));
                    return;
                }

                var activationRequested = await restoreTcs.Task.ConfigureAwait(false);
                if (!outcome.ReadyToPaste || !activationRequested)
                {
                    Complete(onComplete, new PasteDispatchResult.CopiedManualPasteRequired(pasteId));
                    return;
                }

                var focused = await WaitForTargetFocusAsync(isTargetForeground).ConfigureAwait(false);
                if (!focused)
                {
                    Complete(onComplete, new PasteDispatchResult.CopiedManualPasteRequired(pasteId));
                    return;
                }

                if (_focusRestoreDelay > TimeSpan.Zero)
                {
                    await Task.Delay(_focusRestoreDelay).ConfigureAwait(false);
                }

                if (!isTargetForeground())
                {
                    Complete(onComplete, new PasteDispatchResult.CopiedManualPasteRequired(pasteId));
                    return;
                }

                if (!_keystrokeDispatcher.SendCtrlV())
                {
                    Complete(onComplete, new PasteDispatchResult.CopiedManualPasteRequired(pasteId));
                    return;
                }

                Complete(onComplete, new PasteDispatchResult.PastedAutomatically(pasteId));
            }
            catch (CrossPasteException error)
            {
                Complete(onComplete, new PasteDispatchResult.Failed(FfiErrorFormatter.Describe(error)));
            }
            catch (Exception ex)
            {
                Complete(onComplete, new PasteDispatchResult.Failed(ex.Message));
            }
        });

        return true;
    }

    private async Task<bool> WaitForTargetFocusAsync(Func<bool> isTargetForeground)
    {
        if (isTargetForeground())
        {
            return true;
        }

        var deadline = DateTime.UtcNow + _focusRestoreTimeout;
        while (DateTime.UtcNow < deadline)
        {
            await Task.Delay(_focusPollInterval).ConfigureAwait(false);
            if (isTargetForeground())
            {
                return true;
            }
        }

        return isTargetForeground();
    }

    private void Complete(Action<PasteDispatchResult> onComplete, PasteDispatchResult result)
    {
        Interlocked.Exchange(ref _inFlight, 0);
        _dispatcher.TryEnqueue(() => onComplete(result));
    }
}
