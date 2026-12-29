//! `vietmail-ui-egui` (layer L6): the desktop demo, a thin egui shell over `EngineFacade`.
//!
//! The window only sends [`vietmail_engine::Command`]s and [`vietmail_engine::Query`]s and listens
//! to domain events: every rule lives in the engine, so this shell can be replaced by the team's
//! unified frontend without touching the Core. The look follows the VietSoft design system
//! ([`theme`], [`icons`], [`widgets`]) and the VietMail desktop artboard.
#![forbid(unsafe_code)]

pub mod account_form;
pub mod ai;
pub mod ai_cli;
pub mod ai_compose;
pub mod app;
pub mod app_password;
pub mod bridge;
pub mod compose;
pub mod emoji;
pub mod icons;
pub mod integrations;
pub mod look;
pub mod outbox;
pub mod own_keys;
pub mod prefs;
pub mod reading;
pub mod recipients;
pub mod rich;
pub mod sample;
pub mod search;
pub mod send_later;
pub mod settings;
pub mod spelling;
pub mod sign_in;
pub mod startup;
pub mod template_fill;
pub mod texts;
pub mod theme;
pub mod veco;
pub mod widgets;
