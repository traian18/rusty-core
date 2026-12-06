//! The Debug Adapter Protocol: framing and a client.

pub mod client;
pub mod codec;

pub use client::{DapClient, DapError, Event, PendingResponse, CLOSED_EVENT};
