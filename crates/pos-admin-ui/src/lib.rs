//! The pos-admin window. The screens (`ui/*.slint`) only show and ask; every rule and every safety check
//! comes from `pos-admin-core`, the same code the command line uses, so the window cannot do anything the
//! command line would refuse.

slint::include_modules!();

pub mod controller;
pub mod view;

pub use controller::{Controller, Startup};
