//! Windows 平台专属代码。

#[cfg(feature = "gui")]
pub(crate) mod autostart;
#[cfg(feature = "gui")]
pub(crate) mod fullscreen;
#[cfg(feature = "gui")]
pub(crate) mod monitor_unlock;
pub(crate) mod process;
#[cfg(feature = "gui")]
mod window;
