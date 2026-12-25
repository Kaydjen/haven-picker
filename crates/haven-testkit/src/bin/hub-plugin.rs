//! A small hub plugin for the host tests: a track when the centre comes into view, then a new
//! content for every input it gets.

use haven_plugin_sdk::Plugin;
use haven_protocol::{HubInput, UiContent, UiInputResult};

fn content(hint: String) -> UiContent {
    UiContent {
        track: Some("t1".to_owned()),
        title: Some("Song".to_owned()),
        state: Some("playing".to_owned()),
        position_ms: Some(1500.0),
        length_ms: Some(60_000.0),
        can_seek: Some(true),
        hint: Some(hint),
        ..UiContent::default()
    }
}

fn main() {
    let code = Plugin::new("Hub")
        .on_hub_shown(|ctx, shown| ctx.hub_update(&content(format!("shown {shown}"))))
        .on_hub_input(|ctx, p| {
            let at = p.position_ms.map_or_else(String::new, |ms| format!(" {ms}"));
            ctx.hub_update(&content(format!("{:?}{at}", p.input.kind)));
            Ok(UiInputResult { close: p.input.kind == HubInput::Middle })
        })
        .run();
    std::process::exit(code);
}
