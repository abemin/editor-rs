//! Find, replace and mark: the actions behind the Find window and the Search menu.
//!
//! Large documents are searched on a background thread so typing never waits.
//! Results are applied only if the document has not changed since the search began.

use crate::app::{Tab, tab_by_id, tabs, with_app};
use editor_core::{Selection, SelectionSet};
use editor_search::{
    Query, SearchOptions, SearchText, expand_replacement, find_all, find_next, replace_all,
};
use objc2::MainThreadMarker;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

const BACKGROUND_CHARS: usize = 2_000_000;
const HISTORY: usize = 20;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Transparency {
    #[default]
    Off,
    OnLosingFocus,
    Always,
}

/// Everything the Find window remembers.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct FindState {
    pub pattern: String,
    pub replace: String,
    pub options: SearchOptions,
    pub in_selection: bool,
    pub backward: bool,
    pub bookmark_line: bool,
    pub purge: bool,
    pub transparency: Transparency,
    pub opacity: f64,
    pub tab: FindTab,
    pub pattern_history: Vec<String>,
    pub replace_history: Vec<String>,
}

impl Default for FindState {
    fn default() -> Self {
        Self {
            pattern: String::new(),
            replace: String::new(),
            options: SearchOptions::default(),
            in_selection: false,
            backward: false,
            bookmark_line: true,
            purge: false,
            transparency: Transparency::Off,
            opacity: 0.7,
            tab: FindTab::Find,
            pattern_history: Vec::new(),
            replace_history: Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum FindTab {
    #[default]
    Find,
    Replace,
    Mark,
}

impl FindTab {
    pub const ALL: [FindTab; 3] = [FindTab::Find, FindTab::Replace, FindTab::Mark];
    pub fn title(self) -> &'static str {
        match self {
            FindTab::Find => "Find",
            FindTab::Replace => "Replace",
            FindTab::Mark => "Mark",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Button {
    Next,
    Previous,
    Count,
    FindAll,
    FindAllDocuments,
    Replace,
    ReplaceAll,
    ReplaceAllDocuments,
    MarkAll,
    ClearMarks,
    CopyMarked,
    Swap,
    BookmarkAll,
    Stop,
    Close,
}

impl Button {
    pub const ALL: [Button; 15] = [
        Button::Next,
        Button::Previous,
        Button::Count,
        Button::FindAll,
        Button::FindAllDocuments,
        Button::Replace,
        Button::ReplaceAll,
        Button::ReplaceAllDocuments,
        Button::MarkAll,
        Button::ClearMarks,
        Button::CopyMarked,
        Button::Swap,
        Button::BookmarkAll,
        Button::Stop,
        Button::Close,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Button::Next => "Find Next",
            Button::Previous => "Find Previous",
            Button::Count => "Count",
            Button::FindAll => "Find All in Current Document",
            Button::FindAllDocuments => "Find All in All Opened Documents",
            Button::Replace => "Replace",
            Button::ReplaceAll => "Replace All",
            Button::ReplaceAllDocuments => "Replace All in All Opened Documents",
            Button::MarkAll => "Mark All",
            Button::ClearMarks => "Clear all marks",
            Button::CopyMarked => "Copy Marked Text",
            Button::Swap => "⇅",
            Button::BookmarkAll => "Bookmark All",
            Button::Stop => "Stop",
            Button::Close => "Close",
        }
    }

    pub fn from_title(title: &str) -> Option<Button> {
        Button::ALL.into_iter().find(|b| b.title() == title)
    }
}

pub fn state() -> FindState {
    with_app(|a| a.find.clone())
}

pub fn set_state(state: FindState) {
    with_app(|a| a.find = state);
}

fn remember(list: &mut Vec<String>, value: &str) {
    if value.is_empty() {
        return;
    }
    list.retain(|v| v != value);
    list.insert(0, value.to_string());
    list.truncate(HISTORY);
}

/// The current settings, after the window's controls, with this search added to the history.
fn begin(with_replace: bool) -> FindState {
    crate::find_window::read_controls();
    let mut state = state();
    let pattern = state.pattern.clone();
    remember(&mut state.pattern_history, &pattern);
    if with_replace {
        let replace = state.replace.clone();
        remember(&mut state.replace_history, &replace);
    }
    set_state(state.clone());
    crate::find_window::refresh_history();
    crate::settings::save_find(&state);
    state
}

pub fn set_status(tab: &Tab, message: &str) {
    if !crate::find_window::set_status(message) {
        *tab.notice.borrow_mut() = Some(message.to_string());
    }
    crate::status_bar::refresh(tab);
}

fn compile(tab: &Tab, state: &FindState) -> Option<Query> {
    match Query::compile(&state.pattern, &state.options) {
        Ok(query) => Some(query),
        Err(error) => {
            set_status(tab, &format!("Invalid pattern: {}", error.message));
            objc2_app_kit::NSBeep();
            None
        }
    }
}

fn snapshot(tab: &Tab) -> (Arc<SearchText>, (u64, u64)) {
    let doc = tab.doc.borrow();
    let revision = (tab.epoch.get(), doc.doc.buffer().revision());
    if let Some((cached, text)) = tab.search_cache.borrow().as_ref()
        && *cached == revision
    {
        return (text.clone(), revision);
    }
    let text = Arc::new(SearchText::new(
        doc.doc.buffer().rope(),
        doc.doc.buffer().locked(),
    ));
    *tab.search_cache.borrow_mut() = Some((revision, text.clone()));
    (text, revision)
}

/// Remembers the selection that "In selection" searches inside.
pub fn capture_scope(tab: &Tab) {
    let s = tab.doc.borrow().doc.selections().primary();
    if !s.is_caret() {
        *tab.find_scope.borrow_mut() = Some(s.min()..s.max());
    }
}

fn scope(tab: &Tab, state: &FindState) -> Option<Range<usize>> {
    if !state.in_selection {
        return None;
    }
    let remembered = tab.find_scope.borrow().clone();
    remembered.or_else(|| {
        let s = tab.doc.borrow().doc.selections().primary();
        (!s.is_caret()).then(|| s.min()..s.max())
    })
}

fn select(tab: &Rc<Tab>, ranges: &[Range<usize>]) {
    let selections: Vec<Selection> = ranges
        .iter()
        .map(|r| Selection {
            anchor: r.start,
            head: r.end,
        })
        .collect();
    if selections.is_empty() {
        return;
    }
    tab.doc
        .borrow_mut()
        .doc
        .set_selections(SelectionSet::from_ranges(selections, 0));
    crate::input::after_change(tab, false);
}

/// Find Next goes in the window's direction; Find Previous the other way.
pub fn find_next_match(tab: &Rc<Tab>, previous: bool) {
    let state = begin(false);
    let Some(query) = compile(tab, &state) else {
        return;
    };
    let backward = state.backward != previous;
    let (text, _) = snapshot(tab);
    let primary = tab.doc.borrow().doc.selections().primary();
    let from = if backward {
        primary.min()
    } else {
        primary.max()
    };
    match find_next(
        &query,
        &text,
        from,
        backward,
        state.options.wrap,
        scope(tab, &state),
    ) {
        Some(found) => {
            select(tab, std::slice::from_ref(&found));
            set_status(tab, "");
        }
        None => {
            set_status(tab, &format!("No more matches for “{}”.", state.pattern));
            objc2_app_kit::NSBeep();
        }
    }
}

fn replace_one(tab: &Rc<Tab>) {
    let state = begin(true);
    let Some(query) = compile(tab, &state) else {
        return;
    };
    let (text, _) = snapshot(tab);
    let primary = tab.doc.borrow().doc.selections().primary();
    let current = find_next(
        &query,
        &text,
        primary.min(),
        false,
        false,
        scope(tab, &state),
    );
    if let Some(found) = current.filter(|f| f.start == primary.min() && f.end == primary.max()) {
        let replacement = expand_replacement(&query, &text, &found, &state.replace);
        let batch = editor_core::EditBatch(vec![editor_core::Edit {
            range: found,
            text: replacement,
        }]);
        crate::input::edit(tab, |d| d.apply_batch(batch, "Replace"));
    }
    find_next_match(tab, false);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Bulk {
    FindAll,
    Count,
    ReplaceAll,
    BookmarkAll,
    Mark,
}

enum Outcome {
    Matches(Vec<Range<usize>>),
    Replacements(editor_core::EditBatch),
}

fn work(
    kind: Bulk,
    query: &Query,
    text: &SearchText,
    state: &FindState,
    scope: Option<Range<usize>>,
    cancel: &AtomicBool,
) -> Option<Outcome> {
    match kind {
        Bulk::ReplaceAll => replace_all(query, text, &state.replace, scope, cancel)
            .ok()
            .map(Outcome::Replacements),
        _ => find_all(query, text, scope, cancel)
            .ok()
            .map(Outcome::Matches),
    }
}

fn plural(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

fn matches_for(count: usize, pattern: &str) -> String {
    format!("{} for “{pattern}”.", plural(count, "match", "matches"))
}

/// Puts a document's matches in the Search Results window.
fn results_group(tab: &Tab, matches: &[Range<usize>]) -> crate::results::Group {
    let doc = tab.doc.borrow();
    let rope = doc.doc.buffer().rope();
    let mut hits = Vec::new();
    let mut last_line = None;
    for m in matches {
        let line = rope.char_to_line(m.start.min(rope.len_chars()));
        if last_line == Some(line) {
            continue;
        }
        last_line = Some(line);
        let start = rope.line_to_char(line);
        let end = doc.doc.line_text_end(line);
        let text: String = rope.slice(start..end).chars().take(300).collect();
        hits.push(crate::results::Hit {
            line,
            range: m.clone(),
            text: text.replace(editor_formats::fortiweb::PLACEHOLDER, "[protected]"),
        });
    }
    crate::results::Group {
        tab_id: tab.id.clone(),
        title: doc.title(),
        hits,
    }
}

fn mark(tab: &Rc<Tab>, matches: &[Range<usize>], state: &FindState) {
    {
        let mut marks = tab.marks.borrow_mut();
        if state.purge {
            marks.clear();
        }
        marks.extend(matches.iter().cloned());
        marks.sort_by_key(|r| (r.start, r.end));
        marks.dedup();
    }
    if state.bookmark_line {
        tab.doc.borrow_mut().doc.bookmark_lines_of(matches);
        crate::session_driver::note_change(tab);
    }
    tab.view.setNeedsDisplay(true);
}

fn finish(tab: &Rc<Tab>, kind: Bulk, state: &FindState, revision: (u64, u64), outcome: Outcome) {
    *tab.search_cancel.borrow_mut() = None;
    if (tab.epoch.get(), tab.doc.borrow().doc.buffer().revision()) != revision {
        set_status(tab, "The document changed during the search. Run it again.");
        return;
    }
    match (kind, outcome) {
        (Bulk::Count, Outcome::Matches(m)) => {
            set_status(tab, &matches_for(m.len(), &state.pattern))
        }
        (Bulk::FindAll, Outcome::Matches(m)) => {
            set_status(tab, &matches_for(m.len(), &state.pattern));
            crate::results::show(&state.pattern, vec![results_group(tab, &m)]);
            select(tab, &m);
        }
        (Bulk::Mark, Outcome::Matches(m)) => {
            mark(tab, &m, state);
            set_status(
                tab,
                &format!("Marked {}", matches_for(m.len(), &state.pattern)),
            );
        }
        (Bulk::BookmarkAll, Outcome::Matches(m)) => {
            let lines = tab.doc.borrow_mut().doc.bookmark_lines_of(&m);
            tab.view.setNeedsDisplay(true);
            crate::session_driver::note_change(tab);
            set_status(
                tab,
                &format!(
                    "Bookmarked {lines} lines ({}).",
                    matches_for(m.len(), &state.pattern).trim_end_matches('.')
                ),
            );
        }
        (Bulk::ReplaceAll, Outcome::Replacements(batch)) => {
            let count = batch.0.len();
            if count > 0 && crate::input::edit(tab, |d| d.apply_batch(batch, "Replace All")) {
                set_status(
                    tab,
                    &format!("{} made.", plural(count, "replacement", "replacements")),
                );
            } else if count == 0 {
                set_status(tab, &format!("No matches for “{}”.", state.pattern));
            }
        }
        _ => {}
    }
}

fn run(tab: &Rc<Tab>, kind: Bulk) {
    let state = begin(kind == Bulk::ReplaceAll);
    let Some(query) = compile(tab, &state) else {
        return;
    };
    cancel(tab);
    let (text, revision) = snapshot(tab);
    let scope = scope(tab, &state);
    let big = text_len(tab) > BACKGROUND_CHARS;
    if !big {
        if let Some(outcome) = work(kind, &query, &text, &state, scope, &AtomicBool::new(false)) {
            finish(tab, kind, &state, revision, outcome);
        }
        return;
    }
    let flag = Arc::new(AtomicBool::new(false));
    *tab.search_cancel.borrow_mut() = Some(flag.clone());
    set_status(tab, "Searching…");
    let id = tab.id.clone();
    let state_for_thread = state.clone();
    std::thread::spawn(move || {
        let outcome = work(kind, &query, &text, &state_for_thread, scope, &flag);
        if flag.load(Ordering::Relaxed) {
            return;
        }
        let deliver = SendOutcome(outcome);
        dispatch2::DispatchQueue::main().exec_async(move || {
            let outcome = deliver;
            if let (Some(tab), Some(outcome)) = (tab_by_id(&id), outcome.0) {
                finish(&tab, kind, &state_for_thread, revision, outcome);
            }
        });
    });
}

struct SendOutcome(Option<Outcome>);
// SAFETY: outcomes hold only plain Rust data (ranges and strings).
unsafe impl Send for SendOutcome {}

fn text_len(tab: &Tab) -> usize {
    tab.doc.borrow().doc.buffer().rope().len_chars()
}

/// Find All or Replace All across every open document, front to back in tab order.
/// "In selection" does not apply here, as in Notepad++.
fn run_all_documents(front: &Rc<Tab>, replace: bool) {
    let state = begin(replace);
    let Some(query) = compile(front, &state) else {
        return;
    };
    let mut groups = Vec::new();
    let (mut total, mut documents) = (0usize, 0usize);
    for tab in tabs() {
        cancel(&tab);
        let (text, _) = snapshot(&tab);
        if replace {
            let Ok(batch) =
                replace_all(&query, &text, &state.replace, None, &AtomicBool::new(false))
            else {
                continue;
            };
            let count = batch.0.len();
            if count > 0 && crate::input::edit(&tab, |d| d.apply_batch(batch, "Replace All")) {
                total += count;
                documents += 1;
            }
        } else if let Ok(m) = find_all(&query, &text, None, &AtomicBool::new(false))
            && !m.is_empty()
        {
            total += m.len();
            documents += 1;
            groups.push(results_group(&tab, &m));
        }
    }
    let in_documents = plural(documents, "document", "documents");
    if replace {
        set_status(
            front,
            &format!(
                "{} in {in_documents}.",
                plural(total, "replacement", "replacements")
            ),
        );
    } else {
        set_status(
            front,
            &format!(
                "{} in {in_documents}.",
                matches_for(total, &state.pattern).trim_end_matches('.')
            ),
        );
        crate::results::show(&state.pattern, groups);
    }
}

pub fn cancel(tab: &Tab) {
    if let Some(flag) = tab.search_cancel.borrow_mut().take() {
        flag.store(true, Ordering::Relaxed);
        set_status(tab, "Search stopped.");
    }
}

pub fn is_running(tab: &Tab) -> bool {
    tab.search_cancel.borrow().is_some()
}

pub fn clear_marks(tab: &Tab) {
    tab.marks.borrow_mut().clear();
    tab.view.setNeedsDisplay(true);
    set_status(tab, "Marks cleared.");
}

/// Copies every marked piece of text, one per line.
pub fn copy_marked(tab: &Tab) {
    let text = {
        let doc = tab.doc.borrow();
        let rope = doc.doc.buffer().rope();
        tab.marks
            .borrow()
            .iter()
            .filter(|r| r.end <= rope.len_chars())
            .map(|r| rope.slice(r.clone()).to_string())
            .collect::<Vec<_>>()
            .join("\n")
    };
    if text.is_empty() {
        set_status(tab, "Nothing is marked.");
        return;
    }
    crate::input::set_clipboard_text(&text);
    let count = tab.marks.borrow().len();
    set_status(
        tab,
        &format!("Copied {}.", plural(count, "marked piece", "marked pieces")),
    );
}

/// Runs a Find window button on the front document.
pub fn press(mtm: MainThreadMarker, tab: &Rc<Tab>, button: Button) {
    match button {
        Button::Next => find_next_match(tab, false),
        Button::Previous => find_next_match(tab, true),
        Button::Count => run(tab, Bulk::Count),
        Button::FindAll => run(tab, Bulk::FindAll),
        Button::FindAllDocuments => run_all_documents(tab, false),
        Button::Replace => replace_one(tab),
        Button::ReplaceAll => run(tab, Bulk::ReplaceAll),
        Button::ReplaceAllDocuments => run_all_documents(tab, true),
        Button::MarkAll => run(tab, Bulk::Mark),
        Button::ClearMarks => clear_marks(tab),
        Button::CopyMarked => copy_marked(tab),
        Button::BookmarkAll => run(tab, Bulk::BookmarkAll),
        Button::Swap => crate::find_window::swap_fields(),
        Button::Stop => cancel(tab),
        Button::Close => crate::find_window::close(mtm),
    }
}

/// Puts the selected text into the find field as a literal search.
pub fn use_selection(tab: &Rc<Tab>) {
    let text = tab.doc.borrow().doc.selected_text();
    if text.is_empty() {
        return;
    }
    let mut state = state();
    state.pattern = text;
    state.options.regex = false;
    state.options.extended = false;
    set_state(state);
    crate::find_window::load_controls();
}

pub fn bulk_from_menu(tab: &Rc<Tab>, which: &str) {
    match which {
        "find_all" => run(tab, Bulk::FindAll),
        "count" => run(tab, Bulk::Count),
        "replace_all" => run(tab, Bulk::ReplaceAll),
        _ => run(tab, Bulk::BookmarkAll),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_keeps_the_newest_first_without_repeats() {
        let mut list = vec!["b".to_string(), "a".to_string()];
        remember(&mut list, "a");
        remember(&mut list, "");
        assert_eq!(list, vec!["a", "b"]);
        for n in 0..30 {
            remember(&mut list, &n.to_string());
        }
        assert_eq!(list.len(), HISTORY);
        assert_eq!(list[0], "29");
    }

    #[test]
    fn settings_round_trip_and_tolerate_missing_fields() {
        let state = FindState {
            pattern: "x".into(),
            transparency: Transparency::Always,
            tab: FindTab::Mark,
            ..Default::default()
        };
        let json = serde_json::to_string(&state).unwrap();
        assert_eq!(serde_json::from_str::<FindState>(&json).unwrap(), state);
        let old: FindState = serde_json::from_str(r#"{"pattern":"y"}"#).unwrap();
        assert_eq!(old.pattern, "y");
        assert!(old.bookmark_line);
    }
}
