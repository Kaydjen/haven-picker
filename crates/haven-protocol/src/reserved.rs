//! RESERVED parts of protocol v0: typed so the names are fixed, but not used yet. The core
//! answers `ui.update` / `ui.input` with "not supported" and never sends subscribed events.

use serde::{Deserialize, Serialize};

/// Events a plugin may subscribe to in `initialize`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Subscription {
    #[serde(rename = "menu.opened")]
    MenuOpened,
    #[serde(rename = "slot.hover")]
    SlotHover,
    #[serde(rename = "slot.selected")]
    SlotSelected,
    #[serde(rename = "menu.closed")]
    MenuClosed,
}

/// Where a plugin draws: `slot:<id>`, `hub`, `panel.top`, `panel.bottom`, `panel.side`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum Surface {
    Slot(String),
    Hub,
    PanelTop,
    PanelBottom,
    PanelSide,
}

impl From<Surface> for String {
    fn from(s: Surface) -> String {
        match s {
            Surface::Slot(id) => format!("slot:{id}"),
            Surface::Hub => "hub".into(),
            Surface::PanelTop => "panel.top".into(),
            Surface::PanelBottom => "panel.bottom".into(),
            Surface::PanelSide => "panel.side".into(),
        }
    }
}

impl TryFrom<String> for Surface {
    type Error = String;

    fn try_from(s: String) -> Result<Self, String> {
        match s.as_str() {
            "hub" => Ok(Surface::Hub),
            "panel.top" => Ok(Surface::PanelTop),
            "panel.bottom" => Ok(Surface::PanelBottom),
            "panel.side" => Ok(Surface::PanelSide),
            _ => match s.strip_prefix("slot:") {
                Some(id) if !id.is_empty() => Ok(Surface::Slot(id.to_owned())),
                _ => Err(format!("unknown surface {s:?}")),
            },
        }
    }
}

/// Mouse input a hub surface can ask for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HubInput {
    Click,
    Wheel,
    Middle,
    Right,
}

/// Image reference of a surface.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageRef {
    File(String),
    /// Base64 of an encoded image.
    Bytes(String),
}

/// `content` of `ui.update`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UiContent {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<ImageRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitle: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Inputs this surface wants (hub only).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inputs: Vec<HubInput>,
}

/// `ui.update` parameters (plugin -> core).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UiUpdate {
    pub surface: Surface,
    pub content: UiContent,
}

/// `ui.input` parameters (core -> plugin).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UiInput {
    pub surface: Surface,
    pub kind: HubInput,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delta: Option<f32>,
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn surfaces_round_trip() {
        for s in [
            Surface::Hub,
            Surface::PanelTop,
            Surface::PanelBottom,
            Surface::PanelSide,
            Surface::Slot("s1".into()),
        ] {
            let j = serde_json::to_string(&s).expect("ser");
            assert_eq!(serde_json::from_str::<Surface>(&j).expect("de"), s);
        }
        assert!(serde_json::from_str::<Surface>("\"slot:\"").is_err());
        assert!(serde_json::from_str::<Surface>("\"nope\"").is_err());
    }

    #[test]
    fn ui_update_and_input_round_trip() {
        let u = UiUpdate {
            surface: Surface::Hub,
            content: UiContent {
                title: Some("t".into()),
                progress: Some(0.5),
                inputs: vec![HubInput::Click, HubInput::Wheel],
                image: Some(ImageRef::File("a.png".into())),
                ..UiContent::default()
            },
        };
        let j = serde_json::to_string(&u).expect("ser");
        assert_eq!(serde_json::from_str::<UiUpdate>(&j).expect("de"), u);
        let i = UiInput { surface: Surface::Slot("x".into()), kind: HubInput::Wheel, delta: Some(-1.0) };
        let j = serde_json::to_string(&i).expect("ser");
        assert_eq!(serde_json::from_str::<UiInput>(&j).expect("de"), i);
        let s = serde_json::to_string(&Subscription::SlotHover).expect("ser");
        assert_eq!(s, "\"slot.hover\"");
    }
}
