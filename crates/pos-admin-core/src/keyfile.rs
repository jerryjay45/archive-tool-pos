//! The key file that lives on the USB stick: an Ed25519 key pair, with the secret half optionally
//! locked by a PIN (Argon2id -> ChaCha20-Poly1305). The public half is always readable, so the stick
//! can be paired without a PIN. A forgotten PIN means making a new key and pairing it again.
//!
//! Text format, one `name=value` per line:
//! ```text
//! posadmin-key 1
//! label=Tech Jay
//! public=<64 hex>
//! secret=<64 hex>                      (no PIN)
//! salt=<32 hex> / nonce=<24 hex> / secret_enc=<hex>   (PIN set)
//! ```

use crate::error::{Error, Result};
use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::{aead::Aead, aead::Payload, ChaCha20Poly1305, Key, KeyInit, Nonce};
use ed25519_dalek::SigningKey;
use rand_core::{OsRng, RngCore};
use std::path::Path;

const MAGIC: &str = "posadmin-key 1";
/// Argon2id: 19 MiB, 2 passes, 1 lane (OWASP's minimum recommendation), fixed so old files stay readable.
const KDF_M_KIB: u32 = 19_456;
const KDF_T: u32 = 2;
const KDF_P: u32 = 1;

#[derive(Debug, Clone)]
enum Secret {
    Plain([u8; 32]),
    Locked { salt: [u8; 16], nonce: [u8; 12], ct: Vec<u8> },
}

#[derive(Debug, Clone)]
pub struct KeyFile {
    pub label: String,
    pub public: [u8; 32],
    secret: Secret,
}

fn check_label(label: &str) -> Result<String> {
    let label = label.trim();
    if label.is_empty() || label.chars().count() > 64 || label.contains(['\n', '\r', '=']) {
        return Err(Error::Invalid("the label must be 1 to 64 characters, with no '=' or line breaks".into()));
    }
    Ok(label.to_string())
}

fn derive(pin: &str, salt: &[u8; 16]) -> Result<[u8; 32]> {
    let params = Params::new(KDF_M_KIB, KDF_T, KDF_P, Some(32))
        .map_err(|e| Error::BadKeyFile(e.to_string()))?;
    let mut out = [0u8; 32];
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(pin.as_bytes(), salt, &mut out)
        .map_err(|e| Error::BadKeyFile(e.to_string()))?;
    Ok(out)
}

impl KeyFile {
    /// Make a new key pair. `pin` of `None` or empty means no PIN.
    pub fn generate(label: &str, pin: Option<&str>) -> Result<KeyFile> {
        let label = check_label(label)?;
        let sk = SigningKey::generate(&mut OsRng);
        let public = sk.verifying_key().to_bytes();
        let secret = match pin.filter(|p| !p.is_empty()) {
            None => Secret::Plain(sk.to_bytes()),
            Some(pin) => {
                let mut salt = [0u8; 16];
                let mut nonce = [0u8; 12];
                OsRng.fill_bytes(&mut salt);
                OsRng.fill_bytes(&mut nonce);
                let key = derive(pin, &salt)?;
                let cipher = ChaCha20Poly1305::new(Key::from_slice(&key));
                // The public key is bound in as associated data, so swapping it in the file breaks unlocking.
                let ct = cipher
                    .encrypt(Nonce::from_slice(&nonce), Payload { msg: &sk.to_bytes(), aad: &public })
                    .map_err(|_| Error::BadKeyFile("could not lock the key".into()))?;
                Secret::Locked { salt, nonce, ct }
            }
        };
        Ok(KeyFile { label, public, secret })
    }

    pub fn is_locked(&self) -> bool {
        matches!(self.secret, Secret::Locked { .. })
    }

    pub fn public_hex(&self) -> String {
        hex::encode(self.public)
    }

    /// Get the signing key. A locked key needs the right PIN; a plain key ignores `pin`.
    pub fn unlock(&self, pin: Option<&str>) -> Result<SigningKey> {
        let sk = match &self.secret {
            Secret::Plain(bytes) => SigningKey::from_bytes(bytes),
            Secret::Locked { salt, nonce, ct } => {
                let pin = pin.filter(|p| !p.is_empty()).ok_or(Error::WrongPin)?;
                let key = derive(pin, salt)?;
                let cipher = ChaCha20Poly1305::new(Key::from_slice(&key));
                let plain = cipher
                    .decrypt(Nonce::from_slice(nonce), Payload { msg: ct, aad: &self.public })
                    .map_err(|_| Error::WrongPin)?;
                let bytes: [u8; 32] = plain.try_into().map_err(|_| Error::BadKeyFile("secret has the wrong size".into()))?;
                SigningKey::from_bytes(&bytes)
            }
        };
        if sk.verifying_key().to_bytes() != self.public {
            return Err(Error::BadKeyFile("the public and secret halves do not belong together".into()));
        }
        Ok(sk)
    }

    pub fn to_text(&self) -> String {
        let mut s = format!("{MAGIC}\nlabel={}\npublic={}\n", self.label, self.public_hex());
        match &self.secret {
            Secret::Plain(b) => s.push_str(&format!("secret={}\n", hex::encode(b))),
            Secret::Locked { salt, nonce, ct } => s.push_str(&format!(
                "kdf=argon2id-m{KDF_M_KIB}-t{KDF_T}-p{KDF_P}\nsalt={}\nnonce={}\nsecret_enc={}\n",
                hex::encode(salt),
                hex::encode(nonce),
                hex::encode(ct)
            )),
        }
        s
    }

    pub fn from_text(text: &str) -> Result<KeyFile> {
        let bad = |why: &str| Error::BadKeyFile(why.to_string());
        let mut lines = text.lines();
        if lines.next().map(str::trim) != Some(MAGIC) {
            return Err(bad("this is not a pos-admin key file"));
        }
        let get = |name: &str| -> Option<&str> {
            text.lines().skip(1).find_map(|l| l.strip_prefix(name).and_then(|r| r.strip_prefix('=')))
        };
        let label = check_label(get("label").ok_or_else(|| bad("no label"))?)?;
        let public: [u8; 32] = hex::decode(get("public").ok_or_else(|| bad("no public key"))?.trim())
            .ok()
            .and_then(|v| v.try_into().ok())
            .ok_or_else(|| bad("the public key is damaged"))?;
        let secret = if let Some(s) = get("secret") {
            Secret::Plain(hex::decode(s.trim()).ok().and_then(|v| v.try_into().ok()).ok_or_else(|| bad("the secret key is damaged"))?)
        } else {
            let want = format!("argon2id-m{KDF_M_KIB}-t{KDF_T}-p{KDF_P}");
            if get("kdf").map(str::trim) != Some(want.as_str()) {
                return Err(bad("unknown PIN settings"));
            }
            let salt = hex::decode(get("salt").ok_or_else(|| bad("no salt"))?.trim()).ok().and_then(|v| v.try_into().ok()).ok_or_else(|| bad("the salt is damaged"))?;
            let nonce = hex::decode(get("nonce").ok_or_else(|| bad("no nonce"))?.trim()).ok().and_then(|v| v.try_into().ok()).ok_or_else(|| bad("the nonce is damaged"))?;
            let ct = hex::decode(get("secret_enc").ok_or_else(|| bad("no secret"))?.trim()).map_err(|_| bad("the secret key is damaged"))?;
            Secret::Locked { salt, nonce, ct }
        };
        Ok(KeyFile { label, public, secret })
    }

    /// Write the file; refuses to overwrite an existing key (a lost key file is a lost identity).
    pub fn save_new(&self, path: &Path) -> Result<()> {
        use std::io::Write;
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(path).map_err(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                Error::Invalid(format!("{} already exists; it was not replaced", path.display()))
            } else {
                Error::Io(e)
            }
        })?;
        f.write_all(self.to_text().as_bytes())?;
        f.sync_all()?;
        Ok(())
    }

    pub fn load(path: &Path) -> Result<KeyFile> {
        KeyFile::from_text(&std::fs::read_to_string(path)?)
    }
}
