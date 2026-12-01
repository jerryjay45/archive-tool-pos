//! pos-admin command line. Part 1: make a key, pair it with a shop, sign in, cancel a lost stick, read the log.

use pos_admin_core::admindb::AdminDb;
use pos_admin_core::auth::{self, SignedIn};
use pos_admin_core::keyfile::KeyFile;
use pos_admin_core::ops::{pair_key, revoke_key};
use pos_admin_core::paths::DataDir;
use pos_admin_core::Error;
use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "\
pos-admin - maintenance tool for Merchant POS (runs from the USB stick)

USAGE
  pos-admin <command> [options]

COMMANDS
  init-key --label NAME [--pin]   Make this stick's key (once per stick). --pin locks it with a PIN.
  pair                            Pair this stick with a shop. Needs a manager password.
  revoke ID [--reason TEXT]       Cancel a lost stick's key. Needs a manager password.
  list-keys                       Show the keys paired with this shop.
  log [--limit N]                 Show the latest actions.
  whoami                          Sign in with this stick and say who it is.

OPTIONS
  --data DIR   The shop's data folder (default: MERCHANTPOS_HOME/data, or C:\\MerchantPOS\\data on Windows)
  --key FILE   The key file (default: pos-admin.key next to this program)
";

struct Opts {
    data: DataDir,
    key: PathBuf,
    label: Option<String>,
    reason: Option<String>,
    limit: u32,
    pin: bool,
    positional: Vec<String>,
}

fn default_key_path() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("pos-admin.key")))
        .unwrap_or_else(|| PathBuf::from("pos-admin.key"))
}

fn parse(args: &[String]) -> Result<Opts, String> {
    let mut o = Opts {
        data: DataDir::default_location(),
        key: default_key_path(),
        label: None,
        reason: None,
        limit: 30,
        pin: false,
        positional: vec![],
    };
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = |name: &str| it.next().cloned().ok_or(format!("{name} needs a value"));
        match a.as_str() {
            "--data" => o.data = DataDir::new(value("--data")?),
            "--key" => o.key = PathBuf::from(value("--key")?),
            "--label" => o.label = Some(value("--label")?),
            "--reason" => o.reason = Some(value("--reason")?),
            "--limit" => o.limit = value("--limit")?.parse().map_err(|_| "--limit must be a number".to_string())?,
            "--pin" => o.pin = true,
            s if s.starts_with("--") => return Err(format!("unknown option {s}")),
            s => o.positional.push(s.to_string()),
        }
    }
    Ok(o)
}

fn ask_hidden(prompt: &str) -> Result<String, Error> {
    rpassword::prompt_password(prompt).map_err(Error::Io)
}

fn load_key(o: &Opts) -> Result<KeyFile, Error> {
    if !o.key.exists() {
        return Err(Error::Invalid(format!(
            "no key file at {}; make one with: pos-admin init-key --label NAME",
            o.key.display()
        )));
    }
    KeyFile::load(&o.key)
}

/// Load the key, ask for the PIN if it has one (three tries), and sign in.
fn sign_in(o: &Opts) -> Result<(AdminDb, SignedIn), Error> {
    let key = load_key(o)?;
    let sk = if key.is_locked() {
        let mut tries = 0;
        loop {
            match key.unlock(Some(&ask_hidden("PIN: ")?)) {
                Ok(sk) => break sk,
                Err(Error::WrongPin) if tries < 2 => {
                    tries += 1;
                    eprintln!("Wrong PIN.");
                }
                Err(e) => return Err(e),
            }
        }
    } else {
        key.unlock(None)?
    };
    let admin = AdminDb::open(&o.data)?;
    let me = auth::sign_in(&admin, &sk)?;
    Ok((admin, me))
}

fn run(cmd: &str, o: &Opts) -> Result<(), Error> {
    match cmd {
        "init-key" => {
            let label = o.label.as_deref().ok_or_else(|| Error::Invalid("init-key needs --label NAME".into()))?;
            let pin = if o.pin {
                let p1 = ask_hidden("New PIN: ")?;
                if ask_hidden("Repeat PIN: ")? != p1 {
                    return Err(Error::Invalid("the two PINs differ; no key was made".into()));
                }
                if p1.chars().count() < 6 {
                    eprintln!("Note: a PIN of 6 or more characters is much harder to guess if the key file is copied.");
                }
                Some(p1)
            } else {
                None
            };
            let key = KeyFile::generate(label, pin.as_deref())?;
            key.save_new(&o.key)?;
            println!("Key '{}' saved to {}", key.label, o.key.display());
            println!("{}", if key.is_locked() { "It is locked with your PIN. If you forget the PIN, make a new key and pair it again." } else { "It has no PIN: anyone holding this file can sign in to every shop it is paired with." });
            println!("Next: pair it with each shop using 'pos-admin pair' (a manager must approve).");
            Ok(())
        }
        "pair" => {
            let key = load_key(o)?;
            println!("Pairing key '{}' with the shop at {}", key.label, o.data.path().display());
            let pw = ask_hidden("Manager password: ")?;
            let id = pair_key(&o.data, &key, &pw)?;
            println!("Paired. Key id {id}.");
            Ok(())
        }
        "revoke" => {
            let id: i64 = o
                .positional
                .first()
                .and_then(|s| s.parse().ok())
                .ok_or_else(|| Error::Invalid("revoke needs the key id (see list-keys): pos-admin revoke ID".into()))?;
            let reason = o.reason.clone().unwrap_or_else(|| "cancelled".into());
            let pw = ask_hidden("Manager password: ")?;
            let k = revoke_key(&o.data, id, &reason, &pw)?;
            println!("Cancelled key {} ('{}'). It can no longer sign in to this shop.", k.id, k.label);
            Ok(())
        }
        "list-keys" => {
            let (admin, _) = sign_in(o)?;
            println!("{:<4} {:<24} {:<20} {:<12} {}", "ID", "LABEL", "PAIRED", "APPROVED BY", "STATE");
            for k in admin.list_keys()? {
                let state = match (&k.revoked_at, &k.revoked_reason) {
                    (Some(at), Some(why)) => format!("cancelled {at} ({why})"),
                    (Some(at), None) => format!("cancelled {at}"),
                    _ => "active".to_string(),
                };
                println!("{:<4} {:<24} {:<20} {:<12} {}", k.id, k.label, k.paired_at, k.approved_by, state);
            }
            Ok(())
        }
        "log" => {
            let (admin, _) = sign_in(o)?;
            for e in admin.recent_log(o.limit)? {
                println!(
                    "{}  {:<8} {:<4} {}{}{}",
                    e.at,
                    e.action,
                    if e.ok { "ok" } else { "FAIL" },
                    e.key_label.map(|l| format!("[{l}] ")).unwrap_or_default(),
                    e.detail,
                    e.approved_by.map(|m| format!(" (approved by {m})")).unwrap_or_default()
                );
            }
            Ok(())
        }
        "whoami" => {
            let (_, me) = sign_in(o)?;
            println!("Signed in as '{}' (key id {}).", me.label, me.key_id);
            Ok(())
        }
        other => Err(Error::Invalid(format!("unknown command '{other}'\n\n{USAGE}"))),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first().cloned() else {
        print!("{USAGE}");
        return ExitCode::SUCCESS;
    };
    if matches!(cmd.as_str(), "help" | "--help" | "-h") {
        print!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let opts = match parse(&args[1..]) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("{e}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match run(&cmd, &opts) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("Error: {e}");
            ExitCode::FAILURE
        }
    }
}
