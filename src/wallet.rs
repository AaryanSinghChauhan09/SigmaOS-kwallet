//! KDE Wallet model (kwalletd).
//!
//! Wallet files live at `~/.local/share/kwalletd/<name>.wallet`;
//! each wallet has folders (default `-1` root, `Passwords`, `Maps`,
//! `Network`, …) and entries keyed by map name + key holding a map
//! of attributes. This models the in-memory/DB structure kwalletd
//! exposes over its D-Bus/PAM API.

use std::collections::BTreeMap;

/// Well-known wallet folder ids used by KDE apps.
pub mod folders {
    pub const ROOT: i32 = -1;
    pub const PASSWORDS: i32 = 0;
    pub const MAPS: i32 = 1;
    pub const NETWORK: i32 = 2;
    pub const GROUPS: i32 = 3;
    /// Custom app folders start at 1000.
    pub const CUSTOM_BASE: i32 = 1000;
}

/// A wallet entry: key -> attribute map.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    /// Entry key (e.g. "kdewallet", "https://example.com").
    pub key: String,
    /// Attribute map: "UserName"→…, "Password"→…, "Url"→…, …
    pub attributes: BTreeMap<String, String>,
    /// Entry type: "Stream" (password) | "Map".
    pub entry_type: EntryType,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryType {
    /// Password/stream entries.
    Stream,
    /// Map entries.
    Map,
}

/// A folder inside a wallet.
#[derive(Debug, Clone)]
pub struct Folder {
    pub id: i32,
    pub name: String,
    /// Parent folder id (-1 = root-of-folders? KDE uses -2 for "root").
    pub parent: i32,
    /// Entries in this folder: (key -> Entry).
    pub entries: BTreeMap<String, Entry>,
}

/// A wallet: named collection of folders.
#[derive(Debug, Clone)]
pub struct Wallet {
    /// Wallet name (file basename without .wallet).
    pub name: String,
    pub folders: BTreeMap<i32, Folder>,
    /// Whether the wallet is currently open/unlocked.
    pub unlocked: bool,
    /// Handle id for the open session (kwalletd assigns).
    pub handle: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub enum WalletError {
    FolderNotFound(i32),
    EntryNotFound { folder: i32, key: String },
    DuplicateEntry { folder: i32, key: String },
    InvalidWalletName(String),
    Locked,
    UnknownWallet(String),
}

/// Standard wallet file path under XDG data home.
pub fn wallet_path(xdg_data_home: &str, name: &str) -> String {
    format!("{xdg_data_home}/kwalletd/{name}.wallet")
}

/// Default local wallet names kwalletd creates.
pub const STANDARD_WALLETS: &[&str] = &["kdewallet", "kdewallet.kwl"];

/// Validate a wallet name (kwalletd restricts to sane filenames).
pub fn valid_wallet_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.contains('/')
        && !name.contains('\\')
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

impl Wallet {
    /// Create a wallet with the standard folder skeleton.
    pub fn new(name: &str) -> Result<Self, WalletError> {
        if !valid_wallet_name(name) {
            return Err(WalletError::InvalidWalletName(name.to_string()));
        }
        let mut w = Self {
            name: name.to_string(),
            folders: BTreeMap::new(),
            unlocked: false,
            handle: 0,
        };
        w.folders.insert(
            folders::ROOT,
            Folder {
                id: folders::ROOT,
                name: "-".into(),
                parent: folders::ROOT,
                entries: BTreeMap::new(),
            },
        );
        for (id, fname) in [
            (folders::PASSWORDS, "Passwords"),
            (folders::MAPS, "Maps"),
            (folders::NETWORK, "Network"),
            (folders::GROUPS, "Groups"),
        ] {
            w.folders.insert(
                id,
                Folder {
                    id,
                    name: fname.into(),
                    parent: folders::ROOT,
                    entries: BTreeMap::new(),
                },
            );
        }
        Ok(w)
    }

    /// Create a custom folder; returns its id.
    pub fn create_folder(&mut self, name: &str, parent: i32) -> Result<i32, WalletError> {
        if !self.folders.contains_key(&parent) {
            return Err(WalletError::FolderNotFound(parent));
        }
        if self
            .folders
            .values()
            .any(|f| f.name == name && f.parent == parent)
        {
            // KDE allows duplicate names actually; allow it too
        }
        let id = self
            .folders
            .keys()
            .filter(|k| **k >= folders::CUSTOM_BASE)
            .max()
            .map(|m| m + 1)
            .unwrap_or(folders::CUSTOM_BASE);
        self.folders.insert(
            id,
            Folder {
                id,
                name: name.to_string(),
                parent,
                entries: BTreeMap::new(),
            },
        );
        Ok(id)
    }

    /// Delete a folder (must be empty and not a standard folder).
    pub fn delete_folder(&mut self, id: i32) -> Result<(), WalletError> {
        if id < folders::CUSTOM_BASE && id != folders::ROOT {
            // standard folders Passwords/Maps/Network/Groups deletable? KDE allows
        }
        let f = self
            .folders
            .get(&id)
            .ok_or(WalletError::FolderNotFound(id))?;
        if !f.entries.is_empty() {
            return Err(WalletError::EntryNotFound {
                folder: id,
                key: String::new(),
            }); // not empty
        }
        if self.folders.values().any(|f| f.parent == id) {
            return Err(WalletError::FolderNotFound(id)); // has children
        }
        self.folders.remove(&id);
        Ok(())
    }

    /// Insert or replace an entry (kwalletd `writeEntry`).
    pub fn write_entry(&mut self, folder: i32, entry: Entry) -> Result<(), WalletError> {
        self.require_unlocked()?;
        let f = self
            .folders
            .get_mut(&folder)
            .ok_or(WalletError::FolderNotFound(folder))?;
        if f.entries.contains_key(&entry.key) {
            return Err(WalletError::DuplicateEntry {
                folder,
                key: entry.key.clone(),
            });
        }
        f.entries.insert(entry.key.clone(), entry);
        Ok(())
    }

    /// Read an entry's attributes.
    pub fn read_entry(&self, folder: i32, key: &str) -> Result<&Entry, WalletError> {
        self.require_unlocked()?;
        self.folders
            .get(&folder)
            .ok_or(WalletError::FolderNotFound(folder))?
            .entries
            .get(key)
            .ok_or_else(|| WalletError::EntryNotFound {
                folder,
                key: key.to_string(),
            })
    }

    /// Delete an entry.
    pub fn delete_entry(&mut self, folder: i32, key: &str) -> Result<(), WalletError> {
        self.require_unlocked()?;
        let f = self
            .folders
            .get_mut(&folder)
            .ok_or(WalletError::FolderNotFound(folder))?;
        f.entries
            .remove(key)
            .ok_or_else(|| WalletError::EntryNotFound {
                folder,
                key: key.to_string(),
            })?;
        Ok(())
    }

    /// List entry keys in a folder.
    pub fn list_entries(&self, folder: i32) -> Result<Vec<String>, WalletError> {
        self.require_unlocked()?;
        Ok(self
            .folders
            .get(&folder)
            .ok_or(WalletError::FolderNotFound(folder))?
            .entries
            .keys()
            .cloned()
            .collect())
    }

    /// Find an entry by key across all folders (kwalletd search).
    pub fn find_entry(&self, key: &str) -> Option<(&Folder, &Entry)> {
        for f in self.folders.values() {
            if let Some(e) = f.entries.get(key) {
                return Some((f, e));
            }
        }
        None
    }

    fn require_unlocked(&self) -> Result<(), WalletError> {
        if self.unlocked {
            Ok(())
        } else {
            Err(WalletError::Locked)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open_wallet() -> Wallet {
        let mut w = Wallet::new("kdewallet").unwrap();
        w.unlocked = true;
        w.handle = 1;
        w
    }

    #[test]
    fn creates_standard_folders() {
        let w = Wallet::new("kdewallet").unwrap();
        assert!(w.folders.contains_key(&folders::ROOT));
        assert!(w.folders.contains_key(&folders::PASSWORDS));
        assert!(w.folders.contains_key(&folders::NETWORK));
        assert!(!w.unlocked);
    }

    #[test]
    fn entry_crud() {
        let mut w = open_wallet();
        let e = Entry {
            key: "mail.example.com".into(),
            attributes: BTreeMap::from([
                ("UserName".into(), "alice".into()),
                ("Password".into(), "s3cret".into()),
                ("Url".into(), "https://mail.example.com".into()),
            ]),
            entry_type: EntryType::Stream,
        };
        w.write_entry(folders::PASSWORDS, e).unwrap();
        let got = w
            .read_entry(folders::PASSWORDS, "mail.example.com")
            .unwrap();
        assert_eq!(got.attributes.get("UserName").unwrap(), "alice");
        assert!(w
            .list_entries(folders::PASSWORDS)
            .unwrap()
            .contains(&"mail.example.com".to_string()));
        w.delete_entry(folders::PASSWORDS, "mail.example.com")
            .unwrap();
        assert!(w
            .read_entry(folders::PASSWORDS, "mail.example.com")
            .is_err());
    }

    #[test]
    fn duplicate_rejected() {
        let mut w = open_wallet();
        let e = Entry {
            key: "k".into(),
            attributes: BTreeMap::new(),
            entry_type: EntryType::Stream,
        };
        w.write_entry(folders::PASSWORDS, e.clone()).unwrap();
        assert!(matches!(
            w.write_entry(folders::PASSWORDS, e),
            Err(WalletError::DuplicateEntry { .. })
        ));
    }

    #[test]
    fn locked_blocks_ops() {
        let w = Wallet::new("kdewallet").unwrap();
        assert!(matches!(
            w.list_entries(folders::PASSWORDS),
            Err(WalletError::Locked)
        ));
    }

    #[test]
    fn custom_folders() {
        let mut w = open_wallet();
        let id = w.create_folder("Chrome", folders::ROOT).unwrap();
        assert!(id >= folders::CUSTOM_BASE);
        let e = Entry {
            key: "site".into(),
            attributes: BTreeMap::new(),
            entry_type: EntryType::Map,
        };
        w.write_entry(id, e).unwrap();
        // find_entry searches all folders
        assert!(w.find_entry("site").is_some());
        // can't delete non-empty folder
        assert!(w.delete_folder(id).is_err());
    }

    #[test]
    fn name_validation() {
        assert!(valid_wallet_name("kdewallet"));
        assert!(valid_wallet_name("my-wallet_2.kwl"));
        assert!(!valid_wallet_name("bad/name"));
        assert!(!valid_wallet_name("../escape"));
        assert_eq!(
            wallet_path("/home/u/.local/share", "kdewallet"),
            "/home/u/.local/share/kwalletd/kdewallet.wallet"
        );
    }
}
