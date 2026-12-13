//! Saved connections, settings and secrets. No UI and no protocol code.

pub mod secrets;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Connection {
    pub id: String,
    pub name: String,
    pub host: String,
    pub port: u16,
    /// Empty means "ask when connecting".
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub domain: Option<String>,
    /// Empty means ungrouped.
    #[serde(default)]
    pub group: String,
    /// When false, the desktop keeps the size it had at connect time and is scaled to fit.
    #[serde(default = "yes")]
    pub resize_with_window: bool,
}

fn yes() -> bool {
    true
}

impl Connection {
    pub fn new(name: impl Into<String>, host: impl Into<String>) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            name: name.into(),
            host: host.into(),
            port: 3389,
            username: String::new(),
            domain: None,
            group: String::new(),
            resize_with_window: true,
        }
    }

    /// `host:port`, the key used for trusted certificates.
    pub fn endpoint(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }

    /// `DOMAIN\user`, or just the user name without a domain.
    pub fn account(&self) -> String {
        match &self.domain {
            Some(domain) if !domain.is_empty() => format!("{domain}\\{}", self.username),
            _ => self.username.clone(),
        }
    }

    /// Splits `DOMAIN\user` into its parts and stores them.
    pub fn set_account(&mut self, account: &str) {
        match account.trim().split_once('\\') {
            Some((domain, user)) => {
                self.domain = Some(domain.to_owned());
                self.username = user.to_owned();
            }
            None => {
                self.domain = None;
                self.username = account.trim().to_owned();
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeChoice {
    #[default]
    System,
    Light,
    Dark,
}

/// Everything the app persists except passwords, as one JSON file.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Library {
    #[serde(default)]
    pub theme: ThemeChoice,
    #[serde(default)]
    pub connections: Vec<Connection>,
    /// Endpoint (`host:port`) to the SHA-256 fingerprint the user chose to trust.
    #[serde(default)]
    pub trusted_certificates: BTreeMap<String, String>,
}

impl Library {
    /// `<config dir>/rdm/library.json`, or `RDM_LIBRARY` when set.
    pub fn default_path() -> PathBuf {
        if let Some(path) = std::env::var_os("RDM_LIBRARY") {
            return PathBuf::from(path);
        }
        dirs::config_dir().unwrap_or_else(|| PathBuf::from(".")).join("rdm").join("library.json")
    }

    /// Loads the library; a missing file is an empty library.
    pub fn load(path: &Path) -> Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(text) => serde_json::from_str(&text).with_context(|| format!("{} is not a valid library", path.display())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error).with_context(|| format!("could not read {}", path.display())),
        }
    }

    /// Writes to a temporary file first so a crash cannot leave half a library.
    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let temporary = path.with_extension("json.tmp");
        std::fs::write(&temporary, serde_json::to_string_pretty(self)?)?;
        std::fs::rename(&temporary, path).with_context(|| format!("could not write {}", path.display()))
    }

    pub fn get(&self, id: &str) -> Option<&Connection> {
        self.connections.iter().find(|c| c.id == id)
    }

    /// Adds the connection, or replaces the one with the same id.
    pub fn upsert(&mut self, connection: Connection) {
        match self.connections.iter_mut().find(|c| c.id == connection.id) {
            Some(existing) => *existing = connection,
            None => self.connections.push(connection),
        }
    }

    pub fn remove(&mut self, id: &str) -> Option<Connection> {
        let index = self.connections.iter().position(|c| c.id == id)?;
        Some(self.connections.remove(index))
    }

    /// Group names in alphabetical order, each with its connections sorted by
    /// name. Ungrouped connections come last under an empty name.
    pub fn grouped(&self) -> Vec<(String, Vec<&Connection>)> {
        let mut groups: BTreeMap<(bool, String), Vec<&Connection>> = BTreeMap::new();
        for connection in &self.connections {
            groups.entry((connection.group.is_empty(), connection.group.clone())).or_default().push(connection);
        }
        groups
            .into_iter()
            .map(|((_, name), mut items)| {
                items.sort_by_key(|c| c.name.to_lowercase());
                (name, items)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Library {
        let mut library = Library::default();
        let mut sql = Connection::new("sql-primary", "sql.example");
        sql.group = "Production".into();
        sql.set_account("CORP\\admin");
        let mut web = Connection::new("Web-01", "web.example");
        web.group = "Production".into();
        let loose = Connection::new("laptop", "10.0.0.5");
        let mut lab = Connection::new("lab", "lab.example");
        lab.group = "Lab".into();
        for c in [web, sql, loose, lab] {
            library.upsert(c);
        }
        library
    }

    #[test]
    fn save_then_load_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("library.json");
        let mut library = sample();
        library.theme = ThemeChoice::Dark;
        library.trusted_certificates.insert("sql.example:3389".into(), "AA:BB".into());
        library.save(&path).unwrap();
        assert_eq!(Library::load(&path).unwrap(), library);
    }

    #[test]
    fn older_files_without_newer_fields_still_load_with_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.json");
        std::fs::write(&path, r#"{"connections":[{"id":"a","name":"n","host":"h","port":3389}]}"#).unwrap();
        let library = Library::load(&path).unwrap();
        assert!(library.connections[0].resize_with_window);
        assert_eq!(library.theme, ThemeChoice::System);
    }

    #[test]
    fn missing_file_is_an_empty_library() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(Library::load(&dir.path().join("none.json")).unwrap(), Library::default());
    }

    #[test]
    fn corrupt_file_is_an_error_not_data_loss() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.json");
        std::fs::write(&path, "{ not json").unwrap();
        assert!(Library::load(&path).is_err());
    }

    #[test]
    fn groups_are_sorted_with_ungrouped_last() {
        let library = sample();
        let groups = library.grouped();
        let names: Vec<_> = groups.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, ["Lab", "Production", ""]);
        let production: Vec<_> = groups[1].1.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(production, ["sql-primary", "Web-01"]);
    }

    #[test]
    fn account_splits_and_joins_the_domain() {
        let mut c = Connection::new("a", "b");
        c.set_account("CORP\\admin");
        assert_eq!((c.domain.as_deref(), c.username.as_str()), (Some("CORP"), "admin"));
        assert_eq!(c.account(), "CORP\\admin");
        c.set_account(" local ");
        assert_eq!((c.domain.as_deref(), c.account().as_str()), (None, "local"));
    }

    #[test]
    fn upsert_replaces_and_remove_deletes() {
        let mut library = sample();
        let mut edited = library.connections[0].clone();
        edited.name = "renamed".into();
        let id = edited.id.clone();
        library.upsert(edited);
        assert_eq!(library.connections.len(), 4);
        assert_eq!(library.get(&id).unwrap().name, "renamed");
        assert!(library.remove(&id).is_some());
        assert!(library.get(&id).is_none());
    }
}
