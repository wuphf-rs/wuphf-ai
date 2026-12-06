//! Shared client for wuphf connectors written in Rust: the counterpart of
//! `connectors/shared/coreclient` for the Go connectors. A connector supplies
//! a [`Sender`] implementation and a stream of inbound event frames; this
//! crate maintains the gRPC session against the core, uploads media to and
//! downloads it from the core's media store through [`MediaClient`], calls
//! the core's remote functions through [`FunctionsClient`], queues owner
//! notices with [`send_notice`], installs the log subscriber with a live level
//! ([`logging`]), declares and follows runtime settings ([`settings`]), and runs
//! the owner's commands ([`commands`]).

pub mod chat_list;
mod client;
pub mod commands;
pub mod describe;
mod functions;
pub mod label;
pub mod lifecycle;
pub mod logging;
mod media;
mod notice;
pub mod probe;
mod sender;
pub mod session_lock;
pub mod settings;
pub mod sticker_pack;

pub use chat_list::ChatLister;
pub use client::{Client, Options, PermanentFailureClassifier, SessionError};
pub use commands::Commands;
pub use describe::Describer;
pub use functions::{
    FunctionError, FunctionsClient, MEDIA_CONVERT, MEDIA_CONVERT_MAJOR, MediaConvertArgs,
    MediaConvertResult, MediaConverter,
};
pub use label::{LABEL_PREFIX, Labelled, sender_label};
pub use media::{MediaClient, MediaConnectError};
pub use notice::{notice, notice_with_media, send_notice};
pub use probe::Prober;
pub use sender::{Delivery, Failure, Sender};
pub use sticker_pack::{
    MAX_PACK_STICKERS, MEDIA_STICKER_PACK, MEDIA_STICKER_PACK_MAJOR, PackSticker, PreparedPack,
    PreparedSticker, StickerPackMaker,
};
