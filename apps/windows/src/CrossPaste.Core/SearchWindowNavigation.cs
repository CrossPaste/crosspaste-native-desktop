namespace CrossPaste.Core;

public enum SearchFocusZone
{
    SearchInput,
    TypeFilter,
    TagBar,
    Settings,
    PasteList,
}

public enum SearchKeyPhase
{
    Preview,
    Bubble,
}

public enum SearchKeyCode
{
    Tab,
    Enter,
    Space,
    Left,
    Right,
    Up,
    Down,
    LetterN,
    LetterP,
    Escape,
    Other,
}

public readonly record struct SearchKeyStroke(
    SearchKeyCode Key,
    bool IsCtrlPressed = false,
    bool IsShiftPressed = false,
    bool IsAltPressed = false,
    bool IsMetaPressed = false)
{
    public bool HasNoModifier =>
        !IsCtrlPressed && !IsShiftPressed && !IsAltPressed && !IsMetaPressed;
}

public readonly record struct SearchKeyState(
    SearchFocusZone Zone,
    bool IsSearchCaretAtEnd = true,
    bool IsSearchEmpty = true,
    bool IsTypeMenuOpen = false,
    bool IsRightToLeft = false);

public enum SearchWindowKeyAction
{
    Paste,
    SelectPrev,
    SelectNext,
    OpenTypeMenu,
    HighlightPrevType,
    HighlightNextType,
    ConfirmType,
    HighlightPrevTag,
    HighlightNextTag,
    ActivateTag,
    OpenSettings,
    FocusSearchInput,
    FocusTypeFilter,
    FocusTagBar,
    FocusTagBarEnd,
    FocusSettings,
    FocusPasteList,
    Consume,
}

/// <summary>
/// 1:1 port of Kotlin <c>resolveSearchWindowKey</c> (<c>SearchWindowKeys.kt</c>).
/// </summary>
public static class SearchWindowKeyRouter
{
    private static readonly (SearchFocusZone Zone, SearchWindowKeyAction Action)[] TabOrder =
    [
        (SearchFocusZone.SearchInput, SearchWindowKeyAction.FocusSearchInput),
        (SearchFocusZone.TypeFilter, SearchWindowKeyAction.FocusTypeFilter),
        (SearchFocusZone.TagBar, SearchWindowKeyAction.FocusTagBar),
        (SearchFocusZone.Settings, SearchWindowKeyAction.FocusSettings),
        (SearchFocusZone.PasteList, SearchWindowKeyAction.FocusPasteList),
    ];

    public static SearchWindowKeyAction? Resolve(
        SearchKeyPhase phase,
        SearchKeyState state,
        SearchKeyStroke stroke)
    {
        return phase switch
        {
            SearchKeyPhase.Preview => ResolveTabKey(state.Zone, stroke) ?? ResolvePreviewKey(state, stroke),
            SearchKeyPhase.Bubble => ResolveBubbleKey(state, stroke),
            _ => null,
        };
    }

    private static SearchKeyCode LogicalKey(SearchKeyCode key, bool isRightToLeft)
    {
        if (!isRightToLeft)
        {
            return key;
        }
        return key switch
        {
            SearchKeyCode.Left => SearchKeyCode.Right,
            SearchKeyCode.Right => SearchKeyCode.Left,
            _ => key,
        };
    }

    private static SearchWindowKeyAction? ResolveTabKey(SearchFocusZone zone, SearchKeyStroke stroke)
    {
        if (stroke.Key != SearchKeyCode.Tab || stroke.IsCtrlPressed || stroke.IsAltPressed || stroke.IsMetaPressed)
        {
            return null;
        }

        var index = Array.FindIndex(TabOrder, entry => entry.Zone == zone);
        if (index < 0)
        {
            return null;
        }

        var step = stroke.IsShiftPressed ? TabOrder.Length - 1 : 1;
        var target = TabOrder[(index + step) % TabOrder.Length].Action;
        if (stroke.IsShiftPressed && target == SearchWindowKeyAction.FocusTagBar)
        {
            return SearchWindowKeyAction.FocusTagBarEnd;
        }

        return target;
    }

    private static SearchWindowKeyAction? ResolvePreviewKey(SearchKeyState state, SearchKeyStroke stroke)
    {
        var key = LogicalKey(stroke.Key, state.IsRightToLeft);
        switch (state.Zone)
        {
            case SearchFocusZone.SearchInput:
                if (key == SearchKeyCode.Down)
                {
                    return SearchWindowKeyAction.FocusPasteList;
                }
                var canLeaveSearchInput = state.IsRightToLeft ? state.IsSearchEmpty : state.IsSearchCaretAtEnd;
                if (key == SearchKeyCode.Right && stroke.HasNoModifier && canLeaveSearchInput)
                {
                    return SearchWindowKeyAction.FocusTypeFilter;
                }
                return null;

            case SearchFocusZone.TypeFilter:
                return state.IsTypeMenuOpen
                    ? ResolveTypeMenuKey(stroke)
                    : ResolveTypeFilterKey(key);

            case SearchFocusZone.TagBar:
                return key switch
                {
                    SearchKeyCode.Left => SearchWindowKeyAction.HighlightPrevTag,
                    SearchKeyCode.Right => SearchWindowKeyAction.HighlightNextTag,
                    SearchKeyCode.Enter or SearchKeyCode.Space => SearchWindowKeyAction.ActivateTag,
                    SearchKeyCode.Down => SearchWindowKeyAction.FocusPasteList,
                    _ => null,
                };

            case SearchFocusZone.Settings:
                return key switch
                {
                    SearchKeyCode.Left => SearchWindowKeyAction.FocusTagBarEnd,
                    SearchKeyCode.Enter or SearchKeyCode.Space => SearchWindowKeyAction.OpenSettings,
                    SearchKeyCode.Down => SearchWindowKeyAction.FocusPasteList,
                    _ => null,
                };

            case SearchFocusZone.PasteList:
            default:
                return null;
        }
    }

    private static SearchWindowKeyAction ResolveTypeFilterKey(SearchKeyCode key) => key switch
    {
        SearchKeyCode.Enter or SearchKeyCode.Space => SearchWindowKeyAction.OpenTypeMenu,
        SearchKeyCode.Left or SearchKeyCode.Up => SearchWindowKeyAction.FocusSearchInput,
        SearchKeyCode.Right => SearchWindowKeyAction.FocusTagBar,
        SearchKeyCode.Down => SearchWindowKeyAction.FocusPasteList,
        _ => SearchWindowKeyAction.Consume,
    };

    private static SearchWindowKeyAction ResolveTypeMenuKey(SearchKeyStroke stroke) => stroke.Key switch
    {
        SearchKeyCode.Up => SearchWindowKeyAction.HighlightPrevType,
        SearchKeyCode.Down => SearchWindowKeyAction.HighlightNextType,
        SearchKeyCode.Enter or SearchKeyCode.Space => SearchWindowKeyAction.ConfirmType,
        _ => SearchWindowKeyAction.Consume,
    };

    private static SearchWindowKeyAction? ResolveBubbleKey(SearchKeyState state, SearchKeyStroke stroke)
    {
        if (state.Zone is SearchFocusZone.TypeFilter or SearchFocusZone.TagBar or SearchFocusZone.Settings)
        {
            return null;
        }

        var key = LogicalKey(stroke.Key, state.IsRightToLeft);
        return key switch
        {
            SearchKeyCode.Enter => !stroke.IsCtrlPressed && !stroke.IsAltPressed && !stroke.IsMetaPressed
                ? SearchWindowKeyAction.Paste
                : null,
            SearchKeyCode.Up => stroke.HasNoModifier ? SearchWindowKeyAction.FocusSearchInput : null,
            SearchKeyCode.Left => stroke.HasNoModifier ? SearchWindowKeyAction.SelectPrev : null,
            SearchKeyCode.Right => stroke.HasNoModifier ? SearchWindowKeyAction.SelectNext : null,
            SearchKeyCode.LetterN => stroke.IsCtrlPressed && !stroke.IsShiftPressed && !stroke.IsAltPressed && !stroke.IsMetaPressed
                ? SearchWindowKeyAction.SelectNext
                : null,
            SearchKeyCode.LetterP => stroke.IsCtrlPressed && !stroke.IsShiftPressed && !stroke.IsAltPressed && !stroke.IsMetaPressed
                ? SearchWindowKeyAction.SelectPrev
                : null,
            _ => null,
        };
    }
}

/// <summary>
/// Serializes commits of a single inline card title edit session so Enter and LostFocus cannot
/// double-commit; blank text reverts immediately, and save failures unlock for retry.
/// Matches Kotlin <c>TitleEditCommitter.kt</c>.
/// </summary>
public sealed class TitleEditCommitter
{
    private bool _committing;

    public void Reset() => _committing = false;

    public async Task CommitAsync(
        string text,
        string originalTitle,
        Func<string, Task<bool>> updateNameAsync,
        Action onRevert,
        Action<string> onSaved,
        Action onFailure)
    {
        if (_committing)
        {
            return;
        }
        _committing = true;

        var trimmed = (text ?? string.Empty).Trim();
        if (string.IsNullOrEmpty(trimmed))
        {
            _committing = false;
            onRevert();
            return;
        }

        if (string.Equals(trimmed, originalTitle, StringComparison.Ordinal))
        {
            _committing = false;
            onSaved(trimmed);
            return;
        }

        bool succeeded;
        try
        {
            succeeded = await updateNameAsync(trimmed);
        }
        catch
        {
            succeeded = false;
        }

        _committing = false;
        if (succeeded)
        {
            onSaved(trimmed);
        }
        else
        {
            onFailure();
        }
    }
}
