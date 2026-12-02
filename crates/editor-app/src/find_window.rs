//! The Find window: one floating panel with Find, Replace and Mark tabs,
//! working on whichever document is in front.

use crate::find_panel::{Button, FindTab, Transparency, set_state, state};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSBackingStoreType, NSBox, NSButton, NSColor, NSComboBox,
    NSControlStateValueOff, NSControlStateValueOn, NSEventType, NSFont, NSPanel,
    NSSegmentSwitchTracking, NSSegmentedControl, NSSlider, NSTextField, NSView, NSWindowDelegate,
    NSWindowStyleMask,
};
use objc2_foundation::{NSArray, NSNotification, NSPoint, NSRect, NSSize, NSString};
use std::cell::RefCell;

const WIDTH: f64 = 740.0;
const HEIGHT: f64 = 400.0;

struct Ui {
    panel: Retained<NSPanel>,
    tabs: Retained<NSSegmentedControl>,
    find: Retained<NSComboBox>,
    replace: Retained<NSComboBox>,
    replace_label: Retained<NSTextField>,
    buttons: Vec<(Button, Retained<NSButton>)>,
    bookmark_line: Retained<NSButton>,
    purge: Retained<NSButton>,
    backward: Retained<NSButton>,
    whole_word: Retained<NSButton>,
    match_case: Retained<NSButton>,
    wrap: Retained<NSButton>,
    in_selection: Retained<NSButton>,
    normal: Retained<NSButton>,
    extended: Retained<NSButton>,
    regex: Retained<NSButton>,
    dot_all: Retained<NSButton>,
    transparency: Retained<NSButton>,
    on_losing_focus: Retained<NSButton>,
    always: Retained<NSButton>,
    opacity: Retained<NSSlider>,
    status: Retained<NSTextField>,
    _controller: Retained<FindWindowController>,
}

thread_local! {
    static UI: RefCell<Option<Ui>> = const { RefCell::new(None) };
    static IS_KEY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Runs `f` with the window's controls. AppKit calls that can call back into
/// this window (showing, hiding or focusing it) must happen outside `f`;
/// if the controls are already in use this returns None instead of panicking,
/// because a panic inside an AppKit callback aborts the app.
fn with_ui<R>(f: impl FnOnce(&mut Ui) -> R) -> Option<R> {
    UI.with(|ui| ui.try_borrow_mut().ok()?.as_mut().map(f))
}

fn panel() -> Option<Retained<NSPanel>> {
    with_ui(|ui| ui.panel.clone())
}

/// Buttons in each tab's right-hand column, top to bottom.
fn buttons_for(tab: FindTab) -> &'static [Button] {
    match tab {
        FindTab::Find => &[
            Button::Next,
            Button::Previous,
            Button::Count,
            Button::FindAll,
            Button::FindAllDocuments,
            Button::Close,
        ],
        FindTab::Replace => &[
            Button::Next,
            Button::Replace,
            Button::ReplaceAll,
            Button::ReplaceAllDocuments,
            Button::Close,
        ],
        FindTab::Mark => &[
            Button::MarkAll,
            Button::ClearMarks,
            Button::CopyMarked,
            Button::Close,
        ],
    }
}

/// How opaque the window is, given the setting and whether it has focus.
pub fn alpha_for(mode: Transparency, opacity: f64, is_key: bool) -> f64 {
    match mode {
        Transparency::Off => 1.0,
        Transparency::OnLosingFocus if is_key => 1.0,
        _ => opacity.clamp(0.2, 1.0),
    }
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "ERSFindWindowController"]
    pub struct FindWindowController;

    unsafe impl NSObjectProtocol for FindWindowController {}

    unsafe impl NSWindowDelegate for FindWindowController {
        #[unsafe(method(windowDidBecomeKey:))]
        fn did_become_key(&self, _notification: &NSNotification) {
            focus_changed(true);
        }

        #[unsafe(method(windowDidResignKey:))]
        fn did_resign_key(&self, _notification: &NSNotification) {
            focus_changed(false);
        }
    }

    impl FindWindowController {
        #[unsafe(method(tabChanged:))]
        fn tab_changed(&self, sender: &NSSegmentedControl) {
            let tab = FindTab::ALL
                .get(sender.selectedSegment().max(0) as usize)
                .copied()
                .unwrap_or_default();
            read_controls();
            let mut s = state();
            s.tab = tab;
            set_state(s);
            apply_tab(tab);
        }

        #[unsafe(method(buttonPressed:))]
        fn button_pressed(&self, sender: &NSButton) {
            if let Some(button) = Button::ALL.get(sender.tag() as usize) {
                press(self.mtm(), *button);
            }
        }

        #[unsafe(method(optionChanged:))]
        fn option_changed(&self, sender: &NSButton) {
            option_changed(sender);
        }

        // Radio buttons sharing an action in one view form a single group,
        // so each radio group has its own action.
        #[unsafe(method(modeChanged:))]
        fn mode_changed(&self, sender: &NSButton) {
            option_changed(sender);
        }

        #[unsafe(method(transparencyChanged:))]
        fn transparency_changed(&self, sender: &NSButton) {
            option_changed(sender);
        }

        #[unsafe(method(fieldAction:))]
        fn field_action(&self, _sender: &AnyObject) {
            let app = NSApplication::sharedApplication(self.mtm());
            let from_key = app
                .currentEvent()
                .is_some_and(|e| e.r#type() == NSEventType::KeyDown);
            if !from_key {
                return;
            }
            let button = match state().tab {
                FindTab::Mark => Button::MarkAll,
                _ => Button::Next,
            };
            press(self.mtm(), button);
        }
    }
);

impl FindWindowController {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        unsafe { msg_send![super(this), init] }
    }
}

fn press(mtm: MainThreadMarker, button: Button) {
    if button == Button::Close {
        close(mtm);
        return;
    }
    if button == Button::Swap {
        swap_fields();
        return;
    }
    if let Some(tab) = crate::window::current_tab(mtm) {
        crate::find_panel::press(mtm, &tab, button);
    }
}

fn option_changed(sender: &NSButton) {
    let turned_on_in_selection = with_ui(|ui| {
        std::ptr::eq(sender, &*ui.in_selection) && ui.in_selection.state() == NSControlStateValueOn
    })
    .unwrap_or(false);
    if turned_on_in_selection
        && let Some(tab) = MainThreadMarker::new().and_then(crate::window::current_tab)
    {
        crate::find_panel::capture_scope(&tab);
    }
    read_controls();
    update_enabled();
    apply_alpha();
    crate::settings::save_find(&state());
}

fn frame(x: f64, top: f64, width: f64, height: f64) -> NSRect {
    NSRect::new(
        NSPoint::new(x, HEIGHT - top - height),
        NSSize::new(width, height),
    )
}

fn place(parent: &NSView, view: &NSView, x: f64, top: f64, width: f64, height: f64) {
    view.setFrame(frame(x, top, width, height));
    parent.addSubview(view);
}

fn label(mtm: MainThreadMarker, text: &str) -> Retained<NSTextField> {
    let l = NSTextField::labelWithString(&NSString::from_str(text), mtm);
    l.setAlignment(objc2_app_kit::NSTextAlignment::Right);
    l
}

fn combo(mtm: MainThreadMarker, target: &FindWindowController) -> Retained<NSComboBox> {
    let c = NSComboBox::initWithFrame(NSComboBox::alloc(mtm), NSRect::ZERO);
    c.setFont(Some(&NSFont::monospacedSystemFontOfSize_weight(
        12.0,
        unsafe { objc2_app_kit::NSFontWeightRegular },
    )));
    c.setCompletes(false);
    c.setNumberOfVisibleItems(12);
    unsafe {
        c.setTarget(Some(target));
        c.setAction(Some(sel!(fieldAction:)));
    }
    c
}

fn checkbox(
    mtm: MainThreadMarker,
    target: &FindWindowController,
    title: &str,
) -> Retained<NSButton> {
    unsafe {
        NSButton::checkboxWithTitle_target_action(
            &NSString::from_str(title),
            Some(target),
            Some(sel!(optionChanged:)),
            mtm,
        )
    }
}

fn radio(
    mtm: MainThreadMarker,
    target: &FindWindowController,
    title: &str,
    action: objc2::runtime::Sel,
) -> Retained<NSButton> {
    unsafe {
        NSButton::radioButtonWithTitle_target_action(
            &NSString::from_str(title),
            Some(target),
            Some(action),
            mtm,
        )
    }
}

fn group(
    parent: &NSView,
    mtm: MainThreadMarker,
    title: &str,
    x: f64,
    top: f64,
    width: f64,
    height: f64,
) {
    let b = NSBox::initWithFrame(NSBox::alloc(mtm), NSRect::ZERO);
    b.setTitle(&NSString::from_str(title));
    place(parent, &b, x, top, width, height);
}

fn build(mtm: MainThreadMarker) -> Ui {
    let controller = FindWindowController::new(mtm);
    let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
        NSPanel::alloc(mtm),
        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(WIDTH, HEIGHT)),
        NSWindowStyleMask::Titled | NSWindowStyleMask::Closable | NSWindowStyleMask::UtilityWindow,
        NSBackingStoreType::Buffered,
        false,
    );
    unsafe { panel.setReleasedWhenClosed(false) };
    panel.setTitle(&NSString::from_str("Find"));
    panel.setFloatingPanel(true);
    panel.setHidesOnDeactivate(true);
    panel.setDelegate(Some(ProtocolObject::from_ref(&*controller)));
    let content = panel.contentView().expect("content view");

    let labels: Vec<Retained<NSString>> = FindTab::ALL
        .iter()
        .map(|t| NSString::from_str(t.title()))
        .collect();
    let tabs = unsafe {
        NSSegmentedControl::segmentedControlWithLabels_trackingMode_target_action(
            &NSArray::from_retained_slice(&labels),
            NSSegmentSwitchTracking::SelectOne,
            Some(&controller),
            Some(sel!(tabChanged:)),
            mtm,
        )
    };
    place(&content, &tabs, (WIDTH - 300.0) / 2.0, 12.0, 300.0, 24.0);

    place(&content, &label(mtm, "Find what:"), 10.0, 54.0, 96.0, 20.0);
    let find = combo(mtm, &controller);
    place(&content, &find, 112.0, 50.0, 330.0, 26.0);
    let replace_label = label(mtm, "Replace with:");
    place(&content, &replace_label, 10.0, 88.0, 96.0, 20.0);
    let replace = combo(mtm, &controller);
    place(&content, &replace, 112.0, 84.0, 330.0, 26.0);

    let mut buttons = Vec::new();
    for (index, kind) in Button::ALL.iter().enumerate() {
        if matches!(kind, Button::BookmarkAll) {
            continue;
        }
        let b = unsafe {
            NSButton::buttonWithTitle_target_action(
                &NSString::from_str(kind.title()),
                Some(&controller),
                Some(sel!(buttonPressed:)),
                mtm,
            )
        };
        b.setTag(index as isize);
        content.addSubview(&b);
        buttons.push((*kind, b));
    }

    let bookmark_line = checkbox(mtm, &controller, "Bookmark line");
    let purge = checkbox(mtm, &controller, "Purge for each search");
    let backward = checkbox(mtm, &controller, "Backward direction");
    let whole_word = checkbox(mtm, &controller, "Match whole word only");
    let match_case = checkbox(mtm, &controller, "Match case");
    let wrap = checkbox(mtm, &controller, "Wrap around");
    let in_selection = checkbox(mtm, &controller, "In selection");
    for (index, b) in [
        &bookmark_line,
        &purge,
        &backward,
        &whole_word,
        &match_case,
        &wrap,
        &in_selection,
    ]
    .into_iter()
    .enumerate()
    {
        place(&content, b, 24.0, 124.0 + index as f64 * 22.0, 260.0, 20.0);
    }

    group(&content, mtm, "Search Mode", 14.0, 282.0, 330.0, 82.0);
    let mode = sel!(modeChanged:);
    let normal = radio(mtm, &controller, "Normal", mode);
    let extended = radio(
        mtm,
        &controller,
        "Extended (\\n, \\r, \\t, \\0, \\x…)",
        mode,
    );
    let regex = radio(mtm, &controller, "Regular expression", mode);
    let dot_all = checkbox(mtm, &controller, ". matches newline");
    place(&content, &normal, 26.0, 302.0, 300.0, 18.0);
    place(&content, &extended, 26.0, 321.0, 300.0, 18.0);
    place(&content, &regex, 26.0, 340.0, 160.0, 18.0);
    place(&content, &dot_all, 190.0, 340.0, 150.0, 18.0);

    group(&content, mtm, "", 354.0, 282.0, 140.0, 82.0);
    let transparency = checkbox(mtm, &controller, "Transparency");
    let fade = sel!(transparencyChanged:);
    let on_losing_focus = radio(mtm, &controller, "On losing focus", fade);
    let always = radio(mtm, &controller, "Always", fade);
    let opacity = unsafe {
        NSSlider::sliderWithValue_minValue_maxValue_target_action(
            0.7,
            0.2,
            1.0,
            Some(&controller),
            Some(sel!(optionChanged:)),
            mtm,
        )
    };
    place(&content, &transparency, 362.0, 278.0, 130.0, 18.0);
    place(&content, &on_losing_focus, 372.0, 300.0, 120.0, 18.0);
    place(&content, &always, 372.0, 319.0, 120.0, 18.0);
    place(&content, &opacity, 372.0, 340.0, 112.0, 18.0);

    let status = NSTextField::labelWithString(&NSString::from_str(""), mtm);
    status.setFont(Some(&NSFont::systemFontOfSize(11.0)));
    status.setTextColor(Some(&NSColor::secondaryLabelColor()));
    status.setLineBreakMode(objc2_app_kit::NSLineBreakMode::ByTruncatingTail);
    place(&content, &status, 16.0, HEIGHT - 28.0, 520.0, 18.0);

    if crate::app::args().test_script.is_some() {
        panel.setFrameOrigin(NSPoint::new(-30000.0, -30000.0));
    } else {
        panel.center();
        panel.setFrameAutosaveName(&NSString::from_str("FindWindow"));
    }

    Ui {
        panel,
        tabs,
        find,
        replace,
        replace_label,
        buttons,
        bookmark_line,
        purge,
        backward,
        whole_word,
        match_case,
        wrap,
        in_selection,
        normal,
        extended,
        regex,
        dot_all,
        transparency,
        on_losing_focus,
        always,
        opacity,
        status,
        _controller: controller,
    }
}

fn set_on(button: &NSButton, on: bool) {
    button.setState(if on {
        NSControlStateValueOn
    } else {
        NSControlStateValueOff
    });
}

fn is_on(button: &NSButton) -> bool {
    button.state() == NSControlStateValueOn
}

fn fill_history(combo: &NSComboBox, items: &[String]) {
    combo.removeAllItems();
    let values: Vec<Retained<NSString>> = items.iter().map(|s| NSString::from_str(s)).collect();
    let array = NSArray::from_retained_slice(&values);
    unsafe {
        combo.addItemsWithObjectValues(&*(Retained::as_ptr(&array) as *const NSArray<AnyObject>))
    };
}

/// Shows the history lists again after a search added to them.
pub fn refresh_history() {
    let s = state();
    with_ui(|ui| {
        fill_history(&ui.find, &s.pattern_history);
        fill_history(&ui.replace, &s.replace_history);
    });
}

/// Copies the remembered settings into the window's controls.
pub fn load_controls() {
    let s = state();
    with_ui(|ui| {
        ui.find.setStringValue(&NSString::from_str(&s.pattern));
        ui.replace.setStringValue(&NSString::from_str(&s.replace));
        set_on(&ui.bookmark_line, s.bookmark_line);
        set_on(&ui.purge, s.purge);
        set_on(&ui.backward, s.backward);
        set_on(&ui.whole_word, s.options.whole_word);
        set_on(&ui.match_case, !s.options.ignore_case);
        set_on(&ui.wrap, s.options.wrap);
        set_on(&ui.in_selection, s.in_selection);
        set_on(&ui.normal, !s.options.regex && !s.options.extended);
        set_on(&ui.extended, !s.options.regex && s.options.extended);
        set_on(&ui.regex, s.options.regex);
        set_on(&ui.dot_all, s.options.dot_matches_newline);
        set_on(&ui.transparency, s.transparency != Transparency::Off);
        set_on(&ui.on_losing_focus, s.transparency != Transparency::Always);
        set_on(&ui.always, s.transparency == Transparency::Always);
        ui.opacity.setDoubleValue(s.opacity);
    });
    refresh_history();
    update_enabled();
}

/// Copies the window's controls into the remembered settings.
pub fn read_controls() {
    let Some(read) = with_ui(|ui| {
        let mut s = state();
        s.pattern = ui.find.stringValue().to_string();
        s.replace = ui.replace.stringValue().to_string();
        s.bookmark_line = is_on(&ui.bookmark_line);
        s.purge = is_on(&ui.purge);
        s.backward = is_on(&ui.backward);
        s.options.whole_word = is_on(&ui.whole_word);
        s.options.ignore_case = !is_on(&ui.match_case);
        s.options.wrap = is_on(&ui.wrap);
        s.in_selection = is_on(&ui.in_selection);
        s.options.regex = is_on(&ui.regex);
        s.options.extended = is_on(&ui.extended);
        s.options.dot_matches_newline = is_on(&ui.dot_all);
        s.transparency = if !is_on(&ui.transparency) {
            Transparency::Off
        } else if is_on(&ui.always) {
            Transparency::Always
        } else {
            Transparency::OnLosingFocus
        };
        s.opacity = ui.opacity.doubleValue();
        s
    }) else {
        return;
    };
    set_state(read);
}

fn update_enabled() {
    with_ui(|ui| {
        let regex = is_on(&ui.regex);
        ui.dot_all.setEnabled(regex);
        let transparent = is_on(&ui.transparency);
        ui.on_losing_focus.setEnabled(transparent);
        ui.always.setEnabled(transparent);
        ui.opacity.setEnabled(transparent);
    });
}

fn apply_tab(tab: FindTab) {
    with_ui(|ui| {
        ui.tabs.setSelectedSegment(tab as isize);
        let replacing = tab == FindTab::Replace;
        let marking = tab == FindTab::Mark;
        ui.replace.setHidden(!replacing);
        ui.replace_label.setHidden(!replacing);
        ui.bookmark_line.setHidden(!marking);
        ui.purge.setHidden(!marking);
        ui.panel.setTitle(&NSString::from_str(tab.title()));
        let shown = buttons_for(tab);
        for (kind, button) in &ui.buttons {
            if *kind == Button::Swap {
                button.setHidden(!replacing);
                button.setFrame(frame(450.0, 66.0, 40.0, 28.0));
                continue;
            }
            if *kind == Button::Stop {
                button.setFrame(frame(WIDTH - 120.0, HEIGHT - 34.0, 104.0, 28.0));
                continue;
            }
            match shown.iter().position(|b| b == kind) {
                Some(row) => {
                    button.setHidden(false);
                    button.setFrame(frame(504.0, 48.0 + row as f64 * 34.0, 222.0, 30.0));
                }
                None => button.setHidden(true),
            }
        }
        for (kind, button) in &ui.buttons {
            let title = kind.title();
            if title.len() > 24 {
                button.setFont(Some(&NSFont::systemFontOfSize(11.0)));
            }
        }
    });
}

fn apply_alpha() {
    let busy = UI.with(|ui| ui.try_borrow_mut().is_err());
    if busy {
        // Called back from inside an AppKit call made while the controls
        // were in use: finish on the next turn of the event loop.
        dispatch2::DispatchQueue::main().exec_async(apply_alpha);
        return;
    }
    let s = state();
    if let Some(panel) = panel() {
        panel.setAlphaValue(alpha_for(
            s.transparency,
            s.opacity,
            IS_KEY.with(|k| k.get()),
        ));
    }
}

/// Called when the window gains or loses focus.
pub fn focus_changed(is_key: bool) {
    IS_KEY.with(|k| k.set(is_key));
    apply_alpha();
}

/// Opens the window on a tab and puts the cursor in the find field.
pub fn show(mtm: MainThreadMarker, tab: FindTab) {
    let created = UI.with(|ui| ui.borrow().is_none());
    if created {
        let ui = build(mtm);
        UI.with(|cell| *cell.borrow_mut() = Some(ui));
        load_controls();
    } else {
        read_controls();
    }
    if let Some(front) = crate::window::current_tab(mtm) {
        crate::find_panel::capture_scope(&front);
        let selected = front.doc.borrow().doc.selected_text();
        if !selected.is_empty() && !selected.contains('\n') && selected.chars().count() < 200 {
            let mut s = state();
            s.pattern = selected;
            set_state(s);
            load_controls();
        }
    }
    let mut s = state();
    s.tab = tab;
    set_state(s);
    apply_tab(tab);
    if let Some((panel, field)) = with_ui(|ui| (ui.panel.clone(), ui.find.clone())) {
        panel.makeKeyAndOrderFront(None);
        panel.makeFirstResponder(Some(&field));
    }
    apply_alpha();
}

pub fn close(_mtm: MainThreadMarker) {
    read_controls();
    crate::settings::save_find(&state());
    if let Some(panel) = panel() {
        panel.orderOut(None);
    }
}

pub fn is_visible() -> bool {
    with_ui(|ui| ui.panel.isVisible()).unwrap_or(false)
}

/// Shows a message in the window's status line. False if the window is closed.
pub fn set_status(message: &str) -> bool {
    with_ui(|ui| {
        if ui.panel.isVisible() {
            ui.status.setStringValue(&NSString::from_str(message));
            true
        } else {
            false
        }
    })
    .unwrap_or(false)
}

pub fn status_text() -> Option<String> {
    with_ui(|ui| ui.status.stringValue().to_string())
}

pub fn swap_fields() {
    with_ui(|ui| {
        let find = ui.find.stringValue();
        let replace = ui.replace.stringValue();
        ui.find.setStringValue(&replace);
        ui.replace.setStringValue(&find);
    });
    read_controls();
}

/// For UI tests: delivers a focus change while the window's state is in use,
/// the way AppKit does when the window becomes key during `show`.
pub fn focus_change_during_use(is_key: bool) {
    with_ui(|_| focus_changed(is_key));
}

/// For UI tests: draws the window's contents to a PNG file.
pub fn render_png(path: &std::path::Path) -> bool {
    with_ui(|ui| {
        let Some(view) = ui.panel.contentView() else {
            return false;
        };
        let bounds = view.bounds();
        let Some(rep) = view.bitmapImageRepForCachingDisplayInRect(bounds) else {
            return false;
        };
        view.cacheDisplayInRect_toBitmapImageRep(bounds, &rep);
        let data = unsafe {
            rep.representationUsingType_properties(
                objc2_app_kit::NSBitmapImageFileType::PNG,
                &objc2_foundation::NSDictionary::new(),
            )
        };
        data.is_some_and(|d| {
            d.writeToFile_atomically(&NSString::from_str(&path.to_string_lossy()), true)
        })
    })
    .unwrap_or(false)
}

/// For UI tests: the selected tab, the window's opacity and the two fields.
pub fn current_tab_title() -> Option<&'static str> {
    with_ui(|ui| {
        FindTab::ALL
            .get(ui.tabs.selectedSegment().max(0) as usize)
            .map(|t| t.title())
    })
    .flatten()
}

pub fn alpha() -> Option<f64> {
    with_ui(|ui| (ui.panel.alphaValue() * 100.0).round() / 100.0)
}

pub fn fields() -> Option<(String, String)> {
    with_ui(|ui| {
        (
            ui.find.stringValue().to_string(),
            ui.replace.stringValue().to_string(),
        )
    })
}

/// For UI tests: sets fields and options by name, then reads them back.
pub fn set_from_script(step: &serde_json::Value) {
    let in_selection_on = step["in_selection"].as_bool() == Some(true);
    with_ui(|ui| {
        if let Some(p) = step["pattern"].as_str() {
            ui.find.setStringValue(&NSString::from_str(p));
        }
        if let Some(r) = step["replace"].as_str() {
            ui.replace.setStringValue(&NSString::from_str(r));
        }
        let flags: [(&str, &NSButton, bool); 9] = [
            ("bookmark_line", &ui.bookmark_line, false),
            ("purge", &ui.purge, false),
            ("backward", &ui.backward, false),
            ("whole_word", &ui.whole_word, false),
            ("ignore_case", &ui.match_case, true),
            ("match_case", &ui.match_case, false),
            ("wrap", &ui.wrap, false),
            ("in_selection", &ui.in_selection, false),
            ("dot_all", &ui.dot_all, false),
        ];
        for (name, button, inverted) in flags {
            if let Some(on) = step[name].as_bool() {
                set_on(button, on != inverted);
            }
        }
        let regex = step["regex"].as_bool();
        let extended = step["extended"].as_bool();
        if regex == Some(true) {
            set_on(&ui.regex, true);
            set_on(&ui.extended, false);
            set_on(&ui.normal, false);
        } else if extended == Some(true) {
            set_on(&ui.extended, true);
            set_on(&ui.regex, false);
            set_on(&ui.normal, false);
        } else if regex == Some(false) || extended == Some(false) {
            let keep_extended = extended.is_none() && is_on(&ui.extended);
            let keep_regex = regex.is_none() && is_on(&ui.regex);
            set_on(&ui.regex, keep_regex);
            set_on(&ui.extended, keep_extended);
            set_on(&ui.normal, !keep_regex && !keep_extended);
        }
        if let Some(mode) = step["transparency"].as_str() {
            set_on(&ui.transparency, mode != "off");
            set_on(&ui.always, mode == "always");
            set_on(&ui.on_losing_focus, mode != "always");
        }
        if let Some(opacity) = step["opacity"].as_f64() {
            ui.opacity.setDoubleValue(opacity);
        }
    });
    if in_selection_on
        && let Some(tab) = MainThreadMarker::new().and_then(crate::window::current_tab)
    {
        crate::find_panel::capture_scope(&tab);
    }
    read_controls();
    update_enabled();
    apply_alpha();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transparency_follows_focus_only_when_asked() {
        assert_eq!(alpha_for(Transparency::Off, 0.5, false), 1.0);
        assert_eq!(alpha_for(Transparency::OnLosingFocus, 0.5, true), 1.0);
        assert_eq!(alpha_for(Transparency::OnLosingFocus, 0.5, false), 0.5);
        assert_eq!(alpha_for(Transparency::Always, 0.5, true), 0.5);
        assert_eq!(
            alpha_for(Transparency::Always, 0.0, true),
            0.2,
            "never invisible"
        );
    }

    #[test]
    fn every_tab_can_close_and_has_its_own_buttons() {
        for tab in FindTab::ALL {
            assert!(buttons_for(tab).contains(&Button::Close));
        }
        assert!(buttons_for(FindTab::Replace).contains(&Button::ReplaceAllDocuments));
        assert!(buttons_for(FindTab::Mark).contains(&Button::CopyMarked));
        assert!(!buttons_for(FindTab::Find).contains(&Button::Replace));
    }
}
