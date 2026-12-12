//! The Neovim plugin's sidecar: msgpack-RPC on stdio between the plugin
//! (`clients/nvim`) and the core's observer and media services. A thin typed
//! proxy: the plugin owns every piece of view state.

pub mod codec;
pub mod protocol;
pub mod sidecar;

pub use sidecar::{Backoff, Event, LUA_RECEIVE, Sidecar, Via, run};
