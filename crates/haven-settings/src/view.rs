//! What the window shows at one moment, as plain data.

/// The pages of the sidebar.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Page {
    #[default]
    Behaviour,
    Look,
    Search,
    Programs,
    Plugins,
    General,
    Changed,
    Config,
    /// One menu of the file: its wheel, items and settings.
    Menu,
}

impl Page {
    pub const ALL: [Self; 9] = [
        Self::Behaviour,
        Self::Look,
        Self::Search,
        Self::Programs,
        Self::Plugins,
        Self::General,
        Self::Changed,
        Self::Config,
        Self::Menu,
    ];

    /// The word used on the command line.
    pub fn name(self) -> &'static str {
        match self {
            Self::Behaviour => "behaviour",
            Self::Look => "look",
            Self::Search => "search",
            Self::Programs => "programs",
            Self::Plugins => "plugins",
            Self::General => "general",
            Self::Changed => "changed",
            Self::Config => "config",
            Self::Menu => "menu",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.name() == name)
    }
}

/// What one entry of a page is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ItemKind {
    /// A heading.
    #[default]
    Heading,
    /// A line of a card, with its control.
    Row,
    /// Dimmed text.
    Note,
    /// Folds the Windows settings away.
    Fold,
    /// The name of a program with its remove button.
    App,
    /// The name of a plugin with its state.
    Plugin,
    /// One button on its own.
    Button,
    /// The programs that are open and a field for another.
    AddApp,
    /// The badge of the toolkit the window is made with; its licence asks for it.
    AboutSlint,
}

impl ItemKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Heading => "heading",
            Self::Row => "row",
            Self::Note => "note",
            Self::Fold => "fold",
            Self::App => "app",
            Self::Plugin => "plugin",
            Self::Button => "button",
            Self::AddApp => "addapp",
            Self::AboutSlint => "aboutslint",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Control {
    #[default]
    None,
    Number,
    Switch,
    Choice,
    List,
    Colour,
    Text,
    Easing,
    Order,
    Place,
    /// A button; `value` is its text.
    Action,
    /// A button that copies `value2`.
    Copy,
    /// One of `options`, or a program typed by its name.
    Program,
    /// A field as wide as the row; `value2` is its placeholder.
    Line,
    /// The pictures of haven; `value2` is the file, if it is one.
    Icons,
    /// One step of several: `value` is its kind, `value2` what it is about, `unit` names the
    /// kind in commands, `on` whether it can be removed.
    Step,
    /// Buttons side by side, `options` as `(command, words)`; `value` and `value2` name the
    /// ones that cannot be pressed.
    Bar,
    /// The hotkey recorder; `value2` is `rec` while it listens and `type` with the field open.
    Hotkey,
}

impl Control {
    pub fn name(&self) -> &'static str {
        match self {
            Self::None => "",
            Self::Number => "num",
            Self::Switch => "bool",
            Self::Choice => "seg",
            Self::List => "sel",
            Self::Colour => "col",
            Self::Text => "text",
            Self::Easing => "ease",
            Self::Order => "order",
            Self::Place => "xy",
            Self::Action => "button",
            Self::Copy => "copy",
            Self::Program => "program",
            Self::Line => "line",
            Self::Icons => "icons",
            Self::Step => "step",
            Self::Bar => "bar",
            Self::Hotkey => "hot",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Item {
    pub kind: ItemKind,
    /// Names the row or the button in commands.
    pub id: String,
    pub control: Control,
    pub label: String,
    /// The full words: for a row they show when the pointer rests on it.
    pub desc: String,
    /// The page a row comes from, in lists that gather rows.
    pub group: String,
    /// Text of "Back to …"; empty while the setting is as haven has it.
    pub back: String,
    /// The text of a field, or the chosen option.
    pub value: String,
    /// The second number of a place.
    pub value2: String,
    pub on: bool,
    pub number: f64,
    pub lo: f64,
    pub hi: f64,
    pub step: f64,
    pub unit: String,
    /// `(value, words)`.
    pub options: Vec<(String, String)>,
    /// The colour of the swatch, `0xAARRGGBB`.
    pub colour: u32,
    pub error: String,
    pub hit: bool,
    /// The row can be shown in config.toml.
    pub in_file: bool,
    /// First and last line of its card.
    pub first: bool,
    pub last: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Banner {
    pub text: String,
    /// Amber instead of red.
    pub soft: bool,
    /// Text of its button and the command it sends; both empty without one.
    pub button: String,
    pub command: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Line {
    pub number: usize,
    /// The line in three parts: key, `=` with its spaces, the rest.
    pub key: String,
    pub middle: String,
    pub rest: String,
    /// `comment`, `header`, `string`, `plain`.
    pub class: &'static str,
    pub marked: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reference {
    pub id: String,
    pub code: String,
    pub about: String,
    pub in_file: bool,
    /// An "Add line" button.
    pub can_add: bool,
    pub marked: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewKind {
    /// The wheel with the safe zone and the start line; follows the pointer.
    Try,
    Wheel,
    Field,
    Pinned,
    /// The wheel of a menu page, which is edited by clicking it.
    Edit,
    /// The wheel in its own small window; follows the pointer.
    Float,
}

/// What a menu page has above its wheel.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MenuHead {
    /// The way back out of a smaller wheel; empty in the menu's own wheel.
    pub up: String,
    /// The item whose smaller wheel is shown.
    pub here: String,
    pub can_add: bool,
    /// The centre and the menu's settings are shown.
    pub centre: bool,
    /// What a click under the pointer opens; empty when it opens nothing.
    pub under: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct View {
    pub page: Page,
    pub title: String,
    /// Dimmed line under the title.
    pub intro: String,
    pub searching: bool,
    /// What the search box and the filter of config.toml hold.
    pub search: String,
    pub filter: String,
    pub items: Vec<Item>,
    pub banners: Vec<Banner>,
    /// Nothing can be changed (the file has a mistake).
    pub locked: bool,
    pub changed: usize,
    pub broken: bool,
    /// Whether the buttons "Undo" and "Redo" have something to do.
    pub can_undo: bool,
    pub can_redo: bool,
    pub status: String,
    pub status_bad: bool,
    /// Said under the status while haven is not running.
    pub quiet: String,
    pub tabs: Vec<String>,
    pub tab: usize,
    /// Menus of "For" on the page Look; `scope` 0 is all menus.
    pub scopes: Vec<String>,
    pub scope: usize,
    pub preview: Option<PreviewKind>,
    pub preview_text: String,
    /// The wheel stands in its own small window.
    pub floating: bool,
    pub reset_all: bool,
    pub folder: String,
    pub lines: Vec<Line>,
    pub file_text: String,
    pub refs: Vec<Reference>,
    /// Line of the file to bring into view, counted from 1; 0 for none.
    pub marked_line: usize,
    /// The menus of the file, for the sidebar.
    pub menus: Vec<String>,
    /// The menu whose page is shown.
    pub menu: String,
    pub editor: Option<MenuHead>,
    /// A recorder listens.
    pub recording: bool,
}
