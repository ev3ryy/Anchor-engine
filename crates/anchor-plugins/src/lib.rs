//! Aggregating static library for one release profile.
//!
//! Each selected plugin crate exports its own unique `plugin_get_desc_*` and optional
//! `plugin_launcher_bind_*` symbols. Keeping the dependencies reachable here bundles
//! them into one archive; the generated static registry resolves only the modules
//! selected by the profile graph.
#![allow(unused_imports)]

#[cfg(feature = "headless")]
pub use asset as _;
#[cfg(feature = "editor")]
pub use editor as _;
#[cfg(feature = "headless")]
pub use physics as _;
#[cfg(feature = "game")]
pub use render as _;
#[cfg(feature = "headless")]
pub use runtime as _;
#[cfg(feature = "editor")]
pub use window as _;
