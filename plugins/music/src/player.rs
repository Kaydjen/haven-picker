//! What a backend says about one player, and what it can be asked to do.

use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::time::Instant;

/// Longest title, artist or name kept.
const MAX_TEXT_CHARS: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Status {
    Playing,
    Paused,
    #[default]
    Stopped,
}

/// Where the picture of a track comes from, as the player gave it.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum Art {
    #[default]
    None,
    /// `file:`, `http:`, `https:` or `data:`.
    Url(Arc<str>),
    /// The encoded image itself.
    Bytes(Arc<[u8]>),
}

/// The whole state of a player at `at`. Texts are already clean (see [`clean`]).
#[derive(Debug, Clone)]
pub struct Snapshot {
    /// The names the player is known by, in lower case (for `ignore`).
    pub names: Vec<String>,
    pub status: Status,
    /// Tells the tracks of this player apart. Empty: there is no track.
    pub track: String,
    /// The player's own id of the track, when it can be named in a command.
    pub track_ref: Option<String>,
    pub title: String,
    pub artist: String,
    pub art: Art,
    pub length_ms: Option<u64>,
    pub position_ms: u64,
    pub at: Instant,
    pub rate: f64,
    pub can_seek: bool,
    pub can_next: bool,
    pub can_previous: bool,
    pub can_raise: bool,
    /// 0 to 1 (some players go higher); `None`: the volume cannot be changed.
    pub volume: Option<f64>,
}

impl Default for Snapshot {
    fn default() -> Self {
        Self {
            names: Vec::new(),
            status: Status::Stopped,
            track: String::new(),
            track_ref: None,
            title: String::new(),
            artist: String::new(),
            art: Art::None,
            length_ms: None,
            position_ms: 0,
            at: Instant::now(),
            rate: 1.0,
            can_seek: false,
            can_next: true,
            can_previous: true,
            can_raise: false,
            volume: None,
        }
    }
}

impl Snapshot {
    /// The position at `now`, counted on from the last one while the track plays.
    pub fn position_at(&self, now: Instant) -> u64 {
        let mut ms = self.position_ms;
        if self.status == Status::Playing {
            let passed = now.saturating_duration_since(self.at).as_secs_f64();
            ms = ms.saturating_add((passed * self.rate.max(0.0) * 1000.0) as u64);
        }
        self.length_ms.map_or(ms, |l| ms.min(l))
    }
}

/// Something asked of a player. Sent without waiting.
#[derive(Debug)]
pub enum Command {
    /// Read everything again, the position too.
    Refresh,
    PlayPause,
    Next,
    Previous,
    SeekTo { position_ms: u64, track_ref: Option<String> },
    SeekBy(i64),
    /// 0 to 1.
    Volume(f64),
    /// Bring the player to the front; the answer says whether it worked.
    Raise(Sender<bool>),
}

/// The side that talks to the players. A command for a player that is gone is dropped.
pub trait Backend: Send {
    fn send(&self, player: &str, command: Command);
}

/// A text from a player made safe to show: no control characters (nor the invisible ones that
/// turn the reading direction), no more than 200 characters.
pub fn clean(text: &str) -> String {
    let out: String = text
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .filter(|c| {
            !c.is_control()
                && !matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}'
                    | '\u{2066}'..='\u{2069}' | '\u{feff}')
        })
        .take(MAX_TEXT_CHARS * 2)
        .collect();
    out.trim().chars().take(MAX_TEXT_CHARS).collect()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn texts_are_cleaned_and_cut() {
        assert_eq!(clean("  a\nb\u{7}\u{202e}c\t "), "a bc");
        assert_eq!(clean(&"ё".repeat(5000)).chars().count(), 200);
    }

    #[test]
    fn the_position_counts_on_only_while_playing() {
        let mut s = Snapshot {
            position_ms: 1000,
            length_ms: Some(10_000),
            rate: 2.0,
            status: Status::Playing,
            ..Snapshot::default()
        };
        let later = s.at + Duration::from_secs(2);
        assert_eq!(s.position_at(later), 5000);
        assert_eq!(s.position_at(later + Duration::from_secs(60)), 10_000);
        s.status = Status::Paused;
        assert_eq!(s.position_at(later), 1000);
    }
}
