//! The library on disk: one SQLite database.
//!
//! The app keeps the whole [`Library`] in memory and hands it to [`Store::save`] after a
//! change. The store compares it with what it last saved and writes only the rows that
//! differ, in one transaction, so two copies of the app open at once do not undo each
//! other's changes to different connections.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context as _, Result};
use rusqlite::{Connection as Db, OptionalExtension as _, Transaction, params};

use crate::{Connection, GroupSettings, Library, Resolution, Setting, TagColor};
#[cfg(test)]
use crate::{GliffScreen, KeyboardMode, Protocol, ThemeChoice};

/// Bumped with each change to the tables; `migrate` brings older databases up to date.
const SCHEMA_VERSION: i32 = 2;

const SCHEMA: &str = "
CREATE TABLE settings (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
CREATE TABLE connections (
    id                 TEXT PRIMARY KEY,
    name               TEXT NOT NULL,
    host               TEXT NOT NULL,
    port               INTEGER NOT NULL,
    username           TEXT NOT NULL,
    domain             TEXT,
    group_name         TEXT NOT NULL,
    resize_with_window INTEGER NOT NULL,
    resolution         TEXT NOT NULL,
    width              INTEGER,
    height             INTEGER,
    share_clipboard    INTEGER NOT NULL,
    auto_reconnect     INTEGER NOT NULL,
    last_connected     INTEGER,
    favorite           INTEGER NOT NULL,
    keyboard           TEXT NOT NULL,
    inherit            TEXT NOT NULL
);
CREATE TABLE group_settings (
    name               TEXT PRIMARY KEY,
    username           TEXT NOT NULL,
    domain             TEXT,
    resize_with_window INTEGER NOT NULL,
    resolution         TEXT NOT NULL,
    width              INTEGER,
    height             INTEGER,
    share_clipboard    INTEGER NOT NULL,
    keyboard           TEXT NOT NULL,
    auto_reconnect     INTEGER NOT NULL
);
CREATE TABLE group_colors (
    name  TEXT PRIMARY KEY,
    color TEXT NOT NULL
);
CREATE TABLE collapsed_groups (
    name TEXT PRIMARY KEY
);
CREATE TABLE trusted_certificates (
    endpoint    TEXT PRIMARY KEY,
    fingerprint TEXT NOT NULL
);
";

/// Version 2: Gliff connections beside RDP ones.
const ADD_GLIFF: &str = "
ALTER TABLE connections ADD COLUMN protocol     TEXT NOT NULL DEFAULT 'rdp';
ALTER TABLE connections ADD COLUMN gliff_screen TEXT NOT NULL DEFAULT 'mirror';
ALTER TABLE connections ADD COLUMN full_colour  INTEGER NOT NULL DEFAULT 0;
";

/// An open library database.
pub struct Store {
    db: Db,
    /// What the database held after the last load or save; `save` writes the difference.
    saved: Library,
}

impl Store {
    /// `<config dir>/rdm/library.db`, or `RDM_LIBRARY` when set.
    pub fn default_path() -> PathBuf {
        if let Some(path) = std::env::var_os("RDM_LIBRARY") {
            return PathBuf::from(path);
        }
        dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("rdm")
            .join("library.db")
    }

    /// Opens the database, creating it if needed. While the database is empty it takes in
    /// `library.json` from the same folder, if there is one, then renames that file so it
    /// is kept as a backup but not read again. A JSON file that cannot be read fails the
    /// open, so nothing is saved over it.
    pub fn open(path: &Path) -> Result<(Self, Library)> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("could not create {}", parent.display()))?;
        }
        let mut db =
            Db::open(path).with_context(|| format!("could not open {}", path.display()))?;
        // Another copy of the app may be writing; wait for it rather than fail.
        db.busy_timeout(Duration::from_secs(5))?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.pragma_update(None, "foreign_keys", true)?;
        migrate(&mut db).with_context(|| format!("{} is unusable", path.display()))?;
        let mut store = Self {
            db,
            saved: Library::default(),
        };
        let json = path.with_file_name("library.json");
        if json.exists() && store.is_empty()? {
            let library = Library::load_json(&json)?;
            store.save(&library)?;
            let backup = path.with_file_name("library.json.imported");
            std::fs::rename(&json, &backup).with_context(|| {
                format!("could not rename {} after importing it", json.display())
            })?;
        }
        let library = store.load()?;
        store.saved = library.clone();
        Ok((store, library))
    }

    fn is_empty(&self) -> Result<bool> {
        let rows: i64 = self.db.query_row(
            "SELECT (SELECT count(*) FROM connections) + (SELECT count(*) FROM settings)
                  + (SELECT count(*) FROM group_settings) + (SELECT count(*) FROM group_colors)
                  + (SELECT count(*) FROM trusted_certificates)",
            [],
            |row| row.get(0),
        )?;
        Ok(rows == 0)
    }

    fn load(&self) -> Result<Library> {
        let db = &self.db;
        let setting = |key: &str| -> Result<Option<String>> {
            Ok(db
                .query_row("SELECT value FROM settings WHERE key = ?1", [key], |row| {
                    row.get(0)
                })
                .optional()?)
        };
        let mut library = Library::default();
        if let Some(theme) = setting("theme")? {
            library.theme = from_text(&theme)?;
        }
        if let Some(check) = setting("check_for_updates")? {
            library.check_for_updates = check == "1";
        }

        let mut statement = db.prepare(
            "SELECT id, name, host, port, username, domain, group_name, resize_with_window,
                    resolution, width, height, share_clipboard, auto_reconnect, last_connected,
                    favorite, keyboard, inherit, protocol, gliff_screen, full_colour
             FROM connections ORDER BY rowid",
        )?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            let inherit: String = row.get(16)?;
            library.connections.push(Connection {
                id: row.get(0)?,
                name: row.get(1)?,
                host: row.get(2)?,
                port: row.get(3)?,
                username: row.get(4)?,
                domain: row.get(5)?,
                group: row.get(6)?,
                resize_with_window: row.get(7)?,
                resolution: resolution(&row.get::<_, String>(8)?, row.get(9)?, row.get(10)?)?,
                share_clipboard: row.get(11)?,
                auto_reconnect: row.get(12)?,
                last_connected: row.get(13)?,
                favorite: row.get(14)?,
                keyboard: from_text(&row.get::<_, String>(15)?)?,
                inherit: inherit
                    .split(',')
                    .filter(|s| !s.is_empty())
                    .map(from_text::<Setting>)
                    .collect::<Result<_>>()?,
                protocol: from_text(&row.get::<_, String>(17)?)?,
                gliff_screen: from_text(&row.get::<_, String>(18)?)?,
                full_colour: row.get(19)?,
            });
        }

        let mut statement = db.prepare(
            "SELECT name, username, domain, resize_with_window, resolution, width, height,
                    share_clipboard, keyboard, auto_reconnect
             FROM group_settings",
        )?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            library.groups.insert(
                row.get(0)?,
                GroupSettings {
                    username: row.get(1)?,
                    domain: row.get(2)?,
                    resize_with_window: row.get(3)?,
                    resolution: resolution(&row.get::<_, String>(4)?, row.get(5)?, row.get(6)?)?,
                    share_clipboard: row.get(7)?,
                    keyboard: from_text(&row.get::<_, String>(8)?)?,
                    auto_reconnect: row.get(9)?,
                },
            );
        }

        let mut statement = db.prepare("SELECT name, color FROM group_colors")?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            library.group_colors.insert(
                row.get(0)?,
                from_text::<TagColor>(&row.get::<_, String>(1)?)?,
            );
        }

        let mut statement = db.prepare("SELECT name FROM collapsed_groups")?;
        library.collapsed_groups = statement
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;

        let mut statement = db.prepare("SELECT endpoint, fingerprint FROM trusted_certificates")?;
        library.trusted_certificates = statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(library)
    }

    /// Writes what changed since the last save, all or nothing.
    pub fn save(&mut self, library: &Library) -> Result<()> {
        let tx = self.db.transaction()?;
        let saved = &self.saved;
        if library.theme != saved.theme {
            set_setting(&tx, "theme", &to_text(library.theme))?;
        }
        if library.check_for_updates != saved.check_for_updates {
            let value = if library.check_for_updates { "1" } else { "0" };
            set_setting(&tx, "check_for_updates", value)?;
        }

        let before: BTreeMap<&str, &Connection> = saved
            .connections
            .iter()
            .map(|c| (c.id.as_str(), c))
            .collect();
        for connection in &library.connections {
            if before.get(connection.id.as_str()) != Some(&connection) {
                write_connection(&tx, connection)?;
            }
        }
        let now: BTreeSet<&str> = library.connections.iter().map(|c| c.id.as_str()).collect();
        for id in before.keys().filter(|id| !now.contains(*id)) {
            tx.execute("DELETE FROM connections WHERE id = ?1", [id])?;
        }

        sync_map(
            &tx,
            &saved.groups,
            &library.groups,
            "group_settings",
            write_group,
        )?;
        sync_map(
            &tx,
            &saved.group_colors,
            &library.group_colors,
            "group_colors",
            |tx, name, color| {
                tx.execute(
                    "INSERT OR REPLACE INTO group_colors (name, color) VALUES (?1, ?2)",
                    params![name, to_text(*color)],
                )?;
                Ok(())
            },
        )?;
        let collapsed = |set: &BTreeSet<String>| -> BTreeMap<String, ()> {
            set.iter().map(|name| (name.clone(), ())).collect()
        };
        sync_map(
            &tx,
            &collapsed(&saved.collapsed_groups),
            &collapsed(&library.collapsed_groups),
            "collapsed_groups",
            |tx, name, _| {
                tx.execute(
                    "INSERT OR REPLACE INTO collapsed_groups (name) VALUES (?1)",
                    [name],
                )?;
                Ok(())
            },
        )?;
        sync_map(
            &tx,
            &saved.trusted_certificates,
            &library.trusted_certificates,
            "trusted_certificates",
            |tx, endpoint, fingerprint| {
                tx.execute(
                    "INSERT OR REPLACE INTO trusted_certificates (endpoint, fingerprint)
                     VALUES (?1, ?2)",
                    params![endpoint, fingerprint],
                )?;
                Ok(())
            },
        )?;
        tx.commit().context("could not save your connections")?;
        self.saved = library.clone();
        Ok(())
    }
}

/// Creates the tables in a new database, or upgrades an older one.
fn migrate(db: &mut Db) -> Result<()> {
    let version: i32 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
    anyhow::ensure!(
        version <= SCHEMA_VERSION,
        "it was written by a newer version of the app"
    );
    if version == SCHEMA_VERSION {
        return Ok(());
    }
    let tx = db.transaction()?;
    if version < 1 {
        tx.execute_batch(SCHEMA)?;
    }
    if version < 2 {
        tx.execute_batch(ADD_GLIFF)?;
    }
    tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    tx.commit()?;
    Ok(())
}

fn set_setting(tx: &Transaction, key: &str, value: &str) -> Result<()> {
    tx.execute(
        "INSERT OR REPLACE INTO settings (key, value) VALUES (?1, ?2)",
        params![key, value],
    )?;
    Ok(())
}

/// Writes rows that are new or changed, and deletes rows whose key is gone, in a table
/// keyed by its first column.
fn sync_map<V: PartialEq>(
    tx: &Transaction,
    before: &BTreeMap<String, V>,
    now: &BTreeMap<String, V>,
    table: &str,
    write: impl Fn(&Transaction, &str, &V) -> Result<()>,
) -> Result<()> {
    for (key, value) in now {
        if before.get(key) != Some(value) {
            write(tx, key, value)?;
        }
    }
    let key_column = match table {
        "trusted_certificates" => "endpoint",
        _ => "name",
    };
    for key in before.keys().filter(|key| !now.contains_key(*key)) {
        tx.execute(
            &format!("DELETE FROM {table} WHERE {key_column} = ?1"),
            [key],
        )?;
    }
    Ok(())
}

fn write_connection(tx: &Transaction, c: &Connection) -> Result<()> {
    let (kind, width, height) = resolution_parts(c.resolution);
    let inherit: Vec<String> = c.inherit.iter().map(|s| to_text(*s)).collect();
    // An update keeps the row's place, so the library keeps the order connections were added.
    let changed = tx.execute(
        "UPDATE connections SET name = ?2, host = ?3, port = ?4, username = ?5, domain = ?6,
            group_name = ?7, resize_with_window = ?8, resolution = ?9, width = ?10,
            height = ?11, share_clipboard = ?12, auto_reconnect = ?13, last_connected = ?14,
            favorite = ?15, keyboard = ?16, inherit = ?17, protocol = ?18,
            gliff_screen = ?19, full_colour = ?20
         WHERE id = ?1",
        params![
            c.id,
            c.name,
            c.host,
            c.port,
            c.username,
            c.domain,
            c.group,
            c.resize_with_window,
            kind,
            width,
            height,
            c.share_clipboard,
            c.auto_reconnect,
            c.last_connected,
            c.favorite,
            to_text(c.keyboard),
            inherit.join(","),
            to_text(c.protocol),
            to_text(c.gliff_screen),
            c.full_colour,
        ],
    )?;
    if changed == 0 {
        tx.execute(
            "INSERT INTO connections (id, name, host, port, username, domain, group_name,
                resize_with_window, resolution, width, height, share_clipboard, auto_reconnect,
                last_connected, favorite, keyboard, inherit, protocol, gliff_screen, full_colour)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17,
                ?18, ?19, ?20)",
            params![
                c.id,
                c.name,
                c.host,
                c.port,
                c.username,
                c.domain,
                c.group,
                c.resize_with_window,
                kind,
                width,
                height,
                c.share_clipboard,
                c.auto_reconnect,
                c.last_connected,
                c.favorite,
                to_text(c.keyboard),
                inherit.join(","),
                to_text(c.protocol),
                to_text(c.gliff_screen),
                c.full_colour,
            ],
        )?;
    }
    Ok(())
}

fn write_group(tx: &Transaction, name: &str, g: &GroupSettings) -> Result<()> {
    let (kind, width, height) = resolution_parts(g.resolution);
    tx.execute(
        "INSERT OR REPLACE INTO group_settings (name, username, domain, resize_with_window,
            resolution, width, height, share_clipboard, keyboard, auto_reconnect)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            name,
            g.username,
            g.domain,
            g.resize_with_window,
            kind,
            width,
            height,
            g.share_clipboard,
            to_text(g.keyboard),
            g.auto_reconnect,
        ],
    )?;
    Ok(())
}

fn resolution_parts(resolution: Resolution) -> (&'static str, Option<u16>, Option<u16>) {
    match resolution {
        Resolution::Standard => ("standard", None, None),
        Resolution::Sharp => ("sharp", None, None),
        Resolution::Fixed { width, height } => ("fixed", Some(width), Some(height)),
    }
}

fn resolution(kind: &str, width: Option<u16>, height: Option<u16>) -> Result<Resolution> {
    Ok(match (kind, width, height) {
        ("standard", ..) => Resolution::Standard,
        ("sharp", ..) => Resolution::Sharp,
        ("fixed", Some(width), Some(height)) => Resolution::Fixed { width, height },
        _ => anyhow::bail!("unknown resolution \"{kind}\""),
    })
}

/// A unit enum as the lower-case name its serde form uses, e.g. `"dark"`.
fn to_text<T: serde::Serialize>(value: T) -> String {
    match serde_json::to_value(value) {
        Ok(serde_json::Value::String(text)) => text,
        other => unreachable!("not a unit enum: {other:?}"),
    }
}

fn from_text<T: serde::de::DeserializeOwned>(text: &str) -> Result<T> {
    serde_json::from_value(serde_json::Value::String(text.to_owned()))
        .with_context(|| format!("unknown value \"{text}\""))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Library {
        let mut library = Library {
            theme: ThemeChoice::Dark,
            check_for_updates: false,
            ..Library::default()
        };
        let mut sql = Connection::new("SQL-01", "sql.example");
        sql.group = "Production".into();
        sql.domain = Some("CORP".into());
        sql.resolution = Resolution::Fixed {
            width: 1600,
            height: 900,
        };
        sql.keyboard = KeyboardMode::Positions;
        sql.favorite = true;
        sql.last_connected = Some(1_765_000_000);
        sql.inherit = [Setting::Display, Setting::Clipboard].into();
        library.upsert(sql);
        let mut laptop = Connection::new("laptop", "10.0.0.5");
        laptop.protocol = Protocol::Gliff;
        laptop.gliff_screen = GliffScreen::Private;
        laptop.full_colour = true;
        library.upsert(laptop);
        library.groups.insert(
            "Production".into(),
            GroupSettings {
                username: "admin".into(),
                resolution: Resolution::Sharp,
                ..GroupSettings::default()
            },
        );
        library.set_group_color("Production", Some(TagColor::Red));
        library.collapsed_groups.insert("Production".into());
        library
            .trusted_certificates
            .insert("sql.example:3389".into(), "AA:BB".into());
        library
    }

    #[test]
    fn everything_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("library.db");
        let (mut store, empty) = Store::open(&path).unwrap();
        assert_eq!(empty, Library::default());
        let library = sample();
        store.save(&library).unwrap();
        drop(store);
        let (_, loaded) = Store::open(&path).unwrap();
        assert_eq!(loaded, library);
    }

    #[test]
    fn a_version_1_database_keeps_its_connections_as_rdp() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.db");
        let db = Db::open(&path).unwrap();
        db.execute_batch(SCHEMA).unwrap();
        db.execute_batch(
            "INSERT INTO connections VALUES ('1', 'old', 'old.example', 3389, 'me', NULL, '', 1,
                'standard', NULL, NULL, 1, 1, NULL, 0, 'characters', '');
             PRAGMA user_version = 1;",
        )
        .unwrap();
        drop(db);
        let (_, library) = Store::open(&path).unwrap();
        assert_eq!(library.connections[0].name, "old");
        assert_eq!(library.connections[0].protocol, Protocol::Rdp);
        assert_eq!(library.connections[0].gliff_screen, GliffScreen::Mirror);
    }

    #[test]
    fn changes_and_removals_are_saved() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.db");
        let (mut store, _) = Store::open(&path).unwrap();
        let mut library = sample();
        store.save(&library).unwrap();

        library.connections[0].name = "SQL-02".into();
        let laptop = library.connections[1].id.clone();
        library.remove(&laptop);
        library.set_group_color("Production", None);
        library.collapsed_groups.clear();
        library.trusted_certificates.clear();
        library.groups.clear();
        library.theme = ThemeChoice::Light;
        store.save(&library).unwrap();
        drop(store);
        assert_eq!(Store::open(&path).unwrap().1, library);
    }

    #[test]
    fn two_copies_of_the_app_keep_each_others_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.db");
        let (mut first, mut a) = Store::open(&path).unwrap();
        let (mut second, mut b) = Store::open(&path).unwrap();

        a.upsert(Connection::new("from-first", "a.example"));
        first.save(&a).unwrap();
        b.upsert(Connection::new("from-second", "b.example"));
        second.save(&b).unwrap();
        // The first copy saves again without knowing about the second's connection.
        a.connections[0].favorite = true;
        first.save(&a).unwrap();

        let (_, both) = Store::open(&path).unwrap();
        let names: Vec<&str> = both.connections.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["from-first", "from-second"]);
        assert!(both.connections[0].favorite);
    }

    #[test]
    fn a_json_library_is_imported_once_and_kept_as_a_backup() {
        let dir = tempfile::tempdir().unwrap();
        let json = dir.path().join("library.json");
        let library = sample();
        library.save_json(&json).unwrap();

        let path = dir.path().join("library.db");
        let (_, imported) = Store::open(&path).unwrap();
        assert_eq!(imported, library);
        assert!(!json.exists());
        assert!(dir.path().join("library.json.imported").exists());

        // A JSON file that turns up later is not read again.
        Library::default().save_json(&json).unwrap();
        assert_eq!(Store::open(&path).unwrap().1, library);
    }

    #[test]
    fn an_unreadable_json_library_stops_the_open_and_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let json = dir.path().join("library.json");
        std::fs::write(&json, "{ not json").unwrap();
        let path = dir.path().join("library.db");
        assert!(Store::open(&path).is_err());
        assert!(json.exists());
        // Still tried on the next start, once the file is fixed.
        let library = sample();
        library.save_json(&json).unwrap();
        assert_eq!(Store::open(&path).unwrap().1, library);
    }

    #[test]
    fn a_database_from_a_newer_version_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.db");
        Store::open(&path).unwrap();
        let db = Db::open(&path).unwrap();
        db.pragma_update(None, "user_version", SCHEMA_VERSION + 1)
            .unwrap();
        drop(db);
        let error = Store::open(&path).err().unwrap();
        assert!(format!("{error:#}").contains("newer version"));
    }
}
