#![allow(clippy::assert_is_empty, clippy::redundant_closure_for_method_calls)]

//! The typing field: text model session, phases, pin and unpin, direct search, row actions
//! (stage 3 step 3). Scenarios 1 and 2 follow the user's own words key by key.

use haven_api::{
    Builtin, Capabilities, CursorCmd, EnvEvent, FieldId, FieldPlace, ForegroundInfo, FullscreenKind,
    HookCmd, KeyName, Mods, MouseHookCmd, PinnedCmd, PinnedEvent, PluginEntry, Point, RowAction,
    SameHotkey, SearchId, SearchRow, UiEvent,
};
use haven_core::{
    Effect, MenuMode, PluginCall, PluginEffectPlaceholder as Fx, PluginFact, PluginSearchItem,
};
use haven_testkit::fixtures::{builtin, slot};
use haven_testkit::{Sim, std_config};

const ALT: Mods = Mods {
    shift: false,
    ctrl: false,
    alt: true,
    win: false,
};

fn sim() -> Sim {
    Sim::new(Capabilities::default())
}

fn field(s: &Sim) -> Option<String> {
    s.view().dynamic.field.map(|f| f.text.text)
}

fn menu_text(s: &Sim) -> String {
    s.state.menu_text().to_owned()
}

fn pinned_ids(s: &Sim) -> Vec<FieldId> {
    s.view().dynamic.pinned.iter().map(|p| p.id).collect()
}

fn pinned_texts(s: &Sim) -> Vec<String> {
    s.view()
        .dynamic
        .pinned
        .iter()
        .map(|p| p.text.text.clone())
        .collect()
}

fn backspace(s: &mut Sim) {
    s.key(KeyName::Backspace);
}

fn effects_have(fx: &[Effect], f: impl Fn(&Effect) -> bool) -> bool {
    fx.iter().any(f)
}

/// Two ready, searchable plugins.
fn plugin_sim(plugins: &[(&str, Option<&str>)]) -> Sim {
    let mut s = sim();
    for (p, kw) in plugins {
        s.discover(p, true, true, *kw);
        s.plugin_fact(p, PluginFact::Prestart);
        s.plugin_ready(p);
    }
    s
}

fn search_calls(fx: &[Effect]) -> Vec<(String, SearchId, String)> {
    Sim::plugin_effects(fx)
        .into_iter()
        .filter_map(|p| match p {
            Fx::Call {
                plugin,
                call: PluginCall::Search { search, query, .. },
                ..
            } => Some((plugin.to_string(), search, query)),
            _ => None,
        })
        .collect()
}

fn activations(fx: &[Effect]) -> Vec<(String, usize, RowAction)> {
    Sim::plugin_effects(fx)
        .into_iter()
        .filter_map(|p| match p {
            Fx::Call {
                plugin,
                call: PluginCall::Activate { item, action, .. },
                ..
            } => Some((plugin.to_string(), item, action)),
            _ => None,
        })
        .collect()
}

fn row_titles(s: &Sim) -> Vec<String> {
    s.view()
        .dynamic
        .search
        .map(|v| v.rows.into_iter().map(|r| r.title).collect())
        .unwrap_or_default()
}

// ---- scenarios of the user ----

#[test]
fn scenario_1_text_survives_pin_unpin_and_reopen() {
    let mut s = sim();
    s.tap("main");
    assert_eq!(s.state.mode(), MenuMode::Sticky);
    assert_eq!(field(&s), None, "no field before typing");
    s.type_str("hello");
    assert_eq!(s.state.mode(), MenuMode::Search);
    assert_eq!(field(&s).as_deref(), Some("hello"));
    // pin: the text moves to a pinned field, the menu field is empty
    s.ui(UiEvent::PinButton);
    assert_eq!(menu_text(&s), "");
    assert_eq!(pinned_texts(&s), vec!["hello"]);
    let id = pinned_ids(&s)[0];
    // pinning closes the menu
    assert_eq!(s.state.mode(), MenuMode::Closed);
    assert_eq!(pinned_texts(&s), vec!["hello"], "the pinned field stays");
    // unpin: the field vanishes, its text goes back to the menu field
    let fx = s.pinned(id, PinnedEvent::Unpin);
    assert!(effects_have(
        &fx,
        |e| matches!(e, Effect::Pinned(PinnedCmd::Destroy { id: i }) if *i == id)
    ));
    assert_eq!(pinned_ids(&s), vec![]);
    assert_eq!(menu_text(&s), "hello");
    // the hotkey: the field is there, the text selected, the wheel still the active surface
    s.tap("main");
    assert_eq!(s.state.mode(), MenuMode::Sticky);
    let f = s.view().dynamic.field.expect("field shown");
    assert_eq!(f.text.text, "hello");
    assert_eq!((f.text.anchor, f.text.caret), (0, 5));
    assert_eq!(f.place, FieldPlace::BelowWheel);
    assert!(!f.active);
    assert!(s.view().dynamic.wheel_visible);
}

#[test]
fn saved_text_comes_with_the_wheel_and_stays_below_its_place() {
    haven_testkit::each_caps(|caps| {
        let mut s = Sim::new(caps);
        s.tap("main");
        s.type_str("hello");
        s.key(KeyName::Esc);
        assert_eq!(s.state.mode(), MenuMode::Closed);
        // pressed (still held): the field is up at once, together with the wheel
        s.press("main");
        let f = s.view().dynamic.field.expect("field shown with the wheel");
        assert_eq!(f.place, FieldPlace::BelowWheel);
        if s.state.mode() == MenuMode::Hold {
            s.release("main");
        }
        assert_eq!(s.state.mode(), MenuMode::Sticky);
        // editing: the wheel goes, the field keeps its place
        s.type_str("x");
        assert_eq!(s.state.mode(), MenuMode::Search);
        let f = s.view().dynamic.field.expect("field");
        assert_eq!(f.text.text, "x");
        assert_eq!(f.place, FieldPlace::BelowWheel);
        // erased to empty: the wheel is back; typing again puts the field over the wheel's place
        s.key(KeyName::Backspace);
        assert_eq!(s.state.mode(), MenuMode::Sticky);
        s.type_str("y");
        assert_eq!(s.view().dynamic.field.expect("field").place, FieldPlace::OverWheel);
    });
}

#[test]
fn scenario_2_two_pinned_fields_and_the_history_between_them() {
    let mut s = sim();
    s.tap("main");
    s.type_str("t1");
    s.ui(UiEvent::PinButton);
    assert_eq!(menu_text(&s), "");
    let first = pinned_ids(&s)[0];
    // pinning closes the menu; the hotkey again opens a new, empty one
    assert_eq!(s.state.mode(), MenuMode::Closed);
    s.tap("main");
    assert_eq!(s.state.mode(), MenuMode::Sticky);
    assert_eq!(field(&s), None, "the menu field is empty");
    s.type_str("t2");
    s.ui(UiEvent::PinButton);
    assert_eq!(pinned_texts(&s), vec!["t1", "t2"]);
    let second = pinned_ids(&s)[1];
    assert_eq!(s.state.mode(), MenuMode::Closed);
    // unpin the first: it goes, the text is in the menu field, shown on the hotkey
    s.pinned(first, PinnedEvent::Unpin);
    assert_eq!(pinned_ids(&s), vec![second]);
    s.tap("main");
    assert_eq!(field(&s).as_deref(), Some("t1"));
    // the hotkey again: the field vanishes with the wheel, the text is kept
    s.tap("main");
    assert_eq!(s.state.mode(), MenuMode::Closed);
    assert_eq!(menu_text(&s), "t1");
    // unpin the second: its text replaces the first one in the menu field
    s.pinned(second, PinnedEvent::Unpin);
    assert_eq!(pinned_ids(&s), vec![]);
    assert_eq!(menu_text(&s), "t2");
    s.tap("main");
    assert_eq!(field(&s).as_deref(), Some("t2"));
    // Ctrl+Z brings the text of the first back, Ctrl+Shift+Z the second again
    s.ctrl('z');
    assert_eq!(field(&s).as_deref(), Some("t1"));
    s.ctrl_shift('z');
    assert_eq!(field(&s).as_deref(), Some("t2"));
    s.ctrl('z');
    s.ctrl('y');
    assert_eq!(field(&s).as_deref(), Some("t2"), "Ctrl+Y is redo too");
}

// ---- text editing through the machine ----

#[test]
fn typing_edits_and_the_field_keys() {
    let mut s = sim();
    s.tap("main");
    s.type_str("привет мир");
    assert_eq!(menu_text(&s), "привет мир");
    s.key(KeyName::Left);
    s.key(KeyName::Left);
    backspace(&mut s);
    assert_eq!(menu_text(&s), "привет ир");
    s.key(KeyName::Delete);
    assert_eq!(menu_text(&s), "привет р");
    s.key_with(KeyName::Backspace, haven_testkit::CTRL);
    assert_eq!(
        menu_text(&s),
        "р",
        "Ctrl+Backspace removes the word before the caret"
    );
    s.key(KeyName::Home);
    s.text("a");
    s.key(KeyName::End);
    s.text("z");
    assert_eq!(menu_text(&s), "aрz");
}

#[test]
fn history_groups_typing_by_word_and_paste_is_one_entry() {
    let mut s = sim();
    s.tap("main");
    s.type_str("one two");
    s.ctrl('z');
    assert_eq!(menu_text(&s), "one ", "the last word is one entry");
    s.ctrl('z');
    assert_eq!(menu_text(&s), "", "a word and its space are one entry");
    s.ctrl_shift('z');
    s.ctrl_shift('z');
    assert_eq!(menu_text(&s), "one two");
    // a paste is one entry
    let fx = s.ctrl('v');
    let req = Sim::clipboard_request(&fx).expect("the clipboard is read");
    s.clipboard(req, Some("abc def"));
    assert_eq!(menu_text(&s), "one twoabc def");
    s.ctrl('z');
    assert_eq!(menu_text(&s), "one two");
}

#[test]
fn copy_and_cut_write_the_clipboard() {
    let mut s = sim();
    s.tap("main");
    s.type_str("copy me");
    s.ctrl('a');
    let fx = s.ctrl('c');
    assert!(effects_have(
        &fx,
        |e| matches!(e, Effect::WriteClipboard(t) if t == "copy me")
    ));
    assert_eq!(menu_text(&s), "copy me");
    let fx = s.ctrl('x');
    assert!(effects_have(
        &fx,
        |e| matches!(e, Effect::WriteClipboard(t) if t == "copy me")
    ));
    assert_eq!(menu_text(&s), "");
}

#[test]
fn ctrl_v_opens_the_field_and_ctrl_z_too() {
    let mut s = sim();
    s.tap("main");
    assert_eq!(field(&s), None);
    let fx = s.ctrl('v');
    let req = Sim::clipboard_request(&fx).expect("read");
    s.clipboard(req, Some("pasted"));
    assert_eq!(field(&s).as_deref(), Some("pasted"));
    assert_eq!(s.state.mode(), MenuMode::Search);
}

// ---- phases ----

#[test]
fn bare_ctrl_toggles_the_phase_and_resets_the_virtual_pointer() {
    let mut s = sim();
    s.tap("main");
    s.type_str("abc");
    assert_eq!(s.state.mode(), MenuMode::Search);
    let origin = s.state.origin();
    s.take();
    let fx = s.ctrl_tap();
    assert_eq!(s.state.mode(), MenuMode::Sticky, "back to the wheel phase");
    assert!(effects_have(&fx, |e| matches!(
        e,
        Effect::Cursor(CursorCmd::Hide)
    )));
    assert_eq!(
        s.state.pointer(),
        origin,
        "the virtual pointer is at the wheel centre"
    );
    assert!(
        !effects_have(&fx, |e| matches!(e, Effect::Pointer(_))),
        "the real cursor is not moved"
    );
    assert_eq!(menu_text(&s), "abc");
    assert!(
        s.view().dynamic.field.is_some(),
        "the text stays shown below the wheel"
    );
    let fx = s.ctrl_tap();
    assert_eq!(s.state.mode(), MenuMode::Search, "back to the field phase");
    assert!(effects_have(&fx, |e| matches!(
        e,
        Effect::Cursor(CursorCmd::Show)
    )));
}

#[test]
fn click_switches_to_the_field_phase_and_the_mouse_hook_follows_the_menu() {
    let mut s = sim();
    let fx = s.press("main");
    let _ = fx;
    s.release("main");
    // a sticky wheel with typing allowed arms the mouse hook
    assert!(effects_have(&s.all, |e| matches!(
        e,
        Effect::MouseHook(MouseHookCmd::Arm { side: true })
    )));
    s.type_str("x");
    s.ctrl_tap();
    assert_eq!(s.state.mode(), MenuMode::Sticky);
    let fx = s.click();
    assert_eq!(s.state.mode(), MenuMode::Search);
    assert!(effects_have(&fx, |e| matches!(
        e,
        Effect::Cursor(CursorCmd::Show)
    )));
    assert!(
        effects_have(&fx, |e| matches!(
            e,
            Effect::MouseHook(MouseHookCmd::ObserveOutside)
        )),
        "the field phase observes outside clicks"
    );
    // back to the wheel phase: the hook is armed again, and a close disarms it
    let fx = s.ctrl_tap();
    assert!(effects_have(&fx, |e| matches!(
        e,
        Effect::MouseHook(MouseHookCmd::Arm { side: true })
    )));
    s.take();
    s.tap("main");
    assert_eq!(s.state.mode(), MenuMode::Closed);
    let fx = s.take();
    assert!(effects_have(&fx, |e| matches!(
        e,
        Effect::MouseHook(MouseHookCmd::Disarm)
    )));
}

#[test]
fn erasing_to_empty_brings_the_wheel_back_but_undo_does_not() {
    let mut s = sim();
    s.tap("main");
    s.type_str("ab");
    assert_eq!(s.state.mode(), MenuMode::Search);
    backspace(&mut s);
    assert_eq!(s.state.mode(), MenuMode::Search);
    backspace(&mut s);
    assert_eq!(
        s.state.mode(),
        MenuMode::Sticky,
        "emptied by an edit: the wheel is back"
    );
    assert_eq!(field(&s), None, "the field is hidden");
    // undo reaching empty: type, then undo everything
    s.type_str("q");
    assert_eq!(s.state.mode(), MenuMode::Search);
    s.ctrl('z');
    assert_eq!(menu_text(&s), "");
    assert_eq!(
        s.state.mode(),
        MenuMode::Search,
        "undo does not hide the field"
    );
    assert!(s.view().dynamic.field.is_some());
}

#[test]
fn backspace_at_depth_goes_back_in_the_wheel_phase() {
    let mut s = sim();
    s.tap("main");
    s.aim(90.0, 70.0); // slot 2 is the submenu `more`
    assert_eq!(s.state.depth(), 1);
    backspace(&mut s);
    assert_eq!(s.state.depth(), 0, "Backspace goes back one level");
    assert_eq!(menu_text(&s), "", "the key did not edit");
    assert_eq!(s.state.mode(), MenuMode::Sticky);
    // at depth 0 it edits (here: nothing to erase, but the field phase starts only on text)
    s.type_str("ab");
    s.ctrl_tap();
    s.advance(500);
    s.aim(90.0, 70.0);
    assert_eq!(s.state.depth(), 1);
    backspace(&mut s);
    assert_eq!(s.state.depth(), 0);
    assert_eq!(menu_text(&s), "ab", "the text is untouched at depth");
}

// ---- pinned fields ----

#[test]
fn hotkey_while_a_pinned_field_is_focused_opens_the_wheel_and_the_hook_gets_the_keys() {
    let mut s = sim();
    s.tap("main");
    s.type_str("pin");
    s.ui(UiEvent::PinButton);
    let id = pinned_ids(&s)[0];
    assert_eq!(s.state.mode(), MenuMode::Closed);
    s.pinned(id, PinnedEvent::Focus(true));
    // typing in the pinned window edits it
    s.pinned(id, PinnedEvent::Key(haven_api::Key::Text("!".into())));
    assert_eq!(pinned_texts(&s), vec!["pin!"]);
    // the hotkey opens the wheel as usual
    s.tap("main");
    assert_eq!(s.state.mode(), MenuMode::Sticky);
    // the hook has the keys: typing goes to the menu field
    s.type_str("m");
    assert_eq!(menu_text(&s), "m");
    // the pinned field gets nothing while the wheel is open
    s.pinned(id, PinnedEvent::Key(haven_api::Key::Text("?".into())));
    assert_eq!(pinned_texts(&s), vec!["pin!"]);
    assert_eq!(menu_text(&s), "m");
}

#[test]
fn pinned_fields_are_saved_and_restored() {
    let mut s = sim();
    s.tap("main");
    s.type_str("keep");
    s.ui(UiEvent::PinButton);
    let snap = s
        .all
        .iter()
        .rev()
        .find_map(|e| match e {
            Effect::SaveFields(f) => Some(f.clone()),
            _ => None,
        })
        .expect("saved");
    assert_eq!(snap.pinned.len(), 1);
    assert_eq!(snap.pinned[0].text, "keep");
    assert_eq!(snap.menu_text, "");
    let mut t = sim();
    let fx = t.send(haven_core::Msg::RestoreFields(snap));
    let creates = fx
        .iter()
        .filter(|e| matches!(e, Effect::Pinned(PinnedCmd::Create { .. })))
        .count();
    assert_eq!(creates, 1, "the window of the pinned field is created");
    assert_eq!(pinned_texts(&t), vec!["keep"]);
}

#[test]
fn the_menu_text_survives_closing_and_a_saved_text_shows_selected() {
    let mut s = sim();
    s.tap("main");
    s.type_str("saved");
    s.key(KeyName::Esc);
    s.take();
    assert_eq!(s.state.mode(), MenuMode::Closed);
    assert_eq!(menu_text(&s), "saved");
    s.tap("main");
    let f = s.view().dynamic.field.expect("shown");
    assert_eq!((f.text.anchor, f.text.caret), (0, 5));
}

// ---- search integration ----

#[test]
fn keyword_stays_in_the_text_and_tab_inserts_it() {
    let mut s = plugin_sim(&[("a", Some("kw")), ("b", None)]);
    s.tap("main");
    s.type_str("kw rest");
    let fx = s.advance(30);
    let calls = search_calls(&fx);
    assert_eq!(calls.len(), 1, "only the plugin of the keyword is asked");
    assert_eq!(calls[0].0, "a");
    assert_eq!(calls[0].2, "rest");
    assert_eq!(
        menu_text(&s),
        "kw rest",
        "the prefix is not stripped from the text"
    );

    // Tab on a row of plugin `a` puts its keyword in front of the text
    let mut s = plugin_sim(&[("a", Some("kw")), ("b", None)]);
    s.tap("main");
    s.type_str("zz");
    let fx = s.advance(30);
    let id = search_calls(&fx)[0].1;
    s.search_items("a", id, &["alpha"]);
    s.key(KeyName::Tab);
    assert_eq!(menu_text(&s), "kw zz");
    s.ctrl('z');
    assert_eq!(menu_text(&s), "zz", "Tab is undoable");
}

#[test]
fn tab_on_a_row_of_a_plugin_without_keyword_does_nothing() {
    let mut s = plugin_sim(&[("a", Some("kw")), ("b", None)]);
    s.tap("main");
    s.type_str("zz");
    let fx = s.advance(30);
    let id = search_calls(&fx)[0].1;
    s.search_items("b", id, &["beta"]);
    s.key(KeyName::Tab);
    assert_eq!(menu_text(&s), "zz");
}

#[test]
fn rows_are_grouped_by_plugin_in_the_configured_order() {
    let mut cfg = std_config();
    cfg.search.plugin_order = vec!["c".into(), "b".into()];
    let mut s = Sim::with_config(Capabilities::default(), cfg, 1.0);
    for p in ["a", "b", "c", "launcher"] {
        s.discover(p, true, true, None);
        s.plugin_fact(p, PluginFact::Prestart);
        s.plugin_ready(p);
    }
    s.tap("main");
    s.type_str("x");
    let fx = s.advance(30);
    let id = search_calls(&fx)[0].1;
    s.search_batch("a", id, &["a1"], true);
    s.search_batch("b", id, &["b1", "b2"], false);
    s.search_batch("c", id, &["c1"], true);
    s.search_batch("launcher", id, &["l1"], true);
    assert_eq!(row_titles(&s), vec!["l1", "c1", "b1", "b2", "a1"]);
    // a late batch of an earlier group lands in its group
    s.search_batch("b", id, &["b3"], true);
    assert_eq!(row_titles(&s), vec!["l1", "c1", "b1", "b2", "b3", "a1"]);
}

#[test]
fn rows_scroll_with_the_selection_and_the_wheel() {
    let mut cfg = std_config();
    cfg.search.max_rows = 3;
    let mut s = Sim::with_config(Capabilities::default(), cfg, 1.0);
    s.discover("a", true, true, None);
    s.plugin_fact("a", PluginFact::Prestart);
    s.plugin_ready("a");
    s.tap("main");
    s.type_str("x");
    let fx = s.advance(30);
    let id = search_calls(&fx)[0].1;
    s.search_items("a", id, &["1", "2", "3", "4", "5", "6"]);
    let v = s.view().dynamic.search.expect("search");
    assert_eq!((v.first, v.max_rows), (0, 3));
    for _ in 0..4 {
        s.key(KeyName::Down);
    }
    let v = s.view().dynamic.search.expect("search");
    assert_eq!(v.selected, Some(4));
    assert_eq!(v.first, 2, "the window follows the selection");
    s.scroll(-1);
    assert_eq!(s.view().dynamic.search.expect("search").first, 1);
    s.scroll(10);
    assert_eq!(
        s.view().dynamic.search.expect("search").first,
        3,
        "clamped to the last window"
    );
}

#[test]
fn row_keys_pass_the_action_variant() {
    for (mods, want) in [
        (Mods::default(), RowAction::Default),
        (haven_testkit::CTRL_SHIFT, RowAction::Admin),
        (
            Mods {
                shift: true,
                ..Mods::default()
            },
            RowAction::Folder,
        ),
    ] {
        let mut s = plugin_sim(&[("a", None)]);
        s.tap("main");
        s.type_str("x");
        let fx = s.advance(30);
        let id = search_calls(&fx)[0].1;
        s.search_items("a", id, &["row"]);
        let fx = s.key_with(KeyName::Enter, mods);
        let acts = activations(&fx);
        assert_eq!(acts, vec![("a".to_owned(), 0, want)], "{want:?}");
    }
}

#[test]
fn a_launch_clears_the_menu_field_and_undo_brings_the_text_back() {
    for menu in ["main", "haven:search"] {
        let mut s = plugin_sim(&[("a", None)]);
        s.tap(menu);
        s.type_str("x");
        let fx = s.advance(30);
        let id = search_calls(&fx)[0].1;
        s.search_items("a", id, &["row"]);
        let fx = s.key(KeyName::Enter);
        assert_eq!(activations(&fx).len(), 1, "{menu}");
        assert_eq!(menu_text(&s), "", "{menu}");
        assert_eq!(field(&s), None, "{menu}: no empty field while closing");
        s.advance(1000);
        assert_eq!(s.state.mode(), MenuMode::Closed, "{menu}");
        s.tap(menu);
        assert_eq!(field(&s).unwrap_or_default(), "", "{menu}");
        s.key_with(KeyName::Letter('z'), haven_testkit::CTRL);
        assert_eq!(field(&s).as_deref(), Some("x"), "{menu}: undo");
    }
}

// ---- direct search ----

#[test]
fn direct_search_field_can_open_in_the_middle_of_the_screen() {
    let mut cfg = std_config();
    cfg.search.direct_position = haven_api::config::DirectPosition::Centre;
    let mut s = Sim::with_config(Capabilities::default(), cfg, 1.0);
    s.press("haven:search");
    s.release("haven:search");
    let f = s.view().dynamic.field.expect("field");
    assert_eq!(f.place, FieldPlace::Centre);
}

#[test]
fn direct_search_opens_only_the_field_and_an_emptied_field_stays() {
    let mut s = sim();
    s.press("haven:search");
    s.release("haven:search");
    assert_eq!(s.state.mode(), MenuMode::Search);
    let v = s.view();
    assert!(v.menu.is_none(), "no wheel");
    let f = v.dynamic.field.expect("field");
    assert_eq!(f.place, FieldPlace::TopThird);
    assert!(effects_have(&s.all, |e| matches!(
        e,
        Effect::Cursor(CursorCmd::Show)
    )));
    s.type_str("ab");
    backspace(&mut s);
    backspace(&mut s);
    assert_eq!(
        s.state.mode(),
        MenuMode::Search,
        "an emptied direct field stays open"
    );
    assert!(s.view().dynamic.field.is_some());
    s.key(KeyName::Esc);
    assert_eq!(s.state.mode(), MenuMode::Closed);
}

#[test]
fn direct_hotkey_comes_from_the_config_and_can_be_switched_off() {
    let s = sim();
    assert!(s.all.iter().any(|e| matches!(e, Effect::SetHotkeys(set) if set.iter().any(|b| b.menu.as_str() == "haven:search"))));
    let mut cfg = std_config();
    cfg.search.direct_hotkey = String::new();
    let s = Sim::with_config(Capabilities::default(), cfg, 1.0);
    assert!(!s.all.iter().any(|e| matches!(e, Effect::SetHotkeys(set) if set.iter().any(|b| b.menu.as_str() == "haven:search"))));
}

// ---- mouse in the panel ----

/// A pinned field is unpinned so the menu field holds "hello" and the wheel is up.
fn wheel_up_with_text() -> Sim {
    let mut s = sim();
    s.tap("main");
    s.type_str("hello");
    s.ui(UiEvent::PinButton);
    let id = pinned_ids(&s)[0];
    s.pinned(id, PinnedEvent::Unpin);
    s.tap("main");
    assert_eq!(s.state.mode(), MenuMode::Sticky);
    s
}

#[test]
fn a_click_in_the_field_text_while_the_wheel_is_up_switches_to_the_field() {
    let mut s = wheel_up_with_text();
    s.ui(UiEvent::FieldSelect { anchor: 2, caret: 4 });
    assert_eq!(s.state.mode(), MenuMode::Search);
    let t = s.view().dynamic.field.expect("field").text;
    assert_eq!((t.anchor, t.caret), (2, 4));
}

#[test]
fn single_click_on_reopened_selected_text_collapses_selection_to_clicked_offset() {
    let mut s = wheel_up_with_text();
    let f = s.view().dynamic.field.expect("field");
    assert_eq!((f.text.anchor, f.text.caret), (0, 5), "reopened saved text is selected");
    s.ui(UiEvent::FieldSelect { anchor: 2, caret: 2 });
    assert_eq!(s.state.mode(), MenuMode::Search);
    let t = s.view().dynamic.field.expect("field").text;
    assert_eq!((t.anchor, t.caret), (2, 2));
}

#[test]
fn the_pin_button_works_with_the_wheel_up() {
    let mut s = wheel_up_with_text();
    s.ui(UiEvent::PinButton);
    assert_eq!(pinned_texts(&s), vec!["hello"]);
    assert_eq!(s.state.mode(), MenuMode::Closed);
}

#[test]
fn a_row_click_with_the_wheel_up_is_ignored() {
    let mut s = wheel_up_with_text();
    let fx = s.ui(UiEvent::RowClick {
        index: 0,
        action: RowAction::Default,
    });
    assert!(activations(&fx).is_empty());
    assert_eq!(s.state.mode(), MenuMode::Sticky);
}

#[test]
fn a_row_click_passes_the_action_variant() {
    for want in [RowAction::Default, RowAction::Admin, RowAction::Folder] {
        let mut s = plugin_sim(&[("a", None)]);
        s.tap("main");
        s.type_str("x");
        let fx = s.advance(30);
        let id = search_calls(&fx)[0].1;
        s.search_items("a", id, &["row"]);
        let fx = s.ui(UiEvent::RowClick { index: 0, action: want });
        assert_eq!(activations(&fx), vec![("a".to_owned(), 0, want)], "{want:?}");
    }
}

#[test]
fn pin_menu_field_inherits_exact_field_pos_with_and_without_drag() {
    let mut s = sim();
    // 1. Without drag: rendered FieldPos is used directly (no PIN_STEP jump)
    s.tap("main");
    s.type_str("first");
    s.ui(UiEvent::FieldPos {
        pos: Point::new(680.0, 148.0),
    });
    let fx = s.ui(UiEvent::PinButton);
    let created: Vec<Point> = fx
        .iter()
        .filter_map(|e| match e {
            Effect::Pinned(PinnedCmd::Create { pos, .. }) => Some(*pos),
            _ => None,
        })
        .collect();
    assert_eq!(created, vec![Point::new(680.0, 148.0)]);

    // 2. After drag: updated FieldPos is inherited directly even with an existing pinned field
    s.tap("main");
    s.type_str("second");
    s.ui(UiEvent::FieldPos {
        pos: Point::new(680.0, 148.0),
    });
    s.ui(UiEvent::FieldPos {
        pos: Point::new(210.0, 430.0),
    });
    let fx = s.ui(UiEvent::PinButton);
    let created: Vec<Point> = fx
        .iter()
        .filter_map(|e| match e {
            Effect::Pinned(PinnedCmd::Create { pos, .. }) => Some(*pos),
            _ => None,
        })
        .collect();
    assert_eq!(created, vec![Point::new(210.0, 430.0)]);

    // 3. After close, field_pos is reset so pinning without FieldPos falls back to field_anchor + PIN_STEP * 2
    s.tap("main");
    s.type_str("fallback");
    let fx = s.ui(UiEvent::PinButton);
    let created: Vec<Point> = fx
        .iter()
        .filter_map(|e| match e {
            Effect::Pinned(PinnedCmd::Create { pos, .. }) => Some(*pos),
            _ => None,
        })
        .collect();
    assert_eq!(created.len(), 1);
    assert_ne!(created[0], Point::new(210.0, 430.0));
}

// ---- Step 3: two-mode blur & outside-click observer ----

fn setup_calc_and_launcher(cfg: haven_api::Config) -> Sim {
    let mut s = Sim::with_config(Capabilities::default(), cfg, 1.0);
    s.discover_keep_open("calc", true, true, Some("="), true);
    s.plugin_fact("calc", PluginFact::Prestart);
    s.plugin_ready("calc");
    s.discover_keep_open("launcher", true, true, None, false);
    s.plugin_fact("launcher", PluginFact::Prestart);
    s.plugin_ready("launcher");
    s
}

fn open_calc_with_rows(s: &mut Sim, query: &str, titles: &[&str]) {
    s.tap("main");
    s.type_str(query);
    let fx = s.advance(30);
    let id = search_calls(&fx)
        .into_iter()
        .find(|(p, _, _)| p == "calc")
        .expect("calc search")
        .1;
    if !titles.is_empty() {
        s.search_items("calc", id, titles);
    }
    s.take();
}

#[test]
fn outside_click_closes_launcher_or_empty_field_and_disarms_hooks() {
    let mut s = setup_calc_and_launcher(std_config());
    // 1. Empty field in direct search
    s.tap("haven:search");
    assert_eq!(s.state.mode(), MenuMode::Search);
    s.take();
    let fx = s.outside_click();
    assert_eq!(s.state.mode(), MenuMode::Closed);
    assert!(effects_have(&fx, |e| matches!(e, Effect::Hook(HookCmd::Disarm))));
    assert!(effects_have(&fx, |e| matches!(
        e,
        Effect::MouseHook(MouseHookCmd::Disarm)
    )));

    // 2. Launcher rows selected
    let mut s = setup_calc_and_launcher(std_config());
    s.tap("main");
    s.type_str("term");
    let fx = s.advance(30);
    let id = search_calls(&fx)
        .into_iter()
        .find(|(p, _, _)| p == "launcher")
        .expect("launcher search")
        .1;
    s.search_items("launcher", id, &["Windows Terminal"]);
    s.take();
    let fx = s.outside_click();
    assert_eq!(s.state.mode(), MenuMode::Closed);
    assert!(effects_have(&fx, |e| matches!(e, Effect::Hook(HookCmd::Disarm))));
    assert!(effects_have(&fx, |e| matches!(
        e,
        Effect::MouseHook(MouseHookCmd::Disarm)
    )));
}

#[test]
fn outside_click_blurs_calc_without_closing_and_disarms_hooks() {
    let mut s = setup_calc_and_launcher(std_config());
    open_calc_with_rows(&mut s, "2+2", &["4"]);

    let fx = s.outside_click();
    assert_eq!(s.state.mode(), MenuMode::Search);
    let f = s.view().dynamic.field.expect("field");
    assert!(!f.active);
    assert!(f.blurred);
    assert!(effects_have(&fx, |e| matches!(e, Effect::Hook(HookCmd::Disarm))));
    assert!(effects_have(&fx, |e| matches!(
        e,
        Effect::MouseHook(MouseHookCmd::Disarm)
    )));
}

#[test]
fn outside_click_keeps_scoped_calc_open_with_zero_rows() {
    // 1. Keyword scope (`= 2+`) with 0 rows
    let mut s = setup_calc_and_launcher(std_config());
    open_calc_with_rows(&mut s, "= 2+", &[]);
    s.outside_click();
    assert_eq!(s.state.mode(), MenuMode::Search);
    let f = s.view().dynamic.field.expect("field");
    assert!(f.blurred);
    assert!(!f.active);

    // 2. Forced scope (search slot scoped to `calc` without keyword) with 0 rows
    let mut cfg = std_config();
    cfg.menus
        .get_mut("main")
        .expect("main")
        .slots[0] = slot("calc_search", builtin(Builtin::Search, Some("calc")));
    let mut s = Sim::with_config(Capabilities::default(), cfg, 1.0);
    s.discover_keep_open("calc", true, true, None, true);
    s.plugin_fact("calc", PluginFact::Prestart);
    s.plugin_ready("calc");
    s.tap("main");
    s.aim(0.0, 70.0); // slot 0 = calc_search
    assert_eq!(s.state.mode(), MenuMode::Search);
    s.outside_click();
    assert_eq!(s.state.mode(), MenuMode::Search);
    let f = s.view().dynamic.field.expect("field");
    assert!(f.blurred);
    assert!(!f.active);
}

#[test]
fn max_open_timeout_does_not_close_unfocused_calc() {
    let mut s = setup_calc_and_launcher(std_config());
    open_calc_with_rows(&mut s, "2+2", &["4"]);
    s.outside_click();
    assert!(s.view().dynamic.field.expect("field").blurred);
    let max = u64::from(s.state.config().tuning.max_open_ms);
    s.advance(max + 5_000);
    assert_eq!(s.state.mode(), MenuMode::Search);
    assert!(s.view().dynamic.field.expect("field").blurred);
}

#[test]
fn alt_tab_keeps_calc_unfocused_and_closes_launcher() {
    let other_fg = ForegroundInfo {
        app_id: None,
        exe: "code.exe".into(),
        title: "Code".into(),
        window: 99,
        fullscreen: FullscreenKind::None,
        game: false,
        elevated: false,
    };

    // Calc stays open unfocused
    let mut s = setup_calc_and_launcher(std_config());
    open_calc_with_rows(&mut s, "2+2", &["4"]);
    s.key_with(KeyName::Tab, ALT);
    s.env(EnvEvent::ForegroundChanged(other_fg.clone()));
    assert_eq!(s.state.mode(), MenuMode::Search);
    let f = s.view().dynamic.field.expect("field");
    assert!(f.blurred);
    assert!(!f.active);

    // Launcher closes
    let mut s = setup_calc_and_launcher(std_config());
    s.tap("main");
    s.type_str("term");
    let fx = s.advance(30);
    let id = search_calls(&fx)
        .into_iter()
        .find(|(p, _, _)| p == "launcher")
        .expect("launcher")
        .1;
    s.search_items("launcher", id, &["Windows Terminal"]);
    s.key_with(KeyName::Tab, ALT);
    s.env(EnvEvent::ForegroundChanged(other_fg));
    assert_eq!(s.state.mode(), MenuMode::Closed);
}

#[test]
fn any_haven_hotkey_closes_unfocused_calc_without_opening_fresh_menu() {
    let cases = [
        (SameHotkey::Close, "main"),
        (SameHotkey::Ignore, "main"),
        (SameHotkey::Next, "main"),
        (SameHotkey::Close, "other"),
        (SameHotkey::Close, "haven:search"),
    ];
    for (same_hotkey, hotkey_to_press) in cases {
        let mut cfg = std_config();
        cfg.tuning.same_hotkey = same_hotkey;
        let mut s = setup_calc_and_launcher(cfg);
        open_calc_with_rows(&mut s, "2+2", &["4"]);
        s.outside_click();
        assert!(s.view().dynamic.field.expect("field").blurred);

        s.tap(hotkey_to_press);
        assert_eq!(
            s.state.mode(),
            MenuMode::Closed,
            "hotkey {hotkey_to_press} with {same_hotkey:?} must close unfocused calc"
        );
    }
}

#[test]
fn clicking_field_row_with_fill_or_rim_regains_focus_and_rearms_hooks() {
    // 1. FieldSelect
    let mut s = setup_calc_and_launcher(std_config());
    open_calc_with_rows(&mut s, "2+2", &["4"]);
    s.outside_click();
    s.take();
    let fx = s.ui(UiEvent::FieldSelect { anchor: 1, caret: 2 });
    assert_eq!(s.state.mode(), MenuMode::Search);
    let f = s.view().dynamic.field.expect("field");
    assert!(f.active);
    assert!(!f.blurred);
    assert_eq!((f.text.anchor, f.text.caret), (1, 2));
    assert!(effects_have(&fx, |e| matches!(
        e,
        Effect::Hook(HookCmd::Arm(_))
    )));
    assert!(effects_have(&fx, |e| matches!(
        e,
        Effect::MouseHook(MouseHookCmd::ObserveOutside)
    )));

    // 2. RowClick with fill_text
    let mut s = setup_calc_and_launcher(std_config());
    s.tap("main");
    s.type_str("2+2");
    let fx = s.advance(30);
    let id = search_calls(&fx)
        .into_iter()
        .find(|(p, _, _)| p == "calc")
        .expect("calc")
        .1;
    s.search_batch_items(
        "calc",
        id,
        vec![PluginSearchItem {
            row: SearchRow {
                title: "4".into(),
                subtitle: None,
                plugin: "calc".into(),
                icon: None,
                new: false,
                dim: false,
                id: "4".into(),
                loading: false,
            },
            copy_text: Some("4".into()),
            fill_text: Some("4".into()),
            replaces: None,
        }],
        true,
    );
    s.outside_click();
    s.take();
    let fx = s.ui(UiEvent::RowClick {
        index: 0,
        action: RowAction::Default,
    });
    assert_eq!(s.state.mode(), MenuMode::Search);
    assert_eq!(menu_text(&s), "4");
    let f = s.view().dynamic.field.expect("field");
    assert!(f.active);
    assert!(!f.blurred);
    assert!(effects_have(&fx, |e| matches!(
        e,
        Effect::Hook(HookCmd::Arm(_))
    )));
    assert!(effects_have(&fx, |e| matches!(
        e,
        Effect::MouseHook(MouseHookCmd::ObserveOutside)
    )));

    // 3. Rim click (PanelFocus)
    let mut s = setup_calc_and_launcher(std_config());
    open_calc_with_rows(&mut s, "2+2", &["4"]);
    s.outside_click();
    s.take();
    let fx = s.ui(UiEvent::PanelFocus);
    assert_eq!(s.state.mode(), MenuMode::Search);
    let f = s.view().dynamic.field.expect("field");
    assert!(f.active);
    assert!(!f.blurred);
    assert!(effects_have(&fx, |e| matches!(
        e,
        Effect::Hook(HookCmd::Arm(_))
    )));
    assert!(effects_have(&fx, |e| matches!(
        e,
        Effect::MouseHook(MouseHookCmd::ObserveOutside)
    )));
}

#[test]
fn panel_close_button_closes_unfocused_calc() {
    let mut s = setup_calc_and_launcher(std_config());
    open_calc_with_rows(&mut s, "2+2", &["4"]);
    s.outside_click();
    assert!(s.view().dynamic.field.expect("field").blurred);
    s.ui(UiEvent::PanelClose);
    assert_eq!(s.state.mode(), MenuMode::Closed);
}

#[test]
fn exclusive_fullscreen_closes_unfocused_calc_but_borderless_does_not() {
    for kind in [FullscreenKind::Borderless, FullscreenKind::Exclusive] {
        let mut s = setup_calc_and_launcher(std_config());
        open_calc_with_rows(&mut s, "2+2", &["4"]);
        s.outside_click();
        assert!(s.view().dynamic.field.expect("field").blurred);
        s.env(EnvEvent::ForegroundChanged(ForegroundInfo {
            app_id: None,
            exe: "game.exe".into(),
            title: "Game".into(),
            window: 77,
            fullscreen: kind,
            game: false,
            elevated: false,
        }));
        let expected = if kind == FullscreenKind::Exclusive {
            MenuMode::Closed
        } else {
            MenuMode::Search
        };
        assert_eq!(s.state.mode(), expected, "{kind:?} and the unfocused calc");
    }

    // Same-window title update over Borderless fullscreen does not close
    let mut s = setup_calc_and_launcher(std_config());
    s.set_foreground(ForegroundInfo {
        app_id: None,
        exe: "code.exe".into(),
        title: "a.rs - Code".into(),
        window: 42,
        fullscreen: FullscreenKind::Borderless,
        game: false,
        elevated: false,
    });
    open_calc_with_rows(&mut s, "2+2", &["4"]);
    s.outside_click();
    assert!(s.view().dynamic.field.expect("field").blurred);
    s.env(EnvEvent::ForegroundChanged(ForegroundInfo {
        app_id: None,
        exe: "code.exe".into(),
        title: "b.rs - Code".into(),
        window: 42,
        fullscreen: FullscreenKind::Borderless,
        game: false,
        elevated: false,
    }));
    assert_eq!(s.state.mode(), MenuMode::Search);
    assert!(s.view().dynamic.field.expect("field").blurred);
}

#[test]
fn config_keep_open_on_blur_overrides_manifest_setting() {
    let mut cfg = std_config();
    cfg.plugins.entries.insert(
        "calc".into(),
        PluginEntry {
            keep_open_on_blur: Some(false),
            ..PluginEntry::default()
        },
    );
    cfg.plugins.entries.insert(
        "launcher".into(),
        PluginEntry {
            keep_open_on_blur: Some(true),
            ..PluginEntry::default()
        },
    );

    // calc overridden to false -> closes on blur
    let mut s = setup_calc_and_launcher(cfg.clone());
    open_calc_with_rows(&mut s, "2+2", &["4"]);
    s.outside_click();
    assert_eq!(s.state.mode(), MenuMode::Closed);

    // launcher overridden to true -> stays open unfocused on blur
    let mut s = setup_calc_and_launcher(cfg);
    s.tap("main");
    s.type_str("term");
    let fx = s.advance(30);
    let id = search_calls(&fx)
        .into_iter()
        .find(|(p, _, _)| p == "launcher")
        .expect("launcher")
        .1;
    s.search_items("launcher", id, &["Windows Terminal"]);
    s.outside_click();
    assert_eq!(s.state.mode(), MenuMode::Search);
    let f = s.view().dynamic.field.expect("field");
    assert!(f.blurred);
    assert!(!f.active);
}

#[test]
fn alt_tab_and_modifier_combos_do_not_prepend_calc_keyword_or_edit_field() {
    let mut s = setup_calc_and_launcher(std_config());
    open_calc_with_rows(&mut s, "1 + 1", &["2"]);
    assert_eq!(menu_text(&s), "1 + 1");

    let mod_combos = [
        Mods { alt: true, ..Mods::default() },
        Mods { win: true, ..Mods::default() },
        Mods { ctrl: true, ..Mods::default() },
        Mods { shift: true, ..Mods::default() },
    ];
    for mods in mod_combos {
        s.key_with(KeyName::Tab, mods);
    }
    s.key_with(KeyName::Left, Mods { alt: true, ..Mods::default() });
    s.key_with(KeyName::Esc, Mods { alt: true, ..Mods::default() });

    assert_eq!(s.state.mode(), MenuMode::Search);
    assert_eq!(menu_text(&s), "1 + 1");

    // Plain Tab without modifiers still scopes to calc
    s.key(KeyName::Tab);
    assert_eq!(menu_text(&s), "= 1 + 1");
}
