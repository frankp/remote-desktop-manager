//! The main window: title bar, connection sidebar, library, session tabs and dialogs.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::OnceLock;

use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{AppMenuBar, ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::radio::{Radio, RadioGroup};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, IconName, TitleBar};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rdm_core::{
    Connection, GliffScreen, GroupSettings, KeyboardMode, Library, Protocol, Resolution, Setting,
    Store, TagColor, ThemeChoice, group_password_key, secrets,
};
use rdm_gliff::{GliffParams, Screen};
use rdm_session::ConnectParams;

use crate::menus::{self, APP_NAME};
use crate::session_view::{CertificateTrusted, RECONNECT_ATTEMPTS, Reconnect, SessionView, Status};
use crate::theme::{self, Colors, MONO, SANS};

const SIDEBAR_WIDTH: f32 = 250.;
const DETAILS_WIDTH: f32 = 290.;
const HEADER_HEIGHT: f32 = 40.;
const TAB_BAR_HEIGHT: f32 = 34.;
const TOOLBAR_HEIGHT: f32 = 38.;
const STATUS_BAR_HEIGHT: f32 = 26.;

actions!(
    rdm,
    [QuickConnect, ToggleFullScreen, MoveToNewWindow, MoveToTab]
);

/// App-wide shortcuts: Cmd on macOS, Ctrl elsewhere.
pub fn bind_keys(cx: &mut App) {
    let (quick_connect, full_screen) = if cfg!(target_os = "macos") {
        ("cmd-k", "cmd-ctrl-f")
    } else {
        ("ctrl-k", "ctrl-alt-enter")
    };
    cx.bind_keys([
        KeyBinding::new(quick_connect, QuickConnect, None),
        KeyBinding::new(full_screen, ToggleFullScreen, None),
    ]);
}

/// What choosing a row in the quick-connect palette does.
#[derive(Clone, Debug, PartialEq)]
enum PaletteAction {
    Open(String),
    Direct { host: String, port: u16 },
    New(String),
}

#[derive(Clone, Debug, PartialEq)]
struct PaletteItem {
    label: String,
    detail: String,
    action: PaletteAction,
}

/// Splits `host` or `host:port`; `None` when it cannot be an address.
fn parse_endpoint(text: &str) -> Option<(String, u16)> {
    let text = text.trim();
    if text.is_empty() || text.contains(char::is_whitespace) {
        return None;
    }
    match text.rsplit_once(':') {
        Some((host, port)) if !host.is_empty() && !host.contains(':') => {
            Some((host.to_owned(), port.parse().ok()?))
        }
        Some(_) => None,
        None => Some((text.to_owned(), 3389)),
    }
}

/// Saved connections matching the query, then the "connect without saving" and "new" rows.
fn palette_items(library: &Library, query: &str) -> Vec<PaletteItem> {
    let query = query.trim();
    let needle = query.to_lowercase();
    let mut matches: Vec<&Connection> = library
        .connections
        .iter()
        .filter(|c| {
            needle.is_empty()
                || c.name.to_lowercase().contains(&needle)
                || c.host.to_lowercase().contains(&needle)
        })
        .collect();
    // Names that start with the query first, then favourites, then alphabetical.
    matches.sort_by_key(|c| {
        (
            !c.name.to_lowercase().starts_with(&needle),
            !c.favorite,
            c.name.to_lowercase(),
        )
    });
    let mut items: Vec<PaletteItem> = matches
        .into_iter()
        .take(8)
        .map(|c| PaletteItem {
            label: c.name.clone(),
            detail: if c.group.is_empty() {
                c.endpoint()
            } else {
                format!("{} · {}", c.endpoint(), c.group)
            },
            action: PaletteAction::Open(c.id.clone()),
        })
        .collect();
    if let Some((host, port)) = parse_endpoint(query) {
        items.push(PaletteItem {
            label: format!("Connect to {host}:{port} without saving"),
            detail: "Asks for credentials".into(),
            action: PaletteAction::Direct { host, port },
        });
    }
    if !query.is_empty() {
        items.push(PaletteItem {
            label: format!("New connection named \"{query}\""),
            detail: String::new(),
            action: PaletteAction::New(query.to_owned()),
        });
    }
    items
}

struct Palette {
    query: Entity<InputState>,
    highlighted: usize,
}

/// One group as the sidebar shows it.
#[derive(Debug, PartialEq)]
struct GroupView {
    /// The group's name as stored; empty for connections without a group.
    key: String,
    title: String,
    expanded: bool,
    color: Option<TagColor>,
    connections: Vec<Connection>,
}

/// The Favourites section's key in `collapsed_groups`; no typed group name can start with \u{1}.
const FAVORITES_KEY: &str = "\u{1}favorites";

/// Whether a connection matches the filter text (already lower-cased).
fn matches_filter(connection: &Connection, needle: &str) -> bool {
    needle.is_empty()
        || [
            &connection.name,
            &connection.host,
            &connection.username,
            &connection.group,
        ]
        .iter()
        .any(|field| field.to_lowercase().contains(needle))
}

/// Groups for the sidebar: only those with a match, and all expanded while filtering so
/// a match is never hidden inside a collapsed group.
fn group_views(library: &Library, filter: &str) -> Vec<GroupView> {
    let needle = filter.trim().to_lowercase();
    let favorites: Vec<Connection> = library
        .favorites()
        .into_iter()
        .filter(|c| matches_filter(c, &needle))
        .cloned()
        .collect();
    let favorites = (!favorites.is_empty()).then(|| GroupView {
        key: FAVORITES_KEY.to_owned(),
        title: "Favourites".to_owned(),
        expanded: !needle.is_empty() || !library.collapsed_groups.contains(FAVORITES_KEY),
        color: None,
        connections: favorites,
    });
    let groups = library.grouped().into_iter().filter_map(|(key, items)| {
        let connections: Vec<Connection> = items
            .into_iter()
            .filter(|c| matches_filter(c, &needle))
            .cloned()
            .collect();
        if connections.is_empty() {
            return None;
        }
        Some(GroupView {
            title: if key.is_empty() {
                "Ungrouped".to_owned()
            } else {
                key.clone()
            },
            expanded: !needle.is_empty() || !library.collapsed_groups.contains(&key),
            color: library.group_colors.get(&key).copied(),
            key,
            connections,
        })
    });
    favorites.into_iter().chain(groups).collect()
}

fn runtime() -> &'static tokio::runtime::Runtime {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| tokio::runtime::Runtime::new().expect("tokio runtime"))
}

/// A newer version that was found, and how far installing it has got.
struct Update {
    offer: crate::updater::Offer,
    state: UpdateState,
    /// Whether its dialog is open.
    dialog: bool,
}

/// The result of the last update check asked for from Settings or the menu.
enum UpdateCheck {
    Checking,
    UpToDate,
    Found(String),
    Failed(String),
}

/// Asks the update feed whether there is a newer version for this copy of the app.
async fn check_feed(feed: String) -> anyhow::Result<Option<crate::updater::Offer>> {
    runtime()
        .spawn(async move {
            let install = crate::updater::Install::detect();
            crate::updater::check(&feed, &install).await
        })
        .await?
}

enum UpdateState {
    Available,
    /// Downloading, from 0 to 1.
    Downloading(f32),
    Failed(String),
}

/// One file's outcome in the import report.
struct ImportLine {
    file: String,
    outcome: ImportOutcome,
}

enum ImportOutcome {
    Added { name: String, warnings: Vec<String> },
    AlreadySaved { name: String },
    Failed(String),
}

struct Tab {
    connection_id: String,
    view: Entity<SessionView>,
    /// Set when the session has a window of its own instead of a tab in the main window.
    separate: Option<Separate>,
}

/// A session's own window. The handle arrives once the window has opened.
struct Separate {
    window: Option<AnyWindowHandle>,
}

/// The root of a session's own window. What it shows comes from the main window's app,
/// which keeps every session, tab or window, in one list.
pub struct SessionWindow {
    app: WeakEntity<RdmApp>,
    connection_id: String,
}

impl SessionWindow {
    fn new(
        app: Entity<RdmApp>,
        connection_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&app, |_, _, cx| cx.notify()).detach();
        // Closing the window ends the session, like closing its tab.
        let weak = app.downgrade();
        let id = connection_id.clone();
        window.on_window_should_close(cx, move |_, cx| {
            let _ = weak.update(cx, |app, cx| app.forget_separate(&id, cx));
            true
        });
        Self {
            app: app.downgrade(),
            connection_id,
        }
    }
}

impl Render for SessionWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let id = self.connection_id.clone();
        self.app
            .update(cx, |app, cx| app.render_separate(&id, window, cx))
            .unwrap_or_else(|_| div().into_any_element())
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Section {
    General,
    Display,
    Local,
    Connection,
}

/// The new/edit connection dialog. `id` is `None` for a new connection.
struct Editor {
    id: Option<String>,
    section: Section,
    name: Entity<InputState>,
    host: Entity<InputState>,
    port: Entity<InputState>,
    group: Entity<InputState>,
    user: Entity<InputState>,
    domain: Entity<InputState>,
    password: Entity<InputState>,
    resize_with_window: bool,
    resolution: Resolution,
    share_clipboard: bool,
    keyboard: KeyboardMode,
    auto_reconnect: bool,
    protocol: Protocol,
    gliff_screen: GliffScreen,
    full_colour: bool,
    /// Settings the connection takes from its group.
    inherit: std::collections::BTreeSet<Setting>,
    /// Set when the dialog edits a group's settings rather than a connection: the group's
    /// name when the dialog opened. `name` then holds the (possibly new) group name.
    group_target: Option<String>,
    /// The group's colour, when editing a group.
    color: Option<TagColor>,
    error: Option<String>,
}

/// Asks for a password when none is saved for the connection.
struct SignIn {
    connection_id: String,
    account: Entity<InputState>,
    password: Entity<InputState>,
    save: bool,
}

/// What a connection is doing right now.
#[derive(Clone, Copy, PartialEq)]
enum Live {
    Idle,
    Connecting,
    Connected,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Plain,
    Primary,
    Danger,
}

pub struct RdmApp {
    library: Library,
    /// The database; `None` when it could not be opened, and then nothing is saved.
    store: Option<Store>,
    /// Shown instead of silently losing data when loading or saving fails.
    notice: Option<String>,
    selected: Option<String>,
    tabs: Vec<Tab>,
    /// The session tab in front; `None` shows the connection library.
    active_tab: Option<usize>,
    filter: Entity<InputState>,
    editor: Option<Editor>,
    sign_in: Option<SignIn>,
    confirm_delete: Option<String>,
    /// What the last import did, file by file, shown until dismissed.
    import_report: Option<Vec<ImportLine>>,
    update: Option<Update>,
    /// The last update check started by hand, shown in Settings.
    update_check: Option<UpdateCheck>,
    palette: Option<Palette>,
    settings: bool,
    about: bool,
    /// The menu bar drawn in the title bar on Windows and Linux; macOS has the system's.
    menu_bar: Option<Entity<AppMenuBar>>,
    /// Holds keyboard focus when nothing else does, so app shortcuts always work.
    focus: FocusHandle,
    /// Connections opened from the palette without saving; gone when the app closes.
    transient: Vec<Connection>,
    /// Mirrors the window's full-screen state. With a session in front, only the session shows.
    full_screen: bool,
    /// The bar at the top edge in full screen, shown while the mouse is on it.
    show_bar: bool,
    /// Debug builds only: keeps the full-screen layout without the window being full screen.
    test_full_screen: bool,
    /// The window this app draws; sessions moved to windows of their own have others.
    main_window: AnyWindowHandle,
}

fn input(
    window: &mut Window,
    cx: &mut App,
    value: &str,
    placeholder: &'static str,
    masked: bool,
) -> Entity<InputState> {
    let value = value.to_owned();
    cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(value)
            .placeholder(placeholder)
            .masked(masked)
    })
}

fn dot(color: Hsla) -> Div {
    div().size(px(8.)).rounded_full().flex_none().bg(color)
}

fn icon(name: IconName, color: Hsla) -> Icon {
    Icon::new(name).size(px(14.)).text_color(color)
}

/// A filled star for favourites, an outline one for "not a favourite".
/// How a connection's display settings read in the details and the editor.
fn display_label(resize_with_window: bool, resolution: Resolution) -> String {
    if resize_with_window || matches!(resolution, Resolution::Fixed { .. }) {
        resolution.label()
    } else {
        format!("{}, then fixed", resolution.label())
    }
}

fn star(filled: bool, color: Hsla) -> Icon {
    icon(IconName::Search, color).path(if filled {
        "icons/star-fill.svg"
    } else {
        "icons/star.svg"
    })
}

/// A group colour's small square.
fn swatch(color: Hsla) -> Div {
    div().size(px(8.)).rounded(px(2.)).flex_none().bg(color)
}

/// The group name as a coloured badge, so the environment is plain wherever a session shows.
fn group_badge(group: &str, tag: theme::Tag) -> Div {
    div()
        .flex_none()
        .px(px(6.))
        .py(px(3.))
        .rounded(px(4.))
        .bg(tag.badge_bg)
        .text_color(tag.badge_text)
        .text_size(px(10.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(group.to_uppercase())
}

/// The app's button: compact, bordered, in one of three weights.
fn button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    kind: Kind,
    c: &Colors,
) -> Stateful<Div> {
    let (background, border, text, hover) = match kind {
        Kind::Plain => (c.ctl, c.line2, c.text, c.sel2),
        Kind::Primary => (c.accent, c.accent, c.on_accent, c.accent_hover),
        Kind::Danger => (c.ctl, c.dangerline, c.danger, c.sel2),
    };
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .h(px(28.))
        .px(px(11.))
        .rounded(px(5.))
        .border_1()
        .border_color(border)
        .bg(background)
        .text_color(text)
        .text_size(px(12.))
        .cursor_pointer()
        .hover(move |style| style.bg(hover))
        .child(label.into())
}

/// A small uppercase section heading.
fn heading(text: &'static str, c: &Colors) -> Div {
    div()
        .text_size(px(11.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(c.mute)
        .child(text)
}

fn field(label: &'static str, state: &Entity<InputState>, c: &Colors) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(div().text_size(px(12.)).text_color(c.mute).child(label))
        .child(Input::new(state))
}

/// Dims the window and centres a dialog over it, blocking the mouse from what is behind.
fn modal(c: &Colors, top: Option<f32>, card: impl IntoElement) -> Div {
    div()
        .absolute()
        .inset_0()
        .occlude()
        .flex()
        .justify_center()
        .map(|el| match top {
            Some(top) => el.items_start().pt(px(top)),
            None => el.items_center(),
        })
        .bg(c.back.opacity(0.72))
        .child(card)
}

fn card(id: &'static str, width: f32, c: &Colors) -> Stateful<Div> {
    div()
        .id(id)
        .w(px(width))
        .flex()
        .flex_col()
        .bg(c.panel)
        .text_color(c.text)
        .border_1()
        .border_color(c.line)
        .rounded(px(10.))
        .shadow_lg()
        .overflow_hidden()
}

impl RdmApp {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (store, library, notice) = match Store::open(&Store::default_path()) {
            Ok((store, library)) => (Some(store), library, None),
            Err(error) => (
                None,
                Library::default(),
                Some(format!("Your connections could not be loaded: {error:#}")),
            ),
        };
        let load_failed = store.is_none();
        let filter = input(window, cx, "", "Filter connections", false);
        cx.subscribe_in(&filter, window, |_, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        let mut this = Self {
            library,
            store,
            notice,
            selected: None,
            tabs: Vec::new(),
            active_tab: None,
            filter,
            editor: None,
            sign_in: None,
            confirm_delete: None,
            import_report: None,
            update: None,
            update_check: None,
            palette: None,
            settings: false,
            about: false,
            menu_bar: None,
            focus: cx.focus_handle(),
            transient: Vec::new(),
            full_screen: false,
            show_bar: false,
            test_full_screen: false,
            main_window: window.window_handle(),
        };
        // Sessions in windows of their own belong to this window, and close with it.
        cx.on_release(|this, cx| {
            let windows: Vec<_> = this
                .tabs
                .iter()
                .filter_map(|tab| tab.separate.as_ref()?.window)
                .collect();
            for tab in &this.tabs {
                tab.view.read(cx).disconnect();
            }
            cx.defer(move |cx| {
                for handle in windows {
                    let _ = handle.update(cx, |_, window, _| window.remove_window());
                }
            });
        })
        .detach();
        // Follows the window however it enters or leaves full screen, including the
        // system's own button and shortcut.
        cx.observe_window_bounds(window, |this, window, cx| {
            let full_screen = window.is_fullscreen();
            if full_screen != this.full_screen && !this.test_full_screen {
                this.full_screen = full_screen;
                this.show_bar = false;
                cx.notify();
            }
        })
        .detach();
        cx.observe_window_appearance(window, |this, window, cx| {
            if this.library.theme == ThemeChoice::System {
                theme::apply(ThemeChoice::System, window, cx);
            }
        })
        .detach();
        theme::apply(this.library.theme, window, cx);
        menus::set(this.library.theme, cx);
        if cfg!(not(target_os = "macos")) {
            this.menu_bar = Some(AppMenuBar::new(cx));
        }
        this.watch_for_updates(cx);
        if cfg!(debug_assertions) && !load_failed {
            this.run_test_hooks(window, cx);
        }
        this
    }

    /// Debug builds only: drive the window from the environment, so automated runs need
    /// neither clicks nor the keychain.
    fn run_test_hooks(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let by_name = |this: &Self, name: &str| {
            this.library
                .connections
                .iter()
                .find(|c| c.name == name)
                .cloned()
        };
        if let (Ok(name), Ok(password)) = (
            std::env::var("RDM_TEST_OPEN"),
            std::env::var("RDM_TEST_PASSWORD"),
        ) {
            if let Some(connection) = by_name(self, &name) {
                self.start_session(&connection, password, window, cx);
            }
        }
        if let Ok(query) = std::env::var("RDM_TEST_PALETTE") {
            self.open_palette(window, cx);
            if let Some(palette) = &self.palette {
                palette
                    .query
                    .update(cx, |state, cx| state.set_value(query, window, cx));
            }
        }
        for step in std::env::var("RDM_TEST_VIEW")
            .unwrap_or_default()
            .split(';')
        {
            let (verb, argument) = step.split_once(':').unwrap_or((step, ""));
            let id = by_name(self, argument).map(|c| c.id);
            match (verb, id) {
                ("new", _) => self.edit(None, window, cx),
                // Lays the window out as in full screen without taking over the display.
                // Applied after start-up, when the window's own bounds events have settled.
                ("fullscreen" | "bar", _) => {
                    let bar = verb == "bar";
                    cx.spawn(async move |this, cx| {
                        cx.background_executor()
                            .timer(std::time::Duration::from_secs(2))
                            .await;
                        this.update(cx, |this, cx| {
                            this.full_screen = true;
                            this.test_full_screen = true;
                            this.show_bar |= bar;
                            cx.notify();
                        })
                        .ok();
                    })
                    .detach();
                }
                // Moves the session in front to a window of its own once it has had time to
                // connect, and with "back:N", back to a tab N seconds later.
                ("window" | "back", _) => {
                    let back = verb == "back";
                    let seconds = argument.parse().unwrap_or(6);
                    cx.spawn(async move |this, cx| {
                        cx.background_executor()
                            .timer(std::time::Duration::from_secs(seconds))
                            .await;
                        this.update(cx, |this, cx| {
                            if back {
                                if let Some(index) =
                                    this.tabs.iter().position(|t| t.separate.is_some())
                                {
                                    this.move_to_tab(index, cx);
                                }
                            } else {
                                this.in_main_window(cx, |this, window, cx| {
                                    if let Some(index) = this.active_tab {
                                        this.move_to_new_window(index, window, cx);
                                    }
                                });
                            }
                        })
                        .ok();
                    })
                    .detach();
                }
                ("library", _) => self.show_library(window, cx),
                ("settings", _) => self.open_settings(window, cx),
                ("about", _) => self.open_about(window, cx),
                ("filter", _) => self.filter.update(cx, |state, cx| {
                    state.set_value(argument.to_owned(), window, cx)
                }),
                ("collapse", _) => self.toggle_group(argument, cx),
                ("display" | "local" | "connection", _) => {
                    if let Some(editor) = self.editor.as_mut() {
                        editor.section = match verb {
                            "display" => Section::Display,
                            "local" => Section::Local,
                            _ => Section::Connection,
                        };
                    }
                }
                ("select", Some(id)) => self.select(&id, window, cx),
                ("edit", Some(id)) => self.edit(Some(&id), window, cx),
                ("signin", Some(id)) => self.ask_sign_in(&id, window, cx),
                ("delete", Some(id)) => self.ask_delete(&id, window, cx),
                ("duplicate", Some(id)) => self.duplicate(&id, window, cx),
                ("favorite", Some(id)) => self.toggle_favorite(&id, window, cx),
                ("group", _) => self.edit_group(argument, window, cx),
                // import:<path>,<path>…
                ("import", _) => {
                    let paths: Vec<PathBuf> = argument.split(',').map(PathBuf::from).collect();
                    self.import_files(&paths, window, cx);
                }
                ("general", _) => {
                    if let Some(editor) = self.editor.as_mut() {
                        editor.section = Section::General;
                    }
                }
                // colour:<group>=<red|orange|…>
                ("colour", _) => {
                    if let Some((group, name)) = argument.split_once('=') {
                        let color = TagColor::ALL
                            .into_iter()
                            .find(|c| c.label().eq_ignore_ascii_case(name));
                        self.set_group_color(group, color, cx);
                    }
                }
                _ => {}
            }
        }
    }

    /// Saves what changed, unless the database failed to open (so it is never overwritten blindly).
    fn save(&mut self) {
        let Some(store) = self.store.as_mut() else {
            return;
        };
        if let Err(error) = store.save(&self.library) {
            self.notice = Some(format!("Could not save your connections: {error:#}"));
        }
    }

    fn set_theme(&mut self, choice: ThemeChoice, window: &mut Window, cx: &mut Context<Self>) {
        self.library.theme = choice;
        theme::apply(choice, window, cx);
        self.save();
        // The menus tick the theme in use.
        menus::set(choice, cx);
        if let Some(menu_bar) = &self.menu_bar {
            menu_bar.update(cx, |menu_bar, cx| menu_bar.reload(cx));
        }
        cx.notify();
    }

    fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_dialogs(window, cx);
        self.settings = true;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn open_about(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_dialogs(window, cx);
        self.about = true;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// A saved connection, or one opened from the palette without saving.
    fn connection(&self, id: &str) -> Option<&Connection> {
        self.library
            .get(id)
            .or_else(|| self.transient.iter().find(|c| c.id == id))
    }

    fn filter_text(&self, cx: &App) -> String {
        self.filter.read(cx).value().to_string()
    }

    fn live(&self, connection_id: &str, cx: &App) -> Live {
        match self
            .tab_for(connection_id)
            .map(|i| &self.tabs[i].view.read(cx).status)
        {
            Some(Status::Connected) => Live::Connected,
            Some(Status::Connecting | Status::Reconnecting { .. }) => Live::Connecting,
            _ => Live::Idle,
        }
    }

    fn has_dialog(&self) -> bool {
        self.palette.is_some()
            || self.editor.is_some()
            || self.sign_in.is_some()
            || self.confirm_delete.is_some()
            || self.import_report.is_some()
            || self.settings
            || self.about
    }

    /// Puts keyboard focus back on the session in front, or on the window itself.
    fn restore_focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        if window.window_handle().window_id() != self.main_window.window_id() {
            // A session's own window: its session.
            let handle = window.window_handle().window_id();
            if let Some(tab) = self.tabs.iter().find(|tab| {
                tab.separate
                    .as_ref()
                    .and_then(|s| s.window)
                    .is_some_and(|w| w.window_id() == handle)
            }) {
                let focus = tab.view.read(cx).focus_handle(cx);
                window.focus(&focus, cx);
            }
            return;
        }
        match self.active_tab {
            Some(index) => {
                let focus = self.tabs[index].view.read(cx).focus_handle(cx);
                window.focus(&focus, cx);
            }
            None => window.focus(&self.focus, cx),
        }
    }

    fn close_dialogs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.palette = None;
        self.editor = None;
        self.sign_in = None;
        self.confirm_delete = None;
        self.import_report = None;
        self.settings = false;
        self.about = false;
        if let Some(update) = self.update.as_mut() {
            update.dialog = false;
        }
        self.restore_focus(window, cx);
        cx.notify();
    }

    // ---- Updates ----

    /// Checks for a new version soon after start-up and then once a day, in builds that
    /// know where to look.
    fn watch_for_updates(&mut self, cx: &mut Context<Self>) {
        let Some(feed) = crate::updater::feed() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_secs(5))
                .await;
            loop {
                // Turned off in Settings: skip this check, and look again tomorrow.
                let Ok(enabled) = this.read_with(cx, |this, _| this.library.check_for_updates)
                else {
                    return;
                };
                if enabled {
                    match check_feed(feed.clone()).await {
                        Ok(Some(offer)) => {
                            if this
                                .update(cx, |this, cx| this.offer_update(offer, cx))
                                .is_err()
                            {
                                return;
                            }
                        }
                        Ok(None) => tracing::debug!("up to date"),
                        Err(error) => tracing::info!(?error, "could not check for updates"),
                    }
                }
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(24 * 60 * 60))
                    .await;
            }
        })
        .detach();
    }

    fn offer_update(&mut self, offer: crate::updater::Offer, cx: &mut Context<Self>) {
        // Keep an install in progress, or an offer already shown, for the same version.
        if let Some(update) = &self.update {
            if update.offer.manifest.version == offer.manifest.version {
                return;
            }
        }
        let dialog = cfg!(debug_assertions) && std::env::var_os("RDM_TEST_UPDATE_DIALOG").is_some();
        self.update = Some(Update {
            offer,
            state: UpdateState::Available,
            dialog,
        });
        cx.notify();
        if cfg!(debug_assertions) && std::env::var_os("RDM_TEST_UPDATE_INSTALL").is_some() {
            self.install_update(cx);
        }
    }

    /// Checks now, for Settings and the menu, and keeps the outcome to show there.
    fn check_for_updates_now(&mut self, cx: &mut Context<Self>) {
        let Some(feed) = crate::updater::feed() else {
            return;
        };
        if matches!(self.update_check, Some(UpdateCheck::Checking)) {
            return;
        }
        self.update_check = Some(UpdateCheck::Checking);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let checked = check_feed(feed).await;
            this.update(cx, |this, cx| {
                this.update_check = Some(match checked {
                    Ok(Some(offer)) => {
                        let version = offer.manifest.version.clone();
                        this.offer_update(offer, cx);
                        UpdateCheck::Found(version)
                    }
                    Ok(None) => UpdateCheck::UpToDate,
                    Err(error) => UpdateCheck::Failed(format!("{error:#}")),
                });
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn set_check_for_updates(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.library.check_for_updates = enabled;
        self.save();
        // The daily check is asleep; look now rather than wait up to a day.
        if enabled && self.update.is_none() {
            self.check_for_updates_now(cx);
        }
        cx.notify();
    }

    fn show_update(&mut self, cx: &mut Context<Self>) {
        if let Some(update) = self.update.as_mut() {
            update.dialog = true;
            cx.notify();
        }
    }

    /// Downloads, verifies and installs the update, then restarts into it.
    fn install_update(&mut self, cx: &mut Context<Self>) {
        let Some(update) = self.update.as_mut() else {
            return;
        };
        if matches!(update.state, UpdateState::Downloading(_)) {
            return;
        }
        update.state = UpdateState::Downloading(0.);
        cx.notify();
        let offer = update.offer.clone();
        let (progress_tx, progress_rx) = flume::unbounded::<f32>();
        // Shows download progress until the download ends and drops the sender.
        cx.spawn(async move |this, cx| {
            while let Ok(fraction) = progress_rx.recv_async().await {
                let still_open = this.update(cx, |this, cx| {
                    if let Some(Update {
                        state: UpdateState::Downloading(shown),
                        ..
                    }) = this.update.as_mut()
                    {
                        *shown = fraction;
                        cx.notify();
                    }
                });
                if still_open.is_err() {
                    return;
                }
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            let installed = runtime()
                .spawn(async move {
                    let install = crate::updater::Install::detect();
                    let bytes = crate::updater::download(&offer, &move |fraction| {
                        let _ = progress_tx.send(fraction);
                    })
                    .await?;
                    let target = install.clone();
                    tokio::task::spawn_blocking(move || crate::updater::install(&target, &bytes))
                        .await??;
                    anyhow::Ok(install)
                })
                .await
                .map_err(anyhow::Error::from)
                .and_then(|result| result);
            this.update(cx, |this, cx| match installed {
                Ok(install) => {
                    tracing::info!("update installed; restarting");
                    if let Err(error) = crate::updater::relaunch(&install) {
                        tracing::warn!(?error, "could not restart by itself");
                    }
                    cx.quit();
                }
                Err(error) => {
                    tracing::warn!(?error, "update failed");
                    if let Some(update) = this.update.as_mut() {
                        update.state = UpdateState::Failed(format!("{error:#}"));
                    }
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    // ---- Quick-connect palette ----

    fn open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let query = input(window, cx, "", "Search or connect to a host", false);
        cx.subscribe_in(
            &query,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    if let Some(palette) = this.palette.as_mut() {
                        palette.highlighted = 0;
                    }
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => this.choose_highlighted(window, cx),
                _ => {}
            },
        )
        .detach();
        let focus = query.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        self.editor = None;
        self.sign_in = None;
        self.confirm_delete = None;
        self.palette = Some(Palette {
            query,
            highlighted: 0,
        });
        cx.notify();
    }

    fn current_palette_items(&self, cx: &App) -> Vec<PaletteItem> {
        match &self.palette {
            Some(palette) => palette_items(&self.library, &palette.query.read(cx).value()),
            None => Vec::new(),
        }
    }

    fn move_highlight(&mut self, down: bool, cx: &mut Context<Self>) {
        let count = self.current_palette_items(cx).len();
        if let Some(palette) = self.palette.as_mut().filter(|_| count > 0) {
            palette.highlighted = if down {
                (palette.highlighted + 1) % count
            } else {
                (palette.highlighted + count - 1) % count
            };
            cx.notify();
        }
    }

    fn choose_highlighted(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let items = self.current_palette_items(cx);
        let index = self.palette.as_ref().map_or(0, |p| p.highlighted);
        if let Some(item) = items.get(index) {
            self.run_palette_action(item.action.clone(), window, cx);
        }
    }

    fn run_palette_action(
        &mut self,
        action: PaletteAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.palette = None;
        self.restore_focus(window, cx);
        match action {
            PaletteAction::Open(id) => self.open(&id, window, cx),
            PaletteAction::Direct { host, port } => {
                let mut connection = Connection::new(host.clone(), host);
                connection.port = port;
                let id = connection.id.clone();
                self.transient.push(connection);
                self.open(&id, window, cx);
            }
            PaletteAction::New(name) => {
                self.edit(None, window, cx);
                if let Some(editor) = &self.editor {
                    editor
                        .name
                        .update(cx, |state, cx| state.set_value(name, window, cx));
                }
            }
        }
        cx.notify();
    }

    // ---- Tabs and sessions ----

    fn tab_for(&self, connection_id: &str) -> Option<usize> {
        self.tabs
            .iter()
            .position(|tab| tab.connection_id == connection_id)
    }

    fn show_library(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.active_tab = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn activate_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(separate) = &self.tabs[index].separate {
            // Bring its own window to the front instead.
            if let Some(handle) = separate.window {
                cx.defer(move |cx| {
                    let _ = handle.update(cx, |_, window, _| window.activate_window());
                });
            }
            return;
        }
        self.active_tab = Some(index);
        self.selected = Some(self.tabs[index].connection_id.clone());
        self.restore_focus(window, cx);
        cx.notify();
    }

    /// One click: go to the connection's session if it has one, otherwise show its details.
    fn select(&mut self, connection_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self.tab_for(connection_id) {
            self.activate_tab(index, window, cx);
            return;
        }
        self.selected = Some(connection_id.to_owned());
        self.show_library(window, cx);
    }

    /// Opens the connection, asking for a password first when none is saved.
    fn open(&mut self, connection_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self.tab_for(connection_id) {
            self.activate_tab(index, window, cx);
            return;
        }
        let Some(connection) = self.connection(connection_id).cloned() else {
            return;
        };
        if connection.protocol == Protocol::Gliff {
            // Signs in with the SSH keys already set up on this computer.
            self.start_session(&connection, String::new(), window, cx);
            return;
        }
        let resolved = self.library.resolved(&connection);
        let saved = match secrets::password(&self.library.password_key(&connection)) {
            Ok(saved) => saved,
            Err(error) => {
                self.notice = Some(format!("The keychain could not be read: {error:#}"));
                None
            }
        };
        match saved {
            Some(password) if !resolved.username.is_empty() => {
                self.start_session(&connection, password, window, cx)
            }
            _ => self.ask_sign_in(connection_id, window, cx),
        }
    }

    fn ask_sign_in(&mut self, connection_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(connection) = self
            .connection(connection_id)
            .map(|c| self.library.resolved(c))
        else {
            return;
        };
        let account = input(
            window,
            cx,
            &connection.account(),
            "User name, or DOMAIN\\user",
            false,
        );
        let password = input(window, cx, "", "Password", true);
        for state in [&account, &password] {
            cx.subscribe_in(state, window, |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.submit_sign_in(window, cx);
                }
            })
            .detach();
        }
        let first = if connection.username.is_empty() {
            &account
        } else {
            &password
        };
        let focus = first.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        self.selected = Some(connection.id.clone());
        self.editor = None;
        self.confirm_delete = None;
        self.sign_in = Some(SignIn {
            connection_id: connection.id,
            account,
            password,
            save: false,
        });
        cx.notify();
    }

    /// Closes the failed tab and asks for credentials again, ignoring any saved password.
    fn sign_in_again(&mut self, connection_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.disconnect(connection_id, window, cx);
        if self
            .connection(connection_id)
            .is_some_and(|c| c.protocol == Protocol::Gliff)
        {
            self.open(connection_id, window, cx);
        } else {
            self.ask_sign_in(connection_id, window, cx);
        }
    }

    fn submit_sign_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sign_in) = self.sign_in.take() else {
            return;
        };
        let Some(mut connection) = self.connection(&sign_in.connection_id).cloned() else {
            return;
        };
        let account = sign_in.account.read(cx).value().to_string();
        let password = sign_in.password.read(cx).value().to_string();
        let resolved = self.library.resolved(&connection);
        // Typing the group's own account keeps using the group's sign-in; any other account
        // becomes this connection's own.
        let uses_group =
            connection.inherits(Setting::Account) && account.trim() == resolved.account();
        if !uses_group {
            connection.set_account(account.trim());
            connection.inherit.remove(&Setting::Account);
        }
        if sign_in.save {
            if let Err(error) =
                secrets::set_password(&self.library.password_key(&connection), &password)
            {
                self.notice = Some(format!("The password could not be saved: {error:#}"));
            }
            self.library.upsert(connection.clone());
            self.transient.retain(|c| c.id != connection.id);
            self.save();
        }
        self.start_session(&connection, password, window, cx);
    }

    fn start_session(
        &mut self,
        connection: &Connection,
        password: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let connection = &self.library.resolved(connection);
        // Unless the size is fixed, ask for a desktop that fills the session area of the
        // window as it is now.
        let viewport = window.viewport_size();
        let chrome = HEADER_HEIGHT + TAB_BAR_HEIGHT + TOOLBAR_HEIGHT + STATUS_BAR_HEIGHT;
        let logical_width = (f32::from(viewport.width) - SIDEBAR_WIDTH).clamp(800., 3840.);
        let logical_height = (f32::from(viewport.height) - chrome).clamp(600., 2160.);
        let (width, height, scale_percent) = crate::session_view::desktop_size(
            connection.resolution,
            (logical_width, logical_height),
            window.scale_factor(),
        );
        // Debug builds only: start at the wrong size so the resize path can be exercised unattended.
        let (width, height) =
            if cfg!(debug_assertions) && std::env::var_os("RDM_TEST_RESIZE").is_some() {
                (1280, 800)
            } else {
                (width, height)
            };
        let gliff = connection.protocol == Protocol::Gliff;
        let mirror = gliff && connection.gliff_screen == GliffScreen::Mirror;
        // Keeps the settings, password included, in memory for as long as the tab is open
        // if it may have to reconnect.
        let connect: Reconnect = if gliff {
            let params = GliffParams {
                target: connection.host.clone(),
                username: Some(connection.username.clone()).filter(|name| !name.is_empty()),
                port: Some(connection.port)
                    .filter(|port| *port != connection.protocol.default_port()),
                screen: if mirror {
                    Screen::Mirror
                } else {
                    Screen::Private
                },
                sharp_colour: connection.full_colour,
                width: width.into(),
                height: height.into(),
                scale_percent,
                clipboard: connection.share_clipboard,
            };
            Rc::new(move |width, height, scale_percent| {
                rdm_gliff::connect(GliffParams {
                    width: width.into(),
                    height: height.into(),
                    scale_percent,
                    ..params.clone()
                })
            })
        } else {
            let params = ConnectParams {
                host: connection.host.clone(),
                port: connection.port,
                username: connection.username.clone(),
                password,
                domain: connection.domain.clone(),
                width,
                height,
                scale_percent,
                clipboard: connection.share_clipboard,
            };
            Rc::new(move |width, height, scale_percent| {
                let params = ConnectParams {
                    width,
                    height,
                    scale_percent,
                    ..params.clone()
                };
                rdm_rdp::connect(runtime().handle(), params)
            })
        };
        let handle = connect(width, height, scale_percent);
        let reconnect = connection.auto_reconnect.then_some(connect);
        let trusted = self
            .library
            .trusted_certificates
            .get(&connection.endpoint())
            .cloned();
        let title: SharedString = connection.name.clone().into();
        // A mirrored monitor has its own size, which is not ours to change.
        let follow_window = connection.resize_with_window && !mirror;
        let resolution = if mirror {
            Resolution::Standard
        } else {
            connection.resolution
        };
        let share_clipboard = connection.share_clipboard;
        let keyboard = connection.keyboard;
        let view = cx.new(|cx| {
            SessionView::new(
                title,
                handle,
                trusted,
                follow_window,
                resolution,
                share_clipboard,
                keyboard,
                gliff,
                reconnect,
                window,
                cx,
            )
        });
        cx.observe(&view, |_, _, cx| cx.notify()).detach();
        let endpoint = connection.endpoint();
        cx.subscribe(&view, move |this, _, event: &CertificateTrusted, cx| {
            this.library
                .trusted_certificates
                .insert(endpoint.clone(), event.fingerprint.clone());
            this.save();
            cx.notify();
        })
        .detach();
        if let Some(saved) = self
            .library
            .connections
            .iter_mut()
            .find(|c| c.id == connection.id)
        {
            saved.last_connected = Some(rdm_core::now_timestamp());
            self.save();
        }
        self.tabs.push(Tab {
            connection_id: connection.id.clone(),
            view,
            separate: None,
        });
        self.selected = Some(connection.id.clone());
        self.editor = None;
        self.sign_in = None;
        self.activate_tab(self.tabs.len() - 1, window, cx);
    }

    fn toggle_full_screen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.toggle_fullscreen();
        self.show_bar = false;
        if !self.has_dialog() {
            self.restore_focus(window, cx);
        }
        cx.notify();
    }

    fn close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index >= self.tabs.len() {
            return;
        }
        let tab = self.remove_tab(index, cx);
        if let Some(handle) = tab.separate.and_then(|s| s.window) {
            cx.defer(move |cx| {
                let _ = handle.update(cx, |_, window, _| window.remove_window());
            });
        }
        if window.window_handle().window_id() != self.main_window.window_id() {
            cx.notify();
            return;
        }
        if !self.has_dialog() {
            self.restore_focus(window, cx);
        }
        // Full screen was for that session; with none left, give the window back.
        if self.tabs.is_empty() && window.is_fullscreen() {
            window.toggle_fullscreen();
        }
        cx.notify();
    }

    /// Takes a session out of the list and ends it, keeping the tab in front where it was.
    fn remove_tab(&mut self, index: usize, cx: &mut Context<Self>) -> Tab {
        let tab = self.tabs.remove(index);
        tab.view.read(cx).disconnect();
        self.active_tab = match self.active_tab {
            Some(active) if active > index => Some(active - 1),
            Some(active) if active == index => self.nearest_tab(index),
            other => other,
        };
        tab
    }

    /// The tab in the main window closest to where `index` was, if any is left.
    fn nearest_tab(&self, index: usize) -> Option<usize> {
        let in_main = |i: &usize| self.tabs[*i].separate.is_none();
        (index..self.tabs.len())
            .find(in_main)
            .or_else(|| (0..index.min(self.tabs.len())).rev().find(in_main))
    }

    /// The user closed a session's own window: the session ends with it.
    fn forget_separate(&mut self, connection_id: &str, cx: &mut Context<Self>) {
        if let Some(index) = self
            .tabs
            .iter()
            .position(|tab| tab.connection_id == connection_id && tab.separate.is_some())
        {
            self.remove_tab(index, cx);
            cx.notify();
        }
    }

    /// Moves a session from its tab into a window of its own, the size of the session now,
    /// so the remote desktop keeps its size.
    fn move_to_new_window(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(index) else {
            return;
        };
        if tab.separate.is_some() {
            return;
        }
        tab.separate = Some(Separate { window: None });
        let view = tab.view.clone();
        let id = tab.connection_id.clone();
        let title = view.read(cx).title.to_string();
        let (width, height) = view.read(cx).view_size();
        view.update(cx, |view, _| view.leave_window(window));
        if self.active_tab == Some(index) {
            self.active_tab = self.nearest_tab(index);
        }
        if self.active_tab.is_none() && window.is_fullscreen() {
            window.toggle_fullscreen();
        }
        self.restore_focus(window, cx);

        let mut options = TitleBar::window_options();
        options.titlebar.get_or_insert_default().title = Some(title.into());
        if let Some(titlebar) = options.titlebar.as_mut() {
            titlebar.traffic_light_position = Some(point(px(12.), px(12.)));
        }
        let content = size(
            px(width.max(480.)),
            px(height.max(320.) + HEADER_HEIGHT + TOOLBAR_HEIGHT),
        );
        // Beside the main window where it fits, so both stay in view.
        let main = window.bounds();
        options.window_bounds = Some(WindowBounds::Windowed(Bounds {
            origin: main.origin + point(px(40.), px(40.)),
            size: content,
        }));
        options.window_min_size = Some(size(px(480.), px(320.)));
        let app = cx.entity();
        let opening = gpui_kit::open_window(options, cx, {
            let id = id.clone();
            move |window, cx| {
                view.update(cx, |view, cx| view.enter_window(window, cx));
                cx.new(|cx| SessionWindow::new(app, id, window, cx))
            }
        });
        cx.spawn(async move |this, cx| {
            let opened = opening.await;
            this.update(cx, |this, cx| {
                let tab = this
                    .tabs
                    .iter_mut()
                    .find(|tab| tab.connection_id == id && tab.separate.is_some());
                match (opened, tab) {
                    (Ok((handle, _)), Some(tab)) => {
                        tab.separate = Some(Separate {
                            window: Some(handle),
                        })
                    }
                    // Closed while the window was opening.
                    (Ok((handle, _)), None) => cx.defer(move |cx| {
                        let _ = handle.update(cx, |_, window, _| window.remove_window());
                    }),
                    (Err(error), _) => {
                        tracing::warn!(%error, "could not open a window for the session");
                        this.notice = Some(format!("A new window could not be opened: {error:#}"));
                        if let Some(index) = this.tab_for(&id) {
                            this.move_to_tab(index, cx);
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Puts a session from its own window back in a tab of the main window, in front.
    fn move_to_tab(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(index) else {
            return;
        };
        let Some(separate) = tab.separate.take() else {
            return;
        };
        let view = tab.view.clone();
        let main = self.main_window;
        let app = cx.entity();
        cx.defer(move |cx| {
            if let Some(handle) = separate.window {
                let _ = handle.update(cx, |_, window, cx| {
                    view.update(cx, |view, _| view.leave_window(window));
                    window.remove_window();
                });
            }
            let _ = main.update(cx, |_, window, cx| {
                window.activate_window();
                view.update(cx, |view, cx| view.enter_window(window, cx));
                app.update(cx, |this, cx| {
                    if let Some(index) = this.tabs.iter().position(|tab| tab.view == view) {
                        this.activate_tab(index, window, cx);
                    }
                });
            });
        });
        cx.notify();
    }

    /// Runs `f` in the main window, brought to the front: for what a session's own window
    /// asks of it, such as signing in again.
    fn in_main_window(
        &self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let main = self.main_window;
        let app = cx.entity();
        cx.defer(move |cx| {
            let _ = main.update(cx, |_, window, cx| {
                window.activate_window();
                app.update(cx, |this, cx| f(this, window, cx));
            });
        });
    }

    fn disconnect(&mut self, connection_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        while let Some(index) = self.tab_for(connection_id) {
            self.close_tab(index, window, cx);
        }
    }

    // ---- Editing ----

    fn edit(&mut self, connection_id: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        let existing = connection_id.and_then(|id| self.library.get(id)).cloned();
        let own = existing.clone().unwrap_or_else(|| Connection::new("", ""));
        // Show the values in effect, so turning off "use the group's setting" starts from it.
        let c = self.library.resolved(&own);
        let editor = Editor {
            id: existing.map(|c| c.id),
            section: Section::General,
            name: input(window, cx, &c.name, "Name shown in the list", false),
            host: input(window, cx, &c.host, "server.example.com", false),
            port: input(window, cx, &c.port.to_string(), "3389", false),
            group: input(window, cx, &c.group, "For example Production", false),
            user: input(window, cx, &c.username, "User name", false),
            domain: input(
                window,
                cx,
                c.domain.as_deref().unwrap_or_default(),
                "Optional",
                false,
            ),
            password: input(
                window,
                cx,
                "",
                "Leave empty to keep the saved password",
                true,
            ),
            resize_with_window: c.resize_with_window,
            resolution: c.resolution,
            share_clipboard: c.share_clipboard,
            keyboard: c.keyboard,
            auto_reconnect: c.auto_reconnect,
            protocol: c.protocol,
            gliff_screen: c.gliff_screen,
            full_colour: c.full_colour,
            inherit: own.inherit.clone(),
            group_target: None,
            color: None,
            error: None,
        };
        self.open_editor(editor, window, cx);
    }

    /// Switches the protocol in the dialog, and the port with it unless it was changed.
    fn choose_protocol(&mut self, protocol: Protocol, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.editor.as_mut() else {
            return;
        };
        let before = std::mem::replace(&mut editor.protocol, protocol);
        if editor.port.read(cx).value().trim() == before.default_port().to_string() {
            editor.port.update(cx, |state, cx| {
                state.set_value(protocol.default_port().to_string(), window, cx)
            });
        }
        cx.notify();
    }

    /// Opens the settings dialog for a group.
    fn edit_group(&mut self, group: &str, window: &mut Window, cx: &mut Context<Self>) {
        if group.is_empty() {
            return;
        }
        let settings = self.library.groups.get(group).cloned().unwrap_or_default();
        let editor = Editor {
            id: None,
            section: Section::General,
            name: input(window, cx, group, "Group name", false),
            host: input(window, cx, "", "", false),
            port: input(window, cx, "", "", false),
            group: input(window, cx, "", "", false),
            user: input(
                window,
                cx,
                &settings.username,
                "Leave empty to be asked",
                false,
            ),
            domain: input(
                window,
                cx,
                settings.domain.as_deref().unwrap_or_default(),
                "Optional",
                false,
            ),
            password: input(
                window,
                cx,
                "",
                "Leave empty to keep the saved password",
                true,
            ),
            resize_with_window: settings.resize_with_window,
            resolution: settings.resolution,
            share_clipboard: settings.share_clipboard,
            keyboard: settings.keyboard,
            auto_reconnect: settings.auto_reconnect,
            protocol: Protocol::Rdp,
            gliff_screen: GliffScreen::Mirror,
            full_colour: false,
            inherit: Default::default(),
            group_target: Some(group.to_owned()),
            color: self.library.group_colors.get(group).copied(),
            error: None,
        };
        self.open_editor(editor, window, cx);
    }

    fn open_editor(&mut self, editor: Editor, window: &mut Window, cx: &mut Context<Self>) {
        for state in [
            &editor.name,
            &editor.host,
            &editor.port,
            &editor.group,
            &editor.user,
            &editor.domain,
            &editor.password,
        ] {
            cx.subscribe_in(
                state,
                window,
                |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::PressEnter { .. } => this.save_editor(false, window, cx),
                    // Typing a group name shows the "use the group's setting" choices.
                    InputEvent::Change => cx.notify(),
                    _ => {}
                },
            )
            .detach();
        }
        let focus = editor.name.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        self.editor = Some(editor);
        self.sign_in = None;
        self.confirm_delete = None;
        self.palette = None;
        cx.notify();
    }

    fn save_editor(&mut self, connect: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .editor
            .as_ref()
            .is_some_and(|editor| editor.group_target.is_some())
        {
            self.save_group(window, cx);
            return;
        }
        let Some(editor) = self.editor.as_mut() else {
            return;
        };
        let text = |state: &Entity<InputState>, cx: &App| state.read(cx).value().trim().to_owned();
        let host = text(&editor.host, cx);
        let port = text(&editor.port, cx);
        let Ok(port) = (if port.is_empty() {
            Ok(editor.protocol.default_port())
        } else {
            port.parse::<u16>()
        }) else {
            editor.error = Some("Port must be a number from 1 to 65535.".into());
            editor.section = Section::General;
            cx.notify();
            return;
        };
        if host.is_empty() || port == 0 {
            editor.error = Some("Enter a host name or IP address.".into());
            editor.section = Section::General;
            cx.notify();
            return;
        }
        let mut connection = match &editor.id {
            Some(id) => self
                .library
                .get(id)
                .cloned()
                .unwrap_or_else(|| Connection::new("", "")),
            None => Connection::new("", ""),
        };
        let name = text(&editor.name, cx);
        connection.name = if name.is_empty() { host.clone() } else { name };
        connection.host = host;
        connection.port = port;
        connection.protocol = editor.protocol;
        connection.gliff_screen = editor.gliff_screen;
        connection.full_colour = editor.full_colour;
        connection.group = text(&editor.group, cx);
        let grouped = !connection.group.is_empty();
        // Settings taken from the group keep the connection's own values for later.
        let own = |setting: Setting| !grouped || !editor.inherit.contains(&setting);
        let gliff = connection.protocol == Protocol::Gliff;
        if gliff {
            connection.username = text(&editor.user, cx);
            connection.domain = None;
        } else if own(Setting::Account) {
            let (user, domain) = (text(&editor.user, cx), text(&editor.domain, cx));
            if domain.is_empty() {
                // Accepts DOMAIN\user typed into the user name field.
                connection.set_account(&user);
            } else {
                connection.username = user;
                connection.domain = Some(domain);
            }
        }
        if own(Setting::Display) {
            connection.resize_with_window = editor.resize_with_window;
            connection.resolution = editor.resolution;
        }
        if own(Setting::Clipboard) {
            connection.share_clipboard = editor.share_clipboard;
        }
        if own(Setting::Keyboard) {
            connection.keyboard = editor.keyboard;
        }
        if own(Setting::Reconnect) {
            connection.auto_reconnect = editor.auto_reconnect;
        }
        connection.inherit = if grouped {
            editor.inherit.clone()
        } else {
            connection.default_valued()
        };
        let password = editor.password.read(cx).value().to_string();
        if !gliff && own(Setting::Account) && !password.is_empty() {
            if let Err(error) = secrets::set_password(&connection.id, &password) {
                self.notice = Some(format!("The password could not be saved: {error:#}"));
            }
        }
        let id = connection.id.clone();
        // Apply the display choice to a session that is already open.
        if let Some(index) = self.tab_for(&id) {
            let resolved = self.library.resolved(&connection);
            if !gliff || resolved.gliff_screen == GliffScreen::Private {
                self.tabs[index].view.update(cx, |view, _| {
                    view.set_display(resolved.resize_with_window, resolved.resolution)
                });
            }
        }
        self.library.upsert(connection);
        self.save();
        self.selected = Some(id.clone());
        self.close_dialogs(window, cx);
        if connect {
            self.open(&id, window, cx);
        }
    }

    fn save_group(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.editor.as_mut() else {
            return;
        };
        let Some(original) = editor.group_target.clone() else {
            return;
        };
        let text = |state: &Entity<InputState>, cx: &App| state.read(cx).value().trim().to_owned();
        let name = text(&editor.name, cx);
        if let Err(error) = self.library.rename_group(&original, &name) {
            editor.error = Some(error.to_string());
            editor.section = Section::General;
            cx.notify();
            return;
        }
        let mut settings = GroupSettings {
            resize_with_window: editor.resize_with_window,
            resolution: editor.resolution,
            share_clipboard: editor.share_clipboard,
            keyboard: editor.keyboard,
            auto_reconnect: editor.auto_reconnect,
            ..GroupSettings::default()
        };
        let (user, domain) = (text(&editor.user, cx), text(&editor.domain, cx));
        if domain.is_empty() {
            settings.set_account(&user);
        } else {
            settings.username = user;
            settings.domain = Some(domain);
        }
        let password = editor.password.read(cx).value().to_string();
        let color = editor.color;
        let mut problems = Vec::new();
        if name != original {
            // The group's password moves with its name.
            match secrets::password(&group_password_key(&original)) {
                Ok(Some(saved)) => {
                    if let Err(error) = secrets::set_password(&group_password_key(&name), &saved)
                        .and_then(|()| secrets::delete_password(&group_password_key(&original)))
                    {
                        problems.push(format!("{error:#}"));
                    }
                }
                Ok(None) => {}
                Err(error) => problems.push(format!("{error:#}")),
            }
        }
        if !password.is_empty() {
            if let Err(error) = secrets::set_password(&group_password_key(&name), &password) {
                problems.push(format!("{error:#}"));
            }
        }
        if !problems.is_empty() {
            self.notice = Some(format!(
                "The group's password could not be saved: {}",
                problems.join("; ")
            ));
        }
        self.library.groups.insert(name.clone(), settings);
        self.library.set_group_color(&name, color);
        // Open sessions in the group follow a changed display setting straight away.
        for tab in &self.tabs {
            if let Some(connection) = self.library.get(&tab.connection_id) {
                if connection.group == name {
                    let resolved = self.library.resolved(connection);
                    tab.view.update(cx, |view, _| {
                        view.set_display(resolved.resize_with_window, resolved.resolution)
                    });
                }
            }
        }
        self.save();
        self.close_dialogs(window, cx);
    }

    /// Asks for `.rdp` files and imports them.
    fn choose_rdp_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Import".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await {
                this.update_in(cx, |this, window, cx| this.import_files(&paths, window, cx))
                    .ok();
            }
        })
        .detach();
    }

    /// Adds a connection for each `.rdp` file, skipping ones already saved, and reports
    /// what happened to each file.
    fn import_files(&mut self, paths: &[PathBuf], window: &mut Window, cx: &mut Context<Self>) {
        let is_rdp = |path: &PathBuf| {
            path.extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("rdp"))
        };
        if !paths.iter().any(is_rdp) {
            self.notice = Some("Only .rdp connection files can be imported.".into());
            cx.notify();
            return;
        }
        let mut report = Vec::new();
        let mut first = None;
        for path in paths.iter().filter(|p| is_rdp(p)) {
            let file = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let stem = path
                .file_stem()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let outcome = match std::fs::read(path)
                .map_err(anyhow::Error::from)
                .and_then(|bytes| rdm_core::rdp_file::parse(&stem, &bytes))
            {
                Err(error) => ImportOutcome::Failed(format!("Could not be read: {error:#}.")),
                Ok(imported) => {
                    let new = imported.connection;
                    let saved = self.library.connections.iter().find(|c| {
                        c.name == new.name
                            && c.host.eq_ignore_ascii_case(&new.host)
                            && c.port == new.port
                    });
                    match saved {
                        Some(saved) => ImportOutcome::AlreadySaved {
                            name: saved.name.clone(),
                        },
                        None => {
                            first.get_or_insert(new.id.clone());
                            let name = new.name.clone();
                            self.library.upsert(new);
                            ImportOutcome::Added {
                                name,
                                warnings: imported.warnings,
                            }
                        }
                    }
                }
            };
            report.push(ImportLine { file, outcome });
        }
        if first.is_some() {
            self.save();
        }
        self.selected = first.or(self.selected.take());
        self.close_dialogs(window, cx);
        self.show_library(window, cx);
        self.import_report = Some(report);
        cx.notify();
    }

    /// Copies a connection, with its saved password, and selects the copy.
    fn duplicate(&mut self, connection_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(copy) = self.library.duplicate(connection_id) else {
            return;
        };
        match secrets::password(connection_id) {
            Ok(Some(password)) => {
                if let Err(error) = secrets::set_password(&copy.id, &password) {
                    self.notice = Some(format!(
                        "The copy was made, but its password could not be saved: {error:#}"
                    ));
                }
            }
            Ok(None) => {}
            Err(error) => {
                self.notice = Some(format!(
                    "The copy was made, but the saved password could not be read: {error:#}"
                ))
            }
        }
        self.save();
        self.selected = Some(copy.id);
        self.show_library(window, cx);
    }

    fn ask_delete(&mut self, connection_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.library.get(connection_id).is_none() {
            return;
        }
        self.editor = None;
        self.sign_in = None;
        self.palette = None;
        self.confirm_delete = Some(connection_id.to_owned());
        // Take the keyboard away from any session while the question is open.
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn delete(&mut self, connection_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.disconnect(connection_id, window, cx);
        if let Some(connection) = self.library.remove(connection_id) {
            // Another connection may point at the same computer; keep its trust then.
            let endpoint = connection.endpoint();
            if !self
                .library
                .connections
                .iter()
                .any(|c| c.endpoint() == endpoint)
            {
                self.library.trusted_certificates.remove(&endpoint);
            }
            if let Err(error) = secrets::delete_password(connection_id) {
                self.notice = Some(format!(
                    "The saved password could not be removed: {error:#}"
                ));
            }
        }
        self.save();
        if self.selected.as_deref() == Some(connection_id) {
            self.selected = None;
        }
        self.close_dialogs(window, cx);
    }

    fn toggle_favorite(&mut self, connection_id: &str, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(connection) = self
            .library
            .connections
            .iter_mut()
            .find(|c| c.id == connection_id)
        {
            connection.favorite = !connection.favorite;
            self.save();
            cx.notify();
        }
    }

    fn set_group_color(&mut self, group: &str, color: Option<TagColor>, cx: &mut Context<Self>) {
        self.library.set_group_color(group, color);
        self.save();
        cx.notify();
    }

    /// The colour of the group a connection is in, as drawn in the current theme.
    fn tag_for(&self, connection_id: &str, cx: &App) -> Option<(String, theme::Tag)> {
        let connection = self.connection(connection_id)?;
        let color = self.library.color_of(connection)?;
        Some((connection.group.clone(), theme::tag(color, cx)))
    }

    /// The right-click menu on a group heading: its colour.
    fn group_menu(
        &self,
        group: &str,
        cx: &mut Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        let app = cx.weak_entity();
        let group = group.to_owned();
        let current = self.library.group_colors.get(&group).copied();
        move |menu, _, _| {
            let item = |label: &'static str, color: Option<TagColor>| {
                let (app, group) = (app.clone(), group.clone());
                PopupMenuItem::new(label)
                    .checked(current == color)
                    .on_click(move |_, _, cx| {
                        app.update(cx, |this, cx| this.set_group_color(&group, color, cx))
                            .ok();
                    })
            };
            let settings = {
                let (app, group) = (app.clone(), group.clone());
                PopupMenuItem::new("Group settings…").on_click(move |_, window, cx| {
                    app.update(cx, |this, cx| this.edit_group(&group, window, cx))
                        .ok();
                })
            };
            let mut menu = menu
                .item(settings)
                .separator()
                .label("Colour")
                .item(item("None", None));
            for color in TagColor::ALL {
                menu = menu.item(item(color.label(), Some(color)));
            }
            menu
        }
    }

    fn toggle_group(&mut self, key: &str, cx: &mut Context<Self>) {
        if !self.library.collapsed_groups.remove(key) {
            self.library.collapsed_groups.insert(key.to_owned());
        }
        self.save();
        cx.notify();
    }

    // ---- Rendering ----

    /// The right-click menu for a connection, in the sidebar and the library table.
    fn connection_menu(
        &self,
        connection_id: &str,
        cx: &mut Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        type Handler = fn(&mut RdmApp, &str, &mut Window, &mut Context<RdmApp>);
        let app = cx.weak_entity();
        let id = connection_id.to_owned();
        let open = self.tab_for(connection_id).is_some();
        let favorite = self.connection(connection_id).is_some_and(|c| c.favorite);
        move |menu, _, _| {
            let item = |label: &'static str, handler: Handler| {
                let (app, id) = (app.clone(), id.clone());
                PopupMenuItem::new(label).on_click(move |_, window, cx| {
                    app.update(cx, |this, cx| handler(this, &id, window, cx))
                        .ok();
                })
            };
            let menu = if open {
                menu.item(item("Switch to session", |this, id, window, cx| {
                    this.open(id, window, cx)
                }))
                .item(item("Disconnect", |this, id, window, cx| {
                    this.disconnect(id, window, cx)
                }))
            } else {
                menu.item(item("Connect", |this, id, window, cx| {
                    this.open(id, window, cx)
                }))
            };
            menu.separator()
                .item(item(
                    if favorite {
                        "Remove from favourites"
                    } else {
                        "Add to favourites"
                    },
                    |this, id, window, cx| this.toggle_favorite(id, window, cx),
                ))
                .item(item("Edit", |this, id, window, cx| {
                    this.edit(Some(id), window, cx)
                }))
                .item(item("Duplicate", |this, id, window, cx| {
                    this.duplicate(id, window, cx)
                }))
                .item(
                    item("Delete", |this, id, window, cx| {
                        this.ask_delete(id, window, cx)
                    })
                    .danger(),
                )
        }
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let c = theme::colors(cx);
        // Keeps a press on a control from starting a window drag.
        let no_drag =
            |_: &MouseDownEvent, window: &mut Window, _: &mut App| window.prevent_default();
        let search = div()
            .id("quick-connect")
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .w(px(380.))
            .h(px(26.))
            .px(px(10.))
            .border_1()
            .border_color(c.line2)
            .rounded(px(6.))
            .bg(c.bg)
            .text_color(c.faint)
            .cursor_pointer()
            .hover(|style| style.border_color(c.faint))
            .child(icon(IconName::Search, c.faint))
            .child(div().flex_1().child("Search or connect to a host"))
            .child(
                // The Mac symbol is too small in the monospace face.
                div()
                    .when(cfg!(not(target_os = "macos")), |el| {
                        el.font_family(MONO).text_size(px(11.))
                    })
                    .font_weight(FontWeight::MEDIUM)
                    .child(if cfg!(target_os = "macos") {
                        "⌘K"
                    } else {
                        "Ctrl K"
                    }),
            )
            .on_mouse_down(MouseButton::Left, no_drag)
            .on_click(cx.listener(|this, _, window, cx| this.open_palette(window, cx)));
        let new_connection = button("new-connection", "New connection", Kind::Primary, &c)
            .h(px(26.))
            .child(icon(IconName::Plus, c.on_accent))
            .flex_row_reverse()
            .on_mouse_down(MouseButton::Left, no_drag)
            .on_click(cx.listener(|this, _, window, cx| this.edit(None, window, cx)));
        TitleBar::new()
            .h(px(HEADER_HEIGHT))
            .bg(c.panel)
            .border_color(c.line)
            .child(
                div()
                    .flex()
                    .flex_1()
                    .items_center()
                    .gap_3()
                    .pr_3()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap_3()
                            .when_some(self.menu_bar.clone(), |el, menu_bar| {
                                el.child(
                                    div()
                                        .flex_none()
                                        .h(px(26.))
                                        .on_mouse_down(MouseButton::Left, no_drag)
                                        .child(menu_bar),
                                )
                            })
                            .child(
                                div()
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(APP_NAME),
                            ),
                    )
                    .child(search)
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .justify_end()
                            .gap_2()
                            .children(self.render_update_button(cx))
                            .child(new_connection),
                    ),
            )
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let c = theme::colors(cx);
        let filter = self.filter_text(cx);
        let groups = group_views(&self.library, &filter);
        let mut list = div()
            .id("connections")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(px(6.))
            .pb_2()
            .flex()
            .flex_col()
            .gap(px(1.));
        if groups.is_empty() {
            list = list.child(
                div()
                    .px(px(8.))
                    .py_2()
                    .text_color(c.mute)
                    .line_height(px(19.))
                    .child(if self.library.connections.is_empty() {
                        "No connections yet. Choose New connection to add your first computer."
                            .to_owned()
                    } else {
                        format!("No connection matches \"{}\".", filter.trim())
                    }),
            );
        }
        for (index, group) in groups.into_iter().enumerate() {
            let key = group.key.clone();
            let is_favorites = group.key == FAVORITES_KEY;
            let has_menu = !is_favorites && !group.key.is_empty();
            let group_swatch = group.color.map(|color| theme::tag(color, cx).swatch);
            let heading = div()
                .id(SharedString::from(format!("group-{}", group.key)))
                .flex()
                .flex_none()
                .items_center()
                .gap(px(6.))
                .h(px(26.))
                .px(px(8.))
                .when(index > 0, |el| el.mt(px(8.)))
                .rounded(px(5.))
                .cursor_pointer()
                .text_size(px(12.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(c.mute)
                .hover(|style| style.bg(c.sel2))
                .child(icon(
                    if group.expanded {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    },
                    c.mute,
                ))
                .when(is_favorites, |el| {
                    el.child(star(true, c.warndot).size(px(12.)))
                })
                .child(div().flex_1().truncate().child(group.title.clone()))
                .when(!group.expanded, |el| {
                    el.child(
                        div()
                            .text_size(px(11.))
                            .child(group.connections.len().to_string()),
                    )
                })
                .when_some(group_swatch, |el, color| el.child(swatch(color)))
                .on_click(cx.listener(move |this, _, _, cx| this.toggle_group(&key, cx)));
            list = if has_menu {
                list.child(heading.context_menu(self.group_menu(&group.key, cx)))
            } else {
                list.child(heading)
            };
            if !group.expanded {
                continue;
            }
            for connection in group.connections {
                let id = connection.id.clone();
                let selected = self.selected.as_deref() == Some(connection.id.as_str());
                let status = match self.live(&connection.id, cx) {
                    Live::Connected => c.okdot,
                    Live::Connecting => c.warndot,
                    Live::Idle => c.idle,
                };
                list = list.child(
                    div()
                        .id(SharedString::from(format!("connection-{id}")))
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(8.))
                        .h(px(28.))
                        .pl(px(10.))
                        .pr(px(8.))
                        .rounded(px(5.))
                        .cursor_pointer()
                        .when(selected, |el| el.bg(c.sel).text_color(c.strong))
                        .when(!selected, |el| el.hover(|style| style.bg(c.sel2)))
                        .child(dot(status))
                        .child(div().flex_1().truncate().child(connection.name.clone()))
                        .child(
                            div()
                                .font_family(MONO)
                                .text_size(px(10.))
                                .text_color(c.faint)
                                .child(connection.protocol.label()),
                        )
                        .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                            if event.click_count() >= 2 {
                                this.open(&id, window, cx);
                            } else {
                                this.select(&id, window, cx);
                            }
                        }))
                        .context_menu(self.connection_menu(&connection.id, cx)),
                );
            }
        }
        let legend = |color: Hsla, label: &'static str| {
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(dot(color))
                .child(label)
        };
        div()
            .w(px(SIDEBAR_WIDTH))
            .flex_none()
            .flex()
            .flex_col()
            .border_r_1()
            .border_color(c.line)
            .bg(c.panel)
            .child(
                div().p(px(10.)).child(
                    Input::new(&self.filter)
                        .cleanable(true)
                        .prefix(icon(IconName::Search, c.faint)),
                ),
            )
            .child(list)
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(10.))
                    .px_3()
                    .py(px(9.))
                    .border_t_1()
                    .border_color(c.line)
                    .text_size(px(12.))
                    .text_color(c.mute)
                    .child(legend(c.okdot, "Connected"))
                    .child(legend(c.warndot, "Connecting"))
                    .child(legend(c.idle, "Idle")),
            )
    }

    fn render_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let c = theme::colors(cx);
        let tab = |id: ElementId, active: bool, stripe: Option<Hsla>| {
            div()
                .id(id)
                .flex()
                .flex_none()
                .items_center()
                .gap(px(8.))
                .px(px(12.))
                .border_r_1()
                .border_color(c.line)
                .relative()
                .cursor_pointer()
                .map(|el| {
                    if active {
                        el.bg(c.bg).text_color(c.strong)
                    } else {
                        el.text_color(c.mute)
                            .hover(|style| style.text_color(c.text))
                    }
                })
                // A group colour marks every tab of that group; otherwise only the active tab is marked.
                .when_some(stripe.or(active.then_some(c.accent)), |el, color| {
                    el.child(
                        div()
                            .absolute()
                            .top_0()
                            .left_0()
                            .right_0()
                            .h(px(2.))
                            .bg(color),
                    )
                })
        };
        let mut bar = div()
            .flex()
            .flex_none()
            .h(px(TAB_BAR_HEIGHT))
            .border_b_1()
            .border_color(c.line)
            .bg(c.panel)
            .overflow_hidden()
            .child(
                tab("tab-library".into(), self.active_tab.is_none(), None)
                    .child("Connections")
                    .on_click(cx.listener(|this, _, window, cx| this.show_library(window, cx))),
            );
        for (index, session) in self.tabs.iter().enumerate() {
            if session.separate.is_some() {
                continue;
            }
            let view = session.view.read(cx);
            let stripe = self
                .tag_for(&session.connection_id, cx)
                .map(|(_, tag)| tag.swatch);
            let (status, note) = match &view.status {
                Status::Connected => (c.okdot, None),
                Status::Connecting => (c.warndot, Some(("connecting", c.warn))),
                Status::Reconnecting { .. } => (c.warndot, Some(("reconnecting", c.warn))),
                Status::Ended(_) => (c.idle, Some(("ended", c.mute))),
            };
            bar = bar.child(
                tab(
                    ("tab", index).into(),
                    self.active_tab == Some(index),
                    stripe,
                )
                .child(dot(status))
                .child(view.title.clone())
                .when_some(note, |el, (text, color)| {
                    el.child(div().text_size(px(11.)).text_color(color).child(text))
                })
                .child(
                    div()
                        .id(("close-tab", index))
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(18.))
                        .rounded(px(4.))
                        .hover(|style| style.bg(c.sel))
                        .child(icon(IconName::Close, c.faint).size(px(12.)))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.close_tab(index, window, cx);
                        })),
                )
                .on_click(
                    cx.listener(move |this, _, window, cx| this.activate_tab(index, window, cx)),
                ),
            );
        }
        bar
    }

    /// The strip above a session: where you are connected, and the session's actions.
    fn render_session_toolbar(&self, index: usize, cx: &mut Context<Self>) -> impl IntoElement {
        let c = theme::colors(cx);
        let tab = &self.tabs[index];
        let view = tab.view.read(cx);
        let id = tab.connection_id.clone();
        let endpoint = self
            .connection(&id)
            .map(|connection| connection.endpoint())
            .unwrap_or_default();
        let gliff = self
            .connection(&id)
            .is_some_and(|connection| connection.protocol == Protocol::Gliff);
        let size = view.remote_size();
        let separate = tab.separate.is_some();
        // Moves the session between a tab and a window of its own.
        let move_button = || {
            let (id, label, tip): (&'static str, &'static str, &'static str) = if separate {
                (
                    "move-to-tab",
                    "Move to tab",
                    "Put this session back in a tab of the main window",
                )
            } else {
                (
                    "new-window",
                    "New window",
                    "Move this session to a window of its own",
                )
            };
            button(id, label, Kind::Plain, &c)
                .h(px(26.))
                .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                .on_click(cx.listener(move |this, _, window, cx| {
                    if separate {
                        this.move_to_tab(index, cx);
                    } else {
                        this.move_to_new_window(index, window, cx);
                    }
                }))
        };
        let chip = |text: String| {
            div()
                .px(px(7.))
                .py(px(2.))
                .rounded(px(4.))
                .border_1()
                .border_color(c.line2)
                .text_size(px(11.))
                .text_color(c.text2)
                .child(text)
        };
        let bar = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .h(px(TOOLBAR_HEIGHT))
            .px(px(10.))
            .border_b_1()
            .border_color(c.line)
            .bg(c.panel2)
            .when_some(self.tag_for(&id, cx), |el, (group, tag)| {
                el.child(group_badge(&group, tag))
            })
            .child(
                div()
                    .flex_none()
                    .font_family(MONO)
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(endpoint),
            );
        match &view.status {
            Status::Connected => bar
                .child(chip(format!("{} × {}", size.width, size.height)))
                .when(view.older_tls, |el| {
                    el.child(
                        div()
                            .id("older-encryption")
                            .flex_none()
                            .px(px(7.))
                            .py(px(2.))
                            .rounded(px(4.))
                            .border_1()
                            .border_color(c.warndot)
                            .text_size(px(11.))
                            .text_color(c.warn)
                            .child("Older encryption")
                            .tooltip(|window, cx| {
                                Tooltip::new(
                                    "This server only offers TLS ciphers that modern clients avoid, typical of \
                                     Windows Server 2012 R2 and earlier. The session is encrypted, but updating \
                                     the server's TLS settings or the server itself is recommended.",
                                )
                                .build(window, cx)
                            }),
                    )
                })
                .child(div().flex_1())
                .when(!gliff, |el| {
                    el.child(button("ctrl-alt-del", "Ctrl+Alt+Del", Kind::Plain, &c).h(px(26.)).on_click(cx.listener(
                        move |this, _, window, cx| {
                            if let Some(tab) = this.tabs.get(index) {
                                tab.view.read(cx).send_ctrl_alt_del();
                            }
                            this.restore_focus(window, cx);
                        },
                    )))
                })
                .child(move_button())
                .child(
                    button("full-screen", "Full screen", Kind::Plain, &c)
                        .h(px(26.))
                        .on_click(cx.listener(|this, _, window, cx| this.toggle_full_screen(window, cx))),
                )
                .child(
                    button("disconnect", "Disconnect", Kind::Danger, &c)
                        .h(px(26.))
                        .on_click(cx.listener(move |this, _, window, cx| this.close_tab(index, window, cx))),
                ),
            Status::Connecting => bar
                .child(div().flex_1().text_size(px(12.)).text_color(c.warn).child("Connecting…"))
                .child(
                    button("cancel-connect", "Cancel", Kind::Plain, &c)
                        .h(px(26.))
                        .on_click(cx.listener(move |this, _, window, cx| this.close_tab(index, window, cx))),
                ),
            Status::Reconnecting { attempt } => bar
                .child(div().flex_1().truncate().text_size(px(12.)).text_color(c.warn).child(format!(
                    "Connection lost. Reconnecting, attempt {attempt} of {RECONNECT_ATTEMPTS}…"
                )))
                .child(button("stop-reconnecting", "Stop", Kind::Plain, &c).h(px(26.)).on_click(cx.listener(
                    move |this, _, _, cx| {
                        if let Some(tab) = this.tabs.get(index) {
                            tab.view.update(cx, |view, cx| view.stop_reconnecting(cx));
                        }
                    },
                ))),
            Status::Ended(reason) => bar
                .child(div().flex_1().truncate().text_size(px(12.)).text_color(c.danger).child(reason.clone()))
                .child(
                    button("sign-in-again", if gliff { "Connect again" } else { "Sign in again" }, Kind::Primary, &c)
                        .h(px(26.))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if separate {
                                // Any sign-in prompt is in the main window, and so is the new session.
                                let id = id.clone();
                                this.in_main_window(cx, move |this, window, cx| this.sign_in_again(&id, window, cx));
                            } else {
                                this.sign_in_again(&id, window, cx)
                            }
                        })),
                )
                .child(
                    button("close-ended", if separate { "Close window" } else { "Close tab" }, Kind::Plain, &c)
                        .h(px(26.))
                        .on_click(cx.listener(move |this, _, window, cx| this.close_tab(index, window, cx))),
                ),
        }
    }

    /// The library: every connection in a table, with the selected one's details beside it.
    fn render_library(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let c = theme::colors(cx);
        let filter = self.filter_text(cx);
        let needle = filter.trim().to_lowercase();
        let mut rows: Vec<Connection> = self
            .library
            .connections
            .iter()
            .filter(|x| matches_filter(x, &needle))
            .cloned()
            .collect();
        rows.sort_by_key(|x| {
            (
                x.group.is_empty(),
                x.group.to_lowercase(),
                x.name.to_lowercase(),
            )
        });
        let total = self.library.connections.len();
        let summary = match (total, needle.is_empty()) {
            (0, _) => "Nothing saved yet".to_owned(),
            (1, true) => "1 connection".to_owned(),
            (_, true) => format!("{total} connections"),
            (_, false) => format!("{} of {total} match \"{}\"", rows.len(), filter.trim()),
        };
        const COLUMNS: [(&str, f32); 6] = [
            ("NAME", 0.19),
            ("ADDRESS", 0.22),
            ("USER", 0.15),
            ("GROUP", 0.16),
            ("LAST CONNECTED", 0.16),
            ("STATUS", 0.12),
        ];
        let cell = |column: usize| {
            div()
                .w(relative(COLUMNS[column].1))
                .flex_none()
                .px(px(12.))
                .truncate()
        };
        let mut header = div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(32.))
            .bg(c.panel2)
            .text_size(px(11.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(c.mute);
        for (column, (title, _)) in COLUMNS.iter().enumerate() {
            header = header.child(cell(column).child(*title));
        }
        let mut table = div()
            .id("library-rows")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col();
        for connection in &rows {
            let id = connection.id.clone();
            let selected = self.selected.as_deref() == Some(connection.id.as_str());
            let live = self.live(&connection.id, cx);
            let (status_dot, status_text, status_label) = match live {
                Live::Connected => (c.okdot, c.ok, "Connected"),
                Live::Connecting => (c.warndot, c.warn, "Connecting"),
                Live::Idle => (c.idle, c.mute, "Idle"),
            };
            let last = if live == Live::Idle {
                rdm_core::last_connected_label(connection.last_connected)
            } else {
                "Now".to_owned()
            };
            table = table.child(
                div()
                    .id(SharedString::from(format!("row-{id}")))
                    .flex()
                    .flex_none()
                    .items_center()
                    .h(px(34.))
                    .border_t_1()
                    .border_color(c.line)
                    .cursor_pointer()
                    .when(selected, |el| el.bg(c.sel2))
                    .when(!selected, |el| el.hover(|style| style.bg(c.panel2)))
                    .child(
                        cell(0)
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(c.strong)
                            .child(div().truncate().child(connection.name.clone()))
                            .when(connection.favorite, |el| {
                                el.child(star(true, c.warndot).size(px(12.)))
                            }),
                    )
                    .child(
                        cell(1)
                            .font_family(MONO)
                            .text_size(px(12.))
                            .child(connection.endpoint()),
                    )
                    .child(cell(2).child({
                        let resolved = self.library.resolved(connection);
                        if resolved.username.is_empty() {
                            "—".to_owned()
                        } else {
                            resolved.account()
                        }
                    }))
                    .child(
                        cell(3)
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .text_color(c.text2)
                            .when_some(self.library.color_of(connection), |el, color| {
                                el.child(swatch(theme::tag(color, cx).swatch))
                            })
                            .child(div().truncate().child(if connection.group.is_empty() {
                                "—".to_owned()
                            } else {
                                connection.group.clone()
                            })),
                    )
                    .child(cell(4).text_color(c.mute).child(last))
                    .child(
                        cell(5)
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .text_color(status_text)
                            .child(dot(status_dot))
                            .child(status_label),
                    )
                    .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                        if event.click_count() >= 2 {
                            this.open(&id, window, cx);
                        } else {
                            this.selected = Some(id.clone());
                            cx.notify();
                        }
                    }))
                    .context_menu(self.connection_menu(&connection.id, cx)),
            );
        }
        if rows.is_empty() {
            table = table.child(
                div()
                    .p(px(20.))
                    .border_t_1()
                    .border_color(c.line)
                    .text_color(c.mute)
                    .child(if total == 0 {
                        "Choose New connection to add your first computer."
                    } else {
                        "No connection matches the filter."
                    }),
            );
        }
        let selected = self.selected.as_deref().and_then(|id| self.library.get(id));
        div()
            .size_full()
            .flex()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex_none()
                            .px(px(20.))
                            .pt(px(16.))
                            .pb(px(12.))
                            .flex()
                            .items_start()
                            .child(
                                div()
                                    .flex_1()
                                    .child(
                                        div()
                                            .text_size(px(20.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(c.strong)
                                            .child("All connections"),
                                    )
                                    .child(div().mt(px(4.)).text_color(c.mute).child(summary)),
                            )
                            .child(
                                button("import-rdp", "Import .rdp files", Kind::Plain, &c)
                                    .h(px(28.))
                                    .tooltip(|window, cx| {
                                        Tooltip::new("Or drop .rdp files onto the window")
                                            .build(window, cx)
                                    })
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.choose_rdp_files(window, cx)
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .mx(px(20.))
                            .mb(px(20.))
                            .flex()
                            .flex_col()
                            .border_1()
                            .border_color(c.line)
                            .rounded(px(8.))
                            .overflow_hidden()
                            .child(header)
                            .child(table),
                    ),
            )
            .child(self.render_details(selected, cx))
    }

    fn render_details(
        &self,
        connection: Option<&Connection>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let c = theme::colors(cx);
        let aside = div()
            .w(px(DETAILS_WIDTH))
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(14.))
            .p(px(16.))
            .bg(c.panel)
            .border_l_1()
            .border_color(c.line);
        let Some(connection) = connection else {
            return aside.child(div().text_color(c.mute).line_height(px(19.)).child(
                "Select a connection to see its details. Double-click one to connect, or right-click for more.",
            ));
        };
        // Show the settings in effect, marking those that come from the group.
        let own = connection.clone();
        let connection = &self.library.resolved(connection);
        let gliff = connection.protocol == Protocol::Gliff;
        let mirror = gliff && connection.gliff_screen == GliffScreen::Mirror;
        let from_group = |setting: Setting, value: String| {
            if own.inherits(setting) {
                format!("{value} (group)")
            } else {
                value
            }
        };
        let id = connection.id.clone();
        let edit_id = connection.id.clone();
        let favorite_id = connection.id.clone();
        let favorite = connection.favorite;
        let open = self.tab_for(&connection.id).is_some();
        let trusted = self
            .library
            .trusted_certificates
            .get(&connection.endpoint())
            .cloned();
        let pair = |label: &'static str, value: String| {
            div()
                .w(relative(0.5))
                .flex_none()
                .pr(px(8.))
                .child(div().text_size(px(11.)).text_color(c.mute).child(label))
                .child(div().mt(px(2.)).truncate().child(value))
        };
        let grid = |a: Div, b: Div| div().flex().child(a).child(b);
        aside
            .child(
                div()
                    .child(
                        div()
                            .text_size(px(16.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.strong)
                            .truncate()
                            .child(connection.name.clone()),
                    )
                    .child(
                        div()
                            .mt(px(4.))
                            .font_family(MONO)
                            .text_size(px(12.))
                            .truncate()
                            .child(connection.endpoint()),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(
                        button(
                            "details-connect",
                            if open { "Switch to session" } else { "Connect" },
                            Kind::Primary,
                            &c,
                        )
                        .flex_1()
                        .on_click(
                            cx.listener(move |this, _, window, cx| this.open(&id, window, cx)),
                        ),
                    )
                    .child(
                        button("details-edit", "Edit", Kind::Plain, &c).on_click(cx.listener(
                            move |this, _, window, cx| this.edit(Some(&edit_id), window, cx),
                        )),
                    )
                    .child(
                        button("details-favorite", "", Kind::Plain, &c)
                            .tooltip(move |window, cx| {
                                Tooltip::new(if favorite {
                                    "Remove from favourites"
                                } else {
                                    "Add to favourites"
                                })
                                .build(window, cx)
                            })
                            .child(star(favorite, if favorite { c.warndot } else { c.mute }))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.toggle_favorite(&favorite_id, window, cx)
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .pt(px(14.))
                    .border_t_1()
                    .border_color(c.line)
                    .child(grid(
                        pair("Protocol", connection.protocol.label().into()),
                        pair(
                            "Security",
                            if gliff {
                                "SSH".into()
                            } else {
                                "NLA (CredSSP)".into()
                            },
                        ),
                    ))
                    .child(grid(
                        pair(
                            "User",
                            from_group(
                                Setting::Account,
                                if connection.username.is_empty() && gliff {
                                    "From SSH settings".into()
                                } else if connection.username.is_empty() {
                                    "Asked on connect".into()
                                } else {
                                    connection.account()
                                },
                            ),
                        ),
                        div()
                            .w(relative(0.5))
                            .flex_none()
                            .child(div().text_size(px(11.)).text_color(c.mute).child("Group"))
                            .child(
                                div()
                                    .mt(px(2.))
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .when_some(self.library.color_of(connection), |el, color| {
                                        el.child(swatch(theme::tag(color, cx).swatch))
                                    })
                                    .child(div().truncate().child(
                                        if connection.group.is_empty() {
                                            "None".to_owned()
                                        } else {
                                            connection.group.clone()
                                        },
                                    )),
                            ),
                    ))
                    .child(grid(
                        pair(
                            "Display",
                            if mirror {
                                "Mirrors its screen".into()
                            } else {
                                from_group(
                                    Setting::Display,
                                    display_label(
                                        connection.resize_with_window,
                                        connection.resolution,
                                    ),
                                )
                            },
                        ),
                        pair(
                            "Last connected",
                            rdm_core::last_connected_label(connection.last_connected),
                        ),
                    ))
                    .child(grid(
                        pair(
                            "Clipboard",
                            from_group(
                                Setting::Clipboard,
                                if connection.share_clipboard {
                                    "Text".into()
                                } else {
                                    "Not shared".into()
                                },
                            ),
                        ),
                        pair(
                            "Keyboard",
                            from_group(
                                Setting::Keyboard,
                                match connection.keyboard {
                                    KeyboardMode::Characters => "Characters".into(),
                                    KeyboardMode::Positions => "Positions".into(),
                                },
                            ),
                        ),
                    )),
            )
            .when(!gliff, |el| {
                el.child(
                    div()
                        .pt(px(14.))
                        .border_t_1()
                        .border_color(c.line)
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(c.mute)
                                .child("Certificate"),
                        )
                        .child(div().mt(px(2.)).child(if trusted.is_some() {
                            "Trusted"
                        } else {
                            "Not trusted yet"
                        }))
                        .when_some(trusted, |el, fingerprint| {
                            el.child(
                                div()
                                    .mt(px(4.))
                                    .font_family(MONO)
                                    .text_size(px(11.))
                                    .line_height(px(16.))
                                    .text_color(c.mute)
                                    .child(format!("SHA-256 {fingerprint}")),
                            )
                        }),
                )
            })
    }

    fn render_palette(&self, palette: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let c = theme::colors(cx);
        let items = self.current_palette_items(cx);
        let mut list = div().flex().flex_col().p(px(6.)).gap(px(1.));
        if items.is_empty() {
            list = list.child(
                div()
                    .p_3()
                    .text_color(c.mute)
                    .child("Type a name, or a host to connect to."),
            );
        }
        for (index, item) in items.into_iter().enumerate() {
            let highlighted = index == palette.highlighted;
            let action = item.action.clone();
            list = list.child(
                div()
                    .id(("palette-item", index))
                    .flex()
                    .items_center()
                    .gap_3()
                    .h(px(34.))
                    .px_3()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .when(highlighted, |el| el.bg(c.sel).text_color(c.strong))
                    .when(!highlighted, |el| el.hover(|style| style.bg(c.sel2)))
                    .child(div().flex_none().child(item.label))
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .font_family(MONO)
                            .text_size(px(11.))
                            .text_color(c.mute)
                            .child(item.detail),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.run_palette_action(action.clone(), window, cx)
                    })),
            );
        }
        modal(
            &c,
            Some(96.),
            card("palette", 620., &c)
                .child(
                    div()
                        .p(px(10.))
                        .border_b_1()
                        .border_color(c.line)
                        .child(Input::new(&palette.query).prefix(icon(IconName::Search, c.faint))),
                )
                .child(list)
                .child(
                    div()
                        .px_3()
                        .py_2()
                        .border_t_1()
                        .border_color(c.line)
                        .text_size(px(11.))
                        .text_color(c.mute)
                        .child("↑ ↓ to move · Enter to choose · Esc to close"),
                ),
        )
    }

    fn render_editor(&self, editor: &Editor, cx: &mut Context<Self>) -> impl IntoElement {
        let c = theme::colors(cx);
        let gliff = editor.protocol == Protocol::Gliff;
        let mirror = gliff && editor.gliff_screen == GliffScreen::Mirror;
        let existing = editor.id.clone();
        let mut nav = div()
            .w(px(170.))
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(2.))
            .p(px(8.))
            .border_r_1()
            .border_color(c.line);
        for (id, label, section) in [
            ("section-general", "General", Section::General),
            ("section-display", "Display", Section::Display),
            ("section-local", "Local resources", Section::Local),
            ("section-connection", "Connection", Section::Connection),
        ] {
            let selected = editor.section == section;
            nav = nav.child(
                div()
                    .id(id)
                    .flex()
                    .items_center()
                    .h(px(30.))
                    .px(px(10.))
                    .rounded(px(5.))
                    .cursor_pointer()
                    .when(selected, |el| {
                        el.bg(c.sel)
                            .text_color(c.strong)
                            .font_weight(FontWeight::MEDIUM)
                    })
                    .when(!selected, |el| {
                        el.text_color(c.text2).hover(|style| style.bg(c.sel2))
                    })
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(editor) = this.editor.as_mut() {
                            editor.section = section;
                        }
                        cx.notify();
                    })),
            );
        }
        let body = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(14.))
            .px(px(22.))
            .py(px(18.));
        // Editing a connection in a group: each setting can come from the group instead.
        let group_name = if editor.group_target.is_some() {
            String::new()
        } else {
            editor.group.read(cx).value().trim().to_owned()
        };
        let group = self
            .library
            .groups
            .get(&group_name)
            .cloned()
            .unwrap_or_default();
        let inherited =
            |setting: Setting| !group_name.is_empty() && editor.inherit.contains(&setting);
        let note = |text: &'static str| {
            div()
                .text_size(px(12.))
                .text_color(c.mute)
                .line_height(px(17.))
                .child(text)
        };
        let on_off = |on: bool| if on { "On" } else { "Off" };
        // The "Use the setting from <group>" checkbox, and what the group's setting is.
        let toggle = |setting: Setting, group_value: String, cx: &mut Context<Self>| {
            (!group_name.is_empty()).then(|| {
                let use_group = editor.inherit.contains(&setting);
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        Checkbox::new(SharedString::from(format!("inherit-{setting:?}")))
                            .label(format!("Use the setting from {group_name}"))
                            .checked(use_group)
                            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                if let Some(editor) = this.editor.as_mut() {
                                    if *checked {
                                        editor.inherit.insert(setting);
                                    } else {
                                        editor.inherit.remove(&setting);
                                    }
                                }
                                cx.notify();
                            })),
                    )
                    .when(use_group, |el| {
                        el.child(
                            div()
                                .pl(px(26.))
                                .text_size(px(12.))
                                .text_color(c.text2)
                                .child(group_value),
                        )
                    })
            })
        };
        let body = match editor.section {
            Section::General if editor.group_target.is_some() => {
                let mut swatches = div().flex().items_center().gap(px(8.)).child(
                    button("colour-none", "None", Kind::Plain, &c)
                        .h(px(24.))
                        .when(editor.color.is_none(), |el| el.border_color(c.accent))
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(editor) = this.editor.as_mut() {
                                editor.color = None;
                            }
                            cx.notify();
                        })),
                );
                for color in TagColor::ALL {
                    let selected = editor.color == Some(color);
                    swatches = swatches.child(
                        div()
                            .id(SharedString::from(format!("colour-{}", color.label())))
                            .size(px(24.))
                            .rounded(px(5.))
                            .border_2()
                            .border_color(if selected {
                                c.strong
                            } else {
                                transparent_black()
                            })
                            .bg(theme::tag(color, cx).swatch)
                            .cursor_pointer()
                            .tooltip(move |window, cx| {
                                Tooltip::new(color.label()).build(window, cx)
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(editor) = this.editor.as_mut() {
                                    editor.color = Some(color);
                                }
                                cx.notify();
                            })),
                    );
                }
                body.child(field("Group name", &editor.name, &c))
                    .child(heading("COLOUR", &c).mt(px(6.)))
                    .child(swatches)
                    .child(note("Shown on the group's tabs and as a badge in its sessions."))
                    .child(heading("SIGN-IN", &c).mt(px(6.)))
                    .child(
                        div()
                            .flex()
                            .gap(px(12.))
                            .child(field("User name", &editor.user, &c).flex_1())
                            .child(field("Domain", &editor.domain, &c).flex_1()),
                    )
                    .child(field("Password", &editor.password, &c))
                    .child(note("Connections in this group that use the group's sign-in connect with this account and password. Leave the user name empty to be asked."))
            }
            Section::General => {
                let account = if group.username.is_empty() {
                    "Asked when connecting".to_owned()
                } else {
                    group.account()
                };
                let toggle = toggle(
                    Setting::Account,
                    format!("{account}, with the password saved for the group"),
                    cx,
                )
                .filter(|_| !gliff);
                let protocol = div()
                    .flex()
                    .flex_none()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(c.text2)
                            .child("Protocol"),
                    )
                    .child(
                        RadioGroup::horizontal("protocol")
                            .child(Radio::new("protocol-rdp").label("RDP (Windows)"))
                            .child(Radio::new("protocol-gliff").label("Gliff (Omarchy)"))
                            .selected_index(Some(usize::from(gliff)))
                            .on_click(cx.listener(|this, index: &usize, window, cx| {
                                let protocol = if *index == 0 {
                                    Protocol::Rdp
                                } else {
                                    Protocol::Gliff
                                };
                                this.choose_protocol(protocol, window, cx);
                            })),
                    );
                body.child(field("Name", &editor.name, &c))
                    .child(protocol)
                    .child(
                        div()
                            .flex()
                            .gap(px(12.))
                            .child(field("Host name or IP address", &editor.host, &c).flex_1())
                            .child(field("Port", &editor.port, &c).w(px(90.))),
                    )
                    .child(field("Group", &editor.group, &c))
                    .child(heading("SIGN-IN", &c).mt(px(6.)))
                    .children(toggle)
                    .when(gliff, |el| {
                        el.child(field("User name", &editor.user, &c))
                            .child(note("Signs in over SSH with the keys set up on this computer, so no password is needed here. Leave the user name empty to use the one from your SSH settings. The remote computer needs Gliff installed and someone signed in to its desktop."))
                    })
                    .when(!gliff && !inherited(Setting::Account), |el| {
                        el.child(
                            div()
                                .flex()
                                .gap(px(12.))
                                .child(field("User name", &editor.user, &c).flex_1())
                                .child(field("Domain", &editor.domain, &c).flex_1()),
                        )
                        .child(field("Password", &editor.password, &c))
                        .child(note("Saved in the OS keychain: Keychain on macOS, Credential Manager on Windows, Secret Service on Linux."))
                    })
            }
            Section::Display => {
                let toggle = toggle(
                    Setting::Display,
                    display_label(group.resize_with_window, group.resolution),
                    cx,
                );
                let fixed = matches!(editor.resolution, Resolution::Fixed { .. });
                let mut sizes = div().flex().flex_wrap().items_center().gap(px(8.));
                let mut presets: Vec<(u16, u16)> = Resolution::PRESETS.to_vec();
                // A size from an imported file that is not one of the presets.
                if let Resolution::Fixed { width, height } = editor.resolution {
                    if !presets.contains(&(width, height)) {
                        presets.push((width, height));
                    }
                }
                for (width, height) in presets {
                    let size = Resolution::Fixed { width, height };
                    sizes = sizes.child(
                        button(
                            SharedString::from(format!("size-{width}x{height}")),
                            format!("{width} × {height}"),
                            Kind::Plain,
                            &c,
                        )
                        .h(px(26.))
                        .when(editor.resolution == size, |el| el.border_color(c.accent))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(editor) = this.editor.as_mut() {
                                editor.resolution = size;
                            }
                            cx.notify();
                        })),
                    );
                }
                let body = body.when(gliff, |el| {
                    el.child(heading("SCREEN", &c))
                        .child(
                            div().flex_none().child(
                                RadioGroup::vertical("gliff-screen")
                                    .child(Radio::new("gliff-mirror").label("Mirror its screen"))
                                    .child(Radio::new("gliff-private").label("Private screen"))
                                    .selected_index(Some(usize::from(!mirror)))
                                    .on_click(cx.listener(|this, index: &usize, _, cx| {
                                        if let Some(editor) = this.editor.as_mut() {
                                            editor.gliff_screen =
                                                if *index == 0 { GliffScreen::Mirror } else { GliffScreen::Private };
                                        }
                                        cx.notify();
                                    })),
                            ),
                        )
                        .child(note(if mirror {
                            "Shows the monitor in use on the remote computer, scaled to fit the window."
                        } else {
                            "Adds a screen to the remote desktop for as long as you are connected. It is part of the same desktop: unlocking it unlocks the computer's own monitors too."
                        }))
                        .child(
                            Checkbox::new("full-colour")
                                .label("Full-resolution colour")
                                .checked(editor.full_colour)
                                .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                    if let Some(editor) = this.editor.as_mut() {
                                        editor.full_colour = *checked;
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(note("Sharper coloured text, for more network traffic and more work for both computers. Takes effect the next time you connect."))
                });
                if mirror {
                    body
                } else {
                    body.child(heading("RESOLUTION", &c)).children(toggle).when(!inherited(Setting::Display), |el| {
                    el.child(
                        div().flex_none().child(
                            RadioGroup::vertical("resolution")
                                .child(Radio::new("resolution-standard").label("Match the window"))
                                .child(Radio::new("resolution-sharp").label("Match the window, sharp"))
                                .child(Radio::new("resolution-fixed").label("Fixed size"))
                                .selected_index(Some(match editor.resolution {
                                    Resolution::Standard => 0,
                                    Resolution::Sharp => 1,
                                    Resolution::Fixed { .. } => 2,
                                }))
                                .on_click(cx.listener(|this, index: &usize, _, cx| {
                                    if let Some(editor) = this.editor.as_mut() {
                                        editor.resolution = match index {
                                            0 => Resolution::Standard,
                                            1 => Resolution::Sharp,
                                            // Keep a fixed size already chosen.
                                            _ if matches!(editor.resolution, Resolution::Fixed { .. }) => editor.resolution,
                                            _ => Resolution::Fixed { width: 1920, height: 1080 },
                                        };
                                    }
                                    cx.notify();
                                })),
                        ),
                    )
                    .when(fixed, |el| el.child(sizes))
                    .child(note(match editor.resolution {
                        Resolution::Standard if gliff => "The desktop is the size of the window in points, so text and icons appear at their usual size. On a Retina or other HiDPI screen the picture is slightly soft, but there is less to send.",
                        Resolution::Sharp if gliff => "The desktop has every pixel of a Retina or other HiDPI screen, with text and icons enlarged to match. Sharpest, but there is far more to send.",
                        Resolution::Standard => "The desktop is the size of the window in points, so text and icons appear at their usual size. On a Retina or other HiDPI screen the picture is slightly soft, but the server draws and sends a quarter of the pixels. Best for older Windows versions.",
                        Resolution::Sharp => "The desktop has every pixel of a Retina or other HiDPI screen, and Windows is asked to enlarge text and icons to match. Sharpest, but the server draws and sends far more, and Windows Server 2012 R2 and earlier enlarge only some programs.",
                        Resolution::Fixed { .. } => "The desktop always has this many pixels and is scaled to fit the window.",
                    }))
                    .when(!fixed, |el| {
                        el.child(heading("WHEN THE WINDOW CHANGES SIZE", &c).mt(px(6.)))
                            .child(
                                Checkbox::new("resize-with-window")
                                    .label("Resize the remote desktop to match")
                                    .checked(editor.resize_with_window)
                                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                        if let Some(editor) = this.editor.as_mut() {
                                            editor.resize_with_window = *checked;
                                        }
                                        cx.notify();
                                    })),
                            )
                            .child(note("When off, the desktop keeps the size it had when you connected and is scaled to fit the window."))
                    })
                })
                }
            }
            Section::Local => {
                let clipboard = toggle(
                    Setting::Clipboard,
                    format!("Clipboard text: {}", on_off(group.share_clipboard)),
                    cx,
                );
                let keyboard = toggle(
                    Setting::Keyboard,
                    match group.keyboard {
                        KeyboardMode::Characters => "Type characters".into(),
                        KeyboardMode::Positions => "Match key positions".into(),
                    },
                    cx,
                );
                body.child(heading("SHARED WITH THE REMOTE COMPUTER", &c))
                    .children(clipboard)
                    .when(!inherited(Setting::Clipboard), |el| {
                        el.child(
                            Checkbox::new("share-clipboard")
                                .label("Clipboard text")
                                .checked(editor.share_clipboard)
                                .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                    if let Some(editor) = this.editor.as_mut() {
                                        editor.share_clipboard = *checked;
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(note("Text you copy on either computer can be pasted on the other. Takes effect the next time you connect."))
                    })
                    .child(div().mt(px(10.)).child(heading("KEYBOARD", &c)))
                    .children(keyboard)
                    .when(!inherited(Setting::Keyboard), |el| {
                        el.child(
                            div().flex_none().child(
                                RadioGroup::vertical("keyboard-mode")
                                    .child(Radio::new("keyboard-characters").label("Type characters"))
                                    .child(Radio::new("keyboard-positions").label("Match key positions"))
                                    .selected_index(Some(match editor.keyboard {
                                        KeyboardMode::Characters => 0,
                                        KeyboardMode::Positions => 1,
                                    }))
                                    .on_click(cx.listener(|this, index: &usize, _, cx| {
                                        if let Some(editor) = this.editor.as_mut() {
                                            editor.keyboard = if *index == 0 { KeyboardMode::Characters } else { KeyboardMode::Positions };
                                        }
                                        cx.notify();
                                    })),
                            ),
                        )
                        .child(note(match editor.keyboard {
                            KeyboardMode::Characters => "What you type arrives as you typed it, whatever keyboard layout either computer uses. Shortcuts, arrows and function keys still go by key position. Takes effect the next time you connect.",
                            KeyboardMode::Positions => "Each key is sent by where it sits on the keyboard, and the remote computer's layout decides what it types. Use this for virtual machine consoles and games, with the remote layout set to match this keyboard. Takes effect the next time you connect.",
                        }))
                    })
            }
            Section::Connection => {
                let toggle = toggle(
                    Setting::Reconnect,
                    format!("Reconnect automatically: {}", on_off(group.auto_reconnect)),
                    cx,
                );
                body.child(heading("SESSION", &c)).children(toggle).when(!inherited(Setting::Reconnect), |el| {
                    el.child(
                        Checkbox::new("auto-reconnect")
                            .label("Reconnect automatically if the network drops")
                            .checked(editor.auto_reconnect)
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                if let Some(editor) = this.editor.as_mut() {
                                    editor.auto_reconnect = *checked;
                                }
                                cx.notify();
                            })),
                    )
                    .child(note("Tries again for about four minutes, signing in with the same credentials. Takes effect the next time you connect."))
                })
            }
        };
        modal(
            &c,
            None,
            card("editor", 740., &c)
                .h(px(540.))
                .child(
                    div()
                        .flex_none()
                        .px(px(18.))
                        .py(px(14.))
                        .border_b_1()
                        .border_color(c.line)
                        .text_size(px(15.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c.strong)
                        .child(match (&editor.group_target, &existing) {
                            (Some(group), _) => format!("Group settings: {group}"),
                            (None, Some(_)) => "Edit connection".to_owned(),
                            (None, None) => "New connection".to_owned(),
                        }),
                )
                .child(
                    div().flex_1().min_h_0().flex().child(nav).child(
                        div()
                            .id("editor-body")
                            .flex_1()
                            .min_w_0()
                            .overflow_y_scroll()
                            .child(body),
                    ),
                )
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(10.))
                        .px(px(18.))
                        .py(px(12.))
                        .border_t_1()
                        .border_color(c.line)
                        .when_some(existing, |el, id| {
                            el.child(
                                button("editor-delete", "Delete", Kind::Danger, &c).on_click(
                                    cx.listener(move |this, _, window, cx| {
                                        this.ask_delete(&id, window, cx)
                                    }),
                                ),
                            )
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.))
                                .text_color(c.danger)
                                .children(editor.error.clone()),
                        )
                        .child(button("editor-cancel", "Cancel", Kind::Plain, &c).on_click(
                            cx.listener(|this, _, window, cx| this.close_dialogs(window, cx)),
                        ))
                        .child(button("editor-save", "Save", Kind::Plain, &c).on_click(
                            cx.listener(|this, _, window, cx| this.save_editor(false, window, cx)),
                        ))
                        .when(editor.group_target.is_none(), |el| {
                            el.child(
                                button(
                                    "editor-save-connect",
                                    "Save and connect",
                                    Kind::Primary,
                                    &c,
                                )
                                .on_click(cx.listener(
                                    |this, _, window, cx| this.save_editor(true, window, cx),
                                )),
                            )
                        }),
                ),
        )
    }

    fn render_sign_in(&self, sign_in: &SignIn, cx: &mut Context<Self>) -> impl IntoElement {
        let c = theme::colors(cx);
        let connection = self.connection(&sign_in.connection_id);
        let name = connection.map(|x| x.name.clone()).unwrap_or_default();
        let endpoint = connection.map(|x| x.endpoint()).unwrap_or_default();
        modal(
            &c,
            None,
            card("sign-in", 420., &c)
                .child(
                    div()
                        .px(px(18.))
                        .py(px(14.))
                        .border_b_1()
                        .border_color(c.line)
                        .child(
                            div()
                                .text_size(px(15.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c.strong)
                                .child(format!("Sign in to {name}")),
                        )
                        .child(
                            div()
                                .mt(px(4.))
                                .font_family(MONO)
                                .text_size(px(12.))
                                .text_color(c.mute)
                                .child(endpoint),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(14.))
                        .px(px(18.))
                        .py(px(16.))
                        .child(field("User name", &sign_in.account, &c))
                        .child(field("Password", &sign_in.password, &c))
                        .child(
                            Checkbox::new("save-password")
                                .label("Save in the OS keychain for this connection")
                                .checked(sign_in.save)
                                .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                    if let Some(sign_in) = this.sign_in.as_mut() {
                                        sign_in.save = *checked;
                                    }
                                    cx.notify();
                                })),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(10.))
                        .px(px(18.))
                        .py(px(12.))
                        .border_t_1()
                        .border_color(c.line)
                        .child(
                            button("sign-in-cancel", "Cancel", Kind::Plain, &c).on_click(
                                cx.listener(|this, _, window, cx| this.close_dialogs(window, cx)),
                            ),
                        )
                        .child(
                            button("sign-in-connect", "Connect", Kind::Primary, &c).on_click(
                                cx.listener(|this, _, window, cx| this.submit_sign_in(window, cx)),
                            ),
                        ),
                ),
        )
    }

    fn render_confirm_delete(
        &self,
        connection_id: &str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let c = theme::colors(cx);
        let name = self
            .library
            .get(connection_id)
            .map(|x| x.name.clone())
            .unwrap_or_default();
        let open = self.tab_for(connection_id).is_some();
        let id = connection_id.to_owned();
        modal(
            &c,
            None,
            card("confirm-delete", 420., &c)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .px(px(18.))
                        .py(px(16.))
                        .child(div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).text_color(c.strong).child(format!("Delete {name}?")))
                        .child(div().text_color(c.text2).line_height(px(19.)).child(if open {
                            "This closes its open session and removes the connection and its saved password. You can't undo this."
                        } else {
                            "This removes the connection and its saved password. You can't undo this."
                        })),
                )
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(10.))
                        .px(px(18.))
                        .py(px(12.))
                        .border_t_1()
                        .border_color(c.line)
                        .child(
                            button("delete-cancel", "Cancel", Kind::Plain, &c)
                                .on_click(cx.listener(|this, _, window, cx| this.close_dialogs(window, cx))),
                        )
                        .child(
                            button("delete-confirm", "Delete", Kind::Danger, &c)
                                .on_click(cx.listener(move |this, _, window, cx| this.delete(&id, window, cx))),
                        ),
                ),
        )
    }

    /// The title bar's sign that a new version is waiting.
    fn render_update_button(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let update = self.update.as_ref()?;
        let c = theme::colors(cx);
        let label = match update.state {
            UpdateState::Downloading(fraction) => format!("Updating… {:.0}%", fraction * 100.),
            _ => "Update available".to_owned(),
        };
        Some(
            button("update-available", label, Kind::Plain, &c)
                .h(px(26.))
                .border_color(c.accent)
                .text_color(c.accent)
                // A press in the title bar would otherwise start moving the window.
                .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                .on_click(cx.listener(|this, _, _, cx| this.show_update(cx))),
        )
    }

    fn render_update(&self, update: &Update, cx: &mut Context<Self>) -> impl IntoElement {
        let c = theme::colors(cx);
        let manifest = &update.offer.manifest;
        let can_install = update.offer.asset.is_some();
        let busy = matches!(update.state, UpdateState::Downloading(_));
        let sessions = self.tabs.len();
        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .px(px(18.))
            .py(px(16.))
            .child(div().text_color(c.text2).child(format!(
                "You have version {}.",
                crate::updater::CURRENT_VERSION
            )));
        if !manifest.notes.is_empty() {
            body = body.child(
                div()
                    .id("update-notes")
                    .max_h(px(220.))
                    .overflow_y_scroll()
                    .p(px(12.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(c.line)
                    .bg(c.bg)
                    .text_size(px(12.))
                    .line_height(px(18.))
                    .text_color(c.text)
                    .children(
                        manifest
                            .notes
                            .lines()
                            .map(|line| div().min_h(px(18.)).child(line.to_owned())),
                    ),
            );
        }
        if !can_install {
            body = body.child(
                div()
                    .text_size(px(12.))
                    .text_color(c.mute)
                    .line_height(px(17.))
                    .child("This copy can't update itself: it was installed from a package, or there is no update file for this computer yet. Download the new version from the release page."),
            );
        } else if sessions > 0 {
            body = body.child(
                div()
                    .text_size(px(12.))
                    .text_color(c.warn)
                    .child(match sessions {
                        1 => "Installing closes your open session.".to_owned(),
                        n => format!("Installing closes your {n} open sessions."),
                    }),
            );
        }
        match &update.state {
            UpdateState::Downloading(fraction) => {
                body = body.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(c.text2)
                                .child(format!("Downloading… {:.0}%", fraction * 100.)),
                        )
                        .child(
                            div().h(px(4.)).rounded(px(2.)).bg(c.line).child(
                                div()
                                    .h_full()
                                    .rounded(px(2.))
                                    .bg(c.accent)
                                    .w(relative(fraction.clamp(0., 1.))),
                            ),
                        ),
                );
            }
            UpdateState::Failed(error) => {
                body = body.child(
                    div()
                        .text_size(px(12.))
                        .line_height(px(17.))
                        .text_color(c.danger)
                        .child(format!("The update was not installed: {error}")),
                );
            }
            UpdateState::Available => {}
        }
        let page = manifest.page.clone();
        let footer = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(18.))
            .py(px(12.))
            .border_t_1()
            .border_color(c.line)
            .when(!page.is_empty() && can_install, |el| {
                let page = page.clone();
                el.child(
                    button("update-page", "Release page", Kind::Plain, &c)
                        .on_click(move |_, _, cx| cx.open_url(&page)),
                )
            })
            .child(div().flex_1())
            .child(
                button("update-later", "Later", Kind::Plain, &c)
                    .on_click(cx.listener(|this, _, window, cx| this.close_dialogs(window, cx))),
            )
            .child(if can_install {
                button(
                    "update-install",
                    if busy {
                        "Installing…"
                    } else {
                        "Install and restart"
                    },
                    Kind::Primary,
                    &c,
                )
                .when(busy, |el| el.opacity(0.6))
                .on_click(cx.listener(|this, _, _, cx| this.install_update(cx)))
            } else {
                button("update-download", "Open download page", Kind::Primary, &c)
                    .on_click(move |_, _, cx| cx.open_url(&page))
            });
        modal(
            &c,
            None,
            card("update", 460., &c)
                .child(
                    div()
                        .px(px(18.))
                        .py(px(14.))
                        .border_b_1()
                        .border_color(c.line)
                        .text_size(px(15.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c.strong)
                        .child(format!("Version {} is available", manifest.version)),
                )
                .child(body)
                .child(footer),
        )
    }

    fn render_settings(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let c = theme::colors(cx);
        let current = self.library.theme;
        let mut themes = div()
            .flex()
            .flex_none()
            .h(px(28.))
            .border_1()
            .border_color(c.line2)
            .rounded(px(5.))
            .overflow_hidden()
            .bg(c.ctl);
        for (id, label, value) in [
            ("theme-system", "System", ThemeChoice::System),
            ("theme-light", "Light", ThemeChoice::Light),
            ("theme-dark", "Dark", ThemeChoice::Dark),
        ] {
            let selected = value == current;
            themes = themes.child(
                div()
                    .id(id)
                    .flex()
                    .items_center()
                    .px(px(14.))
                    .text_size(px(12.))
                    .cursor_pointer()
                    .when(selected, |el| {
                        el.bg(c.sel)
                            .text_color(c.strong)
                            .font_weight(FontWeight::MEDIUM)
                    })
                    .when(!selected, |el| {
                        el.text_color(c.mute).hover(|style| style.bg(c.sel2))
                    })
                    .child(label)
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.set_theme(value, window, cx)),
                    ),
            );
        }
        // A label on the left, the control and any note under it on the right.
        let row = |label: &'static str, control: AnyElement| {
            div()
                .flex()
                .items_start()
                .gap(px(16.))
                .child(
                    div()
                        .w(px(110.))
                        .flex_none()
                        .pt(px(6.))
                        .text_size(px(12.))
                        .text_color(c.mute)
                        .child(label),
                )
                .child(div().flex_1().min_w_0().child(control))
        };
        let section = |title: &'static str| {
            div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(heading(title, &c))
        };
        let appearance = section("APPEARANCE").child(row(
            "Theme",
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(div().flex().child(themes))
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(c.faint)
                        .child("System follows your computer's light or dark setting."),
                )
                .into_any_element(),
        ));
        let updates_control = if crate::updater::feed().is_none() {
            div()
                .pt(px(6.))
                .text_size(px(12.))
                .text_color(c.text2)
                .child("This build doesn't look for updates.")
                .into_any_element()
        } else {
            let checking = matches!(self.update_check, Some(UpdateCheck::Checking));
            let status: Option<AnyElement> = match &self.update_check {
                None => None,
                Some(UpdateCheck::Checking) => Some(
                    div()
                        .text_color(c.mute)
                        .child("Checking…")
                        .into_any_element(),
                ),
                Some(UpdateCheck::UpToDate) => Some(
                    div()
                        .text_color(c.ok)
                        .child("You have the latest version.")
                        .into_any_element(),
                ),
                Some(UpdateCheck::Found(version)) => Some(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div()
                                .text_color(c.text)
                                .child(format!("Version {version} is available.")),
                        )
                        .child(
                            button("settings-show-update", "Details…", Kind::Plain, &c)
                                .h(px(24.))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.close_dialogs(window, cx);
                                    this.show_update(cx);
                                })),
                        )
                        .into_any_element(),
                ),
                Some(UpdateCheck::Failed(error)) => Some(
                    div()
                        .text_color(c.danger)
                        .child(format!("Couldn't check: {error}"))
                        .into_any_element(),
                ),
            };
            div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(
                    div().pt(px(4.)).child(
                        Checkbox::new("check-for-updates")
                            .label("Check for updates automatically")
                            .checked(self.library.check_for_updates)
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                this.set_check_for_updates(*checked, cx)
                            })),
                    ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .text_size(px(12.))
                        .child(
                            button("check-now", "Check now", Kind::Plain, &c)
                                .h(px(26.))
                                .when(checking, |el| el.opacity(0.6))
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.check_for_updates_now(cx)),
                                ),
                        )
                        .children(status),
                )
                .into_any_element()
        };
        let updates = section("UPDATES")
            .child(row("Updates", updates_control))
            .child(row(
                "Version",
                div()
                    .pt(px(6.))
                    .text_size(px(12.))
                    .text_color(c.text2)
                    .font_family(MONO)
                    .child(crate::updater::CURRENT_VERSION)
                    .into_any_element(),
            ));
        modal(
            &c,
            Some(90.),
            card("settings", 520., &c)
                .child(
                    div()
                        .px(px(18.))
                        .py(px(14.))
                        .border_b_1()
                        .border_color(c.line)
                        .text_size(px(15.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c.strong)
                        .child("Settings"),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(22.))
                        .px(px(18.))
                        .py(px(18.))
                        .child(appearance)
                        .child(div().h(px(1.)).bg(c.line))
                        .child(updates),
                )
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .px(px(18.))
                        .py(px(12.))
                        .border_t_1()
                        .border_color(c.line)
                        .child(button("settings-done", "Done", Kind::Primary, &c).on_click(
                            cx.listener(|this, _, window, cx| this.close_dialogs(window, cx)),
                        )),
                ),
        )
    }

    fn render_about(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let c = theme::colors(cx);
        modal(
            &c,
            None,
            card("about", 360., &c)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(6.))
                        .px(px(24.))
                        .pt(px(26.))
                        .pb(px(20.))
                        .child(
                            div()
                                .text_size(px(16.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c.strong)
                                .child(APP_NAME),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(c.mute)
                                .child(format!("Version {}", crate::updater::CURRENT_VERSION)),
                        )
                        .child(
                            div()
                                .pt(px(8.))
                                .text_size(px(12.))
                                .text_color(c.text2)
                                .text_center()
                                .child("Remote desktop connections for macOS, Windows and Linux."),
                        )
                        .child(
                            div()
                                .pt(px(4.))
                                .text_size(px(11.))
                                .text_color(c.faint)
                                .text_center()
                                .child("Inter and JetBrains Mono fonts under the SIL Open Font License."),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .justify_center()
                        .px(px(18.))
                        .py(px(12.))
                        .border_t_1()
                        .border_color(c.line)
                        .child(button("about-close", "Close", Kind::Plain, &c).on_click(
                            cx.listener(|this, _, window, cx| this.close_dialogs(window, cx)),
                        )),
                ),
        )
    }

    fn render_import_report(
        &self,
        report: &[ImportLine],
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let c = theme::colors(cx);
        let added = report
            .iter()
            .filter(|line| matches!(line.outcome, ImportOutcome::Added { .. }))
            .count();
        let title = match added {
            0 => "Nothing imported".to_owned(),
            1 => "Imported 1 connection".to_owned(),
            n => format!("Imported {n} connections"),
        };
        let mut lines = div()
            .id("import-lines")
            .flex()
            .flex_col()
            .gap(px(12.))
            .px(px(18.))
            .py(px(16.))
            .max_h(px(360.))
            .overflow_y_scroll();
        for line in report {
            let (mark, mark_color, heading, notes): (&str, Hsla, String, Vec<String>) =
                match &line.outcome {
                    ImportOutcome::Added { name, warnings } if warnings.is_empty() => {
                        ("✓", c.okdot, name.clone(), vec![])
                    }
                    ImportOutcome::Added { name, warnings } => {
                        ("✓", c.warndot, name.clone(), warnings.clone())
                    }
                    ImportOutcome::AlreadySaved { name } => (
                        "–",
                        c.mute,
                        name.clone(),
                        vec![format!("Already saved as {name}, so it was skipped.")],
                    ),
                    ImportOutcome::Failed(error) => {
                        ("✕", c.danger, line.file.clone(), vec![error.clone()])
                    }
                };
            lines = lines.child(
                div()
                    .flex()
                    .gap(px(10.))
                    .child(
                        div()
                            .w(px(14.))
                            .flex_none()
                            .text_color(mark_color)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(mark),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(c.strong)
                                    .truncate()
                                    .child(heading.clone()),
                            )
                            .when(heading != line.file, |el| {
                                el.child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(c.faint)
                                        .font_family(MONO)
                                        .truncate()
                                        .child(line.file.clone()),
                                )
                            })
                            .children(notes.into_iter().map(|note| {
                                div()
                                    .mt(px(3.))
                                    .text_size(px(12.))
                                    .text_color(c.text2)
                                    .line_height(px(17.))
                                    .child(note)
                            })),
                    ),
            );
        }
        modal(
            &c,
            None,
            card("import-report", 460., &c)
                .child(
                    div()
                        .px(px(18.))
                        .py(px(14.))
                        .border_b_1()
                        .border_color(c.line)
                        .text_size(px(15.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c.strong)
                        .child(title),
                )
                .child(lines)
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .px(px(18.))
                        .py(px(12.))
                        .border_t_1()
                        .border_color(c.line)
                        .child(button("import-done", "Done", Kind::Primary, &c).on_click(
                            cx.listener(|this, _, window, cx| this.close_dialogs(window, cx)),
                        )),
                ),
        )
    }

    /// Full screen with a session in front: the session alone, with a bar at the top edge
    /// that appears under the mouse (and stays while the session is not connected).
    fn render_full_screen(&self, index: usize, cx: &mut Context<Self>) -> impl IntoElement {
        let c = theme::colors(cx);
        let view = self.tabs[index].view.read(cx);
        let connected = matches!(view.status, Status::Connected);
        let gliff = self
            .connection(&self.tabs[index].connection_id)
            .is_some_and(|connection| connection.protocol == Protocol::Gliff);
        let title = view.title.clone();
        let tag = self.tag_for(&self.tabs[index].connection_id, cx);
        let hint = if cfg!(target_os = "macos") {
            "⌃⌘F"
        } else {
            "Ctrl+Alt+Enter"
        };
        div()
            .relative()
            .size_full()
            .child(self.tabs[index].view.clone())
            .child(
                div()
                    .id("full-screen-edge")
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(px(4.))
                    .occlude()
                    .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                        if *hovered {
                            this.show_bar = true;
                            cx.notify();
                        }
                    })),
            )
            .when(self.show_bar || !connected, |el| {
                el.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .flex()
                        .justify_center()
                        .child(
                            div()
                                .id("full-screen-bar")
                                .occlude()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .h(px(TOOLBAR_HEIGHT))
                                .pl(px(12.))
                                .pr(px(6.))
                                .bg(c.panel)
                                .text_color(c.text)
                                .border_1()
                                .border_t_0()
                                .border_color(c.line2)
                                .rounded_b(px(8.))
                                .shadow_lg()
                                .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                    if !*hovered {
                                        this.show_bar = false;
                                        cx.notify();
                                    }
                                }))
                                .child(dot(if connected { c.okdot } else { c.idle }))
                                .when_some(tag, |el, (group, tag)| {
                                    el.child(group_badge(&group, tag))
                                })
                                .child(div().font_weight(FontWeight::MEDIUM).child(title))
                                .child(div().text_size(px(11.)).text_color(c.faint).child(hint))
                                .when(connected && !gliff, |el| {
                                    el.child(
                                        button("bar-ctrl-alt-del", "Ctrl+Alt+Del", Kind::Plain, &c)
                                            .h(px(26.))
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                if let Some(tab) = this.tabs.get(index) {
                                                    tab.view.read(cx).send_ctrl_alt_del();
                                                }
                                                this.restore_focus(window, cx);
                                            })),
                                    )
                                })
                                .child(
                                    button("bar-exit", "Exit full screen", Kind::Plain, &c)
                                        .h(px(26.))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.toggle_full_screen(window, cx)
                                        })),
                                )
                                .child(
                                    button(
                                        "bar-disconnect",
                                        if connected { "Disconnect" } else { "Close" },
                                        Kind::Danger,
                                        &c,
                                    )
                                    .h(px(26.))
                                    .on_click(cx.listener(
                                        move |this, _, window, cx| {
                                            this.close_tab(index, window, cx)
                                        },
                                    )),
                                ),
                        ),
                )
            })
    }

    /// What a session's own window shows: its title bar and toolbar above the session, or
    /// the session alone in full screen.
    fn render_separate(
        &mut self,
        connection_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let c = theme::colors(cx);
        let Some(index) = self
            .tabs
            .iter()
            .position(|tab| tab.connection_id == connection_id && tab.separate.is_some())
        else {
            return div().size_full().bg(c.bg).into_any_element();
        };
        let title = self.tabs[index].view.read(cx).title.clone();
        let body = if window.is_fullscreen() {
            self.render_full_screen(index, cx).into_any_element()
        } else {
            div()
                .size_full()
                .flex()
                .flex_col()
                .child(
                    TitleBar::new()
                        .h(px(HEADER_HEIGHT))
                        .bg(c.panel)
                        .border_color(c.line)
                        .child(
                            div()
                                .flex_1()
                                .flex()
                                .justify_center()
                                .pr(px(80.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(c.strong)
                                .child(title),
                        ),
                )
                .child(self.render_session_toolbar(index, cx))
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .child(self.tabs[index].view.clone()),
                )
                .into_any_element()
        };
        div()
            .id("session-window")
            .size_full()
            .bg(c.bg)
            .text_color(c.text)
            .font_family(SANS)
            .text_size(px(13.))
            .on_action(cx.listener(|this, _: &ToggleFullScreen, window, cx| {
                this.toggle_full_screen(window, cx)
            }))
            .on_action(cx.listener(move |this, _: &menus::Disconnect, window, cx| {
                this.close_tab(index, window, cx)
            }))
            .on_action(cx.listener(move |this, _: &MoveToTab, _, cx| this.move_to_tab(index, cx)))
            .on_action(|_: &menus::Minimize, window, _| window.minimize_window())
            .on_action(|_: &menus::Zoom, window, _| window.zoom_window())
            .child(body)
            .into_any_element()
    }

    fn render_status_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let c = theme::colors(cx);
        let text = match self.active_tab.map(|i| &self.tabs[i]) {
            Some(tab) => {
                let view = tab.view.read(cx);
                let endpoint = self
                    .connection(&tab.connection_id)
                    .map(|x| x.endpoint())
                    .unwrap_or_default();
                match &view.status {
                    Status::Connecting => format!("Connecting to {endpoint}"),
                    Status::Reconnecting { .. } => format!("Reconnecting to {endpoint}"),
                    Status::Connected => format!("Connected to {endpoint}"),
                    Status::Ended(_) => format!("Not connected to {endpoint}"),
                }
            }
            None => match self.tabs.len() {
                0 => "No open sessions".to_owned(),
                1 => "1 open session".to_owned(),
                count => format!("{count} open sessions"),
            },
        };
        div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(STATUS_BAR_HEIGHT))
            .px_3()
            .border_t_1()
            .border_color(c.line)
            .bg(c.panel)
            .text_size(px(12.))
            .text_color(c.mute)
            .child(div().truncate().child(text))
    }
}

impl Render for RdmApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Shortcuts are delivered to the focused element's ancestors, so something inside
        // this view must always have focus.
        if window.focused(cx).is_none() {
            window.focus(&self.focus, cx);
        }
        let c = theme::colors(cx);
        let main = div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_col()
            .child(self.render_tabs(cx))
            .map(|el| match self.active_tab {
                Some(index) => el.child(self.render_session_toolbar(index, cx)).child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .child(self.tabs[index].view.clone()),
                ),
                None => el.child(div().flex_1().min_h_0().child(self.render_library(cx))),
            });
        div()
            .id("root")
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(c.bg)
            .text_color(c.text)
            .font_family(SANS)
            .text_size(px(13.))
            .key_context("RdmApp")
            .on_action(cx.listener(|this, _: &menus::OpenSettings, window, cx| {
                this.open_settings(window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &menus::About, window, cx| this.open_about(window, cx)),
            )
            .on_action(cx.listener(|this, _: &menus::CheckForUpdates, window, cx| {
                this.open_settings(window, cx);
                this.check_for_updates_now(cx);
            }))
            .on_action(
                cx.listener(|this, _: &menus::NewConnection, window, cx| {
                    this.edit(None, window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &menus::ImportRdpFiles, window, cx| {
                this.choose_rdp_files(window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &menus::ShowLibrary, window, cx| {
                    this.show_library(window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &menus::UseSystemTheme, window, cx| {
                this.set_theme(ThemeChoice::System, window, cx)
            }))
            .on_action(cx.listener(|this, _: &menus::UseLightTheme, window, cx| {
                this.set_theme(ThemeChoice::Light, window, cx)
            }))
            .on_action(cx.listener(|this, _: &menus::UseDarkTheme, window, cx| {
                this.set_theme(ThemeChoice::Dark, window, cx)
            }))
            .on_action(|_: &menus::Minimize, window, _| window.minimize_window())
            .on_action(|_: &menus::Zoom, window, _| window.zoom_window())
            // Only with a session in front, so the menu item is greyed out otherwise.
            .when_some(self.active_tab, |el, index| {
                el.on_action(cx.listener(move |this, _: &menus::Disconnect, window, cx| {
                    this.close_tab(index, window, cx)
                }))
                .on_action(cx.listener(
                    move |this, _: &MoveToNewWindow, window, cx| {
                        this.move_to_new_window(index, window, cx)
                    },
                ))
            })
            .on_action(cx.listener(|this, _: &ToggleFullScreen, window, cx| {
                this.toggle_full_screen(window, cx)
            }))
            .on_action(cx.listener(|this, _: &QuickConnect, window, cx| {
                if this.palette.is_some() {
                    this.close_dialogs(window, cx)
                } else {
                    this.open_palette(window, cx)
                }
            }))
            .on_drop(cx.listener(|this, dropped: &ExternalPaths, window, cx| {
                this.import_files(dropped.paths(), window, cx)
            }))
            // Seen before the focused control gets the key, so Esc closes a dialog even
            // from inside a text field.
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if !this.has_dialog() {
                    return;
                }
                match event.keystroke.key.as_str() {
                    "escape" => this.close_dialogs(window, cx),
                    "down" if this.palette.is_some() => this.move_highlight(true, cx),
                    "up" if this.palette.is_some() => this.move_highlight(false, cx),
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .map(|el| match self.active_tab.filter(|_| self.full_screen) {
                Some(index) => el.child(self.render_full_screen(index, cx)),
                None => el
                    .child(self.render_header(cx))
                    .when_some(self.notice.clone(), |el, notice| {
                        el.child(
                            div()
                                .flex()
                                .flex_none()
                                .items_center()
                                .gap_3()
                                .px_3()
                                .py_2()
                                .border_b_1()
                                .border_color(c.dangerline)
                                .bg(c.panel2)
                                .text_color(c.danger)
                                .child(div().flex_1().child(notice))
                                .child(
                                    button("dismiss-notice", "Dismiss", Kind::Plain, &c)
                                        .h(px(24.))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.notice = None;
                                            cx.notify();
                                        })),
                                ),
                        )
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .flex()
                            .child(self.render_sidebar(cx))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(main)
                                    .child(self.render_status_bar(cx)),
                            ),
                    ),
            })
            .map(|el| {
                if let Some(palette) = &self.palette {
                    el.child(self.render_palette(palette, cx))
                } else if let Some(id) = &self.confirm_delete {
                    el.child(self.render_confirm_delete(id, cx))
                } else if let Some(editor) = &self.editor {
                    el.child(self.render_editor(editor, cx))
                } else if let Some(sign_in) = &self.sign_in {
                    el.child(self.render_sign_in(sign_in, cx))
                } else if let Some(report) = &self.import_report {
                    el.child(self.render_import_report(report, cx))
                } else if let Some(update) = self.update.as_ref().filter(|u| u.dialog) {
                    el.child(self.render_update(update, cx))
                } else if self.settings {
                    el.child(self.render_settings(cx))
                } else if self.about {
                    el.child(self.render_about(cx))
                } else {
                    el
                }
            })
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: that would also import GPUI's own `test` attribute macro.
    use super::{PaletteAction, group_views, palette_items, parse_endpoint};
    use rdm_core::{Connection, Library, TagColor};

    fn library() -> Library {
        let mut library = Library::default();
        for (name, host, group) in [
            ("sql-primary", "sql.corp.example", "Production"),
            ("stg-sql", "10.1.1.5", "Staging"),
            ("web-01", "web.corp.example", ""),
        ] {
            let mut c = Connection::new(name, host);
            c.group = group.into();
            library.upsert(c);
        }
        library
    }

    #[test]
    fn endpoints_parse_with_and_without_a_port() {
        assert_eq!(parse_endpoint("host"), Some(("host".into(), 3389)));
        assert_eq!(
            parse_endpoint(" 10.0.0.1:3390 "),
            Some(("10.0.0.1".into(), 3390))
        );
        assert_eq!(parse_endpoint("host:notaport"), None);
        assert_eq!(parse_endpoint("two words"), None);
        assert_eq!(parse_endpoint(""), None);
    }

    #[test]
    fn empty_query_lists_saved_connections_only() {
        let items = palette_items(&library(), "");
        assert_eq!(items.len(), 3);
        assert!(
            items
                .iter()
                .all(|i| matches!(i.action, PaletteAction::Open(_)))
        );
    }

    #[test]
    fn query_matches_name_or_host_with_prefix_matches_first() {
        let items = palette_items(&library(), "SQL");
        let labels: Vec<_> = items.iter().map(|i| i.label.as_str()).collect();
        assert_eq!(&labels[..2], ["sql-primary", "stg-sql"]);
        assert_eq!(
            items[2].action,
            PaletteAction::Direct {
                host: "SQL".into(),
                port: 3389
            }
        );
        assert_eq!(items[3].action, PaletteAction::New("SQL".into()));
        // Matching by host, not name.
        assert_eq!(palette_items(&library(), "10.1.1")[0].label, "stg-sql");
    }

    #[test]
    fn sidebar_groups_hide_non_matches_and_open_collapsed_groups_while_filtering() {
        let mut library = library();
        library.collapsed_groups.insert("Production".into());
        let all = group_views(&library, "");
        let titles: Vec<_> = all.iter().map(|g| (g.title.as_str(), g.expanded)).collect();
        assert_eq!(
            titles,
            [
                ("Production", false),
                ("Staging", true),
                ("Ungrouped", true)
            ]
        );

        // "corp" is in two hosts; the collapsed group opens so its match is visible.
        let filtered = group_views(&library, " CORP ");
        let titles: Vec<_> = filtered
            .iter()
            .map(|g| (g.title.as_str(), g.expanded, g.connections.len()))
            .collect();
        assert_eq!(titles, [("Production", true, 1), ("Ungrouped", true, 1)]);

        // A group name matches every connection in it.
        assert_eq!(
            group_views(&library, "staging")[0].connections[0].name,
            "stg-sql"
        );
        assert!(group_views(&library, "nothing-like-this").is_empty());
    }

    #[test]
    fn favourites_come_first_in_the_sidebar_and_the_palette() {
        let mut library = library();
        library.set_group_color("Production", Some(TagColor::Red));
        let favorite = library
            .connections
            .iter_mut()
            .find(|c| c.name == "stg-sql")
            .unwrap();
        favorite.favorite = true;
        let views = group_views(&library, "");
        assert_eq!(views[0].title, "Favourites");
        assert_eq!(views[0].connections[0].name, "stg-sql");
        // The favourite stays in its own group too, and colours follow the group.
        assert!(
            views
                .iter()
                .any(|g| g.title == "Staging" && g.connections.iter().any(|c| c.name == "stg-sql"))
        );
        assert_eq!(
            views
                .iter()
                .find(|g| g.title == "Production")
                .unwrap()
                .color,
            Some(TagColor::Red)
        );
        // Filtering drops the section when no favourite matches.
        assert_ne!(group_views(&library, "corp")[0].title, "Favourites");
        assert_eq!(palette_items(&library, "")[0].label, "stg-sql");
    }
}
