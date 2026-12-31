#![allow(clippy::assert_is_empty, clippy::redundant_closure_for_method_calls)]

//! Search session scenarios (design 6.5): debounce, stale ids, stable order, scope, Enter timing.

use haven_api::{Capabilities, FilterMode, HookCmd, KeyName, SearchId};
use haven_core::{Effect, MenuMode, PluginCall, PluginEffectPlaceholder as Fx, PluginFact};
use haven_testkit::{Sim, each_caps};

/// A sim in Search mode with two ready, searchable plugins `a` (keyword `kw`) and `b`.
fn search_sim(caps: Capabilities) -> Sim {
    let mut s = Sim::new(caps);
    for (p, kw) in [("a", Some("kw")), ("b", None)] {
        s.discover(p, true, true, kw);
        s.plugin_fact(p, PluginFact::Prestart);
        s.plugin_ready(p);
    }
    s.tap("main");
    assert_eq!(s.state.mode(), MenuMode::Sticky);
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

fn activations(fx: &[Effect]) -> Vec<(String, usize)> {
    Sim::plugin_effects(fx)
        .into_iter()
        .filter_map(|p| match p {
            Fx::Call {
                plugin,
                call: PluginCall::Activate { item, .. },
                ..
            } => Some((plugin.to_string(), item)),
            _ => None,
        })
        .collect()
}

fn titles(s: &Sim) -> Vec<String> {
    s.view()
        .dynamic
        .search
        .expect("search view")
        .rows
        .into_iter()
        .map(|r| r.title)
        .collect()
}

fn selected(s: &Sim) -> Option<usize> {
    s.view().dynamic.search.expect("search view").selected
}

/// Types `q`, waits out the debounce and returns the id of the search that went out.
fn start(s: &mut Sim, q: &str) -> SearchId {
    for ch in q.chars() {
        s.text(&ch.to_string());
    }
    let fx = s.advance(30);
    let calls = search_calls(&fx);
    assert!(!calls.is_empty(), "plugins were asked");
    calls[0].1
}

#[test]
fn debounce_30ms_then_every_ready_plugin_is_asked() {
    each_caps(|caps| {
        let mut s = search_sim(caps);
        let fx = s.text("x");
        assert!(search_calls(&fx).is_empty(), "not before the debounce");
        s.advance(29);
        let fx = s.advance(1);
        let calls = search_calls(&fx);
        let mut who: Vec<_> = calls.iter().map(|c| c.0.clone()).collect();
        who.sort();
        assert_eq!(who, vec!["a", "b"]);
        assert!(calls.iter().all(|c| c.2 == "x" && c.1 == calls[0].1));
    });
}

#[test]
fn a_new_keystroke_cancels_the_old_search_and_stale_answers_are_dropped() {
    each_caps(|caps| {
        let mut s = search_sim(caps);
        let old = start(&mut s, "x");
        let fx = s.text("y");
        let cancelled = Sim::plugin_effects(&fx)
            .into_iter()
            .filter(|p| matches!(p, Fx::Cancel { .. }))
            .count();
        assert_eq!(cancelled, 2, "both plugins are told to stop");
        s.advance(30);
        let fx = s.search_items("a", old, &["stale"]);
        assert!(Sim::last_present(&fx).is_none(), "nothing changes");
        assert!(titles(&s).is_empty());
    });
}

#[test]
fn rows_appear_on_the_first_answer_and_later_ones_go_below() {
    each_caps(|caps| {
        let mut s = search_sim(caps);
        let id = start(&mut s, "x");
        s.search_items("a", id, &["a1", "a2"]);
        assert_eq!(titles(&s), vec!["a1", "a2"]);
        assert_eq!(selected(&s), Some(0));
        // The user moves to the second row (Down goes away from the field) ...
        s.key(KeyName::Down);
        assert_eq!(selected(&s), Some(1));
        // ... and a later answer neither reorders nor moves the selection.
        s.search_items("b", id, &["b1"]);
        assert_eq!(titles(&s), vec!["a1", "a2", "b1"]);
        assert_eq!(selected(&s), Some(1));
        s.key(KeyName::Up);
        assert_eq!(selected(&s), Some(0));
        s.key(KeyName::Up);
        assert_eq!(selected(&s), Some(0), "stops at the best row");
    });
}

#[test]
fn batches_of_one_plugin_stream_in_below_and_never_move_the_selection() {
    each_caps(|caps| {
        let mut s = search_sim(caps);
        let id = start(&mut s, "x");
        s.search_batch("a", id, &["a1", "a2"], false);
        assert_eq!(titles(&s), vec!["a1", "a2"]);
        s.key(KeyName::Down);
        assert_eq!(selected(&s), Some(1));
        // the same plugin sends more, another plugin answers in between
        s.search_batch("b", id, &["b1"], false);
        s.search_batch("a", id, &["a3", "a4"], false);
        assert_eq!(titles(&s), vec!["a1", "a2", "a3", "a4", "b1"]);
        assert_eq!(selected(&s), Some(1));
        s.search_batch("a", id, &[], true);
        s.search_batch("b", id, &["b2"], true);
        assert_eq!(
            titles(&s),
            vec!["a1", "a2", "a3", "a4", "b1", "b2"],
            "grouped by plugin"
        );
        assert_eq!(selected(&s), Some(1));
        // after `done` a plugin's late rows are dropped
        s.search_batch("a", id, &["late"], false);
        assert_eq!(titles(&s).len(), 6);
    });
}

#[test]
fn row_indexes_continue_across_batches() {
    each_caps(|caps| {
        let mut s = search_sim(caps);
        let id = start(&mut s, "x");
        s.search_batch("a", id, &["a1", "a2"], false);
        s.search_batch("a", id, &["a3"], true);
        // the third row of `a` is item 2 of its answer
        s.key(KeyName::Down);
        s.key(KeyName::Down);
        let fx = s.key(KeyName::Enter);
        let calls: Vec<_> = Sim::plugin_effects(&fx)
            .into_iter()
            .filter_map(|p| match p {
                Fx::Call {
                    call: PluginCall::Activate { item, .. },
                    ..
                } => Some(item),
                _ => None,
            })
            .collect();
        assert_eq!(calls, vec![2]);
    });
}

#[test]
fn old_rows_stay_until_the_new_search_answers_or_50ms_pass() {
    each_caps(|caps| {
        let mut s = search_sim(caps);
        let id = start(&mut s, "x");
        s.search_items("a", id, &["a1"]);
        s.text("y");
        s.advance(30);
        assert_eq!(titles(&s), vec!["a1"], "stable while waiting");
        s.advance(49);
        assert_eq!(titles(&s), vec!["a1"]);
        s.advance(1);
        assert!(
            titles(&s).is_empty(),
            "50 ms without an answer: the new (empty) result"
        );
    });
}

#[test]
fn the_first_answer_replaces_the_old_rows_at_once() {
    each_caps(|caps| {
        let mut s = search_sim(caps);
        let id = start(&mut s, "x");
        s.search_items("a", id, &["a1", "a2"]);
        let fx = s.text("y");
        assert!(!fx.is_empty());
        let fx = s.advance(30);
        let id2 = search_calls(&fx)[0].1;
        assert_ne!(id, id2);
        s.search_items("b", id2, &["b1"]);
        assert_eq!(titles(&s), vec!["b1"]);
        assert_eq!(selected(&s), Some(0));
    });
}

#[test]
fn per_plugin_cap_is_twenty_rows() {
    let mut s = search_sim(Capabilities::default());
    let id = start(&mut s, "x");
    let many: Vec<String> = (0..30).map(|i| format!("r{i}")).collect();
    let refs: Vec<&str> = many.iter().map(String::as_str).collect();
    s.search_items("a", id, &refs);
    assert_eq!(titles(&s).len(), 20);
}

#[test]
fn enter_runs_the_selected_row_through_its_plugin() {
    each_caps(|caps| {
        let mut s = search_sim(caps);
        let id = start(&mut s, "x");
        s.search_items("a", id, &["a1"]);
        s.search_items("b", id, &["b1", "b2"]);
        s.key(KeyName::Down);
        s.key(KeyName::Down);
        let fx = s.key(KeyName::Enter);
        assert_eq!(activations(&fx), vec![("b".to_owned(), 1)]);
        assert_eq!(s.state.mode(), MenuMode::Closing);
        assert!(Sim::hook_cmds(&fx).contains(&HookCmd::Disarm));
        s.advance(110);
        assert_eq!(s.state.mode(), MenuMode::Closed);
    });
}

#[test]
fn a_click_on_a_row_selects_and_runs_it() {
    each_caps(|caps| {
        let mut s = search_sim(caps);
        let id = start(&mut s, "x");
        s.search_items("a", id, &["a1"]);
        s.search_items("b", id, &["b1", "b2"]);
        let fx = s.ui(haven_api::UiEvent::RowClick { index: 2, action: haven_api::RowAction::Default });
        assert_eq!(activations(&fx), vec![("b".to_owned(), 1)]);
        assert_eq!(s.state.mode(), MenuMode::Closing);
        // a click past the last row is ignored
        let mut s = search_sim(caps);
        let id = start(&mut s, "x");
        s.search_items("a", id, &["a1"]);
        let fx = s.ui(haven_api::UiEvent::RowClick { index: 5, action: haven_api::RowAction::Default });
        assert!(activations(&fx).is_empty());
    });
}

#[test]
fn enter_before_the_first_result_waits_up_to_300ms() {
    each_caps(|caps| {
        let mut s = search_sim(caps);
        let id = start(&mut s, "x");
        let fx = s.key(KeyName::Enter);
        assert!(activations(&fx).is_empty());
        assert_eq!(s.state.mode(), MenuMode::Search);
        s.advance(200);
        let fx = s.search_items("a", id, &["first", "second"]);
        assert_eq!(
            activations(&fx),
            vec![("a".to_owned(), 0)],
            "the first row is launched"
        );
        assert_eq!(s.state.mode(), MenuMode::Closing);
    });
}

#[test]
fn enter_pending_expires_after_300ms() {
    each_caps(|caps| {
        let mut s = search_sim(caps);
        let id = start(&mut s, "x");
        s.key(KeyName::Enter);
        s.advance(300);
        let fx = s.search_items("a", id, &["late"]);
        assert!(activations(&fx).is_empty(), "too late: nothing is launched");
        assert_eq!(s.state.mode(), MenuMode::Search);
        assert_eq!(titles(&s), vec!["late"]);
    });
}

#[test]
fn enter_with_an_empty_query_does_nothing() {
    let mut s = search_sim(Capabilities::default());
    s.text("x");
    let fx = s.key(KeyName::Backspace);
    // emptied by an edit: the field goes and the wheel is back, nothing is launched
    assert!(activations(&fx).is_empty());
    assert_eq!(s.state.mode(), MenuMode::Sticky);
    assert!(s.view().dynamic.field.is_none());
}

#[test]
fn tab_scopes_into_the_plugin_of_the_selected_row() {
    each_caps(|caps| {
        let mut s = search_sim(caps);
        let id = start(&mut s, "x");
        s.search_items("a", id, &["a1"]);
        s.search_items("b", id, &["b1"]);
        // `b` has no keyword: Tab on its row does nothing
        s.key(KeyName::Down);
        let fx = s.key(KeyName::Tab);
        assert!(search_calls(&s.advance(30)).is_empty() && fx.len() < 3);
        assert_eq!(s.view().dynamic.search.unwrap().scope, None);
        // Tab on the row of `a` puts its keyword in front of the text
        s.key(KeyName::Up);
        s.key(KeyName::Tab);
        let v = s.view().dynamic.search.unwrap();
        assert_eq!(v.scope.as_deref(), Some("a"));
        assert_eq!(v.query, "x");
        let fx = s.advance(30);
        let calls = search_calls(&fx);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "a");
    });
}

#[test]
fn keyword_prefix_becomes_a_scope_chip() {
    let mut s = search_sim(Capabilities::default());
    s.type_str("kw ");
    let v = s.view().dynamic.search.unwrap();
    assert_eq!(v.scope.as_deref(), Some("a"));
    assert_eq!(v.query, "");
    s.type_str("hi");
    let fx = s.advance(30);
    let calls = search_calls(&fx);
    assert_eq!(calls.len(), 1);
    assert_eq!((calls[0].0.as_str(), calls[0].2.as_str()), ("a", "hi"));
}

#[test]
fn backspace_edits_then_leaves_scope_then_returns_to_the_wheel() {
    each_caps(|caps| {
        let mut s = search_sim(caps);
        let id = start(&mut s, "x");
        s.search_items("a", id, &["a1"]);
        s.key(KeyName::Tab);
        assert_eq!(s.view().dynamic.search.unwrap().scope.as_deref(), Some("a"));
        s.key(KeyName::Backspace);
        let v = s.view().dynamic.search.unwrap();
        assert_eq!(v.query, "");
        assert!(v.rows.is_empty(), "an empty query shows nothing");
        // the keyword is plain text now: it is edited like the rest
        s.key(KeyName::Backspace);
        s.key(KeyName::Backspace);
        assert_eq!(s.view().dynamic.search.unwrap().scope, None);
        assert_eq!(s.state.mode(), MenuMode::Search);
        let fx = s.key(KeyName::Backspace);
        assert_eq!(s.state.mode(), MenuMode::Sticky);
        assert_eq!(
            Sim::hook_cmds(&fx),
            vec![HookCmd::SetMode(FilterMode::Sticky { can_pop: false })]
        );
        assert!(s.view().dynamic.search.is_none());
    });
}

#[test]
fn esc_closes_everything_and_cancels_the_outstanding_search() {
    each_caps(|caps| {
        let mut s = search_sim(caps);
        start(&mut s, "x");
        let fx = s.key(KeyName::Esc);
        assert_eq!(s.state.mode(), MenuMode::Closed);
        let cancelled = Sim::plugin_effects(&fx)
            .into_iter()
            .filter(|p| matches!(p, Fx::Cancel { .. }))
            .count();
        assert_eq!(cancelled, 2);
        assert!(Sim::has_hide(&fx));
    });
}

#[test]
fn a_crashed_plugin_dims_its_rows_and_the_selection_stays() {
    each_caps(|caps| {
        let mut s = search_sim(caps);
        let id = start(&mut s, "x");
        s.search_items("a", id, &["a1"]);
        s.search_items("b", id, &["b1"]);
        s.key(KeyName::Down);
        s.plugin_exit("a");
        let rows = s.view().dynamic.search.unwrap().rows;
        assert!(rows[0].dim && !rows[1].dim);
        assert_eq!(selected(&s), Some(1));
        // Enter on the dim row is refused with a toast, the menu stays.
        s.key(KeyName::Up);
        let fx = s.key(KeyName::Enter);
        assert_eq!(Sim::toasts(&fx).len(), 1);
        assert!(activations(&fx).is_empty());
        assert_eq!(s.state.mode(), MenuMode::Search);
    });
}

#[test]
fn soft_deadline_drops_late_results() {
    let mut s = search_sim(Capabilities::default());
    let id = start(&mut s, "x");
    s.search_items("a", id, &["a1"]);
    let fx = s.advance(1_500);
    let cancelled = Sim::plugin_effects(&fx)
        .into_iter()
        .filter(|p| matches!(p, Fx::Cancel { plugin, .. } if plugin.as_str() == "b"))
        .count();
    assert_eq!(cancelled, 1, "b did not answer in 1.5 s");
    s.search_items("b", id, &["late"]);
    assert_eq!(titles(&s), vec!["a1"]);
}

#[test]
fn a_plugin_that_is_not_running_is_started_but_not_waited_for() {
    let mut s = Sim::new(Capabilities::default());
    s.discover("a", false, true, None);
    s.tap("main");
    s.text("x");
    let fx = s.advance(30);
    assert!(search_calls(&fx).is_empty());
    assert!(
        Sim::plugin_effects(&fx)
            .iter()
            .any(|p| matches!(p, Fx::Spawn { .. }))
    );
    assert!(titles(&s).is_empty());
}

#[test]
fn search_error_answer_ends_the_wait_for_that_plugin() {
    let mut s = search_sim(Capabilities::default());
    s.text("x");
    let fx = s.advance(30);
    let calls = Sim::calls(&fx, "a");
    let id = search_calls(&fx)[0].1;
    s.plugin_fact(
        "a",
        PluginFact::Error {
            req: calls[0].0,
            msg: "boom".into(),
        },
    );
    s.search_items("b", id, &["b1"]);
    assert_eq!(titles(&s), vec!["b1"]);
    assert!(
        Sim::toasts(&s.all).is_empty(),
        "a failed search is not a toast"
    );
}

#[test]
fn a_plugin_that_gets_ready_later_is_asked_what_was_typed() {
    let mut s = Sim::new(Capabilities::default());
    s.discover("a", true, true, None);
    s.tap("main");
    s.text("ab");
    assert!(search_calls(&s.advance(200)).is_empty());
    let calls = search_calls(&s.plugin_ready("a"));
    let [(plugin, search, query)] = &calls[..] else {
        panic!("{calls:?}")
    };
    assert_eq!((plugin.as_str(), query.as_str()), ("a", "ab"));
    s.search_items("a", *search, &["row"]);
    assert_eq!(titles(&s), ["row"]);
}

#[test]
fn a_plugin_that_gets_ready_during_the_pause_is_asked_once() {
    let mut s = Sim::new(Capabilities::default());
    s.discover("a", true, true, None);
    s.tap("main");
    s.text("a");
    s.advance(200);
    s.text("b");
    // The older text is of no interest any more.
    assert!(search_calls(&s.plugin_ready("a")).is_empty());
    let calls = search_calls(&s.advance(200));
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].2, "ab");
}
