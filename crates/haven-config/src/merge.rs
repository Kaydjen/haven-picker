//! Per-OS variant resolution: `[...slots.windows]` / `[...slots.linux]` merged over the base slot.

use haven_api::Os;
use toml::{Table, Value};

/// Resolve the override tables of every slot reachable from `menus`.
pub fn apply_os(root: &mut Table, os: Os) {
    let Some(Value::Table(menus)) = root.get_mut("menus") else {
        return;
    };
    for (_, menu) in menus.iter_mut() {
        if let Value::Table(menu) = menu {
            resolve_slots(menu.get_mut("slots"), os);
        }
    }
}

fn resolve_slots(slots: Option<&mut Value>, os: Os) {
    let Some(Value::Array(slots)) = slots else {
        return;
    };
    for slot in slots {
        if let Value::Table(slot) = slot {
            resolve_slot(slot, os);
        }
    }
}

fn resolve_slot(slot: &mut Table, os: Os) {
    let mut chosen = None;
    for key in Os::OVERRIDE_KEYS {
        if let Some(value) = slot.remove(key) {
            if key == os.key() {
                chosen = Some(value);
            }
        }
    }
    if let Some(Value::Table(over)) = chosen {
        merge(slot, over);
    }
    if let Some(Value::Table(action)) = slot.get_mut("action") {
        walk_action(action, os);
    }
}

fn walk_action(action: &mut Table, os: Os) {
    match action.get("type").and_then(Value::as_str) {
        Some("submenu") => resolve_slots(action.get_mut("items"), os),
        Some("chain") => {
            if let Some(Value::Array(steps)) = action.get_mut("steps") {
                for step in steps {
                    if let Value::Table(step) = step {
                        walk_action(step, os);
                    }
                }
            }
        }
        _ => {}
    }
}

/// Deep merge of `over` into `base`; an `action` table with a different `type` replaces the base
/// action instead of being merged into it.
fn merge(base: &mut Table, over: Table) {
    for (key, value) in over {
        match (base.get_mut(&key), value) {
            (Some(Value::Table(b)), Value::Table(o)) => {
                let replace =
                    key == "action" && o.get("type").is_some() && o.get("type") != b.get("type");
                if replace {
                    *b = o;
                } else {
                    merge(b, o);
                }
            }
            (_, value) => {
                base.insert(key, value);
            }
        }
    }
}
