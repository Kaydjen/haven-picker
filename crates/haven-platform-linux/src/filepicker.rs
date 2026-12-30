//! The file dialog of the desktop (its XDG portal), to choose a program.

use std::collections::HashMap;
use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;

use zbus::MatchRule;
use zbus::blocking::{Connection, MessageIterator};
use zbus::message::Type;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

const PORTAL: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
/// Where the dialog opens: the programs of the system.
const START: &[u8] = b"/usr/bin\0";

/// Shows the dialog and waits for the answer; `None` when it was cancelled.
pub fn choose_program() -> Result<Option<PathBuf>, String> {
    ask().map_err(|e| e.to_string())
}

fn ask() -> zbus::Result<Option<PathBuf>> {
    let bus = Connection::session()?;
    // Listening starts before the question, or a quick answer could be missed.
    let rule = MatchRule::builder()
        .msg_type(Type::Signal)
        .interface("org.freedesktop.portal.Request")?
        .member("Response")?
        .build();
    let answers = MessageIterator::for_match_rule(rule, &bus, Some(16))?;
    let options: HashMap<&str, Value<'_>> = HashMap::from([
        ("handle_token", Value::from(format!("haven{}", std::process::id()))),
        ("current_folder", Value::from(START)),
    ]);
    let request: OwnedObjectPath = bus
        .call_method(
            Some(PORTAL),
            PORTAL_PATH,
            Some("org.freedesktop.portal.FileChooser"),
            "OpenFile",
            &("", "Choose a program", options),
        )?
        .body()
        .deserialize()?;
    for answer in answers {
        let answer = answer?;
        if answer.header().path().map(zbus::zvariant::ObjectPath::as_str) != Some(request.as_str()) {
            continue;
        }
        let (code, mut results): (u32, HashMap<String, OwnedValue>) =
            answer.body().deserialize()?;
        if code != 0 {
            return Ok(None);
        }
        let uris = results
            .remove("uris")
            .and_then(|v| Vec::<String>::try_from(v).ok())
            .unwrap_or_default();
        return Ok(uris.first().and_then(|uri| path_of(uri)));
    }
    Err(zbus::Error::Failure("the desktop did not answer".into()))
}

/// The path of a `file://` address.
fn path_of(uri: &str) -> Option<PathBuf> {
    let text = uri.strip_prefix("file://")?.as_bytes();
    let mut out = Vec::with_capacity(text.len());
    let mut at = 0;
    while at < text.len() {
        if text[at] == b'%' {
            let digits = std::str::from_utf8(text.get(at + 1..at + 3)?).ok()?;
            out.push(u8::from_str_radix(digits, 16).ok()?);
            at += 3;
        } else {
            out.push(text[at]);
            at += 1;
        }
    }
    Some(PathBuf::from(OsString::from_vec(out)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_becomes_a_path() {
        assert_eq!(path_of("file:///usr/bin/kate"), Some("/usr/bin/kate".into()));
        assert_eq!(
            path_of("file:///home/me/my%20apps/%D0%B8%D0%B3%D1%80%D0%B0"),
            Some("/home/me/my apps/игра".into())
        );
        assert_eq!(path_of("https://example.com/a"), None);
        assert_eq!(path_of("file:///broken%2"), None);
    }
}
