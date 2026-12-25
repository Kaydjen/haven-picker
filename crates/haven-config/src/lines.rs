//! Source lines of the slots and the order of the menus, from the spans of a second, position-keeping read of the text.
//! The values still come from the plain read; this only fills `Slot::line` and `Menu::place`.

use haven_api::{ActionSpec, Config, Slot};
use serde_spanned::Spanned;
use toml::de::{DeTable, DeValue};

fn key_of<'a, 'i>(t: &'a DeTable<'i>, name: &str) -> Option<&'a Spanned<DeValue<'i>>> {
    t.iter().find(|(k, _)| k.get_ref().as_ref() == name).map(|(_, v)| v)
}

fn line_at(text: &str, offset: usize) -> u32 {
    let before = &text[..offset.min(text.len())];
    u32::try_from(before.matches('\n').count() + 1).unwrap_or(u32::MAX)
}

fn assign(text: &str, slots: &mut [Slot], nodes: Option<&Spanned<DeValue<'_>>>) {
    let Some(DeValue::Array(items)) = nodes.map(Spanned::get_ref) else {
        return;
    };
    for (slot, node) in slots.iter_mut().zip(items.iter()) {
        slot.line = Some(line_at(text, node.span().start));
        if let (Some(ActionSpec::Submenu { items }), DeValue::Table(t)) =
            (&mut slot.action, node.get_ref())
        {
            let children = key_of(t, "action")
                .and_then(|a| match a.get_ref() {
                    DeValue::Table(a) => key_of(a, "items"),
                    _ => None,
                });
            assign(text, items, children);
        }
    }
}

/// Fills `line` of every slot of `config` that the text defines at the same place, and `place`
/// of every menu. A text that cannot be read with spans leaves both empty.
pub fn fill_places(text: &str, config: &mut Config) {
    let Ok(doc) = DeTable::parse(text) else { return };
    let Some(DeValue::Table(menus)) = key_of(doc.get_ref(), "menus").map(Spanned::get_ref) else {
        return;
    };
    // A menu stands where its name first appears, also one written through slot tables only.
    let mut menus: Vec<_> = menus.iter().collect();
    menus.sort_by_key(|(id, _)| id.span().start);
    for (place, (id, node)) in menus.into_iter().enumerate() {
        let (Some(menu), DeValue::Table(t)) =
            (config.menus.get_mut(id.get_ref().as_ref()), node.get_ref())
        else {
            continue;
        };
        menu.place = Some(place);
        assign(text, &mut menu.slots, key_of(t, "slots"));
    }
}
