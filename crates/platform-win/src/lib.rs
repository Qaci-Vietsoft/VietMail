//! `vietmail-platform-win` (layer L5): Windows adapters implementing the `ports` traits.
//!
//! Scaffold only: adapters land in tasks 3.4, 5.1 and 5.2. `unsafe` is denied crate-wide; an FFI
//! module may opt in with `#[allow(unsafe_code)]`, each block justified by a `// SAFETY:` comment.
#![deny(unsafe_code)]
