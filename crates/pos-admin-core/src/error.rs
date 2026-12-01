use std::fmt;

#[derive(Debug)]
pub enum Error {
    Db(rusqlite::Error),
    Io(std::io::Error),
    /// A manager password was missing or wrong, or no active manager exists.
    BadManagerPassword,
    NoManager,
    WrongPin,
    BadKeyFile(String),
    NotPaired,
    Revoked,
    AlreadyPaired,
    KeyNotFound(i64),
    AlreadyRevoked(i64),
    BadSignature,
    ReceiptNotFound(String),
    Invalid(String),
}

pub type Result<T> = std::result::Result<T, Error>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Db(e) => write!(f, "database error: {e}"),
            Error::Io(e) => write!(f, "file error: {e}"),
            Error::BadManagerPassword => write!(f, "that is not a manager password"),
            Error::NoManager => write!(f, "this shop has no active manager account to approve this"),
            Error::WrongPin => write!(f, "wrong PIN"),
            Error::BadKeyFile(why) => write!(f, "the key file is not usable: {why}"),
            Error::NotPaired => write!(f, "this key is not paired with this shop; a manager must approve it first"),
            Error::Revoked => write!(f, "this key was cancelled for this shop"),
            Error::AlreadyPaired => write!(f, "this key is already paired with this shop"),
            Error::KeyNotFound(id) => write!(f, "no paired key with id {id}"),
            Error::AlreadyRevoked(id) => write!(f, "key {id} is already cancelled"),
            Error::BadSignature => write!(f, "the signature did not match"),
            Error::ReceiptNotFound(n) => write!(f, "no receipt {n} in the live file or the archives"),
            Error::Invalid(why) => write!(f, "{why}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Error::Db(e)
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}
