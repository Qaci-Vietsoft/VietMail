//! `vietmail-proto-imap-smtp` (layer L2): sans-IO codecs and state machines for IMAP4rev1,
//! SMTP submission and ManageSieve (task 3.2).
//!
//! No sockets, no clocks, no async: callers (`net`) push received bytes in and write the bytes
//! these types produce. Every parser is bounded and returns an `ErrorCode` instead of panicking on
//! hostile server input.
#![forbid(unsafe_code)]

pub mod imap;
pub mod managesieve;
pub mod sasl;
pub mod smtp;
