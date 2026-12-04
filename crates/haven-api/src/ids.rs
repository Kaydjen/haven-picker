//! Identifier newtypes. String ids come from config or plugin manifests; numeric ids are handed
//! out by the side that creates the thing (core for timers, searches and requests).

use std::fmt;

use serde::{Deserialize, Serialize};

macro_rules! string_id {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub String);

        impl $name {
            pub fn new(id: impl Into<String>) -> Self {
                Self(id.into())
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl From<&str> for $name {
            fn from(s: &str) -> Self {
                Self(s.to_owned())
            }
        }
    };
}

macro_rules! number_id {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub u64);
    };
}

string_id!(
    /// Key of a menu in `[menus.<id>]`.
    MenuId
);
string_id!(
    /// Id of a slot, unique inside its menu.
    SlotId
);
string_id!(
    /// Id of a plugin (its manifest id and its `[plugins.<id>]` table).
    PluginId
);
number_id!(
    /// A timer armed through `Effect::SetTimer`; comes back as `Msg::Timer`.
    TimerId
);
number_id!(
    /// One search session; a new id per keystroke, results with an old id are dropped.
    SearchId
);
number_id!(
    /// A request to a worker or a plugin (selection read, invoke, card).
    RequestId
);
number_id!(
    /// Opaque id of a monitor, stable while the monitor stays connected.
    MonitorId
);
