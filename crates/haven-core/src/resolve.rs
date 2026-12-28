//! `ResolvedMenu`: the config turned into what the machine uses, built once at load (angles,
//! actions, static views), so `update` only builds dynamic views.

use std::collections::BTreeMap;
use std::sync::Arc;

use haven_api::action::RunAction;
use haven_api::config::{MAX_SUBMENU_DEPTH, Slot};
use haven_api::{
    ActionSpec, AngleSpan, Builtin, Config, Dim, DimKind, FixedPosition, Hotkey, MenuCentre, MenuId,
    MenuView, PluginId, Position, SlotId, SlotView, ThemeConfig, Value,
};

use crate::geom::{
    BAND_APART, BAND_DEPTH, DEFAULT_OUTER_RADIUS, band_spans, cell_reach, slot_at, slot_spans,
};

#[derive(Debug, Clone, PartialEq)]
pub enum ResolvedAction {
    Run(RunAction),
    Open(String),
    Keys(String),
    Text(String),
    Chain(Vec<ResolvedAction>),
    Submenu(Arc<Wheel>),
    Builtin(Builtin, Option<String>),
    Plugin {
        plugin: PluginId,
        action: String,
        params: BTreeMap<String, Value>,
    },
}

impl ResolvedAction {
    /// The action types the elevated-foreground rule refuses (`keys`, `text`).
    pub fn injects(&self) -> bool {
        match self {
            Self::Keys(_) | Self::Text(_) => true,
            Self::Chain(steps) => steps.iter().any(Self::injects),
            _ => false,
        }
    }

    /// A `{selection}` placeholder in a `run` argument.
    pub fn uses_selection_placeholder(&self) -> bool {
        match self {
            Self::Run(r) => r.args.iter().any(|a| a.contains("{selection}")),
            Self::Chain(steps) => steps.iter().any(Self::uses_selection_placeholder),
            _ => false,
        }
    }

    /// Plugin actions used by this action (for dim and refusal checks).
    pub fn plugins(&self) -> Vec<&PluginId> {
        match self {
            Self::Plugin { plugin, .. } => vec![plugin],
            Self::Chain(steps) => steps.iter().flat_map(Self::plugins).collect(),
            _ => Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedSlot {
    pub id: SlotId,
    pub action: Option<ResolvedAction>,
    pub disabled: Option<String>,
    /// Line of the slot in `config.toml`.
    pub line: Option<u32>,
}

impl ResolvedSlot {
    pub fn is_submenu(&self) -> bool {
        matches!(self.action, Some(ResolvedAction::Submenu(_)))
    }

    pub fn plugin(&self) -> Option<PluginId> {
        self.action
            .as_ref()
            .and_then(|a| a.plugins().first().map(|p| (*p).clone()))
    }
}

/// One wheel: the root of a menu or the child of a submenu slot.
#[derive(Debug, Clone, PartialEq)]
pub struct Wheel {
    /// Static view with config-time dim only; plugin state dim is patched on top by the state.
    pub view: Arc<MenuView>,
    pub slots: Vec<ResolvedSlot>,
    pub spans: Vec<AngleSpan>,
    /// Outer radius in logical pixels at wheel scale 1.
    pub outer: f32,
    /// Inner and outer radius of the drawn ring in logical pixels at wheel scale 1 (what the
    /// renderer draws; the launch point is a fraction of the depth between them).
    pub ring: (f32, f32),
    /// How far out the longest cell is drawn, logical pixels at wheel scale 1.
    pub reach: f32,
    /// Set on a semicircle: the same folder as a wheel of its own, for blind mode, where
    /// nothing is drawn and a folder opens as a new wheel.
    pub full: Option<Arc<Wheel>>,
    pub scale: f32,
    pub has_plugin_slots: bool,
}

/// Mixes values into one cache revision (deterministic across runs).
pub fn mix_rev(parts: &[u64]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    parts.hash(&mut h);
    h.finish()
}

impl Wheel {
    /// The slot at `angle` degrees (clockwise from up), per-slot weights and start angle applied.
    pub fn hit(&self, angle: f32) -> Option<usize> {
        slot_at(&self.spans, angle)
    }

    /// Radius in logical pixels including the menu scale.
    pub fn radius(&self) -> f32 {
        self.outer * self.scale
    }

    /// Distance from the wheel centre at which a slot launches, in logical pixels: `launch_at`
    /// of the way from the inner to the outer edge of the ring, at the wheel's size.
    pub fn launch_radius(&self, launch_at: f32) -> f32 {
        let (inner, outer) = self.ring;
        (inner + launch_at.clamp(0.0, 1.0) * (outer - inner)) * self.scale
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedMenu {
    pub id: MenuId,
    pub hotkey: Option<Hotkey>,
    pub wheel: Arc<Wheel>,
    pub position: Position,
    /// What the hole of the top-level wheel shows.
    pub centre: MenuCentre,
    pub fixed: Option<FixedPosition>,
    /// The menu cannot be opened; the reason goes into a toast.
    pub disabled: Option<String>,
}

/// Global theme with the menu theme laid over it, token by token.
pub fn merge_theme(global: &ThemeConfig, menu: &ThemeConfig) -> ThemeConfig {
    fn over(a: &BTreeMap<String, Value>, b: &BTreeMap<String, Value>) -> BTreeMap<String, Value> {
        let mut out = a.clone();
        out.extend(b.iter().map(|(k, v)| (k.clone(), v.clone())));
        out
    }
    ThemeConfig {
        name: menu.name.clone().or_else(|| global.name.clone()),
        color: over(&global.color, &menu.color),
        ring: over(&global.ring, &menu.ring),
        item: over(&global.item, &menu.item),
        center: over(&global.center, &menu.center),
        search: over(&global.search, &menu.search),
        pinned: over(&global.pinned, &menu.pinned),
        font: over(&global.font, &menu.font),
        effect: over(&global.effect, &menu.effect),
        motion: over(&global.motion, &menu.motion),
    }
}

#[derive(Clone, Copy)]
struct WheelParams<'a> {
    id: &'a MenuId,
    theme: &'a ThemeConfig,
    rev: u64,
    scale: f32,
    inner: Option<f32>,
    outer: Option<f32>,
    start_angle: f32,
    sweep: f32,
    /// Identity of the wheel inside its menu (root 0, a child mixes the parent's with the slot
    /// position), so every level has its own cached layers.
    path: u64,
    /// Folders open as semicircles (`tuning.semicircle_folders`).
    semicircle: bool,
    /// This wheel is a semicircle: the direction of its middle and its radii.
    band: Option<(f32, (f32, f32))>,
}

/// Where the cell that opens a folder sits, for the folder's semicircle.
#[derive(Clone, Copy)]
struct Folder {
    /// Position of the cell in its wheel.
    index: usize,
    /// Direction of the middle of the cell, degrees.
    middle: f32,
    /// How far out the cells of its wheel reach.
    reach: f32,
}

fn resolve_action(spec: &ActionSpec, p: &WheelParams<'_>, depth: usize, at: Folder) -> ResolvedAction {
    match spec {
        ActionSpec::Run(r) => ResolvedAction::Run(r.clone()),
        ActionSpec::Open { target } => ResolvedAction::Open(target.clone()),
        ActionSpec::Keys { keys } => ResolvedAction::Keys(keys.clone()),
        ActionSpec::Text { text } => ResolvedAction::Text(text.clone()),
        ActionSpec::Chain { steps } => {
            ResolvedAction::Chain(steps.iter().map(|s| resolve_action(s, p, depth, at)).collect())
        }
        ActionSpec::Submenu { items } => {
            let child = WheelParams {
                start_angle: 0.0,
                sweep: 360.0,
                path: mix_rev(&[p.path, at.index as u64 + 1]),
                semicircle: false,
                band: None,
                ..*p
            };
            let full = build_wheel(items, &child, depth + 1);
            if !p.semicircle {
                return ResolvedAction::Submenu(Arc::new(full));
            }
            let inner = at.reach + BAND_APART;
            let band = WheelParams {
                path: mix_rev(&[p.path, at.index as u64 + 1, u64::from(u32::MAX)]),
                semicircle: true,
                band: Some((at.middle, (inner, inner + BAND_DEPTH))),
                ..child
            };
            let mut wheel = build_wheel(items, &band, depth + 1);
            wheel.full = Some(Arc::new(full));
            ResolvedAction::Submenu(Arc::new(wheel))
        }
        ActionSpec::Builtin { name, scope } => ResolvedAction::Builtin(*name, scope.clone()),
        ActionSpec::Plugin {
            plugin,
            action,
            params,
        } => ResolvedAction::Plugin {
            plugin: PluginId::new(plugin.clone()),
            action: action.clone(),
            params: params.clone(),
        },
    }
}

fn build_wheel(slots: &[Slot], p: &WheelParams<'_>, depth: usize) -> Wheel {
    let weights: Vec<f32> = slots.iter().map(|s| s.weight).collect();
    let spans = match p.band {
        Some((middle, _)) => band_spans(&weights, middle),
        None => slot_spans(&weights, p.start_angle, p.sweep),
    };
    let (inner, outer) = p
        .band
        .map_or((p.inner, p.outer), |(_, (i, o))| (Some(i), Some(o)));
    let ring = p.theme.ring_radii(inner, outer);
    let reach = cell_reach(ring, slots.iter().map(|s| s.height));
    let mut resolved = Vec::with_capacity(slots.len());
    let mut views = Vec::with_capacity(slots.len());
    let mut has_plugin_slots = false;
    for (index, (slot, span)) in slots.iter().zip(&spans).enumerate() {
        let mut disabled = slot.disabled.clone();
        let folder = Folder {
            index,
            middle: f32::midpoint(span.start, span.end),
            reach,
        };
        let mut action = slot.action.as_ref().map(|a| resolve_action(a, p, depth, folder));
        if matches!(action, Some(ResolvedAction::Submenu(_))) && depth >= MAX_SUBMENU_DEPTH {
            action = None;
            disabled.get_or_insert_with(|| "menus nest at most 3 levels".to_owned());
        }
        if action.is_none() && disabled.is_none() {
            disabled = Some("no action for this system".to_owned());
        }
        has_plugin_slots |= action.as_ref().is_some_and(|a| !a.plugins().is_empty());
        views.push(SlotView {
            id: SlotId::new(slot.id.clone()),
            label: slot.display_label().to_owned(),
            icon: slot.icon.clone(),
            color: slot.color.clone(),
            span: *span,
            height: slot.height,
            dim: disabled.clone().map(|text| Dim {
                kind: DimKind::Disabled,
                text,
            }),
            has_children: matches!(action, Some(ResolvedAction::Submenu(_))),
        });
        resolved.push(ResolvedSlot {
            id: SlotId::new(slot.id.clone()),
            action,
            disabled,
            line: slot.line,
        });
    }
    Wheel {
        view: Arc::new(MenuView {
            id: p.id.clone(),
            theme_rev: p.rev,
            // high half: which wheel (level) of the menu; low half: revision of its look
            slot_rev: mix_rev(&[p.path]) << 32,
            theme: p.theme.clone(),
            scale: p.scale,
            inner,
            outer,
            slots: views,
            dim: None,
            player: false,
            band: p.band.is_some(),
        }),
        slots: resolved,
        spans,
        outer: outer.unwrap_or(DEFAULT_OUTER_RADIUS),
        ring,
        reach,
        full: None,
        scale: p.scale,
        has_plugin_slots,
    }
}

/// Resolves every menu of `config`. `rev` identifies this load in the view caches.
pub fn resolve_config(config: &Config, rev: u64) -> (BTreeMap<MenuId, ResolvedMenu>, Vec<String>) {
    let mut menus = BTreeMap::new();
    let mut problems = Vec::new();
    for (key, menu) in &config.menus {
        let id = MenuId::new(key.clone());
        let theme = merge_theme(&config.theme, &menu.theme);
        let params = WheelParams {
            id: &id,
            theme: &theme,
            rev,
            scale: if menu.scale.is_finite() && menu.scale > 0.0 {
                menu.scale
            } else {
                1.0
            },
            inner: menu.inner,
            outer: menu.outer,
            start_angle: menu.start_angle,
            sweep: menu.sweep,
            path: 0,
            semicircle: config.tuning.semicircle_folders,
            band: None,
        };
        let mut wheel = build_wheel(&menu.slots, &params, 1);
        Arc::make_mut(&mut wheel.view).player = menu.centre == MenuCentre::Music;
        let hotkey = match menu.hotkey.as_deref().map(str::parse::<Hotkey>) {
            Some(Ok(h)) => Some(h),
            Some(Err(e)) => {
                problems.push(format!("menu `{key}`: {e}"));
                None
            }
            None => None,
        };
        menus.insert(
            id.clone(),
            ResolvedMenu {
                id,
                hotkey,
                wheel: Arc::new(wheel),
                position: menu.position,
                centre: menu.centre,
                fixed: menu.fixed,
                disabled: menu.disabled.clone(),
            },
        );
    }
    (menus, problems)
}
