//! pos-admin core: sign-in by key pairing, the admin log, and the checks that tie them to the
//! Python POS's `users.db`. No screen code lives here; the CLI and, later, the Slint window call it.

pub mod admindb;
pub mod archive;
pub mod auth;
pub mod backup;
pub mod error;
pub mod keyfile;
pub mod ops;
pub mod paths;
pub mod procs;
pub mod sales;
pub mod session;
pub mod tills;
pub mod usersdb;


pub use error::{Error, Result};
