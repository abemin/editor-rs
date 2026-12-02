//! The Search Results window that Find All fills: one heading per document
//! and one row per matching line. Clicking a row jumps to that match.

use crate::app::tab_by_id;
use editor_core::{Selection, SelectionSet};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSBackingStoreType, NSFont, NSPanel, NSScrollView, NSTableColumn, NSTableView,
    NSTableViewDataSource, NSWindowStyleMask,
};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};
use std::cell::RefCell;
use std::ops::Range;

pub struct Hit {
    pub line: usize,
    pub range: Range<usize>,
    pub text: String,
}

pub struct Group {
    pub tab_id: String,
    pub title: String,
    pub hits: Vec<Hit>,
}

struct Row {
    label: String,
    target: Option<(String, Range<usize>)>,
}

struct Ui {
    panel: Retained<NSPanel>,
    table: Retained<NSTableView>,
    _controller: Retained<ResultsController>,
}

thread_local! {
    static ROWS: RefCell<Vec<Row>> = const { RefCell::new(Vec::new()) };
    static UI: RefCell<Option<Ui>> = const { RefCell::new(None) };
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "ERSResultsController"]
    pub struct ResultsController;

    unsafe impl NSObjectProtocol for ResultsController {}

    unsafe impl NSTableViewDataSource for ResultsController {
        #[unsafe(method(numberOfRowsInTableView:))]
        fn number_of_rows(&self, _table: &NSTableView) -> isize {
            ROWS.with(|r| r.borrow().len() as isize)
        }

        #[unsafe(method_id(tableView:objectValueForTableColumn:row:))]
        fn value(
            &self,
            _table: &NSTableView,
            _column: Option<&NSTableColumn>,
            row: isize,
        ) -> Option<Retained<AnyObject>> {
            ROWS.with(|r| {
                r.borrow()
                    .get(row.max(0) as usize)
                    .map(|row| Retained::into_super(Retained::into_super(NSString::from_str(&row.label))))
            })
        }
    }

    impl ResultsController {
        #[unsafe(method(rowClicked:))]
        fn row_clicked(&self, sender: &NSTableView) {
            let row = sender.clickedRow();
            if row >= 0 {
                open(self.mtm(), row as usize);
            }
        }
    }
);

impl ResultsController {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        unsafe { msg_send![super(this), init] }
    }
}

fn build(mtm: MainThreadMarker) -> Ui {
    let controller = ResultsController::new(mtm);
    let size = NSSize::new(680.0, 260.0);
    let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
        NSPanel::alloc(mtm),
        NSRect::new(NSPoint::new(0.0, 0.0), size),
        NSWindowStyleMask::Titled
            | NSWindowStyleMask::Closable
            | NSWindowStyleMask::Resizable
            | NSWindowStyleMask::UtilityWindow,
        NSBackingStoreType::Buffered,
        false,
    );
    unsafe { panel.setReleasedWhenClosed(false) };
    panel.setTitle(&NSString::from_str("Search Results"));
    panel.setHidesOnDeactivate(true);
    let scroll = NSScrollView::initWithFrame(
        NSScrollView::alloc(mtm),
        NSRect::new(NSPoint::new(0.0, 0.0), size),
    );
    scroll.setHasVerticalScroller(true);
    scroll.setHasHorizontalScroller(true);
    scroll.setAutoresizingMask(
        objc2_app_kit::NSAutoresizingMaskOptions::ViewWidthSizable
            | objc2_app_kit::NSAutoresizingMaskOptions::ViewHeightSizable,
    );
    let table = NSTableView::initWithFrame(NSTableView::alloc(mtm), NSRect::ZERO);
    let column =
        NSTableColumn::initWithIdentifier(NSTableColumn::alloc(mtm), &NSString::from_str("hit"));
    column.setWidth(2000.0);
    if let Ok(cell) = column.dataCell().downcast::<objc2_app_kit::NSCell>() {
        cell.setFont(Some(&NSFont::monospacedSystemFontOfSize_weight(
            12.0,
            unsafe { objc2_app_kit::NSFontWeightRegular },
        )));
    }
    table.addTableColumn(&column);
    table.setHeaderView(None);
    unsafe {
        table.setDataSource(Some(ProtocolObject::from_ref(&*controller)));
        table.setTarget(Some(&controller));
        table.setAction(Some(sel!(rowClicked:)));
    }
    scroll.setDocumentView(Some(&table));
    panel.setContentView(Some(&scroll));
    if crate::app::args().test_script.is_some() {
        panel.setFrameOrigin(NSPoint::new(-30000.0, -31000.0));
    } else {
        panel.center();
        panel.setFrameAutosaveName(&NSString::from_str("SearchResults"));
    }
    Ui {
        panel,
        table,
        _controller: controller,
    }
}

fn plural_hits(count: usize) -> String {
    format!("{count} {}", if count == 1 { "hit" } else { "hits" })
}

/// Replaces the list with these results and shows the window.
pub fn show(pattern: &str, groups: Vec<Group>) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let mut rows = Vec::new();
    for group in groups {
        rows.push(Row {
            label: format!("{} ({})", group.title, plural_hits(group.hits.len())),
            target: None,
        });
        for hit in group.hits {
            rows.push(Row {
                label: format!("  Line {}: {}", hit.line + 1, hit.text),
                target: Some((group.tab_id.clone(), hit.range)),
            });
        }
    }
    ROWS.with(|r| *r.borrow_mut() = rows);
    if UI.with(|ui| ui.borrow().is_none()) {
        let ui = build(mtm);
        UI.with(|cell| *cell.borrow_mut() = Some(ui));
    }
    UI.with(|ui| {
        if let Some(ui) = ui.borrow().as_ref() {
            ui.panel.setTitle(&NSString::from_str(&format!(
                "Search Results for “{pattern}”"
            )));
            ui.table.reloadData();
            ui.panel.orderFront(None);
        }
    });
}

/// Jumps to the match on a row, bringing its document to the front.
pub fn open(mtm: MainThreadMarker, index: usize) {
    let target = ROWS.with(|r| r.borrow().get(index).and_then(|row| row.target.clone()));
    let Some((tab_id, range)) = target else {
        return;
    };
    let Some(tab) = tab_by_id(&tab_id) else {
        return;
    };
    let len = tab.doc.borrow().doc.buffer().rope().len_chars();
    tab.doc
        .borrow_mut()
        .doc
        .set_selections(SelectionSet::from_ranges(
            vec![Selection {
                anchor: range.start.min(len),
                head: range.end.min(len),
            }],
            0,
        ));
    if let Some(group) = tab.window.tabGroup() {
        group.setSelectedWindow(Some(&tab.window));
    }
    tab.window.makeKeyAndOrderFront(None);
    tab.window.makeFirstResponder(Some(&tab.view));
    crate::input::after_change(&tab, false);
    let _ = mtm;
}

/// For UI tests: the rows as shown.
pub fn lines() -> Vec<String> {
    ROWS.with(|r| r.borrow().iter().map(|row| row.label.clone()).collect())
}
