//! Aggregating static library for one release profile.
//!
//! Each selected plugin crate exports its own unique `plugin_get_desc_*` and optional
//! `plugin_launcher_bind_*` symbols. Keeping the dependencies reachable here bundles
//! them into one archive; the generated static registry resolves only the modules
//! selected by the profile graph.
#![allow(unused_imports)]

#[cfg(feature = "base")]
pub use asset as _;
#[cfg(any(feature = "editor", feature = "editor-cpp"))]
pub use editor as _;
#[cfg(feature = "headless")]
pub use physics as _;
#[cfg(any(feature = "game", feature = "game-cpp"))]
pub use render as _;
#[cfg(feature = "base")]
pub use runtime as _;
#[cfg(any(feature = "editor", feature = "editor-cpp"))]
pub use window as _;
