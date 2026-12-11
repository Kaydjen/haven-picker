//! Semantic validation of a deserialized `Config`. Mutates the config: failing menus and slots
//! get `disabled = Some(reason)`; out-of-range tuning knobs fall back to their defaults.

use std::collections::{BTreeMap, BTreeSet};

use haven_api::{
    ActionSpec, Config, Hotkey, Issue, IssueKind, MAX_SLOTS, MAX_SUBMENU_DEPTH, MIN_SLOTS, Menu,
    Os, Position, Scope, SearchConfig, Slot, ThemeConfig, Tuning,
};

pub fn validate(config: &mut Config, os: Os, issues: &mut Vec<Issue>) {
    tuning(&mut config.tuning, issues);
    search(&mut config.search, issues);
    theme(&mut config.theme, &Scope::File, "theme", issues);

    let mut hotkeys: BTreeMap<String, String> = BTreeMap::new();
    for (id, menu) in &mut config.menus {
        validate_menu(id, menu, os, &mut hotkeys, issues);
    }
}

fn tuning(t: &mut Tuning, issues: &mut Vec<Issue>) {
    let d = Tuning::default();
    let mut bad = |ok: bool, name: &str, reset: &mut dyn FnMut()| {
        if !ok {
            reset();
            issues.push(Issue::warning(
                IssueKind::Range,
                Scope::File,
                format!("tuning.{name}"),
                format!("`tuning.{name}` is out of range; the default is used"),
            ));
        }
    };
    bad(
        (0.0..=500.0).contains(&t.dead_zone),
        "dead_zone",
        &mut || {
            t.dead_zone = d.dead_zone;
        },
    );
    bad((0.0..=1.0).contains(&t.launch_at), "launch_at", &mut || {
        t.launch_at = d.launch_at;
    });
    bad((1..=5000).contains(&t.tap_ms), "tap_ms", &mut || {
        t.tap_ms = d.tap_ms;
    });
    bad(
        (0.0..=100.0).contains(&t.move_threshold),
        "move_threshold",
        &mut || {
            t.move_threshold = d.move_threshold;
        },
    );
    bad(t.settle_ms <= 1000, "settle_ms", &mut || {
        t.settle_ms = d.settle_ms;
    });
    bad(
        (0.05..=20.0).contains(&t.raw_scale),
        "raw_scale",
        &mut || {
            t.raw_scale = d.raw_scale;
        },
    );
    bad(
        (0.25..=4.0).contains(&t.pointer_speed),
        "pointer_speed",
        &mut || {
            t.pointer_speed = d.pointer_speed;
        },
    );
    bad(t.flash_ms <= 2000, "flash_ms", &mut || {
        t.flash_ms = d.flash_ms;
    });
    bad(
        (1000..=3_600_000).contains(&t.max_open_ms),
        "max_open_ms",
        &mut || {
            t.max_open_ms = d.max_open_ms;
        },
    );
}

fn search(s: &mut SearchConfig, issues: &mut Vec<Issue>) {
    let d = SearchConfig::default();
    if !(1..=50).contains(&s.max_rows) {
        s.max_rows = d.max_rows;
        issues.push(Issue::warning(
            IssueKind::Range,
            Scope::File,
            "search.max_rows",
            "`search.max_rows` must be between 1 and 50; the default is used",
        ));
    }
    let text = s.direct_hotkey.trim();
    if !text.is_empty() && text.parse::<Hotkey>().is_err() {
        issues.push(Issue::warning(
            IssueKind::Semantic,
            Scope::File,
            "search.direct_hotkey",
            format!("`search.direct_hotkey` `{text}` is not a hotkey; the direct search is off"),
        ));
    }
}

fn is_color(s: &str) -> bool {
    s.strip_prefix('#').is_some_and(|h| {
        matches!(h.len(), 3 | 4 | 6 | 8) && h.chars().all(|c| c.is_ascii_hexdigit())
    })
}

/// Number ranges of the animation tokens: (key, lowest, highest).
const MOTION_RANGES: &[(&str, f64, f64)] = &[
    ("open_ms", 0.0, 2000.0),
    ("close_ms", 0.0, 2000.0),
    ("fade_ms", 0.0, 2000.0),
    ("lift_ms", 0.0, 2000.0),
    ("lift_px", 0.0, 40.0),
    ("open_scale", 0.5, 1.0),
    ("field_in_ms", 0.0, 2000.0),
    ("list_in_ms", 0.0, 2000.0),
];

fn theme(t: &mut ThemeConfig, scope: &Scope, path: &str, issues: &mut Vec<Issue>) {
    let bad_colors: Vec<String> = t
        .color
        .iter()
        .filter(|(_, v)| !v.as_str().is_some_and(is_color))
        .map(|(k, _)| k.clone())
        .collect();
    for key in bad_colors {
        t.color.remove(&key);
        issues.push(Issue::warning(
            IssueKind::Range,
            scope.clone(),
            format!("{path}.color.{key}"),
            "colour must look like `#rrggbb` or `#rrggbbaa`; the token is ignored",
        ));
    }
    for (key, lo, hi) in MOTION_RANGES {
        let ok = t
            .motion
            .get(*key)
            .is_none_or(|v| v.as_f64().is_some_and(|f| (*lo..=*hi).contains(&f)));
        if !ok {
            t.motion.remove(*key);
            issues.push(Issue::warning(
                IssueKind::Range,
                scope.clone(),
                format!("{path}.motion.{key}"),
                format!("value must be a number between {lo} and {hi}; the token is ignored"),
            ));
        }
    }
    for key in ["shadow_alpha", "fill_alpha"] {
        let ok = t
            .effect
            .get(key)
            .is_none_or(|v| v.as_f64().is_some_and(|f| (0.0..=1.0).contains(&f)));
        if !ok {
            t.effect.remove(key);
            issues.push(Issue::warning(
                IssueKind::Range,
                scope.clone(),
                format!("{path}.effect.{key}"),
                "value must be a number between 0 and 1; the token is ignored",
            ));
        }
    }
}

fn disable_menu(
    menu: &mut Menu,
    id: &str,
    kind: IssueKind,
    path: String,
    reason: String,
    issues: &mut Vec<Issue>,
) {
    if menu.disabled.is_none() {
        menu.disabled = Some(reason.clone());
    }
    issues.push(Issue::error(
        kind,
        Scope::Menu {
            menu: id.to_owned(),
        },
        path,
        reason,
    ));
}

fn validate_menu(
    id: &str,
    menu: &mut Menu,
    os: Os,
    hotkeys: &mut BTreeMap<String, String>,
    issues: &mut Vec<Issue>,
) {
    let base = format!("menus.{id}");
    let scope = Scope::Menu {
        menu: id.to_owned(),
    };
    theme(&mut menu.theme, &scope, &format!("{base}.theme"), issues);

    if let Some(text) = menu.hotkey.clone() {
        match text.parse::<Hotkey>() {
            Err(e) => disable_menu(
                menu,
                id,
                IssueKind::Semantic,
                format!("{base}.hotkey"),
                format!("invalid hotkey: {e}"),
                issues,
            ),
            Ok(hk) => {
                let canon = hk.to_string();
                if let Some(other) = hotkeys.get(&canon) {
                    let reason = format!("hotkey {canon} is already used by menu `{other}`");
                    disable_menu(
                        menu,
                        id,
                        IssueKind::Duplicate,
                        format!("{base}.hotkey"),
                        reason,
                        issues,
                    );
                } else {
                    hotkeys.insert(canon, id.to_owned());
                }
            }
        }
    }

    if menu.position == Position::Fixed {
        match menu.fixed {
            None => disable_menu(
                menu,
                id,
                IssueKind::Semantic,
                format!("{base}.fixed"),
                "position = \"fixed\" needs `fixed = { x = .., y = .. }`".to_owned(),
                issues,
            ),
            Some(p) if !((0.0..=100.0).contains(&p.x) && (0.0..=100.0).contains(&p.y)) => {
                disable_menu(
                    menu,
                    id,
                    IssueKind::Range,
                    format!("{base}.fixed"),
                    "`fixed` x and y are percent of the monitor, 0 to 100".to_owned(),
                    issues,
                );
            }
            Some(_) => {}
        }
    }
    if !(0.25..=4.0).contains(&menu.scale) {
        disable_menu(
            menu,
            id,
            IssueKind::Range,
            format!("{base}.scale"),
            "`scale` must be between 0.25 and 4".to_owned(),
            issues,
        );
    }
    if !menu.start_angle.is_finite() || menu.start_angle.abs() > 360.0 {
        disable_menu(
            menu,
            id,
            IssueKind::Range,
            format!("{base}.start_angle"),
            "`start_angle` must be between -360 and 360 degrees".to_owned(),
            issues,
        );
    }
    if !(menu.sweep > 0.0 && menu.sweep <= 360.0) {
        disable_menu(
            menu,
            id,
            IssueKind::Range,
            format!("{base}.sweep"),
            "`sweep` must be above 0 and at most 360 degrees".to_owned(),
            issues,
        );
    }
    for (name, value) in [("inner", menu.inner), ("outer", menu.outer)] {
        if value.is_some_and(|v| !(v > 0.0 && v.is_finite())) {
            disable_menu(
                menu,
                id,
                IssueKind::Range,
                format!("{base}.{name}"),
                format!("`{name}` must be a positive radius"),
                issues,
            );
        }
    }
    if let (Some(inner), Some(outer)) = (menu.inner, menu.outer) {
        if inner >= outer {
            disable_menu(
                menu,
                id,
                IssueKind::Range,
                format!("{base}.inner"),
                "`inner` must be smaller than `outer`".to_owned(),
                issues,
            );
        }
    }

    let count = menu.slots.len();
    if !(MIN_SLOTS..=MAX_SLOTS).contains(&count) {
        disable_menu(
            menu,
            id,
            IssueKind::Range,
            format!("{base}.slots"),
            format!("a menu needs {MIN_SLOTS} to {MAX_SLOTS} slots, found {count}"),
            issues,
        );
    }
    validate_slots(id, &mut menu.slots, 1, &format!("{base}.slots"), os, issues);
}

fn validate_slots(
    menu: &str,
    slots: &mut [Slot],
    depth: usize,
    path: &str,
    os: Os,
    issues: &mut Vec<Issue>,
) {
    let mut ids = BTreeSet::new();
    for (i, slot) in slots.iter_mut().enumerate() {
        let slot_path = format!("{path}[{i}]");
        let scope = Scope::Slot {
            menu: menu.to_owned(),
            slot: slot.id.clone(),
        };
        let mut problems: Vec<(IssueKind, String, String)> = Vec::new();

        if slot.id.trim().is_empty() {
            problems.push((
                IssueKind::Semantic,
                "id".into(),
                "slot `id` must not be empty".into(),
            ));
        } else if !ids.insert(slot.id.clone()) {
            problems.push((
                IssueKind::Duplicate,
                "id".into(),
                format!("slot id `{}` is used twice", slot.id),
            ));
        }
        if !(slot.weight.is_finite() && (0.1..=10.0).contains(&slot.weight)) {
            problems.push((
                IssueKind::Range,
                "weight".into(),
                "`weight` must be between 0.1 and 10".into(),
            ));
        }
        if !(0.5..=1.2).contains(&slot.height) {
            problems.push((
                IssueKind::Range,
                "height".into(),
                "`height` must be between 0.5 and 1.2".into(),
            ));
        }
        if slot.quick_key.is_some() {
            issues.push(Issue::warning(
                IssueKind::Semantic,
                scope.clone(),
                format!("{slot_path}.quick_key"),
                "`quick_key` is no longer used and is ignored",
            ));
        }
        if slot.color.as_deref().is_some_and(|c| !is_color(c)) {
            problems.push((
                IssueKind::Range,
                "color".into(),
                "`color` must look like `#rrggbb`".into(),
            ));
        }
        match &mut slot.action {
            None => problems.push((
                IssueKind::MissingVariant,
                "action".into(),
                format!("no action for {}", os.key()),
            )),
            Some(action) => {
                if let Some((kind, reason)) = check_action(
                    menu,
                    action,
                    depth,
                    &format!("{slot_path}.action"),
                    os,
                    issues,
                ) {
                    problems.push((kind, "action".into(), reason));
                }
            }
        }

        for (kind, field, reason) in problems {
            if slot.disabled.is_none() {
                slot.disabled = Some(reason.clone());
            }
            issues.push(Issue::error(
                kind,
                scope.clone(),
                format!("{slot_path}.{field}"),
                reason,
            ));
        }
    }
}

/// First problem of an action, if any. Nested submenu items are validated (and dimmed) on their own.
fn check_action(
    menu: &str,
    action: &mut ActionSpec,
    depth: usize,
    path: &str,
    os: Os,
    issues: &mut Vec<Issue>,
) -> Option<(IssueKind, String)> {
    match action {
        ActionSpec::Run(run) => {
            if run.exe.trim().is_empty() {
                return Some((IssueKind::Semantic, "`run` needs a non-empty `exe`".into()));
            }
            let exe = run.exe.trim().trim_matches('"').to_lowercase();
            let has_placeholder = run
                .args
                .iter()
                .any(|a| a.contains("{query}") || a.contains("{selection}"));
            if is_batch_file(&exe) && has_placeholder {
                return Some((
                    IssueKind::BatPlaceholder,
                    "placeholders {query} and {selection} are refused in arguments of .bat/.cmd files; \
                     use the HAVEN_QUERY and HAVEN_SELECTION environment variables"
                        .into(),
                ));
            }
            None
        }
        ActionSpec::Open { target } if target.trim().is_empty() => Some((
            IssueKind::Semantic,
            "`open` needs a non-empty `target`".into(),
        )),
        ActionSpec::Keys { keys } if keys.trim().is_empty() => Some((
            IssueKind::Semantic,
            "`keys` needs a non-empty key sequence".into(),
        )),
        ActionSpec::Text { text } if text.is_empty() => {
            Some((IssueKind::Semantic, "`text` must not be empty".into()))
        }
        ActionSpec::Chain { steps } => {
            if steps.is_empty() {
                return Some((
                    IssueKind::Semantic,
                    "`chain` needs at least one step".into(),
                ));
            }
            for (i, step) in steps.iter_mut().enumerate() {
                if matches!(step, ActionSpec::Submenu { .. }) {
                    return Some((
                        IssueKind::Semantic,
                        "a `submenu` cannot be a step of a `chain`".into(),
                    ));
                }
                if let Some(problem) =
                    check_action(menu, step, depth, &format!("{path}.steps[{i}]"), os, issues)
                {
                    return Some(problem);
                }
            }
            None
        }
        ActionSpec::Submenu { items } => {
            if depth + 1 > MAX_SUBMENU_DEPTH {
                return Some((
                    IssueKind::Range,
                    format!("menus can be nested at most {MAX_SUBMENU_DEPTH} levels deep"),
                ));
            }
            validate_slots(menu, items, depth + 1, &format!("{path}.items"), os, issues);
            if !(MIN_SLOTS..=MAX_SLOTS).contains(&items.len()) {
                return Some((
                    IssueKind::Range,
                    format!(
                        "a submenu needs {MIN_SLOTS} to {MAX_SLOTS} slots, found {}",
                        items.len()
                    ),
                ));
            }
            None
        }
        ActionSpec::Plugin { plugin, action, .. } => {
            if plugin.trim().is_empty() || action.trim().is_empty() {
                return Some((
                    IssueKind::Semantic,
                    "`plugin` and `action` must not be empty".into(),
                ));
            }
            None
        }
        ActionSpec::Open { .. }
        | ActionSpec::Keys { .. }
        | ActionSpec::Text { .. }
        | ActionSpec::Builtin { .. } => None,
    }
}

fn is_batch_file(exe: &str) -> bool {
    std::path::Path::new(exe)
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("bat") || e.eq_ignore_ascii_case("cmd"))
}
