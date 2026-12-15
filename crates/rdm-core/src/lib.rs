//! Saved connections, settings and secrets. No UI and no protocol code.

pub mod rdp_file;
pub mod secrets;
pub mod store;
pub mod update;

pub use store::Store;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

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
    /// How many pixels the remote desktop has.
    #[serde(default)]
    pub resolution: Resolution,
    /// Share clipboard text with the remote computer.
    #[serde(default = "yes")]
    pub share_clipboard: bool,
    /// Reconnect by itself when the network drops.
    #[serde(default = "yes")]
    pub auto_reconnect: bool,
    /// Unix time (seconds) of the last connection attempt.
    #[serde(default)]
    pub last_connected: Option<i64>,
    /// Shown in the Favourites section at the top of the sidebar.
    #[serde(default)]
    pub favorite: bool,
    #[serde(default)]
    pub keyboard: KeyboardMode,
    /// Settings taken from the group instead of the values above. Ignored when ungrouped.
    #[serde(default)]
    pub inherit: BTreeSet<Setting>,
    #[serde(default)]
    pub protocol: Protocol,
    /// Gliff only: which screen of the remote computer to show.
    #[serde(default)]
    pub gliff_screen: GliffScreen,
    /// Gliff only: send colour at full resolution, for sharper coloured text.
    #[serde(default)]
    pub full_colour: bool,
}

/// How to talk to the remote computer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Protocol {
    #[default]
    Rdp,
    /// Omarchy's remote desktop, over SSH.
    Gliff,
}

impl Protocol {
    pub fn label(self) -> &'static str {
        match self {
            Protocol::Rdp => "RDP",
            Protocol::Gliff => "Gliff",
        }
    }

    /// The port used when none is given. Gliff runs over SSH.
    pub fn default_port(self) -> u16 {
        match self {
            Protocol::Rdp => 3389,
            Protocol::Gliff => 22,
        }
    }
}

/// Which screen a Gliff session shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GliffScreen {
    /// The remote computer's own monitor, at its own size.
    #[default]
    Mirror,
    /// An extra screen that lasts as long as the session and can follow the window's size.
    Private,
}

/// A setting a connection can take from its group.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Setting {
    /// User name, domain and password.
    Account,
    /// Whether the desktop follows the window size.
    Display,
    Clipboard,
    Keyboard,
    Reconnect,
}

impl Setting {
    pub const ALL: [Setting; 5] = [
        Setting::Account,
        Setting::Display,
        Setting::Clipboard,
        Setting::Keyboard,
        Setting::Reconnect,
    ];
}

/// Settings shared by every connection in a group that does not set its own.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupSettings {
    /// Empty means "ask when connecting".
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub domain: Option<String>,
    #[serde(default = "yes")]
    pub resize_with_window: bool,
    #[serde(default)]
    pub resolution: Resolution,
    #[serde(default = "yes")]
    pub share_clipboard: bool,
    #[serde(default)]
    pub keyboard: KeyboardMode,
    #[serde(default = "yes")]
    pub auto_reconnect: bool,
}

impl Default for GroupSettings {
    fn default() -> Self {
        Self {
            username: String::new(),
            domain: None,
            resize_with_window: true,
            resolution: Resolution::Standard,
            share_clipboard: true,
            keyboard: KeyboardMode::Characters,
            auto_reconnect: true,
        }
    }
}

impl GroupSettings {
    pub fn account(&self) -> String {
        join_account(&self.username, self.domain.as_deref())
    }

    pub fn set_account(&mut self, account: &str) {
        (self.domain, self.username) = split_account(account);
    }
}

fn join_account(username: &str, domain: Option<&str>) -> String {
    match domain {
        Some(domain) if !domain.is_empty() => format!("{domain}\\{username}"),
        _ => username.to_owned(),
    }
}

/// Splits `DOMAIN\user` into its parts.
fn split_account(account: &str) -> (Option<String>, String) {
    match account.trim().split_once('\\') {
        Some((domain, user)) => (Some(domain.to_owned()), user.to_owned()),
        None => (None, account.trim().to_owned()),
    }
}

/// The keychain entry for a group's shared password.
pub fn group_password_key(group: &str) -> String {
    format!("group:{group}")
}

/// The size of the remote desktop.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase", tag = "kind")]
pub enum Resolution {
    /// The window's size in points. On a HiDPI (Retina) screen each remote pixel covers
    /// several screen pixels, so the picture is a little soft, but text and icons are the
    /// size Windows intends, the server draws and sends a quarter of the pixels, and older
    /// Windows versions look right.
    #[default]
    Standard,
    /// Every pixel of a HiDPI screen, with Windows asked to scale text and icons to match.
    /// Sharpest, but the server draws and sends far more, and Windows Server 2012 R2 and
    /// earlier scale only some programs.
    Sharp,
    /// A set number of pixels, scaled to fit the window, whatever its size.
    Fixed { width: u16, height: u16 },
}

impl Resolution {
    /// Common fixed sizes offered in the editor.
    pub const PRESETS: [(u16, u16); 5] = [
        (1280, 720),
        (1366, 768),
        (1600, 900),
        (1920, 1080),
        (2560, 1440),
    ];

    pub fn label(self) -> String {
        match self {
            Resolution::Standard => "Match the window".into(),
            Resolution::Sharp => "Match the window, sharp".into(),
            Resolution::Fixed { width, height } => format!("{width} × {height}"),
        }
    }
}

/// How typing reaches the remote computer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum KeyboardMode {
    /// Send the character typed, so text comes out right whatever layout either computer
    /// uses. Shortcuts, arrows, function keys and the like still go by key position.
    #[default]
    Characters,
    /// Send every key by its position, as a US keyboard would. Needed by programs that read
    /// keys directly, such as virtual machine consoles and games; the remote keyboard
    /// layout then decides what each key types.
    Positions,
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
            resolution: Resolution::Standard,
            share_clipboard: true,
            auto_reconnect: true,
            last_connected: None,
            favorite: false,
            keyboard: KeyboardMode::Characters,
            inherit: Setting::ALL.into_iter().collect(),
            protocol: Protocol::Rdp,
            gliff_screen: GliffScreen::Mirror,
            full_colour: false,
        }
    }

    /// `host:port`, the key used for trusted certificates. Gliff leaves out SSH's usual
    /// port, as the host may be an alias whose port is set in the SSH config.
    pub fn endpoint(&self) -> String {
        if self.protocol == Protocol::Gliff && self.port == Protocol::Gliff.default_port() {
            return self.host.clone();
        }
        format!("{}:{}", self.host, self.port)
    }

    /// `DOMAIN\user`, or just the user name without a domain.
    pub fn account(&self) -> String {
        join_account(&self.username, self.domain.as_deref())
    }

    /// Splits `DOMAIN\user` into its parts and stores them.
    pub fn set_account(&mut self, account: &str) {
        (self.domain, self.username) = split_account(account);
    }

    /// Whether this connection takes the setting from its group. A group's account is for
    /// Windows sign-in, so Gliff, which signs in with SSH keys, never uses it.
    pub fn inherits(&self, setting: Setting) -> bool {
        let applies = !(self.protocol == Protocol::Gliff && setting == Setting::Account);
        applies && !self.group.is_empty() && self.inherit.contains(&setting)
    }

    /// The settings whose values are the app's defaults, which is what an ungrouped
    /// connection keeps marked as inherited so that joining a group picks up its settings.
    pub fn default_valued(&self) -> BTreeSet<Setting> {
        Setting::ALL
            .into_iter()
            .filter(|setting| match setting {
                Setting::Account => self.username.is_empty(),
                Setting::Display => {
                    self.resize_with_window && self.resolution == Resolution::Standard
                }
                Setting::Clipboard => self.share_clipboard,
                Setting::Keyboard => self.keyboard == KeyboardMode::Characters,
                Setting::Reconnect => self.auto_reconnect,
            })
            .collect()
    }
}

/// "Today", "Yesterday" or a date such as "3 Dec 2026", in the time zone of `now`.
pub fn describe_last_connected<Tz: chrono::TimeZone>(
    timestamp: Option<i64>,
    now: &chrono::DateTime<Tz>,
) -> String {
    use chrono::Datelike as _;
    let Some(then) = timestamp.and_then(|t| chrono::DateTime::from_timestamp(t, 0)) else {
        return "Never".to_owned();
    };
    let then = then.with_timezone(&now.timezone()).date_naive();
    match (now.date_naive() - then).num_days() {
        0 => "Today".to_owned(),
        1 => "Yesterday".to_owned(),
        _ => {
            const MONTHS: [&str; 12] = [
                "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
            ];
            format!(
                "{} {} {}",
                then.day(),
                MONTHS[then.month0() as usize],
                then.year()
            )
        }
    }
}

/// [`describe_last_connected`] against this computer's clock and time zone.
pub fn last_connected_label(timestamp: Option<i64>) -> String {
    describe_last_connected(timestamp, &chrono::Local::now())
}

/// The current time as stored in [`Connection::last_connected`].
pub fn now_timestamp() -> i64 {
    chrono::Utc::now().timestamp()
}

/// A group's colour, shown on its connections' tabs and as a badge in the session toolbar,
/// so that a production server is hard to mistake for a test one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TagColor {
    Red,
    Orange,
    Yellow,
    Green,
    Blue,
    Purple,
}

impl TagColor {
    pub const ALL: [TagColor; 6] = [
        TagColor::Red,
        TagColor::Orange,
        TagColor::Yellow,
        TagColor::Green,
        TagColor::Blue,
        TagColor::Purple,
    ];

    pub fn label(self) -> &'static str {
        match self {
            TagColor::Red => "Red",
            TagColor::Orange => "Orange",
            TagColor::Yellow => "Yellow",
            TagColor::Green => "Green",
            TagColor::Blue => "Blue",
            TagColor::Purple => "Purple",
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

/// Everything the app persists except passwords. Stored in SQLite by [`Store`]; the JSON
/// form is what versions before 0.1.3 used, and is still read to import it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Library {
    #[serde(default)]
    pub theme: ThemeChoice,
    /// Whether release builds look for a new version at start-up and once a day.
    #[serde(default = "yes")]
    pub check_for_updates: bool,
    #[serde(default)]
    pub connections: Vec<Connection>,
    /// Endpoint (`host:port`) to the SHA-256 fingerprint the user chose to trust.
    #[serde(default)]
    pub trusted_certificates: BTreeMap<String, String>,
    /// Groups shown collapsed in the sidebar.
    #[serde(default)]
    pub collapsed_groups: BTreeSet<String>,
    /// Colour per group name. Ungrouped connections have none.
    #[serde(default)]
    pub group_colors: BTreeMap<String, TagColor>,
    /// Settings per group name.
    #[serde(default)]
    pub groups: BTreeMap<String, GroupSettings>,
    /// File format version, for converting older files when they load.
    #[serde(default)]
    pub version: u32,
}

/// Version 1 added group settings.
const LIBRARY_VERSION: u32 = 1;

impl Default for Library {
    /// An empty library in the current format.
    fn default() -> Self {
        Self {
            theme: ThemeChoice::default(),
            check_for_updates: true,
            connections: Vec::new(),
            trusted_certificates: BTreeMap::new(),
            collapsed_groups: BTreeSet::new(),
            group_colors: BTreeMap::new(),
            groups: BTreeMap::new(),
            version: LIBRARY_VERSION,
        }
    }
}

impl Library {
    /// Loads a JSON library; a missing file is an empty library.
    pub fn load_json(path: &Path) -> Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(text) => {
                let mut library: Library = serde_json::from_str(&text)
                    .with_context(|| format!("{} is not a valid library", path.display()))?;
                library.upgrade();
                Ok(library)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error).with_context(|| format!("could not read {}", path.display())),
        }
    }

    /// Writes to a temporary file first so a crash cannot leave half a library.
    pub fn save_json(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let temporary = path.with_extension("json.tmp");
        std::fs::write(&temporary, serde_json::to_string_pretty(self)?)?;
        std::fs::rename(&temporary, path)
            .with_context(|| format!("could not write {}", path.display()))
    }

    /// Converts a library written by an older version of the app.
    fn upgrade(&mut self) {
        if self.version < 1 {
            // Before group settings, every value was the connection's own. Values left at the
            // default now come from the group, which, with no group settings yet, are the same
            // defaults: nothing changes until a group is given settings.
            for connection in &mut self.connections {
                connection.inherit = connection.default_valued();
            }
        }
        self.version = LIBRARY_VERSION;
    }

    /// The connection with its group's settings filled in where it takes them from the group.
    pub fn resolved(&self, connection: &Connection) -> Connection {
        let mut resolved = connection.clone();
        if connection.group.is_empty() {
            return resolved;
        }
        let group = self
            .groups
            .get(&connection.group)
            .cloned()
            .unwrap_or_default();
        for setting in &connection.inherit {
            if !connection.inherits(*setting) {
                continue;
            }
            match setting {
                Setting::Account => {
                    resolved.username = group.username.clone();
                    resolved.domain = group.domain.clone();
                }
                Setting::Display => {
                    resolved.resize_with_window = group.resize_with_window;
                    resolved.resolution = group.resolution;
                }
                Setting::Clipboard => resolved.share_clipboard = group.share_clipboard,
                Setting::Keyboard => resolved.keyboard = group.keyboard,
                Setting::Reconnect => resolved.auto_reconnect = group.auto_reconnect,
            }
        }
        resolved
    }

    /// The keychain entry holding the password a connection signs in with: the group's when
    /// it takes its account from the group, otherwise its own.
    pub fn password_key(&self, connection: &Connection) -> String {
        if connection.inherits(Setting::Account) {
            group_password_key(&connection.group)
        } else {
            connection.id.clone()
        }
    }

    /// Renames a group everywhere it is used. Fails if the new name is already a group.
    pub fn rename_group(&mut self, from: &str, to: &str) -> Result<()> {
        if from == to {
            return Ok(());
        }
        anyhow::ensure!(!to.is_empty(), "A group needs a name.");
        anyhow::ensure!(
            !self.connections.iter().any(|c| c.group == to) && !self.groups.contains_key(to),
            "There is already a group named \"{to}\"."
        );
        for connection in &mut self.connections {
            if connection.group == from {
                connection.group = to.to_owned();
            }
        }
        if let Some(settings) = self.groups.remove(from) {
            self.groups.insert(to.to_owned(), settings);
        }
        if let Some(color) = self.group_colors.remove(from) {
            self.group_colors.insert(to.to_owned(), color);
        }
        if self.collapsed_groups.remove(from) {
            self.collapsed_groups.insert(to.to_owned());
        }
        Ok(())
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
    /// Adds a copy of a connection with the same settings, named "<name> - copy"
    /// (then "- copy 2", and so on, if that name is taken). Returns the copy.
    /// The colour of a connection's group, if it has one.
    pub fn color_of(&self, connection: &Connection) -> Option<TagColor> {
        if connection.group.is_empty() {
            None
        } else {
            self.group_colors.get(&connection.group).copied()
        }
    }

    /// Sets or clears a group's colour.
    pub fn set_group_color(&mut self, group: &str, color: Option<TagColor>) {
        match color {
            Some(color) if !group.is_empty() => {
                self.group_colors.insert(group.to_owned(), color);
            }
            _ => {
                self.group_colors.remove(group);
            }
        }
    }

    /// Favourite connections sorted by name.
    pub fn favorites(&self) -> Vec<&Connection> {
        let mut favorites: Vec<&Connection> =
            self.connections.iter().filter(|c| c.favorite).collect();
        favorites.sort_by_key(|c| c.name.to_lowercase());
        favorites
    }

    pub fn duplicate(&mut self, id: &str) -> Option<Connection> {
        let original = self.get(id)?.clone();
        let taken = |name: &str| self.connections.iter().any(|c| c.name == name);
        let mut name = format!("{} - copy", original.name);
        let mut number = 2;
        while taken(&name) {
            name = format!("{} - copy {number}", original.name);
            number += 1;
        }
        // The copy is usually a starting point for another computer, so it is not a favourite.
        let copy = Connection {
            id: Connection::new("", "").id,
            name,
            last_connected: None,
            favorite: false,
            ..original
        };
        self.upsert(copy.clone());
        Some(copy)
    }

    pub fn grouped(&self) -> Vec<(String, Vec<&Connection>)> {
        let mut groups: BTreeMap<(bool, String), Vec<&Connection>> = BTreeMap::new();
        for connection in &self.connections {
            groups
                .entry((connection.group.is_empty(), connection.group.clone()))
                .or_default()
                .push(connection);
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
        sql.inherit.remove(&Setting::Account);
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
    fn gliff_connections_keep_their_own_account_and_hide_the_usual_port() {
        let mut library = Library::default();
        library.groups.insert(
            "Production".into(),
            GroupSettings {
                username: "Administrator".into(),
                share_clipboard: false,
                ..GroupSettings::default()
            },
        );
        let mut connection = Connection::new("archer", "archer");
        connection.protocol = Protocol::Gliff;
        connection.port = 22;
        connection.group = "Production".into();
        let resolved = library.resolved(&connection);
        assert_eq!(resolved.username, "");
        assert!(!resolved.share_clipboard);
        assert_eq!(connection.endpoint(), "archer");
        connection.port = 2222;
        assert_eq!(connection.endpoint(), "archer:2222");
    }

    #[test]
    fn save_then_load_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("library.json");
        let mut library = sample();
        library.theme = ThemeChoice::Dark;
        library.check_for_updates = false;
        library
            .trusted_certificates
            .insert("sql.example:3389".into(), "AA:BB".into());
        library.save_json(&path).unwrap();
        assert_eq!(Library::load_json(&path).unwrap(), library);
    }

    #[test]
    fn older_files_without_newer_fields_still_load_with_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.json");
        std::fs::write(
            &path,
            r#"{"connections":[{"id":"a","name":"n","host":"h","port":3389}]}"#,
        )
        .unwrap();
        let library = Library::load_json(&path).unwrap();
        assert!(library.connections[0].resize_with_window);
        assert!(library.connections[0].share_clipboard);
        assert!(library.connections[0].auto_reconnect);
        assert_eq!(library.theme, ThemeChoice::System);
        assert!(library.check_for_updates);
        assert!(!library.connections[0].favorite);
        assert_eq!(library.connections[0].keyboard, KeyboardMode::Characters);
        assert_eq!(library.version, LIBRARY_VERSION);
        assert!(library.group_colors.is_empty());
    }

    #[test]
    fn older_files_take_default_values_from_the_group_and_keep_their_own() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.json");
        std::fs::write(
            &path,
            r#"{"connections":[{"id":"a","name":"n","host":"h","port":3389,"group":"G",
                "username":"admin","share_clipboard":false}]}"#,
        )
        .unwrap();
        let mut library = Library::load_json(&path).unwrap();
        let connection = library.connections[0].clone();
        assert!(!connection.inherits(Setting::Account));
        assert!(!connection.inherits(Setting::Clipboard));
        assert!(connection.inherits(Setting::Display));
        // Nothing changes until the group is given settings.
        assert_eq!(library.resolved(&connection), connection);
        library.groups.insert(
            "G".into(),
            GroupSettings {
                resize_with_window: false,
                share_clipboard: true,
                ..Default::default()
            },
        );
        let resolved = library.resolved(&connection);
        assert!(!resolved.resize_with_window, "inherited from the group");
        assert!(!resolved.share_clipboard, "its own value");
        assert_eq!(resolved.username, "admin");
        // Saved files are not converted twice.
        library.save_json(&path).unwrap();
        let reloaded = Library::load_json(&path).unwrap();
        assert_eq!(reloaded.connections[0].inherit, connection.inherit);
    }

    #[test]
    fn group_accounts_come_with_the_group_password() {
        let mut library = sample();
        library
            .groups
            .insert("Production".into(), GroupSettings::default());
        library
            .groups
            .get_mut("Production")
            .unwrap()
            .set_account("CORP\\svc");
        let mut web = library
            .connections
            .iter()
            .find(|c| c.name == "Web-01")
            .unwrap()
            .clone();
        let resolved = library.resolved(&web);
        assert_eq!(resolved.account(), "CORP\\svc");
        assert_eq!(library.password_key(&web), group_password_key("Production"));
        web.inherit.remove(&Setting::Account);
        assert_eq!(library.password_key(&web), web.id);
        // Ungrouped connections never inherit.
        let loose = library
            .connections
            .iter()
            .find(|c| c.group.is_empty())
            .unwrap();
        assert_eq!(library.password_key(loose), loose.id);
    }

    #[test]
    fn renaming_a_group_moves_its_connections_settings_and_colour() {
        let mut library = sample();
        library.groups.insert(
            "Production".into(),
            GroupSettings {
                auto_reconnect: false,
                ..Default::default()
            },
        );
        library.set_group_color("Production", Some(TagColor::Red));
        library.rename_group("Production", "Prod").unwrap();
        assert!(library.connections.iter().all(|c| c.group != "Production"));
        assert_eq!(
            library
                .connections
                .iter()
                .filter(|c| c.group == "Prod")
                .count(),
            2
        );
        assert!(!library.groups["Prod"].auto_reconnect);
        assert_eq!(library.group_colors["Prod"], TagColor::Red);
        assert!(
            library.rename_group("Prod", "Lab").is_err(),
            "names must stay unique"
        );
        assert!(library.rename_group("Prod", "").is_err());
    }

    #[test]
    fn group_colours_apply_to_grouped_connections_only_and_survive_a_save() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.json");
        let mut library = sample();
        library.set_group_color("Production", Some(TagColor::Red));
        library.set_group_color("", Some(TagColor::Blue));
        assert_eq!(
            library.group_colors.len(),
            1,
            "ungrouped connections cannot have a colour"
        );
        library.save_json(&path).unwrap();
        let mut library = Library::load_json(&path).unwrap();
        let in_group = library
            .connections
            .iter()
            .find(|c| c.group == "Production")
            .unwrap()
            .clone();
        let loose = library
            .connections
            .iter()
            .find(|c| c.group.is_empty())
            .unwrap()
            .clone();
        assert_eq!(library.color_of(&in_group), Some(TagColor::Red));
        assert_eq!(library.color_of(&loose), None);
        library.set_group_color("Production", None);
        assert_eq!(library.color_of(&in_group), None);
    }

    #[test]
    fn favourites_are_listed_by_name_and_not_copied_by_duplicate() {
        let mut library = sample();
        for connection in &mut library.connections {
            connection.favorite = true;
        }
        let names: Vec<&str> = library
            .favorites()
            .iter()
            .map(|c| c.name.as_str())
            .collect();
        let mut sorted = names.clone();
        sorted.sort_by_key(|name| name.to_lowercase());
        assert_eq!(names, sorted);
        let id = library.connections[0].id.clone();
        assert!(!library.duplicate(&id).unwrap().favorite);
    }

    #[test]
    fn last_connected_reads_as_today_yesterday_or_a_date() {
        use chrono::TimeZone as _;
        // 14 Dec 2026 09:00 in UTC+10; "then" values are chosen around local midnight.
        let zone = chrono::FixedOffset::east_opt(10 * 3600).unwrap();
        let now = zone.with_ymd_and_hms(2026, 12, 14, 9, 0, 0).unwrap();
        let at = |d, h| {
            Some(
                zone.with_ymd_and_hms(2026, 12, d, h, 0, 0)
                    .unwrap()
                    .timestamp(),
            )
        };
        assert_eq!(describe_last_connected(None, &now), "Never");
        assert_eq!(describe_last_connected(at(14, 1), &now), "Today");
        assert_eq!(describe_last_connected(at(13, 23), &now), "Yesterday");
        assert_eq!(describe_last_connected(at(3, 12), &now), "3 Dec 2026");
    }

    #[test]
    fn duplicate_copies_settings_under_a_new_id_and_a_free_name() {
        let mut library = sample();
        let original = library
            .connections
            .iter()
            .find(|c| c.name == "sql-primary")
            .unwrap()
            .clone();
        let first = library.duplicate(&original.id).unwrap();
        let second = library.duplicate(&original.id).unwrap();
        assert_eq!(first.name, "sql-primary - copy");
        assert_eq!(second.name, "sql-primary - copy 2");
        assert_ne!(first.id, original.id);
        assert_ne!(first.id, second.id);
        assert_eq!(
            (&first.host, first.port, &first.group, &first.username),
            (
                &original.host,
                original.port,
                &original.group,
                &original.username
            )
        );
        assert_eq!(first.last_connected, None);
        assert!(library.get(&first.id).is_some());
        assert!(library.duplicate("no-such-id").is_none());
    }

    #[test]
    fn missing_file_is_an_empty_library() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            Library::load_json(&dir.path().join("none.json")).unwrap(),
            Library::default()
        );
    }

    #[test]
    fn corrupt_file_is_an_error_not_data_loss() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.json");
        std::fs::write(&path, "{ not json").unwrap();
        assert!(Library::load_json(&path).is_err());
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
        assert_eq!(
            (c.domain.as_deref(), c.username.as_str()),
            (Some("CORP"), "admin")
        );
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

    #[test]
    fn resolution_is_saved_and_defaults_to_standard() {
        let mut connection = Connection::new("a", "host");
        assert_eq!(connection.resolution, Resolution::Standard);
        connection.resolution = Resolution::Fixed {
            width: 1920,
            height: 1080,
        };
        let json = serde_json::to_string(&connection).unwrap();
        assert!(
            json.contains(r#""resolution":{"kind":"fixed","width":1920,"height":1080}"#),
            "{json}"
        );
        let back: Connection = serde_json::from_str(&json).unwrap();
        assert_eq!(back.resolution, connection.resolution);
        // Saved before the setting existed.
        let old = r#"{"id":"1","name":"a","host":"h","port":3389}"#;
        let old: Connection = serde_json::from_str(old).unwrap();
        assert_eq!(old.resolution, Resolution::Standard);
        // A non-default size is the connection's own, not taken from a group it joins later.
        assert!(!back.default_valued().contains(&Setting::Display));
    }
}
