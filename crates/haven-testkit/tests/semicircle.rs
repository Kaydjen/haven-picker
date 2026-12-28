//! Folders as semicircles: the shape made when the file is loaded.

use std::sync::Arc;

use haven_api::config::{Menu, Slot};
use haven_api::{ActionSpec, Config, MenuId};
use haven_core::resolve::{ResolvedAction, Wheel, resolve_config};
use haven_testkit::fixtures::{run, slot, std_config};

fn items(n: usize, prefix: &str) -> Vec<Slot> {
    (0..n)
        .map(|i| slot(&format!("{prefix}{i}"), run(&format!("{prefix}{i}.exe"))))
        .collect()
}

/// Eight cells, the third is a folder of `inside`, whose last but one is a folder of four.
fn config(inside: usize) -> Config {
    let mut sub = items(inside, "b");
    sub[inside - 2] = slot("deeper", ActionSpec::Submenu { items: items(4, "c") });
    let mut slots = items(8, "a");
    slots[2] = slot("folder", ActionSpec::Submenu { items: sub });
    let mut c = Config::default();
    c.tuning.semicircle_folders = true;
    c.menus.insert("main".to_owned(), Menu { slots, ..Menu::default() });
    c
}

fn root(c: &Config) -> Arc<Wheel> {
    let (menus, _) = resolve_config(c, 1);
    menus[&MenuId::new("main".to_owned())].wheel.clone()
}

fn child(w: &Wheel, i: usize) -> Arc<Wheel> {
    match &w.slots[i].action {
        Some(ResolvedAction::Submenu(c)) => c.clone(),
        other => panic!("slot {i} is not a submenu: {other:?}"),
    }
}

fn near(a: f32, b: f32) {
    assert!((a - b).abs() < 1e-3, "{a} != {b}");
}

/// The direction of the middle of all spans together.
fn middle(w: &Wheel) -> f32 {
    f32::midpoint(w.spans[0].start, w.spans.last().expect("cells").end).rem_euclid(360.0)
}

#[test]
fn a_folder_is_half_a_circle_with_its_middle_at_the_folder() {
    let top = root(&config(5));
    assert!(!top.view.band);
    let band = child(&top, 2);
    assert!(band.view.band);
    near(middle(&band), 90.0);
    for s in &band.spans {
        near(s.end - s.start, 36.0);
    }
    near(band.spans[0].start, 0.0);
    assert_eq!(band.ring, (156.0, 232.0));
    assert_eq!((band.view.inner, band.view.outer), (Some(156.0), Some(232.0)));
    assert_eq!(band.view.slots.len(), 5);
    assert_eq!(band.hit(90.0), Some(2));
    assert_eq!(band.hit(270.0), None);
}

#[test]
fn a_folder_in_a_folder_is_a_second_semicircle_outside_the_first() {
    let first = child(&root(&config(4)), 2);
    let second = child(&first, 2);
    assert!(second.view.band);
    // the third of four cells of a band from 0 to 180
    near(middle(&second), 112.5);
    assert_eq!(second.ring, (238.0, 314.0));
    assert_ne!(first.view.slot_rev >> 32, second.view.slot_rev >> 32);
    assert_ne!(first.view.slot_rev >> 32, first.full.as_ref().expect("full").view.slot_rev >> 32);
}

#[test]
fn weights_of_the_file_count() {
    let mut c = config(4);
    let ActionSpec::Submenu { items } = c.menus.get_mut("main").expect("main").slots[2]
        .action
        .as_mut()
        .expect("action")
    else {
        panic!("a folder");
    };
    items[0].weight = 3.0;
    let band = child(&root(&c), 2);
    near(band.spans[0].end - band.spans[0].start, 90.0);
    near(band.spans[1].end - band.spans[1].start, 30.0);
    near(middle(&band), 90.0);
}

#[test]
fn a_semicircle_keeps_clear_of_long_cells() {
    let mut c = config(4);
    c.menus.get_mut("main").expect("main").slots[5].height = 3.0;
    let band = child(&root(&c), 2);
    // 54 + 96 x 1.2, and 6 more
    near(band.ring.0, 175.2);
    near(band.ring.1, 251.2);
    // short cells do not pull it inwards: the disc still reaches the outer radius
    for s in &mut c.menus.get_mut("main").expect("main").slots {
        s.height = 0.5;
    }
    near(child(&root(&c), 2).ring.0, 156.0);
}

#[test]
fn a_menu_with_its_own_radius_and_scale() {
    let mut c = config(4);
    let menu = c.menus.get_mut("main").expect("main");
    (menu.inner, menu.outer, menu.scale) = (Some(40.0), Some(200.0), 1.5);
    let band = child(&root(&c), 2);
    assert_eq!(band.ring, (206.0, 282.0));
    near(band.scale, 1.5);
    near(band.launch_radius(0.0), 309.0);
    // the wheel of its own keeps the menu's radii
    assert_eq!(band.full.as_ref().expect("full").ring, (40.0, 200.0));
}

#[test]
fn with_the_switch_off_the_wheels_are_the_same_as_before() {
    let mut on = std_config();
    on.tuning.semicircle_folders = true;
    let id = MenuId::new("main".to_owned());
    let (plain, _) = resolve_config(&std_config(), 1);
    let (bands, _) = resolve_config(&on, 1);
    let folder = child(&plain[&id].wheel, 2);
    assert!(!folder.view.band && folder.full.is_none());
    assert_eq!(folder.ring, (54.0, 150.0));
    // the wheel kept for blind mode is that same wheel, its own folders included
    let kept = child(&bands[&id].wheel, 2).full.clone().expect("full");
    assert_eq!(kept, folder);
    assert_eq!(plain[&id].wheel.view, bands[&id].wheel.view);
}
