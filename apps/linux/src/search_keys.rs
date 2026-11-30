//! 1:1 port of Kotlin `SearchWindowKeys.kt`: 5-zone Tab focus navigation and
//! preview/bubble phase keyboard routing for the Search Window.

/// Focus zone inside the Search Window (in `Tab` traversal order).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FocusZone {
    SearchInput,
    TypeFilter,
    TagBar,
    Settings,
    PasteList,
}

/// Dispatch phase: `Preview` runs before focused children (capture), `Bubble` runs after.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyPhase {
    Preview,
    Bubble,
}

/// Logical key pressed, decoupled from GDK so unit tests run without a display server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogicalKey {
    Tab,
    Up,
    Down,
    Left,
    Right,
    Enter,
    Space,
    Escape,
    Char(char),
    Digit(u8), // 1..=9
    Other,
}

/// Keystroke modifiers + logical key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchKeyStroke {
    pub key: LogicalKey,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub meta: bool,
}

impl SearchKeyStroke {
    pub const fn plain(key: LogicalKey) -> Self {
        Self {
            key,
            ctrl: false,
            shift: false,
            alt: false,
            meta: false,
        }
    }

    pub const fn has_no_modifier(self) -> bool {
        !self.ctrl && !self.shift && !self.alt && !self.meta
    }
}

/// Window state consulted by [`resolve_search_window_key`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchKeyState {
    pub zone: FocusZone,
    pub is_search_caret_at_end: bool,
    pub is_type_menu_open: bool,
}

/// Resolved Search Window keyboard command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchWindowKeyAction {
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
    /// Enter the tag bar from its right end (on the `+` add chip).
    FocusTagBarEnd,
    FocusSettings,
    FocusPasteList,
    /// Swallow the key without taking another action.
    Consume,
}

const TAB_ORDER: [(FocusZone, SearchWindowKeyAction); 5] = [
    (
        FocusZone::SearchInput,
        SearchWindowKeyAction::FocusSearchInput,
    ),
    (
        FocusZone::TypeFilter,
        SearchWindowKeyAction::FocusTypeFilter,
    ),
    (FocusZone::TagBar, SearchWindowKeyAction::FocusTagBar),
    (FocusZone::Settings, SearchWindowKeyAction::FocusSettings),
    (FocusZone::PasteList, SearchWindowKeyAction::FocusPasteList),
];

/// Resolves every search window shortcut, matching Kotlin `resolveSearchWindowKey`.
pub fn resolve_search_window_key(
    phase: KeyPhase,
    state: SearchKeyState,
    stroke: SearchKeyStroke,
) -> Option<SearchWindowKeyAction> {
    match phase {
        KeyPhase::Preview => {
            resolve_tab_key(state.zone, stroke).or_else(|| resolve_preview_key(state, stroke))
        }
        KeyPhase::Bubble => resolve_bubble_key(state.zone, stroke),
    }
}

fn resolve_tab_key(zone: FocusZone, stroke: SearchKeyStroke) -> Option<SearchWindowKeyAction> {
    if stroke.key != LogicalKey::Tab || stroke.ctrl || stroke.alt || stroke.meta {
        return None;
    }
    let idx = TAB_ORDER.iter().position(|(z, _)| *z == zone)?;
    let step = if stroke.shift { TAB_ORDER.len() - 1 } else { 1 };
    let target = TAB_ORDER[(idx + step) % TAB_ORDER.len()].1;
    if stroke.shift && target == SearchWindowKeyAction::FocusTagBar {
        Some(SearchWindowKeyAction::FocusTagBarEnd)
    } else {
        Some(target)
    }
}

fn resolve_preview_key(
    state: SearchKeyState,
    stroke: SearchKeyStroke,
) -> Option<SearchWindowKeyAction> {
    match state.zone {
        FocusZone::SearchInput => {
            if stroke.key == LogicalKey::Down {
                Some(SearchWindowKeyAction::FocusPasteList)
            } else if stroke.key == LogicalKey::Right
                && stroke.has_no_modifier()
                && state.is_search_caret_at_end
            {
                Some(SearchWindowKeyAction::FocusTypeFilter)
            } else {
                None
            }
        }
        FocusZone::TypeFilter => {
            if state.is_type_menu_open {
                Some(resolve_type_menu_key(stroke))
            } else {
                Some(resolve_type_filter_key(stroke))
            }
        }
        FocusZone::TagBar => match stroke.key {
            LogicalKey::Left => Some(SearchWindowKeyAction::HighlightPrevTag),
            LogicalKey::Right => Some(SearchWindowKeyAction::HighlightNextTag),
            LogicalKey::Enter | LogicalKey::Space => Some(SearchWindowKeyAction::ActivateTag),
            LogicalKey::Down => Some(SearchWindowKeyAction::FocusPasteList),
            _ => None,
        },
        FocusZone::Settings => match stroke.key {
            LogicalKey::Left => Some(SearchWindowKeyAction::FocusTagBarEnd),
            LogicalKey::Enter | LogicalKey::Space => Some(SearchWindowKeyAction::OpenSettings),
            LogicalKey::Down => Some(SearchWindowKeyAction::FocusPasteList),
            _ => None,
        },
        FocusZone::PasteList => None,
    }
}

fn resolve_type_filter_key(stroke: SearchKeyStroke) -> SearchWindowKeyAction {
    match stroke.key {
        LogicalKey::Enter | LogicalKey::Space => SearchWindowKeyAction::OpenTypeMenu,
        LogicalKey::Left | LogicalKey::Up => SearchWindowKeyAction::FocusSearchInput,
        LogicalKey::Right => SearchWindowKeyAction::FocusTagBar,
        LogicalKey::Down => SearchWindowKeyAction::FocusPasteList,
        _ => SearchWindowKeyAction::Consume,
    }
}

fn resolve_type_menu_key(stroke: SearchKeyStroke) -> SearchWindowKeyAction {
    match stroke.key {
        LogicalKey::Up => SearchWindowKeyAction::HighlightPrevType,
        LogicalKey::Down => SearchWindowKeyAction::HighlightNextType,
        LogicalKey::Enter | LogicalKey::Space => SearchWindowKeyAction::ConfirmType,
        _ => SearchWindowKeyAction::Consume,
    }
}

fn is_self_contained_zone(zone: FocusZone) -> bool {
    matches!(
        zone,
        FocusZone::TypeFilter | FocusZone::TagBar | FocusZone::Settings
    )
}

fn resolve_bubble_key(zone: FocusZone, stroke: SearchKeyStroke) -> Option<SearchWindowKeyAction> {
    if is_self_contained_zone(zone) {
        return None;
    }
    match stroke.key {
        LogicalKey::Enter => Some(SearchWindowKeyAction::Paste),
        LogicalKey::Up => Some(SearchWindowKeyAction::FocusSearchInput),
        LogicalKey::Left => Some(SearchWindowKeyAction::SelectPrev),
        LogicalKey::Right => Some(SearchWindowKeyAction::SelectNext),
        LogicalKey::Char('n' | 'N') if stroke.ctrl => Some(SearchWindowKeyAction::SelectNext),
        LogicalKey::Char('p' | 'P') if stroke.ctrl => Some(SearchWindowKeyAction::SelectPrev),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tab_cycles_all_five_zones_forward_and_backward() {
        let zones = [
            (
                FocusZone::SearchInput,
                SearchWindowKeyAction::FocusTypeFilter,
            ),
            (FocusZone::TypeFilter, SearchWindowKeyAction::FocusTagBar),
            (FocusZone::TagBar, SearchWindowKeyAction::FocusSettings),
            (FocusZone::Settings, SearchWindowKeyAction::FocusPasteList),
            (
                FocusZone::PasteList,
                SearchWindowKeyAction::FocusSearchInput,
            ),
        ];
        for (zone, expected) in zones {
            let act = resolve_search_window_key(
                KeyPhase::Preview,
                SearchKeyState {
                    zone,
                    is_search_caret_at_end: true,
                    is_type_menu_open: false,
                },
                SearchKeyStroke::plain(LogicalKey::Tab),
            );
            assert_eq!(act, Some(expected));
        }

        // Shift+Tab from Settings lands on TagBarEnd (`+` add chip).
        let back_from_settings = resolve_search_window_key(
            KeyPhase::Preview,
            SearchKeyState {
                zone: FocusZone::Settings,
                is_search_caret_at_end: true,
                is_type_menu_open: false,
            },
            SearchKeyStroke {
                key: LogicalKey::Tab,
                ctrl: false,
                shift: true,
                alt: false,
                meta: false,
            },
        );
        assert_eq!(
            back_from_settings,
            Some(SearchWindowKeyAction::FocusTagBarEnd)
        );
    }

    #[test]
    fn right_arrow_leaves_search_input_only_at_caret_end() {
        let at_end = resolve_search_window_key(
            KeyPhase::Preview,
            SearchKeyState {
                zone: FocusZone::SearchInput,
                is_search_caret_at_end: true,
                is_type_menu_open: false,
            },
            SearchKeyStroke::plain(LogicalKey::Right),
        );
        assert_eq!(at_end, Some(SearchWindowKeyAction::FocusTypeFilter));

        let mid_text = resolve_search_window_key(
            KeyPhase::Preview,
            SearchKeyState {
                zone: FocusZone::SearchInput,
                is_search_caret_at_end: false,
                is_type_menu_open: false,
            },
            SearchKeyStroke::plain(LogicalKey::Right),
        );
        assert_eq!(mid_text, None);
    }

    #[test]
    fn type_menu_open_captures_arrows_and_enter() {
        let state = SearchKeyState {
            zone: FocusZone::TypeFilter,
            is_search_caret_at_end: true,
            is_type_menu_open: true,
        };
        assert_eq!(
            resolve_search_window_key(
                KeyPhase::Preview,
                state,
                SearchKeyStroke::plain(LogicalKey::Down)
            ),
            Some(SearchWindowKeyAction::HighlightNextType)
        );
        assert_eq!(
            resolve_search_window_key(
                KeyPhase::Preview,
                state,
                SearchKeyStroke::plain(LogicalKey::Up)
            ),
            Some(SearchWindowKeyAction::HighlightPrevType)
        );
        assert_eq!(
            resolve_search_window_key(
                KeyPhase::Preview,
                state,
                SearchKeyStroke::plain(LogicalKey::Enter)
            ),
            Some(SearchWindowKeyAction::ConfirmType)
        );
        assert_eq!(
            resolve_search_window_key(
                KeyPhase::Preview,
                state,
                SearchKeyStroke::plain(LogicalKey::Char('a'))
            ),
            Some(SearchWindowKeyAction::Consume)
        );
    }

    #[test]
    fn bubble_phase_handles_list_navigation_and_ctrl_n_p() {
        let state = SearchKeyState {
            zone: FocusZone::PasteList,
            is_search_caret_at_end: true,
            is_type_menu_open: false,
        };
        assert_eq!(
            resolve_search_window_key(
                KeyPhase::Bubble,
                state,
                SearchKeyStroke::plain(LogicalKey::Left)
            ),
            Some(SearchWindowKeyAction::SelectPrev)
        );
        assert_eq!(
            resolve_search_window_key(
                KeyPhase::Bubble,
                state,
                SearchKeyStroke::plain(LogicalKey::Right)
            ),
            Some(SearchWindowKeyAction::SelectNext)
        );
        assert_eq!(
            resolve_search_window_key(
                KeyPhase::Bubble,
                state,
                SearchKeyStroke {
                    key: LogicalKey::Char('n'),
                    ctrl: true,
                    shift: false,
                    alt: false,
                    meta: false,
                }
            ),
            Some(SearchWindowKeyAction::SelectNext)
        );
        assert_eq!(
            resolve_search_window_key(
                KeyPhase::Bubble,
                state,
                SearchKeyStroke {
                    key: LogicalKey::Char('p'),
                    ctrl: true,
                    shift: false,
                    alt: false,
                    meta: false,
                }
            ),
            Some(SearchWindowKeyAction::SelectPrev)
        );
        assert_eq!(
            resolve_search_window_key(
                KeyPhase::Bubble,
                state,
                SearchKeyStroke::plain(LogicalKey::Enter)
            ),
            Some(SearchWindowKeyAction::Paste)
        );
        // Self-contained zones never bubble Enter to Paste.
        let tag_state = SearchKeyState {
            zone: FocusZone::TagBar,
            ..state
        };
        assert_eq!(
            resolve_search_window_key(
                KeyPhase::Bubble,
                tag_state,
                SearchKeyStroke::plain(LogicalKey::Enter)
            ),
            None
        );
    }
}
