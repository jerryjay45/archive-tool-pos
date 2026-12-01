use std::path::{Path, PathBuf};

/// The folder that holds the shop's database files (`users.db`, `checkout.db`, ...).
#[derive(Debug, Clone)]
pub struct DataDir(PathBuf);

impl DataDir {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        DataDir(path.into())
    }

    /// Same rules as the Python app's `config.py` for installed builds:
    /// `MERCHANTPOS_HOME/data`, else `C:\MerchantPOS\data` on Windows, else
    /// `~/.local/share/merchantpos/data`. A source or portable Python run keeps its data next to the app,
    /// which the tool cannot guess, so it is pointed at that folder with `--data`.
    pub fn default_location() -> Self {
        if let Some(home) = std::env::var_os("MERCHANTPOS_HOME").filter(|v| !v.is_empty()) {
            return DataDir(PathBuf::from(home).join("data"));
        }
        if cfg!(windows) {
            let drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".to_string());
            return DataDir(PathBuf::from(format!("{drive}\\MerchantPOS")).join("data"));
        }
        let base = std::env::var_os("XDG_DATA_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local").join("share")))
            .unwrap_or_else(|| PathBuf::from("."));
        DataDir(base.join("merchantpos").join("data"))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
    pub fn users_db(&self) -> PathBuf {
        self.0.join("users.db")
    }
    pub fn admin_db(&self) -> PathBuf {
        self.0.join("admin.db")
    }
    pub fn config_db(&self) -> PathBuf {
        self.0.join("config.db")
    }
    pub fn checkout_db(&self) -> PathBuf {
        self.0.join("checkout.db")
    }
    pub fn products_db(&self) -> PathBuf {
        self.0.join("products.db")
    }
}
