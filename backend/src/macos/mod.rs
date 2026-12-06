//! macOS 平台专属代码。

#[cfg(feature = "gui")]
pub(crate) mod autostart;
#[cfg(feature = "gui")]
pub(crate) mod fullscreen;
pub(crate) mod security_scope;
