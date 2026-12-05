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
    /// The sales file is open in another program (a till, a report, a backup tool).
    SalesFileInUse,
    /// Till sessions are still open, so sales could still be coming in.
    OpenSessions(i64),
    /// A copy made for an archive or restore did not match the original; nothing was removed.
    CopyMismatch(String),
    /// A restore would leave the report summaries wrong (the archive was made without them).
    SummariesDoNotCover(String),
    /// The POS program is running on this PC (names and process ids).
    PosRunning(String),
    /// A POS database file is held open by another program (a till).
    DataFileInUse(String),
    SessionNotFound(i64),
    SessionAlreadyClosed(i64),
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
            Error::SalesFileInUse => write!(
                f,
                "the sales file is in use. Close the POS on every till (and any report or backup program) and try again"
            ),
            Error::OpenSessions(n) => write!(
                f,
                "{n} till session{} still open. Close every shift before archiving",
                if *n == 1 { " is" } else { "s are" }
            ),
            Error::SummariesDoNotCover(n) => write!(
                f,
                "the report summaries do not include {n} (its archive was made without them), so bringing it back would leave the reports wrong; nothing was changed"
            ),
            Error::CopyMismatch(what) => write!(f, "the copy does not match the original ({what}); nothing was removed from the live file"),
            Error::PosRunning(who) => write!(
                f,
                "the POS is running on this PC ({who}). Close it first, or use --force if that till has crashed"
            ),
            Error::DataFileInUse(name) => write!(
                f,
                "{name} is open in another program (a till). Close the POS on every till first, or use --force if a till has crashed"
            ),
            Error::SessionNotFound(id) => write!(f, "there is no till session with id {id}"),
            Error::SessionAlreadyClosed(id) => write!(f, "session {id} is already closed"),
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
