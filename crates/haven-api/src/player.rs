//! The music player in the centre of the wheel, as the renderer sees it (`DynView::player`).

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::time::Stamp;

/// Cover of a track.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlayerImage {
    /// Path of an image file.
    File(String),
    /// Base64 of an encoded image.
    Base64(String),
}

/// The part of the player that stays while one track plays (shared, cheap to clone).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlayerTrack {
    pub id: String,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub image: Option<PlayerImage>,
}

/// `[plugins.music] look`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RecordLook {
    #[default]
    Record,
    Cover,
}

/// The look settings of `[plugins.music]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlayerLook {
    pub look: RecordLook,
    pub spin: bool,
    pub progress: bool,
    pub title: bool,
    pub hints: bool,
}

impl Default for PlayerLook {
    fn default() -> Self {
        Self {
            look: RecordLook::Record,
            spin: true,
            progress: true,
            title: true,
            hints: true,
        }
    }
}

/// What the release of the turning button will do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnAim {
    /// Go to this position of the track, milliseconds.
    Seek(u64),
    Next,
    Previous,
}

/// The record is being turned by hand.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PlayerTurn {
    /// Accumulated angle since the press, degrees, clockwise (forward) positive.
    pub angle: f32,
    pub aim: TurnAim,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlayerView {
    pub track: Arc<PlayerTrack>,
    pub playing: bool,
    /// `None` when the length is unknown (a live stream).
    pub length_ms: Option<u64>,
    /// Position at `at`; see [`PlayerView::position_at`].
    pub position_ms: u64,
    pub at: Stamp,
    /// Playback speed, 1 = normal.
    pub rate: f32,
    /// 0 to 1.
    pub volume: Option<f32>,
    /// What the mouse buttons do, as the plugin words it.
    pub hint: Option<String>,
    /// The virtual pointer is in the hole of the wheel.
    pub in_hole: bool,
    pub turn: Option<PlayerTurn>,
    /// Turning the record by hand can seek: the setting, the track and its length allow it.
    pub can_turn: bool,
    pub look: PlayerLook,
}

impl PlayerView {
    /// The position to show at `now`: it runs on while playing and stops at the length.
    pub fn position_at(&self, now: Stamp) -> u64 {
        let ran = if self.playing {
            (now.since(self.at) as f64 * f64::from(self.rate)) as u64
        } else {
            0
        };
        let position = self.position_ms.saturating_add(ran);
        self.length_ms.map_or(position, |length| position.min(length))
    }
}
