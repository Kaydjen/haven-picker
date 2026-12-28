//! The music player in the centre of the wheel: when its plugin runs, what the plugin said to
//! show, and what the mouse does to the record. The plugin draws nothing and the core knows no
//! music service: it shows what `ui.update` said and sends `ui.input` back.

use std::sync::Arc;

use haven_api::{
    HubMouse, LogLevel, MUSIC_PLUGIN, MenuCentre, PlayerImage, PlayerLook, PlayerTrack,
    PlayerTurn, PlayerView, PluginId, Point, RecordLook, RequestId, Stamp, TurnAim, Value, Vector,
};
use haven_protocol::{ImageRef, UiContent};

use crate::menu::{CloseReason, Kind};
use crate::msg::{Effect, HubCommand, PluginCall, PluginEffectPlaceholder};
use crate::plugins::{InFlight, PluginState};
use crate::state::{MenuMode, State, TimerKind};

/// A press that turned less than this round the centre is a click.
const CLICK_DEG: f32 = 8.0;
/// Pointer movement nearer to the centre than this does not turn the record (logical px).
const MIN_TURN_RADIUS: f32 = 8.0;
/// A press that stayed this near to where it began is a click, whatever its angle: close to the
/// centre a trembling hand makes large angles (logical px).
const MIN_TURN_TRAVEL: f32 = 4.0;
/// Turning further than this past the end or the start of the track changes the track.
const SKIP_DEG: f32 = 60.0;
/// The least time between two contents shown; what comes faster is merged, the newest wins.
const HUB_GAP_MS: u64 = 50;
const DEFAULT_TURN_S: f32 = 30.0;
const MAX_TRACK_CHARS: usize = 256;
const MAX_TEXT_CHARS: usize = 200;
const MAX_PATH_BYTES: usize = 1024;
const MAX_IMAGE_BYTES: usize = 512 * 1024;
/// Upper bound of a position or length (a year).
const MAX_MS: f64 = 3.2e10;
const MAX_RATE: f32 = 16.0;

/// What the plugin said to show, checked.
#[derive(Debug)]
struct Shown {
    /// `in_hole`, `turn` and `look` are filled in for each frame.
    view: PlayerView,
    can_seek: bool,
}

/// Content waiting for its turn; `None` inside = "nothing to show".
#[derive(Debug)]
struct Pending(Option<Shown>);

#[derive(Debug)]
pub(crate) struct Player {
    /// Some usable menu has `centre = "music"` and the plugin is not turned off.
    pub(crate) wanted: bool,
    content: Option<Shown>,
    /// Content that came too soon after the last one.
    pending: Option<Pending>,
    applied_at: Option<Stamp>,
    /// Counts menu openings: an answer may close only the opening its input came from.
    pub(crate) opening: u64,
    /// The plugin was told the centre is in view.
    told_visible: bool,
    /// A bad update was logged (once for each run of the plugin).
    warned: bool,
    look: PlayerLook,
    /// `[plugins.music] turn`.
    turn: bool,
    /// Seconds of the track for one full turn.
    turn_s: f32,
}

impl Default for Player {
    fn default() -> Self {
        Self {
            wanted: false,
            content: None,
            pending: None,
            applied_at: None,
            opening: 0,
            told_visible: false,
            warned: false,
            look: PlayerLook::default(),
            turn: true,
            turn_s: DEFAULT_TURN_S,
        }
    }
}

impl Player {
    /// Turning can seek: the setting, the track and its length allow it.
    fn turnable(&self, shown: &Shown) -> bool {
        self.turn && shown.can_seek && shown.view.length_ms.is_some()
    }
}

/// The left button held on the record.
#[derive(Debug)]
pub(crate) struct Press {
    track: String,
    /// Turning can seek: the setting, the track and its length allow it.
    turnable: bool,
    /// Position and length of the track at the press.
    base_ms: u64,
    length_ms: u64,
    /// Where the pointer was at the press.
    from: Point,
    /// It has been further than `MIN_TURN_TRAVEL` from there.
    travelled: bool,
    /// Angle of the last movement far enough from the centre.
    last_angle: Option<f32>,
    /// Accumulated degrees, clockwise positive.
    total: f32,
    /// It went past `CLICK_DEG` once: not a click any more.
    turned: bool,
}

fn music_id() -> PluginId {
    PluginId::new(MUSIC_PLUGIN)
}

impl State {
    // ---- the plugin ----

    /// Starts or stops the plugin after the menus, the settings or the installed plugins
    /// changed.
    pub(crate) fn sync_music_plugin(&mut self) {
        let id = music_id();
        let wanted = !self.config_disabled(&id)
            && self
                .menus
                .values()
                .any(|m| m.centre == MenuCentre::Music && m.disabled.is_none());
        let was = std::mem::replace(&mut self.player.wanted, wanted);
        if wanted {
            self.ensure_started(&id);
        } else if was && !self.config_disabled(&id) {
            self.stop_plugin(&id, "is not needed any more");
        }
    }

    /// Reads the look and turn settings of `[plugins.music]`.
    pub(crate) fn read_music_settings(&mut self) {
        let entry = self.config.plugins.entries.get(MUSIC_PLUGIN);
        let mut wrong = Vec::new();
        let get = |key: &'static str| entry.and_then(|e| e.settings.get(key).cloned());
        let mut flag = |value: Option<Value>, key: &str| match value {
            Some(Value::Bool(b)) => b,
            Some(_) => {
                wrong.push(format!("plugins.music.{key} must be true or false"));
                true
            }
            None => true,
        };
        let spin = flag(get("spin"), "spin");
        let progress = flag(get("progress"), "progress");
        let title = flag(get("title"), "title");
        let hints = flag(get("hints"), "hints");
        let turn = flag(get("turn"), "turn");
        let look = match get("look") {
            None => RecordLook::Record,
            Some(v) => match v.as_str() {
                Some("record") => RecordLook::Record,
                Some("cover") => RecordLook::Cover,
                _ => {
                    wrong.push("plugins.music.look must be \"record\" or \"cover\"".to_owned());
                    RecordLook::Record
                }
            },
        };
        let turn_s = match get("turn_s") {
            None => DEFAULT_TURN_S,
            Some(v) => match v.as_f64() {
                Some(s) if (5.0..=300.0).contains(&s) => s as f32,
                _ => {
                    wrong.push("plugins.music.turn_s must be a number from 5 to 300".to_owned());
                    DEFAULT_TURN_S
                }
            },
        };
        self.player.look = PlayerLook {
            look,
            spin,
            progress,
            title,
            hints,
        };
        self.player.turn = turn;
        self.player.turn_s = turn_s;
        for message in wrong {
            self.log(LogLevel::Warn, "config", message);
        }
    }

    fn music_ready(&self) -> bool {
        self.player.wanted && self.plugin_state(&music_id()) == Some(PluginState::Ready)
    }

    // ---- content ----

    pub(crate) fn hub_update(&mut self, id: &PluginId, at: Stamp, content: UiContent) {
        if id.as_str() != MUSIC_PLUGIN || !self.music_ready() {
            return;
        }
        let (shown, problem) = check_content(content, at);
        if let Some(problem) = problem {
            if !self.player.warned {
                self.player.warned = true;
                self.log(LogLevel::Warn, "plugin", format!("{id}: ui.update: {problem}"));
            }
            // A refused update changes nothing.
            if shown.is_none() {
                return;
            }
        }
        let waiting = self.player.pending.is_some();
        self.player.pending = Some(Pending(shown));
        let since = self.player.applied_at.map(|t| at.since(t));
        match since {
            Some(ms) if ms < HUB_GAP_MS => {
                if !waiting {
                    self.set_timer(TimerKind::HubUpdate, (HUB_GAP_MS - ms) as u32);
                }
            }
            _ => self.apply_hub(at),
        }
    }

    /// Takes the waiting content into use.
    pub(crate) fn apply_hub(&mut self, at: Stamp) {
        self.cancel_timer(&TimerKind::HubUpdate);
        let Some(Pending(mut next)) = self.player.pending.take() else {
            return;
        };
        self.player.applied_at = Some(at);
        // The same track keeps its shared part: the renderer can tell by the pointer.
        if let (Some(new), Some(old)) = (next.as_mut(), self.player.content.as_ref())
            && new.view.track == old.view.track
        {
            new.view.track = old.view.track.clone();
        }
        self.player.content = next;
        let Some(press) = self.m.press.as_mut() else {
            return;
        };
        match &self.player.content {
            Some(shown) if shown.view.track.id == press.track => {
                press.turnable &= shown.can_seek && shown.view.length_ms.is_some();
            }
            // Another track or none under the hand: the turn is dropped.
            _ => self.drop_press(),
        }
    }

    pub(crate) fn hub_close(&mut self, id: &PluginId, req: RequestId) {
        let Some(sup) = self.plugins.map.get_mut(id) else {
            return;
        };
        let Some(&InFlight::Hub(opening)) = sup.inflight.get(&req) else {
            return;
        };
        sup.inflight.remove(&req);
        self.cancel_timer(&TimerKind::RequestDeadline(req));
        self.cancel_timer(&TimerKind::RequestGrace(req));
        if opening == self.player.opening
            && !matches!(self.m.mode, MenuMode::Closed | MenuMode::Closing)
        {
            self.cancel_menu(CloseReason::Player);
        }
    }

    // ---- the centre ----

    /// The wheel on screen can have a player: a music menu at its top level, or with folders
    /// open as semicircles around it.
    fn player_place(&self) -> bool {
        matches!(self.m.mode, MenuMode::Hold | MenuMode::Sticky)
            && self.m.kind == Kind::Wheel
            && self.m.music
            && self.m.levels.iter().skip(1).all(|l| l.wheel.view.band)
            && !self.m.blind
    }

    /// The record is on screen.
    fn player_seen(&self) -> bool {
        self.player_place() && self.music_ready() && self.player.content.is_some()
    }

    /// The record is on screen and takes the mouse. Not while the hotkey is held: there,
    /// letting go in the centre closes the menu.
    pub(crate) fn player_shown(&self) -> bool {
        // Around it an open folder is seen only: the hand is out in the semicircle.
        self.m.mode == MenuMode::Sticky && self.m.levels.len() == 1 && self.player_seen()
    }

    /// Physical px of one logical px of the open wheel.
    fn wheel_px(&self) -> f32 {
        self.m.levels.last().map_or(1.0, |l| l.wheel.scale) * self.m.dpi
    }

    pub(crate) fn pointer_in_hole(&self) -> bool {
        let Some(level) = self.m.levels.last() else {
            return false;
        };
        (self.m.p - level.origin).len() < level.wheel.ring.0 * self.wheel_px()
    }

    /// The mouse acts on the record: in the hole, or not back in it since a turn.
    pub(crate) fn on_record(&self) -> bool {
        self.m.let_go || self.m.astray || self.pointer_in_hole()
    }

    /// The pointer, no further out than the rim of the wheel.
    fn within_rim(&self) -> Point {
        let Some(level) = self.m.levels.last() else {
            return self.m.p;
        };
        let v = self.m.p - level.origin;
        let rim = level.wheel.ring.1 * self.wheel_px();
        if v.len() <= rim {
            return self.m.p;
        }
        let k = rim / v.len();
        level.origin + Vector::new(v.dx * k, v.dy * k)
    }

    /// Where the pointer's dot is drawn: a hand that turns the record in a wide circle does not
    /// take it out of sight.
    pub(crate) fn dot(&self) -> Point {
        if self.m.press.is_some() || self.m.let_go || self.m.astray {
            self.within_rim()
        } else {
            self.m.p
        }
    }

    /// The button is up: the dot stays with the hand. Outside the hole nothing starts by it.
    fn hand_off(&mut self, at: Stamp) {
        self.m.p = self.within_rim();
        self.m.hot = None;
        self.m.astray = !self.pointer_in_hole();
        self.m.settle_until = at.plus_ms(u64::from(self.config.tuning.settle_ms));
    }

    /// The pointer moved after a turn, before it was back in the hole.
    pub(crate) fn stray(&mut self, at: Stamp) {
        self.m.p = self.within_rim();
        self.m.hot = None;
        if !self.m.let_go && self.pointer_in_hole() {
            self.m.astray = false;
            self.m.settle_until = at.plus_ms(u64::from(self.config.tuning.settle_ms));
        }
    }

    pub(crate) fn player_view(&self) -> Option<PlayerView> {
        if !self.player_seen() {
            return None;
        }
        let in_use = self.player_shown();
        let shown = self.player.content.as_ref()?;
        let mut view = shown.view.clone();
        view.can_turn = in_use && self.player.turnable(shown);
        view.look = self.player.look;
        view.in_hole = in_use && self.on_record();
        view.turn = self
            .m
            .press
            .as_ref()
            .filter(|p| p.turned && p.turnable)
            .map(|p| PlayerTurn {
                angle: p.total,
                aim: self.turn_aim(p),
            });
        Some(view)
    }

    /// After every message: drops what has no place any more and tells the plugin whether the
    /// centre is in view.
    pub(crate) fn sync_player(&mut self) {
        let ready = self.music_ready();
        if !ready {
            self.cancel_timer(&TimerKind::HubUpdate);
            self.player.content = None;
            self.player.pending = None;
            self.player.applied_at = None;
            self.player.warned = false;
        }
        if self.m.press.is_some() && !self.player_shown() {
            self.drop_press();
        }
        let visible = ready && self.player_place();
        if visible != self.player.told_visible {
            self.player.told_visible = visible;
            // A plugin that is not ready has nothing to be told.
            if ready {
                let req = self.new_req();
                self.emit(Effect::Plugin(PluginEffectPlaceholder::Call {
                    plugin: music_id(),
                    req,
                    call: PluginCall::HubShown(visible),
                    target: None,
                }));
            }
        }
    }

    // ---- the mouse ----

    pub(crate) fn on_hub_mouse(&mut self, input: HubMouse, at: Stamp) {
        if self.m.mode == MenuMode::Closed {
            return;
        }
        self.m.last_input = at;
        // The end of a dropped press, or a new one when that end got lost.
        if matches!(input, HubMouse::LeftDown | HubMouse::LeftUp)
            && std::mem::take(&mut self.m.let_go)
        {
            self.hand_off(at);
        }
        // A button acts on the newest content.
        if matches!(input, HubMouse::LeftDown | HubMouse::LeftUp) {
            self.apply_hub(at);
        }
        if input == HubMouse::RightDown && self.m.mode == MenuMode::Sticky && self.band_open() {
            if at >= self.m.settle_until {
                self.pop_level(at);
            }
            return;
        }
        let in_hole = self.player_shown() && self.on_record();
        match input {
            HubMouse::LeftDown if in_hole => self.start_press(at),
            // Without a player, or outside the hole: as a click always did.
            HubMouse::LeftDown => self.on_mouse_click(),
            HubMouse::LeftUp => self.end_press(at),
            HubMouse::RightDown if in_hole => self.send_hub(HubCommand::Right),
            HubMouse::MiddleDown if in_hole => self.send_hub(HubCommand::Middle),
            HubMouse::Wheel { notches } if in_hole && notches.is_finite() && notches != 0.0 => {
                self.send_hub(HubCommand::Wheel { notches });
            }
            HubMouse::RightDown | HubMouse::MiddleDown | HubMouse::Wheel { .. } => {}
        }
    }

    /// A plain click with the pointer in the hole of a shown player: it came before the platform
    /// heard that the mouse is the player's, so no release follows.
    pub(crate) fn click_player(&mut self) -> bool {
        if !self.player_shown() || !self.on_record() {
            return false;
        }
        self.m.last_input = self.now;
        self.send_hub(HubCommand::Click);
        true
    }

    fn start_press(&mut self, at: Stamp) {
        let Some(shown) = &self.player.content else {
            return;
        };
        let length = shown.view.length_ms;
        self.m.press = Some(Press {
            track: shown.view.track.id.clone(),
            turnable: self.player.turnable(shown),
            base_ms: shown.view.position_at(at),
            length_ms: length.unwrap_or(0),
            from: self.m.p,
            travelled: false,
            last_angle: None,
            total: 0.0,
            turned: false,
        });
        self.m.hot = None;
        self.m.latch = false;
        self.turn_moved();
    }

    /// The pointer moved with the button held on the record.
    pub(crate) fn turn_moved(&mut self) {
        let Some(level) = self.m.levels.last() else {
            return;
        };
        let v = self.m.p - level.origin;
        let px = self.wheel_px();
        if v.len() > self.config.tuning.move_threshold * self.m.dpi {
            self.m.moved = true;
        }
        let p = self.m.p;
        let Some(press) = self.m.press.as_mut() else {
            return;
        };
        press.travelled |= (p - press.from).len() >= MIN_TURN_TRAVEL * px;
        if v.len() < MIN_TURN_RADIUS * px {
            press.last_angle = None;
            return;
        }
        let angle = v.angle_deg();
        if let Some(last) = press.last_angle {
            // The short way round, across the top of the circle too.
            let mut step = (angle - last).rem_euclid(360.0);
            if step > 180.0 {
                step -= 360.0;
            }
            press.total += step;
            press.turned |= press.travelled && press.total.abs() >= CLICK_DEG;
        }
        press.last_angle = Some(angle);
    }

    fn turn_aim(&self, press: &Press) -> TurnAim {
        let turn_ms = f64::from(self.player.turn_s) * 1000.0;
        let target = press.base_ms as f64 + f64::from(press.total) / 360.0 * turn_ms;
        let length = press.length_ms as f64;
        let skip = f64::from(SKIP_DEG) / 360.0 * turn_ms;
        if target - length > skip {
            TurnAim::Next
        } else if -target > skip {
            TurnAim::Previous
        } else {
            TurnAim::Seek(target.clamp(0.0, length).round() as u64)
        }
    }

    fn end_press(&mut self, at: Stamp) {
        let Some(press) = self.m.press.take() else {
            return;
        };
        let command = if !press.turned {
            Some(HubCommand::Click)
        } else if press.turnable {
            Some(match self.turn_aim(&press) {
                TurnAim::Seek(position_ms) => HubCommand::Seek {
                    track: press.track,
                    position_ms,
                },
                TurnAim::Next => HubCommand::Next,
                TurnAim::Previous => HubCommand::Previous,
            })
        } else {
            None
        };
        self.hand_off(at);
        // The line stays where the hand left it until the plugin says where the track is.
        if let Some(HubCommand::Seek { position_ms, .. }) = &command
            && let Some(shown) = self.player.content.as_mut()
        {
            shown.view.position_ms = *position_ms;
            shown.view.at = at;
        }
        if let Some(command) = command {
            self.send_hub(command);
        }
    }

    /// Lets go of the record without a command.
    pub(crate) fn drop_press(&mut self) {
        if self.m.press.take().is_some() {
            self.m.let_go = true;
            self.m.hot = None;
        }
    }

    /// Sent without waiting; never queued for a plugin that is not ready.
    fn send_hub(&mut self, input: HubCommand) {
        if !self.music_ready() {
            return;
        }
        let req = self.new_req();
        self.send_call(&music_id(), req, PluginCall::HubInput { input });
    }
}

fn text(value: Option<String>) -> Option<String> {
    value
        .map(|t| {
            t.chars()
                .take(MAX_TEXT_CHARS)
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect::<String>()
        })
        .filter(|t| !t.trim().is_empty())
}

fn millis(value: Option<f64>) -> Option<u64> {
    value
        .filter(|v| v.is_finite() && *v >= 0.0)
        .map(|v| v.min(MAX_MS).round() as u64)
}

/// Checks a `ui.update` of the centre. `(None, None)` = nothing to show; `(None, Some)` = the
/// update is refused; `(Some, Some)` = taken without the part named.
fn check_content(c: UiContent, at: Stamp) -> (Option<Shown>, Option<&'static str>) {
    let Some(id) = c.track.filter(|t| !t.is_empty()) else {
        return (None, None);
    };
    if id.chars().count() > MAX_TRACK_CHARS {
        return (None, Some("the track id is too long"));
    }
    let mut problem = None;
    let image = c.image.and_then(|image| match image {
        ImageRef::File(path) if path.len() <= MAX_PATH_BYTES => Some(PlayerImage::File(path)),
        ImageRef::Bytes(data) if data.len() <= MAX_IMAGE_BYTES => Some(PlayerImage::Base64(data)),
        ImageRef::File(_) | ImageRef::Bytes(_) => {
            problem = Some("the image is too large and was left out");
            None
        }
    });
    let length_ms = millis(c.length_ms).filter(|l| *l > 0);
    let position = millis(c.position_ms).unwrap_or(0);
    let view = PlayerView {
        track: Arc::new(PlayerTrack {
            id,
            title: text(c.title),
            artist: text(c.subtitle),
            image,
        }),
        playing: c.state.as_deref() == Some("playing"),
        length_ms,
        position_ms: length_ms.map_or(position, |l| position.min(l)),
        at,
        rate: c
            .rate
            .filter(|r| r.is_finite() && *r >= 0.0)
            .map_or(1.0, |r| r.min(MAX_RATE)),
        volume: c.volume.filter(|v| v.is_finite()).map(|v| v.clamp(0.0, 1.0)),
        hint: text(c.hint),
        in_hole: false,
        turn: None,
        can_turn: false,
        look: PlayerLook::default(),
    };
    let shown = Shown {
        view,
        can_seek: c.can_seek.unwrap_or(false),
    };
    (Some(shown), problem)
}
