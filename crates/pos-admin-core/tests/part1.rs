//! Part 1 tests: key pairing, manager approval, sign-in, revocation and the log.
//! Manager passwords are checked against hashes made by the Python POS's own algorithm.

use ed25519_dalek::SigningKey;
use pos_admin_core::admindb::AdminDb;
use pos_admin_core::auth::{self, new_challenge, sign, verify};
use pos_admin_core::keyfile::KeyFile;
use pos_admin_core::ops::{pair_key, revoke_key};
use pos_admin_core::paths::DataDir;
use pos_admin_core::usersdb::{password_matches, verify_manager};
use pos_admin_core::Error;
use rusqlite::Connection;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

// Made by Python: hashlib.sha256((salt + password).encode()).hexdigest(), as in core/db_users.py.
const PY_MANAGER: &str = "00112233445566778899aabbccddeeff:597d2945707c8cda22d7cbeb5bd74dc5ca5b73d364726a1c72980b7801c780b2"; // SECRET12
const PY_SUPERVISOR: &str = "ffeeddccbbaa99887766554433221100:9f6565da100af4efdcae972e192019aac669685122abc074ddce97ea1b4ccbc7"; // SUPER34

static COUNTER: AtomicU32 = AtomicU32::new(0);

struct Shop {
    dir: PathBuf,
    data: DataDir,
}

impl Drop for Shop {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn hash_for(salt: &str, password: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(salt.as_bytes());
    h.update(password.as_bytes());
    format!("{salt}:{}", hex::encode(h.finalize()))
}

/// A data folder with a users.db shaped like the Python app's.
fn shop() -> Shop {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("pos-admin-test-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let data = DataDir::new(&dir);
    let con = Connection::open(data.users_db()).unwrap();
    con.execute_batch(
        "CREATE TABLE users (id INTEGER PRIMARY KEY AUTOINCREMENT, full_name TEXT NOT NULL, username TEXT NOT NULL UNIQUE,
         password_hash TEXT NOT NULL, role TEXT NOT NULL CHECK(role IN ('cashier','supervisor','manager')),
         is_active INTEGER NOT NULL DEFAULT 1);",
    )
    .unwrap();
    let old = hash_for("aabbccddeeff00112233445566778899", "OLDPASS9");
    for (name, user, hash, role, active) in [
        ("Mary Boss", "BOSS", PY_MANAGER.to_string(), "manager", 1),
        ("Sam Super", "SUPE", PY_SUPERVISOR.to_string(), "supervisor", 1),
        ("Old Manager", "OLDM", old, "manager", 0),
    ] {
        con.execute(
            "INSERT INTO users (full_name, username, password_hash, role, is_active) VALUES (?1,?2,?3,?4,?5)",
            rusqlite::params![name, user, hash, role, active],
        )
        .unwrap();
    }
    Shop { dir, data }
}

fn stick(label: &str) -> KeyFile {
    KeyFile::generate(label, None).unwrap()
}

// ── manager password ───────────────────────────────────────────────────────────────────────

#[test]
fn password_check_matches_pythons_hash() {
    assert!(password_matches("SECRET12", PY_MANAGER));
    assert!(password_matches("secret12", PY_MANAGER), "passwords are case-insensitive");
    assert!(password_matches("  SeCrEt12  ", PY_MANAGER), "surrounding spaces are trimmed");
    assert!(!password_matches("SECRET13", PY_MANAGER));
    assert!(!password_matches("SECRET12", "not-a-hash"));
}

#[test]
fn only_an_active_manager_password_is_accepted() {
    let s = shop();
    assert_eq!(verify_manager(&s.data, "secret12").unwrap().username, "BOSS");
    assert!(matches!(verify_manager(&s.data, "wrong"), Err(Error::BadManagerPassword)));
    assert!(matches!(verify_manager(&s.data, "SUPER34"), Err(Error::BadManagerPassword)), "a supervisor is not enough");
    assert!(matches!(verify_manager(&s.data, "OLDPASS9"), Err(Error::BadManagerPassword)), "an inactive manager is refused");
}

#[test]
fn a_shop_with_no_active_manager_cannot_approve() {
    let s = shop();
    Connection::open(s.data.users_db()).unwrap().execute("UPDATE users SET is_active = 0 WHERE role = 'manager'", []).unwrap();
    assert!(matches!(verify_manager(&s.data, "SECRET12"), Err(Error::NoManager)));
}

#[test]
fn users_db_is_never_written() {
    let s = shop();
    let before = std::fs::read(s.data.users_db()).unwrap();
    let key = stick("Tech");
    pair_key(&s.data, &key, "SECRET12").unwrap();
    let _ = pair_key(&s.data, &stick("Other"), "wrong");
    assert_eq!(before, std::fs::read(s.data.users_db()).unwrap());
}

// ── pairing ────────────────────────────────────────────────────────────────────────────────

#[test]
fn pairing_needs_the_manager_password_and_is_logged() {
    let s = shop();
    let key = stick("Tech Jay");
    let id = pair_key(&s.data, &key, "secret12").unwrap();

    let admin = AdminDb::open(&s.data).unwrap();
    let k = admin.get(id).unwrap().unwrap();
    assert_eq!((k.label.as_str(), k.approved_by.as_str()), ("Tech Jay", "BOSS"));
    assert_eq!(k.public_key, key.public_hex());
    assert!(k.is_active());

    let log = admin.recent_log(10).unwrap();
    assert_eq!(log[0].action, "pair");
    assert!(log[0].ok);
    assert_eq!(log[0].approved_by.as_deref(), Some("BOSS"));
    assert_eq!(log[0].key_label.as_deref(), Some("Tech Jay"));
}

#[test]
fn a_wrong_or_supervisor_password_does_not_pair_and_is_logged() {
    let s = shop();
    let key = stick("Tech");
    assert!(matches!(pair_key(&s.data, &key, "nope"), Err(Error::BadManagerPassword)));
    assert!(matches!(pair_key(&s.data, &key, "SUPER34"), Err(Error::BadManagerPassword)));

    let admin = AdminDb::open(&s.data).unwrap();
    assert!(admin.list_keys().unwrap().is_empty());
    let log = admin.recent_log(10).unwrap();
    assert_eq!(log.len(), 2);
    assert!(log.iter().all(|e| e.action == "pair" && !e.ok));
}

#[test]
fn the_same_key_cannot_be_paired_twice() {
    let s = shop();
    let key = stick("Tech");
    pair_key(&s.data, &key, "SECRET12").unwrap();
    assert!(matches!(pair_key(&s.data, &key, "SECRET12"), Err(Error::AlreadyPaired)));
    assert_eq!(AdminDb::open(&s.data).unwrap().list_keys().unwrap().len(), 1);
}

// ── sign-in ────────────────────────────────────────────────────────────────────────────────

#[test]
fn a_paired_key_signs_in_and_an_unknown_key_does_not() {
    let s = shop();
    let key = stick("Tech");
    let id = pair_key(&s.data, &key, "SECRET12").unwrap();
    let admin = AdminDb::open(&s.data).unwrap();

    let me = auth::sign_in(&admin, &key.unlock(None).unwrap()).unwrap();
    assert_eq!((me.key_id, me.label.as_str()), (id, "Tech"));

    let stranger = stick("Stranger").unlock(None).unwrap();
    assert!(matches!(auth::sign_in(&admin, &stranger), Err(Error::NotPaired)));

    let log = admin.recent_log(5).unwrap();
    assert_eq!(log[0].action, "sign-in");
    assert!(!log[0].ok, "the refused sign-in is logged");
    assert!(log[1].ok, "so is the good one");
}

#[test]
fn a_signature_only_counts_for_its_own_challenge_and_key() {
    let sk = SigningKey::generate(&mut rand_core::OsRng);
    let public = sk.verifying_key().to_bytes();
    let challenge = new_challenge();
    let sig = sign(&sk, &challenge);
    verify(&public, &challenge, &sig).unwrap();

    let mut other = challenge;
    other[0] ^= 1;
    assert!(matches!(verify(&public, &other, &sig), Err(Error::BadSignature)), "a different challenge");

    let mut bent = sig;
    bent[10] ^= 1;
    assert!(matches!(verify(&public, &challenge, &bent), Err(Error::BadSignature)), "a tampered signature");

    let other_key = SigningKey::generate(&mut rand_core::OsRng).verifying_key().to_bytes();
    assert!(matches!(verify(&other_key, &challenge, &sig), Err(Error::BadSignature)), "a different key");
}

// ── lost stick ─────────────────────────────────────────────────────────────────────────────

#[test]
fn a_lost_stick_is_cancelled_by_a_manager_and_stays_cancelled() {
    let s = shop();
    let lost = stick("Tech (lost)");
    let lost_id = pair_key(&s.data, &lost, "SECRET12").unwrap();
    let new = stick("Tech (new)");
    pair_key(&s.data, &new, "SECRET12").unwrap();

    assert!(matches!(revoke_key(&s.data, lost_id, "lost", "SUPER34"), Err(Error::BadManagerPassword)));
    let k = revoke_key(&s.data, lost_id, "stick lost", "SECRET12").unwrap();
    assert_eq!((k.revoked_by.as_deref(), k.revoked_reason.as_deref()), (Some("BOSS"), Some("stick lost")));

    let admin = AdminDb::open(&s.data).unwrap();
    assert!(matches!(auth::sign_in(&admin, &lost.unlock(None).unwrap()), Err(Error::Revoked)));
    assert!(auth::sign_in(&admin, &new.unlock(None).unwrap()).is_ok(), "the other stick is untouched");
    assert!(matches!(pair_key(&s.data, &lost, "SECRET12"), Err(Error::Revoked)), "a cancelled key cannot be paired again");
    assert!(matches!(revoke_key(&s.data, lost_id, "again", "SECRET12"), Err(Error::AlreadyRevoked(_))));
    assert!(matches!(revoke_key(&s.data, 999, "?", "SECRET12"), Err(Error::KeyNotFound(999))));
}

// ── the log ────────────────────────────────────────────────────────────────────────────────

#[test]
fn every_action_is_logged_and_the_log_cannot_be_edited() {
    let s = shop();
    let key = stick("Tech");
    let id = pair_key(&s.data, &key, "SECRET12").unwrap();
    let admin = AdminDb::open(&s.data).unwrap();
    auth::sign_in(&admin, &key.unlock(None).unwrap()).unwrap();
    revoke_key(&s.data, id, "retired", "SECRET12").unwrap();

    let actions: Vec<String> = admin.recent_log(10).unwrap().into_iter().rev().map(|e| e.action).collect();
    assert_eq!(actions, ["pair", "sign-in", "revoke"]);

    assert!(admin.conn().execute("UPDATE admin_log SET ok = 1", []).is_err());
    assert!(admin.conn().execute("DELETE FROM admin_log", []).is_err());
}

// ── key file ───────────────────────────────────────────────────────────────────────────────

#[test]
fn a_key_file_round_trips_without_a_pin() {
    let k = KeyFile::generate("  Tech Jay ", None).unwrap();
    assert_eq!(k.label, "Tech Jay");
    assert!(!k.is_locked());
    let back = KeyFile::from_text(&k.to_text()).unwrap();
    assert_eq!(back.public, k.public);
    assert_eq!(back.unlock(None).unwrap().verifying_key().to_bytes(), k.public);
}

#[test]
fn a_pin_locks_the_secret_and_a_wrong_pin_fails() {
    let k = KeyFile::generate("Tech", Some("correct horse")).unwrap();
    assert!(k.is_locked());
    assert!(!k.to_text().contains("secret="), "the secret is not stored in the clear");
    let back = KeyFile::from_text(&k.to_text()).unwrap();
    assert_eq!(back.unlock(Some("correct horse")).unwrap().verifying_key().to_bytes(), k.public);
    assert!(matches!(back.unlock(Some("wrong pin")), Err(Error::WrongPin)));
    assert!(matches!(back.unlock(None), Err(Error::WrongPin)));
    assert!(matches!(back.unlock(Some("")), Err(Error::WrongPin)));
}

#[test]
fn a_tampered_key_file_is_refused() {
    // Swapping the public key in a PIN-locked file breaks unlocking (it is bound in as associated data).
    let a = KeyFile::generate("A", Some("123456")).unwrap();
    let b = KeyFile::generate("B", None).unwrap();
    let swapped = a.to_text().replace(&a.public_hex(), &b.public_hex());
    assert!(KeyFile::from_text(&swapped).unwrap().unlock(Some("123456")).is_err());

    // A plain file whose halves do not match is refused.
    let plain = KeyFile::generate("P", None).unwrap();
    let swapped = plain.to_text().replace(&plain.public_hex(), &b.public_hex());
    assert!(matches!(KeyFile::from_text(&swapped).unwrap().unlock(None), Err(Error::BadKeyFile(_))));

    assert!(KeyFile::from_text("hello").is_err());
    assert!(KeyFile::from_text("posadmin-key 1\nlabel=x\n").is_err());
}

#[test]
fn labels_are_checked_and_saving_never_overwrites() {
    assert!(KeyFile::generate("", None).is_err());
    assert!(KeyFile::generate("a\nb", None).is_err());
    assert!(KeyFile::generate(&"x".repeat(65), None).is_err());

    let s = shop();
    let path = s.dir.join("pos-admin.key");
    let k = KeyFile::generate("Tech", None).unwrap();
    k.save_new(&path).unwrap();
    assert!(KeyFile::generate("Other", None).unwrap().save_new(&path).is_err());
    assert_eq!(KeyFile::load(&path).unwrap().public, k.public, "the first key is still there");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    }
}

#[test]
fn admin_db_needs_an_existing_data_folder() {
    let missing = DataDir::new(std::env::temp_dir().join("pos-admin-does-not-exist"));
    assert!(AdminDb::open(&missing).is_err());
}
