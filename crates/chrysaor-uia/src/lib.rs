//! Chrysaor 1C UI Automation layer.
//!
//! Phase 4/5 proved the primitives on the live window: batched property
//! reads, ValuePattern writes, cell editing (`click -> focus -> F2`),
//! suggestion commits and the legacy verify policy. This crate exposes them
//! as a library so the autopilot engine and the diagnostic probes share one
//! implementation:
//!
//! - [`read`] — batched form snapshot (header + item cells);
//! - [`input`] — Windows input with the never-replay doctrine;
//! - [`verify`] — legacy verification semantics (unknown is never empty);
//! - [`window`] — 1C window discovery and identity;
//! - [`policy`] — offline document prerequisites (`document_issues`) and the
//!   expected-document model;
//! - [`progress`] — crash-safe intent journal;
//! - [`engine`] — the navigation/fill/verify state machine over [`Screen`];
//! - [`driver`] — the real UI Automation [`Screen`] implementation.

pub mod engine;
pub mod input;
pub mod model;
pub mod policy;
pub mod progress;
pub mod read;
pub mod uia_driver;
pub mod verify;
pub mod window;
