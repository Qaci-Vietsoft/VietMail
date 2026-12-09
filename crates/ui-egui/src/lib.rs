//! `vietmail-ui-egui` (layer L6): the desktop demo, a thin egui shell over `EngineFacade`.
//!
//! The window only sends [`vietmail_engine::Command`]s and [`vietmail_engine::Query`]s and listens
//! to domain events: every rule lives in the engine, so this shell can be replaced by the team's
//! unified frontend without touching the Core. The layout is a placeholder until the official
//! UI designs arrive.
#![forbid(unsafe_code)]

pub mod account_form;
pub mod app;
pub mod bridge;
pub mod compose;
pub mod reading;
pub mod rich;
pub mod sample;
pub mod settings;
pub mod texts;
