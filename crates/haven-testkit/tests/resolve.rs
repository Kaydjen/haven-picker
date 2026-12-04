//! Resolved wheels: every level of a menu has its own cache identity.

use haven_core::resolve::{ResolvedAction, Wheel, resolve_config};
use haven_testkit::fixtures::std_config;

fn submenu(w: &Wheel, i: usize) -> std::sync::Arc<Wheel> {
    match &w.slots[i].action {
        Some(ResolvedAction::Submenu(c)) => c.clone(),
        other => panic!("slot {i} is not a submenu: {other:?}"),
    }
}

#[test]
fn every_level_has_its_own_slot_rev() {
    let (menus, _) = resolve_config(&std_config(), 1);
    let root = menus.values().find(|m| m.id.as_str() == "main").unwrap().wheel.clone();
    let child = submenu(&root, 2);
    let deep = submenu(&child, 2);
    let revs = [root.view.slot_rev, child.view.slot_rev, deep.view.slot_rev];
    assert_ne!(revs[0], revs[1]);
    assert_ne!(revs[1], revs[2]);
    assert_ne!(revs[0], revs[2]);
    // a new config load changes every revision
    let (menus2, _) = resolve_config(&std_config(), 2);
    let root2 = menus2.values().find(|m| m.id.as_str() == "main").unwrap().wheel.clone();
    assert_ne!(root.view.slot_rev, root2.view.slot_rev);
    assert_ne!(submenu(&root2, 2).view.slot_rev, child.view.slot_rev);
}
