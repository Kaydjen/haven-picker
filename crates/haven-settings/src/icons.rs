//! The small line drawings beside rows, plugins, tabs and buttons, as SVG path commands on a
//! 24 x 24 field. They are strokes only, in the manner of the pages in the sidebar.

use crate::view::{Item, ItemKind};

const TARGET: &str = "M12 4 A8 8 0 1 0 12 20 A8 8 0 1 0 12 4 M12 10 A2 2 0 1 0 12 14 A2 2 0 1 0 12 10";
const START: &str = "M9 8 A4 4 0 1 0 9 16 A4 4 0 1 0 9 8 M13 12 L21 12 M18 9 L21 12 L18 15";
const FOLDER_ARC: &str = "M12 10 A4 4 0 1 0 12 18 A4 4 0 1 0 12 10 M3 14 A9 9 0 0 1 21 14";
const SPEED: &str = "M4.7 17 A8.5 8.5 0 1 1 19.3 17 M12 13 L15.5 8.5";
const PAUSE: &str = "M9 6 L9 18 M15 6 L15 18";
const CLOCK: &str = "M12 4 A8 8 0 1 0 12 20 A8 8 0 1 0 12 4 M12 8 L12 12 L15 14";
const TAP: &str = "M12 3 L12 11 M8.5 7.5 L12 11 L15.5 7.5 M5 14 L19 14 L19 19 L5 19 Z";
const WAVE: &str = "M3 12 Q5.5 6 8 12 Q10.5 18 13 12 Q15.5 6 18 12 L21 12";
const AGAIN: &str = "M5 10.5 A7.2 7.2 0 0 1 18.4 8.5 M18.8 4.5 L18.4 8.5 L14.4 8.2 M19 13.5 A7.2 7.2 0 0 1 5.6 15.5 M5.2 19.5 L5.6 15.5 L9.6 15.8";
const HIDDEN: &str = "M3 12 Q12 3 21 12 Q12 21 3 12 Z M5 20 L19 4";
const BLINK: &str = "M12 4 L12 7.5 M12 16.5 L12 20 M4 12 L7.5 12 M16.5 12 L20 12 M6.3 6.3 L8.8 8.8 M15.2 15.2 L17.7 17.7 M17.7 6.3 L15.2 8.8 M8.8 15.2 L6.3 17.7";
const MOTION: &str = "M4 8 L15 8 M4 12 L20 12 M4 16 L11 16";
const SCREEN: &str = "M5 5 L19 5 Q21 5 21 7 L21 14 Q21 16 19 16 L5 16 Q3 16 3 14 L3 7 Q3 5 5 5 Z M12 16 L12 20 M8.5 20 L15.5 20";
const MOUSE: &str = "M12 3 Q18 3 18 9 L18 15 Q18 21 12 21 Q6 21 6 15 L6 9 Q6 3 12 3 Z M12 7 L12 10";
const MOUSE_LEFT: &str = "M12 3 Q18 3 18 9 L18 15 Q18 21 12 21 Q6 21 6 15 L6 9 Q6 3 12 3 Z M12 3 L12 10.5 L6 10.5 M8 8 L10 5.8 M8.6 9.4 L11 6.8";
const MOUSE_RIGHT: &str = "M12 3 Q18 3 18 9 L18 15 Q18 21 12 21 Q6 21 6 15 L6 9 Q6 3 12 3 Z M12 3 L12 10.5 L18 10.5 M14 5.8 L16 8 M13 6.8 L15.4 9.4";
const MOUSE_MIDDLE: &str = "M12 3 Q18 3 18 9 L18 15 Q18 21 12 21 Q6 21 6 15 L6 9 Q6 3 12 3 Z M10.5 7 L13.5 7 L13.5 11.5 L10.5 11.5 Z";
const MOUSE_WHEEL: &str = "M12 3 Q18 3 18 9 L18 15 Q18 21 12 21 Q6 21 6 15 L6 9 Q6 3 12 3 Z M10 9.5 L12 7.5 L14 9.5 M10 14.5 L12 16.5 L14 14.5";
const KEYS: &str = "M5 7 L19 7 Q21 7 21 9 L21 15 Q21 17 19 17 L5 17 Q3 17 3 15 L3 9 Q3 7 5 7 Z M7 10.5 L7.4 10.5 M11.8 10.5 L12.2 10.5 M16.6 10.5 L17 10.5 M8.5 13.8 L15.5 13.8";
const PLACE: &str = "M12 21 Q5.5 14 5.5 9.5 A6.5 6.5 0 0 1 18.5 9.5 Q18.5 14 12 21 Z M12 7.5 A2 2 0 1 0 12 11.5 A2 2 0 1 0 12 7.5";
const LIST: &str = "M9 6.5 L20 6.5 M9 12 L20 12 M9 17.5 L20 17.5 M4.5 6.5 L5 6.5 M4.5 12 L5 12 M4.5 17.5 L5 17.5";
const ORDER: &str = "M8 5 L8 19 M5 16 L8 19 L11 16 M16 19 L16 5 M13 8 L16 5 L19 8";
const ZOOM: &str = "M10.5 4.3 A6.2 6.2 0 1 0 10.5 16.7 A6.2 6.2 0 1 0 10.5 4.3 M15.2 15.2 L20.5 20.5 M10.5 8 L10.5 13 M8 10.5 L13 10.5";
const ROTATE: &str = "M19 12 A7 7 0 1 1 16.6 6.7 M17 3 L16.8 7 L12.8 6.8";
const PART: &str = "M12 4 A8 8 0 1 0 20 12 L12 12 Z M15 4.6 A8 8 0 0 1 19.4 9 L15 9 Z";
const HOLE: &str = "M12 3 A9 9 0 1 0 12 21 A9 9 0 1 0 12 3 M12 8 A4 4 0 1 0 12 16 A4 4 0 1 0 12 8 M12 12 L16 12";
const WHEEL: &str = "M12 3 A9 9 0 1 0 12 21 A9 9 0 1 0 12 3 M12 9 A3 3 0 1 0 12 15 A3 3 0 1 0 12 9 M12 3 L12 9 M12 15 L12 21 M3 12 L9 12 M15 12 L21 12";
const LETTERS: &str = "M5 8 L5 5.5 L19 5.5 L19 8 M12 5.5 L12 19 M9.5 19 L14.5 19";
const POWER: &str = "M12 4 L12 12 M7.5 7 A7.3 7.3 0 1 0 16.5 7";
const PIN: &str = "M9 4 L15 4 L14.3 10 L17.5 14 L6.5 14 L9.7 10 Z M12 14 L12 20";
const RECORD: &str = "M12 3 A9 9 0 1 0 12 21 A9 9 0 1 0 12 3 M12 9 A3 3 0 1 0 12 15 A3 3 0 1 0 12 9 M12 6 A6 6 0 0 1 18 12";
const TIME: &str = "M12 4 A8 8 0 1 1 4 12 M12 8.5 A3.5 3.5 0 1 0 12 15.5 A3.5 3.5 0 1 0 12 8.5";
const TAG: &str = "M4 4 L12 4 L20 12 L12 20 L4 12 Z M8 7.6 A0.8 0.8 0 1 0 8 9.2 A0.8 0.8 0 1 0 8 7.6";
const SAYS: &str = "M6 5 L18 5 Q20 5 20 7 L20 14 Q20 16 18 16 L12 16 L8 20 L8 16 L6 16 Q4 16 4 14 L4 7 Q4 5 6 5 Z";
const NOTE: &str = "M9 17 L9 6 L19 4 L19 15 M9 17 A2.5 2.5 0 1 1 4 17 A2.5 2.5 0 1 1 9 17 M19 15 A2.5 2.5 0 1 1 14 15 A2.5 2.5 0 1 1 19 15";
const VOLUME: &str = "M4 10 L4 14 L7.5 14 L12 18 L12 6 L7.5 10 Z M15 9.5 Q17 12 15 14.5 M17.8 7 Q21.5 12 17.8 17";
const FOLDER: &str = "M3 7 Q3 5.5 4.5 5.5 L9 5.5 L11 8 L19.5 8 Q21 8 21 9.5 L21 17 Q21 18.5 19.5 18.5 L4.5 18.5 Q3 18.5 3 17 Z";
const PAPER: &str = "M6 3 L14 3 L18 7 L18 21 L6 21 Z M9 12 L15 12 M9 16 L15 16";
const PROGRAM: &str = "M8 4 L16 4 Q20 4 20 8 L20 16 Q20 20 16 20 L8 20 Q4 20 4 16 L4 8 Q4 4 8 4 Z M4 9 L20 9";
const GLOBE: &str = "M12 3 A9 9 0 1 0 12 21 A9 9 0 1 0 12 3 M3 12 L21 12 M12 3 Q7 7.5 7 12 Q7 16.5 12 21 M12 3 Q17 7.5 17 12 Q17 16.5 12 21";
const DROP: &str = "M12 3 Q18.5 11 18.5 14.5 A6.5 6.5 0 0 1 5.5 14.5 Q5.5 11 12 3 Z";
const PICTURE: &str = "M5 5 L19 5 Q20 5 20 6 L20 18 Q20 19 19 19 L5 19 Q4 19 4 18 L4 6 Q4 5 5 5 Z M4 16 L9 11 L13 15 L15.5 12.5 L20 17 M15 8.5 A1 1 0 1 0 15 10.5 A1 1 0 1 0 15 8.5";
const STEPS: &str = "M4 18 L9 18 L9 13 L14 13 L14 8 L20 8 M17 5 L20 8 L17 11";
const TERMINAL: &str = "M4 7 L9 12 L4 17 M11 17 L20 17";
const SHIELD: &str = "M12 3 L19 6 L19 11.5 Q19 18 12 21 Q5 18 5 11.5 L5 6 Z";
const ABOUT: &str = "M12 3.5 A8.5 8.5 0 1 0 12 20.5 A8.5 8.5 0 1 0 12 3.5 M12 11 L12 16 M12 7.8 L12 8.2";
const MEMORY: &str = "M5 6.5 A7 2.8 0 0 1 19 6.5 A7 2.8 0 0 1 5 6.5 M5 6.5 L5 17.5 A7 2.8 0 0 0 19 17.5 L19 6.5 M5 12 A7 2.8 0 0 0 19 12";
const PLUG: &str = "M9 3 L9 8 M15 3 L15 8 M6 8 L18 8 L18 11 A6 6 0 0 1 6 11 Z M12 17 L12 21";
const SUMS: &str = "M7 3 L17 3 Q19 3 19 5 L19 19 Q19 21 17 21 L7 21 Q5 21 5 19 L5 5 Q5 3 7 3 Z M8 7 L16 7 M8.5 12 L9 12 M12 12 L12.4 12 M15.4 12 L15.8 12 M8.5 16.5 L9 16.5 M12 16.5 L12.4 16.5 M15.4 16.5 L15.8 16.5";
const FLASK: &str = "M9 3 L15 3 M10 3 L10 9 L5 19 Q4.5 21 6.5 21 L17.5 21 Q19.5 21 19 19 L14 9 L14 3 M7.5 15 L16.5 15";
const SEARCH: &str = "M10.5 4.3 A6.2 6.2 0 1 0 10.5 16.7 A6.2 6.2 0 1 0 10.5 4.3 M15.2 15.2 L21 21";
const WIDTH: &str = "M4 6 L4 18 M20 6 L20 18 M7 12 L17 12 M9.5 9.5 L7 12 L9.5 14.5 M14.5 9.5 L17 12 L14.5 14.5";
const HEIGHT: &str = "M6 4 L18 4 M6 20 L18 20 M12 7 L12 17 M9.5 9.5 L12 7 L14.5 9.5 M9.5 14.5 L12 17 L14.5 14.5";
const FINE: &str = "M4 7 L13 7 M17 7 L20 7 M15 5 A2 2 0 1 0 15 9 A2 2 0 1 0 15 5 M4 17 L7 17 M11 17 L20 17 M9 15 A2 2 0 1 0 9 19 A2 2 0 1 0 9 15";
const COPY: &str = "M9 9 L19 9 L19 20 L9 20 Z M6 15 L5 15 L5 4 L15 4 L15 6";
const BIN: &str = "M5 7 L19 7 M9.5 7 L9.5 4 L14.5 4 L14.5 7 M7 7 L8 20 L16 20 L17 7 M10.5 10.5 L10.8 16.5 M13.5 10.5 L13.2 16.5";
const TURN_BACK: &str = "M5 12 A7 7 0 1 0 7.4 6.7 M7 3 L7.2 7 L11.2 6.8";

/// The drawing of one entry of a page; empty where words or a swatch say it better.
pub fn of(item: &Item) -> &'static str {
    match item.kind {
        ItemKind::Plugin => plugin(&item.id),
        ItemKind::App => PROGRAM,
        ItemKind::Button => button(&item.id),
        ItemKind::Row => row(item),
        _ => "",
    }
}

fn plugin(id: &str) -> &'static str {
    match id {
        "music" => NOTE,
        "calc" => SUMS,
        "launcher" => PROGRAM,
        "demo" => FLASK,
        _ => PLUG,
    }
}

/// The drawing of a button, by the command it sends.
pub fn button(command: &str) -> &'static str {
    match command {
        "item-copy" => COPY,
        "item-delete" | "menu-delete" | "menu-delete-yes" => BIN,
        "item-move-back" => TURN_BACK,
        "item-move-on" => ROTATE,
        "menu-look" | "search-look" => DROP,
        "menu-enter" => WHEEL,
        "item-plugins" => PLUG,
        "item-muson" => POWER,
        "item-step-add" => "M12 5 L12 19 M5 12 L19 12",
        _ => "",
    }
}

/// The drawing of a tab of "Look".
pub fn tab(title: &str) -> &'static str {
    match title {
        "Colours" => DROP,
        "Wheel" => WHEEL,
        "Items" => PART,
        "Search field" => SEARCH,
        "Pinned field" => PIN,
        "Animation" => MOTION,
        _ => "",
    }
}

// The table goes page by page, so the same drawing may stand in it more than once.
#[allow(clippy::match_same_arms)]
fn row(item: &Item) -> &'static str {
    let id = item.id.as_str();
    if let Some(rest) = id.strip_prefix("item:") {
        return field(rest.split(':').next().unwrap_or(rest), &item.value);
    }
    let mut parts = id.split('/');
    let (section, key) = (parts.next().unwrap_or(""), parts.next_back().unwrap_or(""));
    if section == "theme" || id.contains("/theme/") {
        // On its own page the picture and the swatches say more than ten equal drawings.
        return if item.group.is_empty() { "" } else { DROP };
    }
    match (section, key) {
        ("", _) => ABOUT,
        ("autostart", _) => POWER,
        ("open-folder", _) => FOLDER,
        ("open-log", _) => PAPER,
        ("reload", _) => AGAIN,
        ("tuning", "dead_zone") => TARGET,
        ("tuning", "launch_at") => START,
        ("tuning", "pointer_speed" | "raw_scale") => SPEED,
        ("tuning", "settle_ms" | "pause_in_fullscreen") | ("apps", "fullscreen") => PAUSE,
        ("tuning", "play_mode") => POWER,
        ("tuning", "semicircle_folders") => FOLDER_ARC,
        ("play-line", _) => COPY,
        ("exceptions" | "exception", _) => PROGRAM,
        ("tuning", "tap_ms") => TAP,
        ("tuning", "keep_open_on_release") => WHEEL,
        ("tuning", "move_threshold") => WAVE,
        ("tuning", "same_hotkey") => AGAIN,
        ("tuning", "hide_cursor") => HIDDEN,
        ("tuning", "side_buttons") => MOUSE,
        ("tuning", "max_open_ms") | ("plugins", "keep_paused_min") => CLOCK,
        ("tuning", "flash_ms") => BLINK,
        ("tuning", "reduce_motion") => MOTION,
        ("tuning", "animations") | ("apps", "exclusive") => SCREEN,
        ("tuning", "pointer_source") | ("apps", "pointer") => MOUSE,
        ("search", "direct_hotkey") | ("menus", "hotkey") | ("apps", "hook_hotkeys") => KEYS,
        ("search", "direct_position") | ("menus", "position" | "fixed") => PLACE,
        ("search", "max_rows") => LIST,
        ("search", "plugin_order") => ORDER,
        ("apps", "typing") => SEARCH,
        ("menus", "centre") => NOTE,
        ("menus", "scale") => ZOOM,
        ("menus", "start_angle") => ROTATE,
        ("menus", "sweep") => PART,
        ("menus", "inner") => HOLE,
        ("menus", "outer") => WHEEL,
        ("plugins", "enabled") => POWER,
        ("plugins", "keep_open_on_blur") => PIN,
        ("plugins", "look") => RECORD,
        ("plugins", "spin" | "turn_s") => AGAIN,
        ("plugins", "turn") => ROTATE,
        ("plugins", "progress") => TIME,
        ("plugins", "title") => TAG,
        ("plugins", "hints" | "greeting") => SAYS,
        ("plugins", "click") => MOUSE_LEFT,
        ("plugins", "scroll") => MOUSE_WHEEL,
        ("plugins", "right") => MOUSE_RIGHT,
        ("plugins", "middle") => MOUSE_MIDDLE,
        ("plugins", "volume_step") => VOLUME,
        ("plugins", "ignore") => HIDDEN,
        ("plugins", "folders" | "dir") => FOLDER,
        ("plugins", "data_dir") => MEMORY,
        _ => "",
    }
}

/// A row of the item editor; `value` tells the kinds of action apart.
#[allow(clippy::match_same_arms)]
fn field(key: &str, value: &str) -> &'static str {
    match key {
        "name" | "menuname" => TAG,
        "type" => match value {
            "run" => PROGRAM,
            "open" => GLOBE,
            "keys" => KEYS,
            "text" => LETTERS,
            "chain" => STEPS,
            "submenu" => WHEEL,
            "plugin" => PLUG,
            _ => FINE,
        },
        "icon" => PICTURE,
        "weight" => WIDTH,
        "height" => HEIGHT,
        "color" => DROP,
        "id" => PAPER,
        "exe" | "window" => PROGRAM,
        "args" | "env" | "params" | "command" => FINE,
        "cwd" => FOLDER,
        "shell" => TERMINAL,
        "wait" => CLOCK,
        "detach" => START,
        "elevate" => SHIELD,
        "if_running" => AGAIN,
        "stdout" => SAYS,
        "target" => GLOBE,
        "keys" => KEYS,
        "text" => LETTERS,
        "scope" => SEARCH,
        "plugin" | "action" => PLUG,
        _ => "",
    }
}
