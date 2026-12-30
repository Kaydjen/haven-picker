//! Every setting the window shows: where it lives in `config.toml`, what it is called, what it
//! accepts and what haven does without it. This table is the only place that says so.

use haven_api::{DEFAULT_DIRECT_HOTKEY, DEFAULT_INNER_RADIUS, DEFAULT_RING_RADIUS, Os};

/// The range of a number. A typed value outside `min..=max` is not saved; the slider covers
/// `lo..=hi`, the usual part of it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Num {
    pub min: f64,
    pub max: f64,
    pub lo: f64,
    pub hi: f64,
    pub step: f64,
    pub unit: &'static str,
    /// The file takes whole numbers only.
    pub whole: bool,
}

/// `(value in the file, words shown)`.
pub type Options = &'static [(&'static str, &'static str)];

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    Switch(bool),
    /// No default where the value comes from another setting or the file may simply lack it.
    Number(Option<f64>, Num),
    /// Buttons side by side.
    Choice(&'static str, Options),
    /// A drop-down list.
    List(&'static str, Options),
    Text(&'static str),
    Colour(&'static str),
    Easing,
    Hotkey(&'static str),
    /// Order of the plugin groups in the search results.
    Order,
    /// `{ x, y }` in percent of the screen.
    Place,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Setting {
    /// Key inside the section, e.g. `dead_zone` in `tuning`.
    pub key: &'static str,
    /// A few plain words, read at a glance.
    pub label: &'static str,
    /// What it does in full: shown above the row when the pointer rests on it.
    pub desc: &'static str,
    pub kind: Kind,
}

/// Settings of one table of the file under a shared heading.
#[derive(Debug, Clone, Copy)]
pub struct Group {
    pub title: &'static str,
    /// Has no effect on Linux: shown folded away there.
    pub windows_only: bool,
    pub section: &'static str,
    pub settings: &'static [Setting],
}

const fn num(min: f64, max: f64, lo: f64, hi: f64, step: f64, unit: &'static str) -> Num {
    Num {
        min,
        max,
        lo,
        hi,
        step,
        unit,
        whole: false,
    }
}

const fn whole(min: f64, max: f64, lo: f64, hi: f64, step: f64, unit: &'static str) -> Num {
    Num {
        whole: true,
        ..num(min, max, lo, hi, step, unit)
    }
}

const fn set(key: &'static str, label: &'static str, desc: &'static str, kind: Kind) -> Setting {
    Setting {
        key,
        label,
        desc,
        kind,
    }
}

const fn number(
    key: &'static str,
    label: &'static str,
    desc: &'static str,
    default: f64,
    range: Num,
) -> Setting {
    set(key, label, desc, Kind::Number(Some(default), range))
}

const fn colour(
    key: &'static str,
    label: &'static str,
    desc: &'static str,
    default: &'static str,
) -> Setting {
    set(key, label, desc, Kind::Colour(default))
}

/// The page "Behaviour".
pub const BEHAVIOUR: &[Group] = &[
    Group {
        title: "Choosing an item",
        windows_only: false,
        section: "tuning",
        settings: &[
            number(
                "dead_zone",
                "Safe zone",
                "How close to the middle you can move without lighting up an item. Make it bigger if items start by accident.",
                25.0,
                num(0.0, 500.0, 0.0, 60.0, 1.0, "px"),
            ),
            number(
                "launch_at",
                "Start line",
                "How far out you go before an item starts: the red circle in the picture. 0 is the inner edge of the ring, 1 the outer edge.",
                0.15,
                num(0.0, 1.0, 0.0, 1.0, 0.01, ""),
            ),
            number(
                "pointer_speed",
                "Pointer speed",
                "How fast the dot in the menu follows your hand. At 2 you move the mouse half as far to reach an item.",
                1.0,
                num(0.25, 4.0, 0.25, 4.0, 0.05, "×"),
            ),
            number(
                "settle_ms",
                "Pause in a new wheel",
                "When a folder opens, nothing in it can start for this long, so the item under your hand is not started by mistake.",
                80.0,
                whole(0.0, 1000.0, 0.0, 400.0, 10.0, "ms"),
            ),
            set(
                "semicircle_folders",
                "Semicircle folders",
                "On: a folder's items appear as a semicircle around the wheel you already have. Off: a folder opens as a new wheel where your hand is.",
                Kind::Switch(false),
            ),
        ],
    },
    Group {
        title: "Hotkey press",
        windows_only: false,
        section: "tuning",
        settings: &[
            number(
                "tap_ms",
                "Quick press",
                "Let go of the hotkey within this time and the menu stays open. Hold it longer, and letting go starts the item you point at.",
                250.0,
                whole(1.0, 5000.0, 80.0, 800.0, 10.0, "ms"),
            ),
            set(
                "keep_open_on_release",
                "Keep open on release",
                "On: when you hold the hotkey and let go in the centre, on no item, the menu stays open. Close it with Esc or a click outside. Off: letting go there closes it.",
                Kind::Switch(false),
            ),
            number(
                "move_threshold",
                "Ignore small slips",
                "When the mouse slips less than this during a quick press, it still counts as a quick press.",
                6.0,
                num(0.0, 100.0, 0.0, 40.0, 1.0, "px"),
            ),
            set(
                "same_hotkey",
                "Second press",
                "What the hotkey does when pressed again in an open menu. Next wheel shows your next menu; Space alone does the same, and Shift+Space goes back.",
                Kind::Choice(
                    "close",
                    &[
                        ("close", "Close menu"),
                        ("ignore", "Do nothing"),
                        ("next", "Next wheel"),
                    ],
                ),
            ),
        ],
    },
    Group {
        title: "While the menu is open",
        windows_only: false,
        section: "tuning",
        settings: &[
            set(
                "hide_cursor",
                "Hide the pointer",
                "The mouse pointer disappears while a menu is open. A small dot shows the direction instead.",
                Kind::Switch(true),
            ),
            set(
                "side_buttons",
                "Side mouse buttons",
                "After a quick press of the hotkey, the mouse's side buttons go through your menus: forward to the next one, back to the previous one. Off: haven leaves them alone.",
                Kind::Switch(true),
            ),
            number(
                "max_open_ms",
                "Close when idle",
                "The menu closes by itself after this long without mouse or key use. 1000 ms is one second.",
                120_000.0,
                whole(1000.0, 3_600_000.0, 10_000.0, 600_000.0, 5000.0, "ms"),
            ),
            number(
                "flash_ms",
                "Blink",
                "How long the chosen item blinks before the menu closes. 0 closes it at once.",
                110.0,
                whole(0.0, 2000.0, 0.0, 500.0, 10.0, "ms"),
            ),
        ],
    },
    Group {
        title: "Games and full screen",
        windows_only: false,
        section: "tuning",
        settings: &[
            set(
                "pause_in_fullscreen",
                "Pause in games",
                "Where haven's hotkeys and menus are off: in full-screen games, or in every full-screen program. Not every game is recognised. A game can still see that haven is running.",
                Kind::Choice(
                    "off",
                    &[("off", "Off"), ("games", "Games only"), ("all", "Any full screen")],
                ),
            ),
            set(
                "play_mode",
                "Play mode",
                "haven closes before a game starts and comes back after it. This works only for games that have the Steam line below, and is no guarantee against a ban.",
                Kind::Switch(true),
            ),
        ],
    },
    Group {
        title: "Calmer motion",
        windows_only: false,
        section: "tuning",
        settings: &[
            set(
                "reduce_motion",
                "Reduce motion",
                "No blink, and shorter animations.",
                Kind::Switch(false),
            ),
            set(
                "animations",
                "Follow the system",
                "What haven does when animations are turned off in the system settings: calm down too, or animate anyway.",
                Kind::Choice(
                    "auto",
                    &[("auto", "Calm down too"), ("on", "Animate anyway")],
                ),
            ),
        ],
    },
    Group {
        title: "Windows only, no effect on this computer",
        windows_only: true,
        section: "tuning",
        settings: &[
            set(
                "pointer_source",
                "Mouse source",
                "Where haven reads mouse movement from: the pointer on screen, or the mouse itself (raw). On Linux it always follows the pointer.",
                Kind::Choice(
                    "auto",
                    &[
                        ("auto", "Automatic"),
                        ("cursor", "Pointer"),
                        ("raw", "Raw mouse"),
                    ],
                ),
            ),
            number(
                "raw_scale",
                "Raw mouse speed",
                "How many pixels one step of the mouse counts for when raw movement is read.",
                1.0,
                num(0.05, 20.0, 0.05, 5.0, 0.05, "×"),
            ),
        ],
    },
];

/// What the picture beside a tab of "Look" shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preview {
    Wheel,
    Field,
    Pinned,
}

#[derive(Debug, Clone, Copy)]
pub struct LookTab {
    pub title: &'static str,
    pub preview: Preview,
    /// `(table below [theme], setting)`.
    pub settings: &'static [(&'static str, Setting)],
}

const fn ms(key: &'static str, label: &'static str, desc: &'static str, default: f64) -> Setting {
    number(
        key,
        label,
        desc,
        default,
        num(0.0, 2000.0, 0.0, 600.0, 10.0, "ms"),
    )
}

/// The page "Look", one card per tab.
pub const LOOK: &[LookTab] = &[
    LookTab {
        title: "Colours",
        preview: Preview::Wheel,
        settings: &[
            (
                "color",
                colour(
                    "accent",
                    "Accent",
                    "The line on the item you point at, and errors.",
                    "#e5353b",
                ),
            ),
            ("color", colour("bg", "Items", "Background of the items in the wheel.", "#161616")),
            (
                "color",
                colour(
                    "bg_active",
                    "Pointed item",
                    "Background of the item you point at.",
                    "#222222",
                ),
            ),
            ("color", colour("fg", "Names, pictures", "Colour of the names and the pictures on the items.", "#eeeef0")),
            (
                "color",
                colour(
                    "fg_dim",
                    "Small details",
                    "Colour of small arrows and secondary text.",
                    "#8c8d94",
                ),
            ),
            ("color", colour("hub", "Centre", "Colour of the circle in the middle of the wheel.", "#0e0e0e")),
            (
                "color",
                colour("dead", "Failed item", "Background of an item that could not be started.", "#101010"),
            ),
            ("color", colour("danger", "Warning", "Colour of the small mark on an item that could not be started, and of warnings.", "#d9822b")),
            (
                "color",
                colour("border", "Outlines", "The thin line around the search field and around messages.", "#2a2a2a"),
            ),
            ("color", colour("shadow", "Shadow", "Colour of the soft shadow under the wheel.", "#000000")),
        ],
    },
    LookTab {
        title: "Wheel",
        preview: Preview::Wheel,
        settings: &[
            (
                "ring",
                number(
                    "outer_radius",
                    "Wheel size",
                    "From the middle of the wheel to its outer edge.",
                    DEFAULT_RING_RADIUS as f64,
                    num(16.0, 4000.0, 90.0, 260.0, 1.0, "px"),
                ),
            ),
            (
                "ring",
                number(
                    "inner_radius",
                    "Hole size",
                    "From the middle of the wheel to where the items begin. A bigger hole leaves more room for the music player.",
                    DEFAULT_INNER_RADIUS as f64,
                    num(8.0, 2000.0, 20.0, 120.0, 1.0, "px"),
                ),
            ),
            (
                "center",
                number(
                    "radius",
                    "Centre circle",
                    "Size of the circle in the hole. Not used while the music player is shown there, because it fills the hole.",
                    34.0,
                    num(4.0, 1000.0, 4.0, 100.0, 1.0, "px"),
                ),
            ),
            (
                "ring",
                number(
                    "gap",
                    "Gaps",
                    "Space between the items. 0 makes them touch.",
                    4.0,
                    num(0.0, 64.0, 0.0, 24.0, 1.0, "px"),
                ),
            ),
            (
                "ring",
                number(
                    "border_width",
                    "Edge line",
                    "Thickness of the line around the wheel. 0 removes it.",
                    1.0,
                    num(0.0, 16.0, 0.0, 6.0, 1.0, "px"),
                ),
            ),
            (
                "effect",
                number(
                    "fill_alpha",
                    "Solid items",
                    "1 is solid. Lower it to see what lies behind the wheel.",
                    1.0,
                    num(0.0, 1.0, 0.0, 1.0, 0.05, ""),
                ),
            ),
            (
                "effect",
                number(
                    "shadow_radius",
                    "Shadow size",
                    "How far the shadow spreads around the wheel.",
                    11.0,
                    num(0.0, 64.0, 0.0, 40.0, 1.0, "px"),
                ),
            ),
            (
                "effect",
                number(
                    "shadow_alpha",
                    "Shadow strength",
                    "0 is no shadow, 1 is the darkest.",
                    0.5,
                    num(0.0, 1.0, 0.0, 1.0, 0.05, ""),
                ),
            ),
        ],
    },
    LookTab {
        title: "Items",
        preview: Preview::Wheel,
        settings: &[
            (
                "item",
                set(
                    "label_mode",
                    "Names",
                    "Shows the names on the items, or only their pictures.",
                    Kind::Choice("always", &[("always", "Show"), ("none", "Pictures only")]),
                ),
            ),
            (
                "item",
                number(
                    "label_font_size",
                    "Name size",
                    "Size of the letters in the names.",
                    13.0,
                    num(6.0, 96.0, 9.0, 24.0, 1.0, "px"),
                ),
            ),
            (
                "item",
                number(
                    "icon_size",
                    "Picture size",
                    "Size of the pictures on the items.",
                    28.0,
                    num(8.0, 256.0, 14.0, 64.0, 1.0, "px"),
                ),
            ),
            (
                "item",
                set(
                    "icon_style",
                    "Picture colours",
                    "One colour draws all pictures in the colour of the names. Own colours leaves each picture as it is.",
                    Kind::Choice(
                        "mono",
                        &[("mono", "One colour"), ("original", "Own colours")],
                    ),
                ),
            ),
        ],
    },
    LookTab {
        title: "Search field",
        preview: Preview::Field,
        settings: &[
            (
                "search",
                number(
                    "width",
                    "Width",
                    "Width of the search field and of its results.",
                    560.0,
                    num(200.0, 2000.0, 300.0, 900.0, 10.0, "px"),
                ),
            ),
            (
                "search",
                number(
                    "height",
                    "Field height",
                    "Height of the line you type in.",
                    52.0,
                    num(24.0, 200.0, 32.0, 90.0, 1.0, "px"),
                ),
            ),
            (
                "search",
                number(
                    "row_height",
                    "Result height",
                    "Height of each line in the list of results.",
                    46.0,
                    num(20.0, 120.0, 28.0, 80.0, 1.0, "px"),
                ),
            ),
            (
                "search",
                number(
                    "radius",
                    "Round corners",
                    "How round the corners of the search field are. 0 makes them square.",
                    14.0,
                    num(0.0, 64.0, 0.0, 30.0, 1.0, "px"),
                ),
            ),
            (
                "search",
                number(
                    "padding",
                    "Side space",
                    "Empty space between the edge of the field and the text.",
                    20.0,
                    num(0.0, 64.0, 0.0, 48.0, 1.0, "px"),
                ),
            ),
            (
                "search",
                number(
                    "font_size",
                    "Text size",
                    "Size of the letters in the search field. The results use slightly smaller ones.",
                    18.0,
                    num(8.0, 96.0, 12.0, 32.0, 1.0, "px"),
                ),
            ),
            (
                "font",
                set(
                    "family",
                    "Font",
                    "Name of a font installed on this computer. On Linux, Noto Sans stands in for Segoe UI.",
                    Kind::Text("Segoe UI"),
                ),
            ),
            (
                "font",
                number(
                    "size",
                    "Text scale",
                    "Makes the text of the field and of the results bigger together. 13 is as designed, 16 is a quarter larger.",
                    13.0,
                    num(6.0, 48.0, 9.0, 22.0, 1.0, ""),
                ),
            ),
            (
                "font",
                number(
                    "weight",
                    "Boldness",
                    "400 is normal, 700 is bold.",
                    400.0,
                    num(100.0, 900.0, 100.0, 900.0, 100.0, ""),
                ),
            ),
            (
                "search",
                set(
                    "placeholder_text",
                    "Hint text",
                    "What the empty field says before you type.",
                    Kind::Text("Type to search programs"),
                ),
            ),
            ("search", colour("bg", "Background", "Background of the search field and of the results.", "#060606")),
            ("search", colour("fg", "Text colour", "Colour of the text in the search field.", "#eeeef0")),
            (
                "search",
                colour("highlight", "Matching letters", "Colour of the letters in a result that match what you typed.", "#f4f4f4"),
            ),
            (
                "search",
                colour("row_selected_bg", "Selected line", "Background of the result you are on.", "#242424"),
            ),
            ("search", colour("caret", "Typing cursor", "The line that shows where the next letter goes.", "#e5353b")),
            ("search", colour("placeholder", "Hint colour", "Colour of the hint in the empty field.", "#5a5a5a")),
        ],
    },
    LookTab {
        title: "Pinned field",
        preview: Preview::Pinned,
        settings: &[
            (
                "pinned",
                colour("outline_color", "Outline in use", "The line around a pinned field while you can type in it.", "#e5353b"),
            ),
            (
                "pinned",
                colour(
                    "outline_color_unfocused",
                    "Outline at rest",
                    "The line around a pinned field while you work in another window.",
                    "#3a3a3a",
                ),
            ),
            (
                "pinned",
                number(
                    "outline_width",
                    "Outline width",
                    "Thickness of the line around a pinned field. 0 removes it.",
                    2.0,
                    num(0.0, 8.0, 0.0, 8.0, 1.0, "px"),
                ),
            ),
            (
                "pinned",
                number(
                    "outline_opacity",
                    "Solid outline",
                    "1 is solid. Lower it to make the line fainter.",
                    1.0,
                    num(0.0, 1.0, 0.0, 1.0, 0.05, ""),
                ),
            ),
            (
                "pinned",
                number(
                    "corner_radius",
                    "Round corners",
                    "How round the corners of a pinned field are. 0 makes them square.",
                    14.0,
                    num(0.0, 64.0, 0.0, 30.0, 1.0, "px"),
                ),
            ),
            ("pinned", colour("icon_color", "Pin colour", "Colour of the pin button.", "#e5353b")),
            (
                "pinned",
                number(
                    "icon_opacity",
                    "Solid pin",
                    "1 is solid. Lower it to make the pin button fainter.",
                    0.6,
                    num(0.0, 1.0, 0.0, 1.0, 0.05, ""),
                ),
            ),
        ],
    },
    LookTab {
        title: "Animation",
        preview: Preview::Wheel,
        settings: &[
            ("motion", ms("open_ms", "Opening time", "How long the wheel takes to appear. 0 shows it at once.", 120.0)),
            (
                "motion",
                number(
                    "open_scale",
                    "Opening size",
                    "The wheel starts at this share of its size and grows to the whole. 1 only fades in.",
                    0.94,
                    num(0.5, 1.0, 0.5, 1.0, 0.01, ""),
                ),
            ),
            ("motion", ms("close_ms", "Closing time", "How long the wheel takes to disappear. 0 hides it at once.", 110.0)),
            (
                "motion",
                number(
                    "lift_px",
                    "Pop-out",
                    "How far the item you point at moves outward.",
                    8.0,
                    num(0.0, 40.0, 0.0, 30.0, 1.0, "px"),
                ),
            ),
            ("motion", ms("lift_ms", "Pop-out time", "How long the item you point at takes to move outward.", 120.0)),
            (
                "motion",
                ms("fade_ms", "Wheel to search", "How long the wheel takes to fade out when you start typing, and to come back.", 140.0),
            ),
            (
                "motion",
                ms("field_in_ms", "Search opening", "How long the search field takes to appear.", 120.0),
            ),
            ("motion", set("easing", "Pace", "How animations speed up and slow down.", Kind::Easing)),
            (
                "motion",
                number(
                    "reduce_motion_scale",
                    "Reduced motion",
                    "How long animations last when motion is reduced, as a share of the normal time. 0 turns them off.",
                    0.25,
                    num(0.0, 1.0, 0.0, 1.0, 0.05, ""),
                ),
            ),
        ],
    },
];

/// The page "Search field".
pub const SEARCH: &[Group] = &[
    Group {
        title: "Opening",
        windows_only: false,
        section: "search",
        settings: &[
            set(
                "direct_hotkey",
                "Search hotkey",
                "Opens the search field without the wheel, from any program.",
                Kind::Hotkey(DEFAULT_DIRECT_HOTKEY),
            ),
            set(
                "direct_position",
                "Opens at",
                "Where on the screen the field appears when you use the search hotkey.",
                Kind::Choice("top", &[("top", "Upper third"), ("centre", "Middle")]),
            ),
        ],
    },
    Group {
        title: "Results",
        windows_only: false,
        section: "search",
        settings: &[
            number(
                "max_rows",
                "Visible results",
                "How many results you see at once. Scroll the list to see the rest.",
                8.0,
                whole(1.0, 50.0, 3.0, 20.0, 1.0, ""),
            ),
            set("plugin_order", "Result order", "Whose results come first in the list.", Kind::Order),
        ],
    },
];

/// Settings of one menu, inside `menus.<name>`.
pub const MENU: &[Setting] = &[
    set(
        "centre",
        "In the centre",
        "What the hole of the wheel shows: nothing, or a player for the music that is on. To use the player, press the hotkey only briefly.",
        Kind::Choice("empty", &[("empty", "Nothing"), ("music", "Music player")]),
    ),
    set("hotkey", "Hotkey", "The keys that open this menu, from any program.", Kind::Hotkey("")),
    set(
        "position",
        "Opens at",
        "Where the wheel appears: at the mouse pointer, in the middle of the screen, or always at one place.",
        Kind::Choice(
            "cursor",
            &[
                ("cursor", "At pointer"),
                ("centre", "Screen centre"),
                ("fixed", "Fixed place"),
            ],
        ),
    ),
    set(
        "fixed",
        "Place",
        "x is how far from the left of the screen, y how far from the top, in percent.",
        Kind::Place,
    ),
    number(
        "scale",
        "Zoom",
        "Makes this whole menu bigger or smaller. 1 is the normal size.",
        1.0,
        num(0.25, 4.0, 0.5, 2.0, 0.05, "×"),
    ),
    number(
        "start_angle",
        "Rotation",
        "Which way the first item points. 0 is up, 90 is right.",
        0.0,
        num(-360.0, 360.0, -180.0, 180.0, 5.0, "°"),
    ),
    number(
        "sweep",
        "Circle filled",
        "How much of the circle the items take up. 360 is the whole circle, 180 is half of it.",
        360.0,
        num(1.0, 360.0, 90.0, 360.0, 5.0, "°"),
    ),
    set(
        "inner",
        "Hole size",
        "From the middle of the wheel to where the items begin, for this menu only.",
        Kind::Number(None, num(1.0, 2000.0, 20.0, 120.0, 1.0, "px")),
    ),
    set(
        "outer",
        "Wheel size",
        "From the middle of the wheel to its outer edge, for this menu only.",
        Kind::Number(None, num(16.0, 4000.0, 90.0, 260.0, 1.0, "px")),
    ),
];

const DEFAULT_OR: (&str, &str) = ("", "Default");

/// Settings of one program, inside `apps."<name>"`. The first two work on Linux, the rest are
/// for Windows.
pub const APP: &[Setting] = &[
    set(
        "typing",
        "Type to search",
        "Typing in an open menu opens the search field. Turn it off for a game that needs its keys.",
        Kind::Choice("", &[DEFAULT_OR, ("on", "On"), ("off", "Off")]),
    ),
    set(
        "fullscreen",
        "Full-screen pause",
        "What haven does while this program fills the whole screen: pause, or work as usual. Default follows \"Pause in games\" on the Behaviour page.",
        Kind::Choice("", &[DEFAULT_OR, ("pause", "Pause"), ("work", "Work")]),
    ),
    set(
        "exclusive",
        "Full screen",
        "When the program has the whole screen to itself: use the menu without seeing it, or draw it anyway, which may push the program out of full screen.",
        Kind::Choice(
            "",
            &[
                DEFAULT_OR,
                ("blind", "Do not draw"),
                ("show", "Draw anyway"),
            ],
        ),
    ),
    set(
        "pointer",
        "Mouse source",
        "Where mouse movement is read from in this program: the pointer on screen, or the mouse itself (raw).",
        Kind::Choice("", &[DEFAULT_OR, ("cursor", "Pointer"), ("raw", "Raw")]),
    ),
    set(
        "hook_hotkeys",
        "Reserved hotkeys",
        "Lets haven use hotkeys that Windows keeps for itself, such as Win+D. Turn it off if a game refuses to run with it.",
        Kind::Choice("", &[DEFAULT_OR, ("on", "On"), ("off", "Off")]),
    ),
];

#[derive(Debug, Clone, Copy)]
pub struct Plugin {
    pub id: &'static str,
    pub name: &'static str,
    pub desc: &'static str,
    pub settings: &'static [Setting],
}

const ENABLED: Setting = set("enabled", "Turned on", "Switches the whole plugin on or off.", Kind::Switch(true));

const fn keep_open(default: bool) -> Setting {
    set(
        "keep_open_on_blur",
        "Stay open",
        "The panel stays open when you click somewhere else.",
        Kind::Switch(default),
    )
}

const BUTTON_ACTIONS: Options = &[
    ("play_pause", "Play or pause"),
    ("next", "Next track"),
    ("previous", "Previous track"),
    ("open", "Bring the player to the front"),
    ("none", "Nothing"),
];

/// The bundled plugins, in the order of the page "Plugins".
pub const PLUGINS: &[Plugin] = &[
    Plugin {
        id: "music",
        name: "Music player",
        desc: "Shows what is playing in the centre of a wheel.",
        settings: &[
            ENABLED,
            set(
                "look",
                "Style",
                "A record with the cover on it, or only the cover.",
                Kind::Choice("record", &[("record", "Record"), ("cover", "Cover only")]),
            ),
            set(
                "spin",
                "Spinning record",
                "The record turns while music plays. It stands still when motion is reduced.",
                Kind::Switch(true),
            ),
            set(
                "progress",
                "Time line",
                "A white line around the record shows how far the track is.",
                Kind::Switch(true),
            ),
            set(
                "title",
                "Track name",
                "Shows the track and the artist under the wheel.",
                Kind::Switch(true),
            ),
            set(
                "hints",
                "Mouse tips",
                "Rest the pointer in the centre for a second, and a line under the wheel says what each mouse button does.",
                Kind::Switch(true),
            ),
            set(
                "click",
                "Click",
                "What a left click in the centre does.",
                Kind::List("play_pause", BUTTON_ACTIONS),
            ),
            set(
                "scroll",
                "Mouse wheel",
                "What turning the mouse wheel in the centre does.",
                Kind::List(
                    "volume",
                    &[
                        ("volume", "Volume"),
                        ("track", "Next and previous track"),
                        ("seek", "Move in the track"),
                        ("none", "Nothing"),
                    ],
                ),
            ),
            set(
                "right",
                "Right click",
                "What a right click in the centre does.",
                Kind::List("next", BUTTON_ACTIONS),
            ),
            set(
                "middle",
                "Middle click",
                "What pressing the mouse wheel in the centre does.",
                Kind::List("previous", BUTTON_ACTIONS),
            ),
            set(
                "turn",
                "Turn by hand",
                "Hold the left button on the record and turn it: right goes forward in the track, left goes back.",
                Kind::Switch(true),
            ),
            number(
                "turn_s",
                "One full turn",
                "How far in the track one full turn of the record takes you.",
                30.0,
                num(5.0, 300.0, 10.0, 120.0, 5.0, "s"),
            ),
            number(
                "volume_step",
                "Volume step",
                "How much one notch of the mouse wheel changes the volume.",
                5.0,
                num(1.0, 25.0, 1.0, 20.0, 1.0, "%"),
            ),
            number(
                "keep_paused_min",
                "Keep when paused",
                "How long a paused track stays in the centre. After that it is empty until music plays again.",
                10.0,
                num(0.0, 1440.0, 0.0, 60.0, 1.0, "min"),
            ),
            set(
                "ignore",
                "Hidden players",
                "Programs whose music is never shown. Their names, separated by ;",
                Kind::Text(""),
            ),
        ],
    },
    Plugin {
        id: "calc",
        name: "Calculator",
        desc: "Type a sum in the search field.",
        settings: &[ENABLED, keep_open(true)],
    },
    Plugin {
        id: "launcher",
        name: "Program launcher",
        desc: "Finds programs and the Trash.",
        settings: &[
            ENABLED,
            keep_open(false),
            set(
                "folders",
                "More folders",
                "haven also looks for programs in these folders. Whole paths, separated by ;",
                Kind::Text(""),
            ),
            set(
                "data_dir",
                "Memory folder",
                "Where the launcher keeps what it learned from your choices. Empty means ~/.local/state/haven/launcher.",
                Kind::Text(""),
            ),
        ],
    },
    Plugin {
        id: "demo",
        name: "Demo",
        desc: "Test plugin for plugin authors.",
        settings: &[
            ENABLED,
            keep_open(false),
            set(
                "greeting",
                "Greeting",
                "What the demo plugin says.",
                Kind::Text("Hello from the demo plugin"),
            ),
        ],
    },
];

/// `plugins.dir`.
pub const PLUGIN_DIR: Setting = set(
    "dir",
    "Plugin folder",
    "One more folder with plugins. haven looks there first.",
    Kind::Text(""),
);

/// Keys haven accepts that have no row, each with the reason. A `*` stands for one part.
pub const WITHOUT_ROW: &[(&str, &str)] = &[
    ("version", "the format number of the file, not a setting"),
    ("theme.name", "has no effect yet"),
    ("theme.color.bg_hover", "has no effect yet"),
    ("theme.ring.corner_radius", "has no effect yet"),
    ("theme.ring.submenu_scale", "has no effect yet"),
    ("theme.item.show_quick_key", "no longer used"),
    ("theme.center.show_title", "has no effect yet"),
    (
        "theme.search.max_rows",
        "has no effect yet; search.max_rows is the one in use",
    ),
    ("theme.motion.hover_ms", "no longer used"),
    ("theme.motion.list_in_ms", "has no effect yet"),
    ("menus.*.theme", "the page Look, \"For <menu> only\""),
    (
        "menus.*.slots",
        "the items of a menu: edited on the wheel, not in a row",
    ),
];

/// `true` when rows of this section have no effect on `os`.
pub fn without_effect(section: &str, key: &str, os: Os) -> bool {
    os == Os::Linux
        && (matches!((section, key), ("tuning", "pointer_source" | "raw_scale"))
            || (section == "apps" && !matches!(key, "typing" | "fullscreen")))
}
