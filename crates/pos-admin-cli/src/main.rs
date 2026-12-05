//! pos-admin command line. Part 1: keys, pairing, sign-in, cancelling a lost stick, the log.
//! Part 2: status, preview, find, backup (all read-only on the shop's data).
//! Part 3: archive and restore (the only commands that change sales data; each asks for a typed confirmation).

use pos_admin_core::backup::DEFAULT_KEEP;
use pos_admin_core::keyfile::KeyFile;
use pos_admin_core::ops::{pair_key, revoke_key};
use pos_admin_core::paths::DataDir;
use pos_admin_core::sales::{Location, DEFAULT_KEEP_MONTHS};
use pos_admin_core::procs;
use pos_admin_core::session::Session;
use pos_admin_core::tills::{age_text, CloseOptions};
use pos_admin_core::Error;
use std::io::Write;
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
  status                          What is in the live sales file and the archives.
  preview [--keep-months N]       What an archive run WOULD move (changes nothing). Default 24, at least 6.
  find NUMBER                     Look a receipt up, live or archived (for example T01-0042).
  backup [--to DIR] [--keep N]    Copy every database file, check the copies, keep the newest N (default 10).
  archive [--keep-months N]       Move old sales into archive/sales_<year>.db. Shows the preview, then asks you to type ARCHIVE.
  restore NUMBER                  Bring one archived receipt back (a late refund). Asks you to type RESTORE.
  sessions                        List the open till sessions and what each needs after it is closed.
  close-session ID [--force]      Close one till session (no drawer count; that is done in the POS afterwards).
                                  Refused while the POS is running. --force is for a till that has crashed.

OPTIONS
  --data DIR   The shop's data folder (default: MERCHANTPOS_HOME/data, or C:\\MerchantPOS\\data on Windows)
  --key FILE   The key file (default: pos-admin.key next to this program)
  --pos-process NAME   Also treat this program name as the POS (can be repeated); MerchantPOS.exe and MerchantPOS always count.

Every command except init-key, pair and revoke signs in with the stick first (and asks for its PIN if it has one).
archive and restore need the POS closed on every till and every till session closed. Both make a safety copy first.
";

struct Opts {
    data: DataDir,
    key: PathBuf,
    label: Option<String>,
    reason: Option<String>,
    limit: u32,
    keep_months: u32,
    keep: usize,
    to: Option<PathBuf>,
    pin: bool,
    force: bool,
    pos_process: Vec<String>,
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
        keep_months: DEFAULT_KEEP_MONTHS,
        keep: DEFAULT_KEEP,
        to: None,
        pin: false,
        force: false,
        pos_process: vec![],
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
            "--keep-months" => o.keep_months = value("--keep-months")?.parse().map_err(|_| "--keep-months must be a number".to_string())?,
            "--keep" => o.keep = value("--keep")?.parse().map_err(|_| "--keep must be a number".to_string())?,
            "--to" => o.to = Some(PathBuf::from(value("--to")?)),
            "--pin" => o.pin = true,
            "--force" => o.force = true,
            "--pos-process" => o.pos_process.push(value("--pos-process")?),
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
fn sign_in(o: &Opts) -> Result<Session, Error> {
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
    Session::start(o.data.clone(), &sk)
}

/// Show a prompt and return true only if the person typed exactly `word`.
fn confirm(prompt: &str, word: &str) -> Result<bool, Error> {
    print!("{prompt}");
    std::io::stdout().flush()?;
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    Ok(line.trim() == word)
}

fn print_preview(p: &pos_admin_core::sales::Preview) {
    println!("Keeping the last {} months in the live file (receipts before {} can move).", p.keep_months, p.cutoff);
    if p.years.is_empty() {
        println!("Nothing to archive.");
        return;
    }
    for y in &p.years {
        println!(
            "  {}: {:>9} receipts  {:>10} lines  ${:>14.2}  ({} to {})",
            y.year,
            y.receipts,
            y.items,
            y.money,
            &y.first[..10.min(y.first.len())],
            &y.last[..10.min(y.last.len())]
        );
    }
    println!(
        "  total: {} receipts, {} lines - about {:.0} MB of the {:.0} MB file",
        p.total_receipts,
        p.total_items,
        mb(p.approx_bytes()),
        mb(p.live_bytes)
    );
}

fn mb(bytes: u64) -> f64 {
    bytes as f64 / 1_048_576.0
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
            let session = sign_in(o)?;
            println!("{:<4} {:<24} {:<20} {:<12} {}", "ID", "LABEL", "PAIRED", "APPROVED BY", "STATE");
            for k in session.list_keys()? {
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
            let session = sign_in(o)?;
            for e in session.log_entries(o.limit)? {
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
            let session = sign_in(o)?;
            let me = session.who();
            println!("Signed in as '{}' (key id {}).", me.label, me.key_id);
            Ok(())
        }
        "status" => {
            let st = sign_in(o)?.status()?;
            println!("Live sales file: {}  ({:.0} MB)", st.checkout_path.display(), mb(st.checkout_bytes));
            println!(
                "  {} receipts, {} lines, from {} to {}",
                st.receipts,
                st.items,
                st.first.as_deref().unwrap_or("-"),
                st.last.as_deref().unwrap_or("-")
            );
            for r in &st.recent_runs {
                println!("  last runs: {}  {:<8} {}  {} receipts  ${:.2}", r.run_at, r.kind, r.archive_file, r.receipts, r.total);
            }
            if st.open_sessions > 0 {
                println!("  {} till session{} still open", st.open_sessions, if st.open_sessions == 1 { " is" } else { "s are" });
            }
            if st.archives.is_empty() {
                println!("\nNo archives yet.");
            } else {
                println!("\nArchives:");
                for a in &st.archives {
                    match &a.problem {
                        Some(p) => println!("  {:<18} {:7.0} MB   COULD NOT BE READ: {p}", a.file, mb(a.bytes)),
                        None => println!(
                            "  {:<18} {:7.0} MB   {} receipts, {} to {}",
                            a.file,
                            mb(a.bytes),
                            a.receipts,
                            a.first.as_deref().unwrap_or("-"),
                            a.last.as_deref().unwrap_or("-")
                        ),
                    }
                }
            }
            Ok(())
        }
        "preview" => {
            let p = sign_in(o)?.preview(o.keep_months)?;
            print_preview(&p);
            if !p.years.is_empty() {
                println!("\nNothing has been changed. To go ahead, close the POS everywhere and run:  pos-admin archive");
            } else {
                println!("\nNothing has been changed.");
            }
            Ok(())
        }
        "sessions" => {
            let session = sign_in(o)?;
            let list = session.sessions()?;
            let running = procs::find_pos(&o.pos_process).unwrap_or_default();
            if running.is_empty() {
                println!("The POS is not running on this PC.");
            } else {
                println!("The POS is running on this PC: {}", procs::describe(&running));
            }
            if list.is_empty() {
                println!("\nNo till sessions are open.");
                return Ok(());
            }
            println!(
                "\n{:<4} {:<10} {:<20} {:<8} {:<10} {:>8} {:>12}  {}",
                "ID", "SESSION", "CASHIER", "AGE", "TILLS", "RECEIPTS", "SALES", "AFTER IT IS CLOSED"
            );
            for s in &list {
                println!(
                    "{:<4} {:<10} {:<20} {:<8} {:<10} {:>8} {:>12.2}  {}",
                    s.id,
                    s.label,
                    s.cashier,
                    age_text(s.age_minutes),
                    s.terminals.join(","),
                    s.receipts,
                    s.sales_total,
                    s.after_close.short()
                );
            }
            Ok(())
        }
        "close-session" => {
            let id: i64 = o
                .positional
                .first()
                .and_then(|s| s.parse().ok())
                .ok_or_else(|| Error::Invalid("close-session needs the session id (see 'sessions'): pos-admin close-session ID".into()))?;
            let session = sign_in(o)?;
            let s = session
                .sessions()?
                .into_iter()
                .find(|s| s.id == id)
                .ok_or_else(|| Error::Invalid(format!("session {id} is not open (see 'sessions')")))?;
            println!(
                "Session {} (id {}): {}, open {}, {} receipt{}, sales ${:.2}",
                s.label,
                s.id,
                s.cashier,
                age_text(s.age_minutes),
                s.receipts,
                if s.receipts == 1 { "" } else { "s" },
                s.sales_total
            );
            println!("After it is closed: {}", s.after_close.short());
            if !o.force {
                // say so before asking for a confirmation that could not be acted on
                let running = procs::find_pos(&o.pos_process)?;
                if !running.is_empty() {
                    return Err(Error::PosRunning(procs::describe(&running)));
                }
            }
            let (prompt, word) = if o.force {
                println!("\nFORCED: the checks for a running POS and open files are skipped. Use this only for a till that has crashed;");
                println!("a cashier who is still selling on this session would be selling on a closed one.");
                ("Type FORCE to close it anyway: ", "FORCE")
            } else {
                ("\nType CLOSE to close this session: ", "CLOSE")
            };
            if !confirm(prompt, word)? {
                println!("Cancelled. Nothing was changed.");
                return Ok(());
            }
            let opts = CloseOptions { force: o.force, extra_process_names: o.pos_process.clone() };
            let done = session.close_session(id, &opts)?;
            println!("\nClosed {} (sales ${:.2}).", done.session.label, done.total_sales);
            println!("{}", done.after_close.advice());
            Ok(())
        }
        "archive" => {
            let session = sign_in(o)?;
            let p = session.preview(o.keep_months)?;
            print_preview(&p);
            if p.years.is_empty() {
                return Ok(());
            }
            if !confirm("\nType ARCHIVE to move these receipts out of the live file: ", "ARCHIVE")? {
                println!("Cancelled. Nothing was changed.");
                return Ok(());
            }
            let r = session.archive(o.keep_months)?;
            if let Some(b) = &r.backup {
                println!("\nSafety copy: {}", b.display());
            }
            for y in &r.years {
                println!("  {}: moved {} receipts ({} lines, ${:.2}) to {}", y.year, y.receipts, y.items, y.money, y.file.display());
            }
            if r.years.is_empty() {
                println!("Nothing to archive.");
            } else {
                println!("\nDone. The live file keeps its size until it is compacted, but it stops growing.");
                println!("To shrink it on disk, run VACUUM on checkout.db after hours (it needs free disk space).");
            }
            Ok(())
        }
        "restore" => {
            let number = o.positional.first().ok_or_else(|| Error::Invalid("restore needs a receipt number: pos-admin restore T01-0042".into()))?;
            let session = sign_in(o)?;
            let found = session.find(number)?;
            match &found.location {
                Location::Live => return Err(Error::Invalid(format!("{} is already in the live file", found.number))),
                Location::Archive(file) => println!("{} is in {file}  ({}, total ${:.2})", found.number, found.created_at, found.total),
            }
            if !confirm(&format!("Type RESTORE to bring {} back into the live file: ", found.number), "RESTORE")? {
                println!("Cancelled. Nothing was changed.");
                return Ok(());
            }
            let r = session.restore(number)?;
            println!("{} is back in the live file ({} lines, ${:.2}).", r.number, r.items, r.money);
            println!("Safety copy: {}", r.backup.display());
            Ok(())
        }
        "find" => {
            let number = o.positional.first().ok_or_else(|| Error::Invalid("find needs a receipt number: pos-admin find T01-0042".into()))?;
            let f = sign_in(o)?.find(number)?;
            let place = match &f.location {
                Location::Live => "the live file".to_string(),
                Location::Archive(n) => n.clone(),
            };
            println!("{} is in {place}", f.number);
            println!(
                "  {}  status {}  {}  total ${:.2}  (subtotal {:.2}, GCT {:.2}, discount {:.2})",
                f.created_at, f.status, f.payment_method, f.total, f.subtotal, f.gct_amount, f.discount_amount
            );
            for it in &f.items {
                println!("    {:>6} x {:<40} ${:>10.2}", pos_admin_core::sales::format_quantity(it.quantity), it.name, it.line_total);
            }
            for r in &f.refunds {
                println!("    refund ({}) {}  ${:.2}  {}", r.refund_type, r.created_at, r.amount, r.reason);
            }
            Ok(())
        }
        "backup" => {
            let r = sign_in(o)?.backup(o.to.as_deref(), o.keep)?;
            println!("Backup made in {}", r.dir.display());
            for f in &r.files {
                match f.receipts {
                    Some(n) => println!("  {:<14} {:7.1} MB  checked ok, {n} receipts", f.name, mb(f.bytes)),
                    None => println!("  {:<14} {:7.1} MB  checked ok", f.name, mb(f.bytes)),
                }
            }
            if !r.pruned.is_empty() {
                println!("Removed {} old backup{}: {}", r.pruned.len(), if r.pruned.len() == 1 { "" } else { "s" }, r.pruned.join(", "));
            }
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
