using CrossPaste.FFI;

namespace CrossPaste.Core;

public interface IPasteKeystrokeDispatcher
{
    /// <summary>
    /// Attempts to inject the full Ctrl+V keystroke sequence into the active foreground window.
    /// Returns <c>true</c> only if the OS accepted all keystroke events.
    /// </summary>
    bool SendCtrlV();

    /// <summary>
    /// Attempts to inject the configured system paste shortcut chord into the active foreground window.
    /// </summary>
    bool SendPasteShortcut(WindowsPasteKeySpec spec) => SendCtrlV();
}

public abstract record PasteDispatchResult
{
    public sealed record PastedAutomatically(long PasteId) : PasteDispatchResult;
    public sealed record CopiedManualPasteRequired(long PasteId) : PasteDispatchResult;
    public sealed record Failed(string Message) : PasteDispatchResult;
}

public abstract record ShortcutPasteDispatchResult
{
    public sealed record NoItemAvailable : ShortcutPasteDispatchResult;
    public sealed record PastedAutomatically : ShortcutPasteDispatchResult;
    public sealed record CopiedManualPasteRequired : ShortcutPasteDispatchResult;
    public sealed record Failed(string Message) : ShortcutPasteDispatchResult;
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
        Action<PasteDispatchResult> onComplete,
        WindowsPasteKeySpec? pasteSpec = null,
        Action? onBeforeSendKeystroke = null)
    {
        if (Interlocked.CompareExchange(ref _inFlight, 1, 0) != 0)
        {
            return false;
        }

        var effectiveSpec = pasteSpec ?? WindowsPasteKeySpec.DefaultCtrlV;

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

                onBeforeSendKeystroke?.Invoke();
                if (!_keystrokeDispatcher.SendPasteShortcut(effectiveSpec))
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

    /// <summary>
    /// Executes one of the 4 global shortcut paste actions (<see cref="ShortcutPasteKind"/>),
    /// matching Kotlin <c>DesktopShortKeysAction.kt</c>: writes the resolved item to the clipboard,
    /// waits for held shortcut modifiers to release so they do not merge into the synthetic paste
    /// chord, verifies the original foreground window is still active, temporarily suppresses hotkey
    /// re-entry, and injects the configured paste shortcut.
    /// Falls back to <see cref="ShortcutPasteDispatchResult.CopiedManualPasteRequired"/> when
    /// modifiers remain held after timeout, focus changed, or <c>SendInput</c> fails.
    /// </summary>
    public bool PerformGlobalShortcutPaste(
        ShortcutPasteKind kind,
        ICrossPasteHost host,
        WindowsPasteKeySpec pasteSpec,
        Func<bool> areShortcutModifiersDown,
        Action? onBeforeSendKeystroke,
        Action<ShortcutPasteDispatchResult> onComplete,
        Func<bool>? isTargetForeground = null,
        TimeSpan? modifierReleaseTimeout = null,
        TimeSpan? modifierPollInterval = null,
        TimeSpan? releaseSettleDelay = null)
    {
        if (Interlocked.CompareExchange(ref _inFlight, 1, 0) != 0)
        {
            return false;
        }

        var timeout = modifierReleaseTimeout ?? TimeSpan.FromMilliseconds(800);
        var poll = modifierPollInterval ?? TimeSpan.FromMilliseconds(15);
        var settle = releaseSettleDelay ?? TimeSpan.FromMilliseconds(40);

        _ = Task.Run(async () =>
        {
            try
            {
                var outcome = host.PrepareShortcutPaste(kind);
                if (outcome is null)
                {
                    CompleteShortcut(onComplete, new ShortcutPasteDispatchResult.NoItemAvailable());
                    return;
                }

                if (!outcome.WrittenToClipboard)
                {
                    CompleteShortcut(onComplete, new ShortcutPasteDispatchResult.Failed("Failed to write item to clipboard."));
                    return;
                }

                if (!outcome.ReadyToPaste)
                {
                    CompleteShortcut(onComplete, new ShortcutPasteDispatchResult.CopiedManualPasteRequired());
                    return;
                }

                var modifiersReleased = await WaitUntilModifiersReleasedAsync(
                    areShortcutModifiersDown,
                    timeout,
                    poll,
                    settle).ConfigureAwait(false);
                if (!modifiersReleased)
                {
                    CompleteShortcut(onComplete, new ShortcutPasteDispatchResult.CopiedManualPasteRequired());
                    return;
                }

                if (isTargetForeground is not null && !isTargetForeground())
                {
                    CompleteShortcut(onComplete, new ShortcutPasteDispatchResult.CopiedManualPasteRequired());
                    return;
                }

                onBeforeSendKeystroke?.Invoke();
                if (!_keystrokeDispatcher.SendPasteShortcut(pasteSpec))
                {
                    CompleteShortcut(onComplete, new ShortcutPasteDispatchResult.CopiedManualPasteRequired());
                    return;
                }

                CompleteShortcut(onComplete, new ShortcutPasteDispatchResult.PastedAutomatically());
            }
            catch (CrossPasteException error)
            {
                CompleteShortcut(onComplete, new ShortcutPasteDispatchResult.Failed(FfiErrorFormatter.Describe(error)));
            }
            catch (Exception ex)
            {
                CompleteShortcut(onComplete, new ShortcutPasteDispatchResult.Failed(ex.Message));
            }
        });

        return true;
    }

    private static async Task<bool> WaitUntilModifiersReleasedAsync(
        Func<bool> areShortcutModifiersDown,
        TimeSpan timeout,
        TimeSpan pollInterval,
        TimeSpan releaseSettleDelay)
    {
        if (areShortcutModifiersDown())
        {
            var deadline = DateTime.UtcNow + timeout;
            while (DateTime.UtcNow < deadline && areShortcutModifiersDown())
            {
                await Task.Delay(pollInterval).ConfigureAwait(false);
            }

            if (areShortcutModifiersDown())
            {
                return false;
            }
        }

        if (releaseSettleDelay > TimeSpan.Zero)
        {
            await Task.Delay(releaseSettleDelay).ConfigureAwait(false);
        }

        return !areShortcutModifiersDown();
    }

    private void CompleteShortcut(
        Action<ShortcutPasteDispatchResult> onComplete,
        ShortcutPasteDispatchResult result)
    {
        Interlocked.Exchange(ref _inFlight, 0);
        _dispatcher.TryEnqueue(() => onComplete(result));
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
