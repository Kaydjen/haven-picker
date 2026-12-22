//! The clipboard without the keyboard focus (`ext-data-control-v1`). haven serves what it has
//! written for as long as it runs.

mod device;
mod pipe;

use std::sync::Arc;
use std::time::{Duration, Instant};

use haven_api::{Clipboard, PlatformError, PlatformResult};

pub(crate) use device::DataControl;

/// The type clipboard managers look for: what carries it stays out of their history.
pub(crate) const SECRET_HINT: &str = "x-kde-passwordManagerHint";
const SECRET_VALUE: &[u8] = b"secret";

/// The types of plain text, the best first.
const TEXT_TYPES: [&str; 5] = [
    "text/plain;charset=utf-8",
    "UTF8_STRING",
    "text/plain",
    "TEXT",
    "STRING",
];

/// Types that describe an X11 selection and hold no content.
const NOT_CONTENT: [&str; 4] = ["TARGETS", "TIMESTAMP", "MULTIPLE", "SAVE_TARGETS"];

/// How long one program may take to hand over one type, and all of them together.
const READ_PATIENCE: Duration = Duration::from_secs(1);
const SNAPSHOT_PATIENCE: Duration = Duration::from_secs(2);
/// More than this is not kept aside.
const LIMIT: usize = 64 << 20;

/// Every type of a clipboard with its bytes; empty for an empty clipboard.
pub(crate) type Content = Vec<(String, Arc<Vec<u8>>)>;

pub(crate) fn is_text(mime: &str) -> bool {
    TEXT_TYPES.contains(&mime)
}

pub(crate) fn text_type(offered: &[String]) -> Option<&'static str> {
    TEXT_TYPES
        .into_iter()
        .find(|t| offered.iter().any(|o| o == t))
}

/// `content` marked as not for the history.
pub(crate) fn hidden(mut content: Content) -> Content {
    content.retain(|(mime, _)| mime != SECRET_HINT);
    if !content.is_empty() {
        content.push((SECRET_HINT.to_owned(), Arc::new(SECRET_VALUE.to_vec())));
    }
    content
}

pub(crate) fn text_content(text: &str) -> Content {
    let bytes = Arc::new(text.as_bytes().to_vec());
    TEXT_TYPES
        .into_iter()
        .map(|t| (t.to_owned(), Arc::clone(&bytes)))
        .collect()
}

impl DataControl {
    /// The text of the clipboard or of the primary selection, `None` when it holds none.
    pub(crate) fn read_text(&self, primary: bool) -> PlatformResult<Option<String>> {
        let Some(offer) = self.offer(primary) else {
            return Ok(None);
        };
        let Some(mime) = text_type(&offer.types) else {
            return Ok(None);
        };
        let bytes = self.receive(&offer, mime, Instant::now() + READ_PATIENCE, LIMIT)?;
        Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
    }

    /// Everything on the clipboard, to put it back later.
    pub(crate) fn snapshot(&self) -> PlatformResult<Content> {
        self.sync()?;
        let Some(offer) = self.offer(false) else {
            return Ok(Content::new());
        };
        let end = Instant::now() + SNAPSHOT_PATIENCE;
        let mut left = LIMIT;
        let mut content = Content::new();
        for mime in &offer.types {
            if NOT_CONTENT.contains(&mime.as_str()) {
                continue;
            }
            let each = end.min(Instant::now() + READ_PATIENCE);
            let bytes = self.receive(&offer, mime, each, left)?;
            left -= bytes.len();
            content.push((mime.clone(), Arc::new(bytes)));
        }
        Ok(content)
    }
}

/// The `Clipboard` of haven.
pub struct LinuxClipboard {
    control: Option<Arc<DataControl>>,
}

impl LinuxClipboard {
    pub(crate) fn new(control: Option<Arc<DataControl>>) -> Self {
        Self { control }
    }

    fn control(&self) -> PlatformResult<&DataControl> {
        self.control
            .as_deref()
            .ok_or_else(|| PlatformError::unsupported("clipboard"))
    }
}

impl Clipboard for LinuxClipboard {
    fn get(&self) -> PlatformResult<Option<String>> {
        let control = self.control()?;
        control.sync()?;
        control.read_text(false)
    }

    fn set(&self, text: &str) -> PlatformResult<()> {
        let control = self.control()?;
        control.set(hidden(text_content(text)))?;
        control.sync()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf8_text_is_preferred() {
        let offered = ["text/html", "STRING", "text/plain;charset=utf-8"].map(str::to_owned);
        assert_eq!(text_type(&offered), Some("text/plain;charset=utf-8"));
        assert_eq!(text_type(&["image/png".to_owned()]), None);
    }

    #[test]
    fn hidden_content_is_marked_once_and_an_empty_one_stays_empty() {
        let marked = hidden(hidden(text_content("a")));
        let hints = marked.iter().filter(|(m, _)| m == SECRET_HINT).count();
        assert_eq!(hints, 1);
        assert_eq!(marked.len(), TEXT_TYPES.len() + 1);
        assert_eq!(hidden(Content::new()).len(), 0);
    }
}
