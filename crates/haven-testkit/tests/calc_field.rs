#![allow(clippy::assert_is_empty, clippy::redundant_closure_for_method_calls)]

//! Calculator-oriented core extensions: default plugin order (`calc` before `launcher`),
//! search scope forwarding, `Ctrl+C` `copy_text` without selection, click-to-fill and `Ctrl+Enter`,
//! pinned `Shift+Enter` focus return, and `enter_pending` priority waiting.

use haven_api::{
    Capabilities, FieldId, Key, KeyCode, KeyName, Mods, PinnedCmd, PinnedEvent, RowAction,
    SearchId, SearchRow, ToastKind, UiEvent,
};
use haven_core::{
    Effect, MenuMode, PluginCall, PluginEffectPlaceholder as Fx, PluginFact, PluginSearchItem,
};
use haven_testkit::{CTRL, Sim, std_config};

fn plugin_sim(plugins: &[(&str, Option<&str>)]) -> Sim {
    let mut s = Sim::new(Capabilities::default());
    for (p, kw) in plugins {
        s.discover(p, true, true, *kw);
        s.plugin_fact(p, PluginFact::Prestart);
        s.plugin_ready(p);
    }
    s
}

fn calc_item(title: &str, copy_text: Option<&str>, fill_text: Option<&str>) -> PluginSearchItem {
    PluginSearchItem {
        row: SearchRow {
            title: title.to_owned(),
            subtitle: None,
            plugin: "calc".to_owned(),
            icon: Some("builtin:calc".to_owned()),
            new: false,
            dim: false,
            id: title.to_owned(),
            loading: false,
        },
        copy_text: copy_text.map(str::to_owned),
        fill_text: fill_text.map(str::to_owned),
        replaces: None,
    }
}

fn search_calls_with_scope(fx: &[Effect]) -> Vec<(String, SearchId, String, Option<String>)> {
    Sim::plugin_effects(fx)
        .into_iter()
        .filter_map(|p| match p {
            Fx::Call {
                plugin,
                call:
                    PluginCall::Search {
                        search,
                        query,
                        scope,
                    },
                ..
            } => Some((plugin.to_string(), search, query, scope)),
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

fn clipboard_writes(fx: &[Effect]) -> Vec<String> {
    fx.iter()
        .filter_map(|e| match e {
            Effect::WriteClipboard(t) => Some(t.clone()),
            _ => None,
        })
        .collect()
}

fn info_toasts(fx: &[Effect]) -> Vec<String> {
    fx.iter()
        .filter_map(|e| match e {
            Effect::Toast(t) if t.kind == ToastKind::Info => Some(t.text.clone()),
            _ => None,
        })
        .collect()
}

fn pinned_ids(s: &Sim) -> Vec<FieldId> {
    s.view().dynamic.pinned.iter().map(|p| p.id).collect()
}

fn pinned_text(s: &Sim, id: FieldId) -> String {
    s.view()
        .dynamic
        .pinned
        .into_iter()
        .find(|p| p.id == id)
        .map(|p| p.text.text)
        .unwrap_or_default()
}

fn pinned_key(s: &mut Sim, id: FieldId, name: KeyName, mods: Mods) -> Vec<Effect> {
    s.pinned(
        id,
        PinnedEvent::Key(Key::Code(KeyCode {
            scan: 0,
            vk: 0,
            name,
            mods,
            repeat: false,
        })),
    )
}

fn make_pinned(s: &mut Sim, text: &str) -> FieldId {
    s.tap("main");
    s.type_str(text);
    s.ui(UiEvent::PinButton);
    let id = pinned_ids(s)[0];
    s.pinned(id, PinnedEvent::Focus(true));
    id
}

// ---- ordering ----

#[test]
fn calc_ranks_ahead_of_launcher_by_default_and_respects_plugin_order() {
    let mut s = plugin_sim(&[("launcher", None), ("calc", Some("=")), ("other", None)]);
    s.tap("main");
    s.type_str("2+2");
    let fx = s.advance(30);
    let id = search_calls_with_scope(&fx)[0].1;
    // Reply in reverse order to verify grouping does not depend on arrival order.
    s.search_items("other", id, &["o1"]);
    s.search_items("launcher", id, &["l1"]);
    s.search_items("calc", id, &["= 4"]);
    assert_eq!(row_titles(&s), vec!["= 4", "l1", "o1"]);

    // Explicit plugin_order can put launcher ahead of calc.
    let mut cfg = std_config();
    cfg.search.plugin_order = vec!["launcher".into(), "calc".into()];
    let mut s = Sim::with_config(Capabilities::default(), cfg, 1.0);
    for (p, kw) in [("launcher", None), ("calc", Some("=")), ("other", None)] {
        s.discover(p, true, true, kw);
        s.plugin_fact(p, PluginFact::Prestart);
        s.plugin_ready(p);
    }
    s.tap("main");
    s.type_str("2+2");
    let fx = s.advance(30);
    let id = search_calls_with_scope(&fx)[0].1;
    s.search_items("calc", id, &["= 4"]);
    s.search_items("launcher", id, &["l1"]);
    s.search_items("other", id, &["o1"]);
    assert_eq!(row_titles(&s), vec!["l1", "= 4", "o1"]);
}

// ---- scope forwarding ----

#[test]
fn scope_is_forwarded_for_keyword_and_tab_and_none_when_unscoped() {
    let mut s = plugin_sim(&[("calc", Some("=")), ("launcher", None)]);
    s.tap("main");
    s.type_str("2+2");
    let fx = s.advance(30);
    let calls = search_calls_with_scope(&fx);
    assert_eq!(calls.len(), 2);
    assert!(calls.iter().all(|(_, _, _, sc)| sc.is_none()));

    // Tab on a calc row inserts its keyword and scopes the next search.
    let id = calls[0].1;
    s.search_items("calc", id, &["= 4"]);
    s.key(KeyName::Tab);
    assert_eq!(s.state.menu_text(), "= 2+2");
    let fx = s.advance(30);
    let calls = search_calls_with_scope(&fx);
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, "calc");
    assert_eq!(calls[0].2, "2+2");
    assert_eq!(calls[0].3.as_deref(), Some("calc"));

    // Direct keyword typing also forwards scope.
    let mut s = plugin_sim(&[("calc", Some("=")), ("launcher", None)]);
    s.tap("main");
    s.type_str("= pi");
    let fx = s.advance(30);
    let calls = search_calls_with_scope(&fx);
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, "calc");
    assert_eq!(calls[0].2, "pi");
    assert_eq!(calls[0].3.as_deref(), Some("calc"));
}

// ---- Ctrl+C copy_text ----

#[test]
fn ctrl_c_without_selection_copies_copy_text_repeats_toast_and_skips_stale() {
    let mut s = plugin_sim(&[("calc", Some("="))]);
    s.tap("main");
    s.type_str("2+2");
    let fx = s.advance(30);
    let id = search_calls_with_scope(&fx)[0].1;
    s.search_batch_items(
        "calc",
        id,
        vec![calc_item("= 4", Some("4"), Some("4"))],
        true,
    );

    // Repeated Ctrl+C without selection copies silently, keeping menu open.
    for _ in 0..2 {
        let fx = s.ctrl('c');
        assert_eq!(clipboard_writes(&fx), vec!["4"]);
        assert!(info_toasts(&fx).is_empty());
        assert_eq!(s.state.mode(), MenuMode::Search);
        assert_eq!(s.state.menu_text(), "2+2");
    }

    // While results are stale (!fresh) after typing a new character, Ctrl+C must not copy the old row.
    s.type_str("+1");
    let fx = s.ctrl('c');
    assert!(clipboard_writes(&fx).is_empty(), "stale row must not copy");
    assert!(info_toasts(&fx).is_empty());

    // With a text selection, Ctrl+C copies the selected field text instead of copy_text.
    let fx = s.advance(30);
    let id2 = search_calls_with_scope(&fx)[0].1;
    s.search_batch_items(
        "calc",
        id2,
        vec![calc_item("= 5", Some("5"), Some("5"))],
        true,
    );
    s.ctrl('a');
    let fx = s.ctrl('c');
    assert_eq!(clipboard_writes(&fx), vec!["2+2+1"]);
    assert!(info_toasts(&fx).is_empty());
}

#[test]
fn ctrl_c_without_selection_works_in_pinned_field() {
    let mut s = plugin_sim(&[("calc", Some("="))]);
    let id = make_pinned(&mut s, "10*3");
    let fx = s.advance(30);
    let sid = search_calls_with_scope(&fx)[0].1;
    s.search_batch_items(
        "calc",
        sid,
        vec![calc_item("= 30", Some("30"), Some("30"))],
        true,
    );
    let fx = pinned_key(&mut s, id, KeyName::Letter('c'), CTRL);
    assert_eq!(clipboard_writes(&fx), vec!["30"]);
    assert!(info_toasts(&fx).is_empty());
    assert_eq!(pinned_text(&s, id), "10*3");
}

// ---- click-to-fill and Ctrl+Enter ----

#[test]
fn click_on_row_with_fill_text_replaces_menu_field_and_is_undoable() {
    let mut s = plugin_sim(&[("calc", Some("="))]);
    s.tap("main");
    s.type_str("2+2");
    let fx = s.advance(30);
    let sid = search_calls_with_scope(&fx)[0].1;
    s.search_batch_items(
        "calc",
        sid,
        vec![calc_item("= 4", Some("4"), Some("4"))],
        true,
    );

    let fx = s.ui(UiEvent::RowClick {
        index: 0,
        action: RowAction::Default,
    });
    assert_eq!(s.state.mode(), MenuMode::Search, "menu stays open");
    assert_eq!(s.state.menu_text(), "4");
    assert!(clipboard_writes(&fx).is_empty(), "clipboard untouched");
    assert!(activations(&fx).is_empty(), "no plugin activation on fill");
    let f = s.view().dynamic.field.expect("field");
    assert_eq!((f.text.anchor, f.text.caret), (1, 1), "caret at end, no selection");

    // A new search is triggered for the filled text.
    let fx = s.advance(30);
    let calls = search_calls_with_scope(&fx);
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].2, "4");

    // Ctrl+Z restores the previous expression.
    s.ctrl('z');
    assert_eq!(s.state.menu_text(), "2+2");
}

#[test]
fn click_on_row_with_fill_text_works_in_pinned_field() {
    let mut s = plugin_sim(&[("calc", Some("="))]);
    let id = make_pinned(&mut s, "6*7");
    let fx = s.advance(30);
    let sid = search_calls_with_scope(&fx)[0].1;
    s.search_batch_items(
        "calc",
        sid,
        vec![calc_item("= 42", Some("42"), Some("42"))],
        true,
    );

    let fx = s.ui(UiEvent::RowClick {
        index: 0,
        action: RowAction::Default,
    });
    assert_eq!(pinned_text(&s, id), "42");
    assert!(clipboard_writes(&fx).is_empty());
    assert!(activations(&fx).is_empty());

    pinned_key(&mut s, id, KeyName::Letter('z'), CTRL);
    assert_eq!(pinned_text(&s, id), "6*7");
}

#[test]
fn click_on_row_without_fill_text_launches_normally() {
    let mut s = plugin_sim(&[("launcher", None)]);
    s.tap("main");
    s.type_str("note");
    let fx = s.advance(30);
    let sid = search_calls_with_scope(&fx)[0].1;
    s.search_items("launcher", sid, &["Notepad"]);

    let fx = s.ui(UiEvent::RowClick {
        index: 0,
        action: RowAction::Default,
    });
    assert_eq!(
        activations(&fx),
        vec![("launcher".to_owned(), 0, RowAction::Default)]
    );
}

#[test]
fn ctrl_enter_fills_when_fill_text_present_and_falls_back_to_default_otherwise() {
    // Menu field with fill_text -> fills
    let mut s = plugin_sim(&[("calc", Some("="))]);
    s.tap("main");
    s.type_str("3+5");
    let fx = s.advance(30);
    let sid = search_calls_with_scope(&fx)[0].1;
    s.search_batch_items(
        "calc",
        sid,
        vec![calc_item("= 8", Some("8"), Some("8"))],
        true,
    );
    let fx = s.key_with(KeyName::Enter, CTRL);
    assert_eq!(s.state.mode(), MenuMode::Search);
    assert_eq!(s.state.menu_text(), "8");
    assert!(activations(&fx).is_empty());

    // Menu field without fill_text -> falls back to Default activation
    let mut s = plugin_sim(&[("launcher", None)]);
    s.tap("main");
    s.type_str("calc");
    let fx = s.advance(30);
    let sid = search_calls_with_scope(&fx)[0].1;
    s.search_items("launcher", sid, &["Calculator"]);
    let fx = s.key_with(KeyName::Enter, CTRL);
    assert_eq!(
        activations(&fx),
        vec![("launcher".to_owned(), 0, RowAction::Default)]
    );

    // Pinned field with fill_text -> fills
    let mut s = plugin_sim(&[("calc", Some("="))]);
    let id = make_pinned(&mut s, "9*9");
    let fx = s.advance(30);
    let sid = search_calls_with_scope(&fx)[0].1;
    s.search_batch_items(
        "calc",
        sid,
        vec![calc_item("= 81", Some("81"), Some("81"))],
        true,
    );
    let fx = pinned_key(&mut s, id, KeyName::Enter, CTRL);
    assert_eq!(pinned_text(&s, id), "81");
    assert!(activations(&fx).is_empty());

    // Pinned field without fill_text -> falls back to Default activation
    let mut s = plugin_sim(&[("launcher", None)]);
    let id = make_pinned(&mut s, "note");
    let fx = s.advance(30);
    let sid = search_calls_with_scope(&fx)[0].1;
    s.search_items("launcher", sid, &["Notepad"]);
    let fx = pinned_key(&mut s, id, KeyName::Enter, CTRL);
    assert_eq!(
        activations(&fx),
        vec![("launcher".to_owned(), 0, RowAction::Default)]
    );
}

// ---- Shift+Enter from pinned field ----

#[test]
fn shift_enter_invokes_folder_and_returns_focus_from_pinned_field() {
    let shift = Mods {
        shift: true,
        ..Mods::default()
    };
    let mut s = plugin_sim(&[("calc", Some("="))]);
    let id = make_pinned(&mut s, "2+2");
    let fx = s.advance(30);
    let sid = search_calls_with_scope(&fx)[0].1;
    s.search_batch_items(
        "calc",
        sid,
        vec![calc_item("= 4", Some("4"), Some("4"))],
        true,
    );

    let fx = pinned_key(&mut s, id, KeyName::Enter, shift);
    assert_eq!(
        activations(&fx),
        vec![("calc".to_owned(), 0, RowAction::Folder)]
    );
    let ret_pos = fx
        .iter()
        .position(|e| matches!(e, Effect::Pinned(PinnedCmd::ReturnFocus)))
        .expect("ReturnFocus emitted");
    let act_pos = fx
        .iter()
        .position(|e| {
            matches!(
                e,
                Effect::Plugin(Fx::Call {
                    call: PluginCall::Activate { .. },
                    ..
                })
            )
        })
        .expect("Activate emitted");
    assert!(
        ret_pos < act_pos,
        "ReturnFocus must precede Activate so paste lands in the previous window"
    );
}

// ---- enter_pending priority race ----

#[test]
fn enter_pending_waits_for_higher_priority_calc_and_never_double_fires() {
    // Case 1: launcher replies first, calc replies second with a row -> calc wins, no double fire.
    let mut s = plugin_sim(&[("launcher", None), ("calc", Some("="))]);
    s.tap("main");
    s.type_str("2+2");
    let fx = s.advance(30);
    let sid = search_calls_with_scope(&fx)[0].1;
    // User hits Enter before any reply.
    let fx = s.key(KeyName::Enter);
    assert!(activations(&fx).is_empty());

    // Launcher replies first while calc is still pending -> must NOT fire yet.
    let fx = s.search_items("launcher", sid, &["Some App"]);
    assert!(
        activations(&fx).is_empty(),
        "launcher must not hijack Enter while higher-priority calc is pending"
    );

    // Calc replies (not yet done) -> calc is top priority, fires immediately.
    let fx = s.search_batch("calc", sid, &["= 4"], false);
    assert_eq!(
        activations(&fx),
        vec![("calc".to_owned(), 0, RowAction::Default)]
    );

    // A second batch from calc must never double-fire.
    let fx = s.search_batch("calc", sid, &["0x4"], true);
    assert!(activations(&fx).is_empty());

    // Case 2: launcher replies first, calc replies empty -> launcher fires once calc finishes.
    let mut s = plugin_sim(&[("launcher", None), ("calc", Some("="))]);
    s.tap("main");
    s.type_str("notepad");
    let fx = s.advance(30);
    let sid = search_calls_with_scope(&fx)[0].1;
    s.key(KeyName::Enter);
    let fx = s.search_items("launcher", sid, &["Notepad"]);
    assert!(activations(&fx).is_empty());

    let fx = s.search_batch("calc", sid, &[], true);
    assert_eq!(
        activations(&fx),
        vec![("launcher".to_owned(), 0, RowAction::Default)]
    );

    // Case 3: typing clears enter_pending so old Enter does not fire on new search.
    let mut s = plugin_sim(&[("calc", Some("="))]);
    s.tap("main");
    s.type_str("2+");
    let fx = s.advance(30);
    let _sid1 = search_calls_with_scope(&fx)[0].1;
    s.key(KeyName::Enter);
    s.type_str("3");
    let fx = s.advance(30);
    let sid2 = search_calls_with_scope(&fx)[0].1;
    let fx = s.search_items("calc", sid2, &["= 5"]);
    assert!(
        activations(&fx).is_empty(),
        "typing new text cleared enter_pending"
    );
}
