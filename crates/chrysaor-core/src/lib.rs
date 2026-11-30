//! Chrysaor core domain: byte-faithful Rust port of the legacy Python API
//! logic (app.py / excel_engine cleaning / appearance_settings / history).
//!
//! Every function mirrors the Python semantics that the parity harness
//! (tests/parity) locks down against the legacy server and golden fixtures.

pub mod appearance;
pub mod catalog;
pub mod config;
pub mod db;
pub mod demo;
pub mod difflib;
pub mod excel;
pub mod history;
pub mod molodezhka;
pub mod policy;
pub mod py_str;
pub mod validate;
pub mod verify;
