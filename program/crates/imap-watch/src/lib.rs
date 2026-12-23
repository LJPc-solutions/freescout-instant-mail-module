//! Watches IMAP folders over IDLE and tells a [`Sink`] which UIDs are new.
//!
//! Read only: folders are opened with EXAMINE and no message is read, so nothing is marked as read,
//! moved or deleted.

pub mod connection;
pub mod watch;

pub use connection::{Error, Mailbox, Secret, Security, Server, Timing, tls_config};
pub use watch::{Position, Sink, SinkError, Status, watch};
