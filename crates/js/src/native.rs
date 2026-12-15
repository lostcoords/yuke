//! The native module `yuke:internal/native`: the Rust functions of the parts of yuke. [`crate::install`] adds it to a
//! runtime.

pub(crate) mod ai;
pub(crate) mod call;
pub(crate) mod clipboard;
pub(crate) mod delivery;
mod exec;
pub(crate) mod images;
mod lines;
pub(crate) mod sessions;
pub(crate) mod tools;
pub(crate) mod tui;

use kvik::NativeGroup;

/// The name of the native module of yuke.
pub(crate) const YUKE: &str = "yuke:internal/native";

/// The native groups of yuke. Each one reads its state from the app data that [`crate::install`] stores.
pub(crate) const GROUPS: [NativeGroup; 9] = [
    delivery::add,
    lines::add,
    sessions::add,
    ai::add,
    clipboard::add,
    images::add,
    tools::add,
    crate::test_host::add,
    tui::add,
];
