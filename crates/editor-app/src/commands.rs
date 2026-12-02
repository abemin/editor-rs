//! Editing, view, search and bookmark commands from the menus.

use crate::menus::MenuAction;
use objc2::MainThreadMarker;

pub fn perform(mtm: MainThreadMarker, action: MenuAction) {
    match action {
        MenuAction::ClearSessionData => {
            let choice = crate::prompts::ask(
                mtm,
                "Delete all auto-saved changes?",
                "Unsaved changes kept for open and closed tabs will be deleted. Your files are not affected.",
                &["Clear", "Cancel"],
                true,
            );
            if choice == 0 {
                crate::session_driver::clear_all();
            }
        }
        MenuAction::ShowSessionFolder => {
            if let Some(root) = crate::session_driver::root() {
                let url = objc2_foundation::NSURL::fileURLWithPath(
                    &objc2_foundation::NSString::from_str(&root.to_string_lossy()),
                );
                objc2_app_kit::NSWorkspace::sharedWorkspace().activateFileViewerSelectingURLs(
                    &objc2_foundation::NSArray::from_retained_slice(&[url]),
                );
            }
        }
        _ => {}
    }
    let Some(tab) = crate::window::current_tab(mtm) else {
        return;
    };
    use crate::find_panel::FindTab;
    match action {
        MenuAction::Find => crate::find_window::show(mtm, FindTab::Find),
        MenuAction::FindAndReplace => crate::find_window::show(mtm, FindTab::Replace),
        MenuAction::MarkMatches => crate::find_window::show(mtm, FindTab::Mark),
        MenuAction::FindNext => crate::find_panel::find_next_match(&tab, false),
        MenuAction::FindPrevious => crate::find_panel::find_next_match(&tab, true),
        MenuAction::UseSelectionForFind => crate::find_panel::use_selection(&tab),
        MenuAction::FindAll => crate::find_panel::bulk_from_menu(&tab, "find_all"),
        MenuAction::ReplaceAll => crate::find_panel::bulk_from_menu(&tab, "replace_all"),
        MenuAction::CountMatches => crate::find_panel::bulk_from_menu(&tab, "count"),
        MenuAction::BookmarkAllMatches => crate::find_panel::bulk_from_menu(&tab, "bookmark_all"),
        other => crate::bookmark_actions::perform(mtm, &tab, other),
    }
}

pub fn is_enabled(mtm: MainThreadMarker, action: MenuAction) -> bool {
    crate::window::current_tab(mtm).is_some() && !matches!(action, MenuAction::OpenRecent)
}

pub fn perform_with_value(mtm: MainThreadMarker, action: MenuAction, value: &str) {
    let Some(tab) = crate::window::current_tab(mtm) else {
        return;
    };
    match action {
        MenuAction::SetLanguage => crate::view_actions::set_language(&tab, value),
        MenuAction::ReopenWithEncoding => {
            crate::view_actions::reopen_with_encoding(mtm, &tab, value)
        }
        _ => {}
    }
}
