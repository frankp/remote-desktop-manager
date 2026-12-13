//! The main window: connection sidebar, session tabs, and the forms.

use std::path::PathBuf;
use std::sync::OnceLock;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, Theme, ThemeMode};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rdm_core::{Connection, Library, ThemeChoice, secrets};
use rdm_session::ConnectParams;

use crate::session_view::{CertificateTrusted, SessionView, Status};

const SIDEBAR_WIDTH: f32 = 250.;
const HEADER_HEIGHT: f32 = 40.;
const TAB_BAR_HEIGHT: f32 = 36.;
const STATUS_BAR_HEIGHT: f32 = 26.;

const CONNECTED: u32 = 0x4cc38a;
const CONNECTING: u32 = 0xe5b454;
const IDLE: u32 = 0x8a93a6;

actions!(rdm, [QuickConnect]);

/// App-wide shortcuts: Cmd on macOS, Ctrl elsewhere.
pub fn bind_keys(cx: &mut App) {
    let quick_connect = if cfg!(target_os = "macos") { "cmd-k" } else { "ctrl-k" };
    cx.bind_keys([KeyBinding::new(quick_connect, QuickConnect, None)]);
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
        Some((host, port)) if !host.is_empty() && !host.contains(':') => Some((host.to_owned(), port.parse().ok()?)),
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
        .filter(|c| needle.is_empty() || c.name.to_lowercase().contains(&needle) || c.host.to_lowercase().contains(&needle))
        .collect();
    // Names that start with the query first, then alphabetical.
    matches.sort_by_key(|c| (!c.name.to_lowercase().starts_with(&needle), c.name.to_lowercase()));
    let mut items: Vec<PaletteItem> = matches
        .into_iter()
        .take(8)
        .map(|c| PaletteItem {
            label: c.name.clone(),
            detail: if c.group.is_empty() { c.endpoint() } else { format!("{} · {}", c.endpoint(), c.group) },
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

fn runtime() -> &'static tokio::runtime::Runtime {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| tokio::runtime::Runtime::new().expect("tokio runtime"))
}

struct Tab {
    connection_id: String,
    view: Entity<SessionView>,
}

/// The new/edit connection form. `id` is `None` for a new connection.
struct Editor {
    id: Option<String>,
    name: Entity<InputState>,
    host: Entity<InputState>,
    port: Entity<InputState>,
    group: Entity<InputState>,
    account: Entity<InputState>,
    password: Entity<InputState>,
    resize_with_window: bool,
    error: Option<String>,
}

/// Asks for a password when none is saved for the connection.
struct SignIn {
    connection_id: String,
    account: Entity<InputState>,
    password: Entity<InputState>,
    save: bool,
}

pub struct RdmApp {
    library: Library,
    library_path: PathBuf,
    /// Shown instead of silently losing data when loading or saving fails.
    notice: Option<String>,
    selected: Option<String>,
    tabs: Vec<Tab>,
    active_tab: Option<usize>,
    editor: Option<Editor>,
    sign_in: Option<SignIn>,
    palette: Option<Palette>,
    /// Holds keyboard focus when nothing else does, so app shortcuts always work.
    focus: FocusHandle,
    /// Connections opened from the palette without saving; gone when the app closes.
    transient: Vec<Connection>,
}

fn input(window: &mut Window, cx: &mut App, value: &str, placeholder: &'static str, masked: bool) -> Entity<InputState> {
    let value = value.to_owned();
    cx.new(|cx| InputState::new(window, cx).default_value(value).placeholder(placeholder).masked(masked))
}

impl RdmApp {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let library_path = Library::default_path();
        let (library, notice) = match Library::load(&library_path) {
            Ok(library) => (library, None),
            // Keep the unreadable file untouched: saving is refused while the notice is set.
            Err(error) => (Library::default(), Some(format!("Your connections could not be loaded: {error:#}"))),
        };
        let load_failed = notice.is_some();
        let this = Self {
            library,
            library_path,
            notice,
            selected: None,
            tabs: Vec::new(),
            active_tab: None,
            editor: None,
            sign_in: None,
            palette: None,
            focus: cx.focus_handle(),
            transient: Vec::new(),
        };
        cx.observe_window_appearance(window, |this, window, cx| {
            if this.library.theme == ThemeChoice::System {
                Theme::sync_system_appearance(Some(window), cx);
            }
        })
        .detach();
        this.apply_theme(window, cx);
        let mut this = this;
        // Debug builds only: open a named connection at launch with a password from the
        // environment, so automated runs need neither clicks nor the keychain.
        if cfg!(debug_assertions) && !load_failed {
            if let (Ok(name), Ok(password)) = (std::env::var("RDM_TEST_OPEN"), std::env::var("RDM_TEST_PASSWORD")) {
                if let Some(connection) = this.library.connections.iter().find(|c| c.name == name).cloned() {
                    this.start_session(&connection, password, window, cx);
                }
            }
            if let Ok(query) = std::env::var("RDM_TEST_PALETTE") {
                this.open_palette(window, cx);
                if let Some(palette) = &this.palette {
                    palette.query.update(cx, |state, cx| state.set_value(query, window, cx));
                }
            }
        }
        this
    }

    fn apply_theme(&self, window: &mut Window, cx: &mut App) {
        match self.library.theme {
            ThemeChoice::System => Theme::sync_system_appearance(Some(window), cx),
            ThemeChoice::Light => Theme::change(ThemeMode::Light, Some(window), cx),
            ThemeChoice::Dark => Theme::change(ThemeMode::Dark, Some(window), cx),
        }
    }

    /// Saves the library unless the file on disk failed to load (so it is never overwritten blindly).
    fn save(&mut self) {
        if self.notice.as_deref().is_some_and(|n| n.starts_with("Your connections could not be loaded")) {
            return;
        }
        self.notice = self.library.save(&self.library_path).err().map(|e| format!("Could not save your connections: {e:#}"));
    }

    fn set_theme(&mut self, choice: ThemeChoice, window: &mut Window, cx: &mut Context<Self>) {
        self.library.theme = choice;
        self.apply_theme(window, cx);
        self.save();
        cx.notify();
    }

    /// A saved connection, or one opened from the palette without saving.
    fn connection(&self, id: &str) -> Option<&Connection> {
        self.library.get(id).or_else(|| self.transient.iter().find(|c| c.id == id))
    }

    fn open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let query = input(window, cx, "", "Search or connect to a host", false);
        cx.subscribe_in(&query, window, |this, _, event: &InputEvent, window, cx| match event {
            InputEvent::Change => {
                if let Some(palette) = this.palette.as_mut() {
                    palette.highlighted = 0;
                }
                cx.notify();
            }
            InputEvent::PressEnter { .. } => this.choose_highlighted(window, cx),
            _ => {}
        })
        .detach();
        let focus = query.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        self.palette = Some(Palette { query, highlighted: 0 });
        cx.notify();
    }

    fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette.take().is_some() {
            if let Some(index) = self.active_tab.filter(|_| self.editor.is_none() && self.sign_in.is_none()) {
                let focus = self.tabs[index].view.read(cx).focus_handle(cx);
                window.focus(&focus, cx);
            }
            cx.notify();
        }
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
            palette.highlighted = if down { (palette.highlighted + 1) % count } else { (palette.highlighted + count - 1) % count };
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

    fn run_palette_action(&mut self, action: PaletteAction, window: &mut Window, cx: &mut Context<Self>) {
        self.palette = None;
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
                    editor.name.update(cx, |state, cx| state.set_value(name, window, cx));
                }
            }
        }
        cx.notify();
    }

    fn render_palette(&self, palette: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let items = self.current_palette_items(cx);
        let mut list = div().flex().flex_col().p_1();
        if items.is_empty() {
            list = list.child(
                div().p_3().text_sm().text_color(theme.muted_foreground).child("Type a name, or a host to connect to."),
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
                    .h(px(36.))
                    .px_3()
                    .rounded_md()
                    .cursor_pointer()
                    .text_sm()
                    .when(highlighted, |el| el.bg(theme.list_active))
                    .when(!highlighted, |el| el.hover(|style| style.bg(theme.list_hover)))
                    .child(div().flex_none().child(item.label))
                    .child(div().flex_1().truncate().text_xs().text_color(theme.muted_foreground).child(item.detail))
                    .on_click(cx.listener(move |this, _, window, cx| this.run_palette_action(action.clone(), window, cx))),
            );
        }
        div()
            .id("palette-backdrop")
            .absolute()
            .inset_0()
            .flex()
            .justify_center()
            .items_start()
            .pt(px(90.))
            .bg(theme.background.opacity(0.5))
            .on_click(cx.listener(|this, _, window, cx| this.close_palette(window, cx)))
            .child(
                div()
                    .id("palette")
                    .w(px(620.))
                    .rounded_lg()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.popover)
                    .text_color(theme.popover_foreground)
                    .shadow_lg()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                        match event.keystroke.key.as_str() {
                            "down" => this.move_highlight(true, cx),
                            "up" => this.move_highlight(false, cx),
                            "escape" => this.close_palette(window, cx),
                            _ => return,
                        }
                        cx.stop_propagation();
                    }))
                    .child(div().p_2().border_b_1().border_color(theme.border).child(Input::new(&palette.query)))
                    .child(list)
                    .child(
                        div()
                            .px_3()
                            .py_2()
                            .border_t_1()
                            .border_color(theme.border)
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("↑ ↓ to move · Enter to connect · Esc to close"),
                    ),
            )
    }

    fn tab_for(&self, connection_id: &str) -> Option<usize> {
        self.tabs.iter().position(|tab| tab.connection_id == connection_id)
    }

    fn activate_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.active_tab = Some(index);
        self.editor = None;
        self.sign_in = None;
        self.selected = Some(self.tabs[index].connection_id.clone());
        let focus = self.tabs[index].view.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    fn select(&mut self, connection_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self.tab_for(connection_id) {
            self.activate_tab(index, window, cx);
            return;
        }
        self.selected = Some(connection_id.to_owned());
        self.active_tab = None;
        self.editor = None;
        self.sign_in = None;
        cx.notify();
    }

    /// Opens the connection, asking for a password first when none is saved.
    fn open(&mut self, connection_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self.tab_for(connection_id) {
            self.activate_tab(index, window, cx);
            return;
        }
        let Some(connection) = self.connection(connection_id).cloned() else { return };
        let saved = match secrets::password(&connection.id) {
            Ok(saved) => saved,
            Err(error) => {
                self.notice = Some(format!("The keychain could not be read: {error:#}"));
                None
            }
        };
        match saved {
            Some(password) if !connection.username.is_empty() => self.start_session(&connection, password, window, cx),
            _ => {
                self.selected = Some(connection.id.clone());
                self.active_tab = None;
                self.editor = None;
                self.sign_in = Some(SignIn {
                    connection_id: connection.id.clone(),
                    account: input(window, cx, &connection.account(), "User name, or DOMAIN\\user", false),
                    password: input(window, cx, "", "Password", true),
                    save: false,
                });
                cx.notify();
            }
        }
    }

    /// Closes the failed tab and asks for credentials again, ignoring any saved password.
    fn sign_in_again(&mut self, connection_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        while let Some(index) = self.tab_for(connection_id) {
            self.close_tab(index, window, cx);
        }
        let Some(connection) = self.connection(connection_id).cloned() else { return };
        self.selected = Some(connection.id.clone());
        self.active_tab = None;
        self.editor = None;
        self.sign_in = Some(SignIn {
            connection_id: connection.id.clone(),
            account: input(window, cx, &connection.account(), "User name, or DOMAIN\\user", false),
            password: input(window, cx, "", "Password", true),
            save: false,
        });
        cx.notify();
    }

    /// Shown under a session that ended, so a wrong saved password is not a dead end.
    fn render_ended_actions(&self, index: usize, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let id = self.tabs[index].connection_id.clone();
        div()
            .flex()
            .flex_none()
            .justify_center()
            .gap_2()
            .py_3()
            .border_t_1()
            .border_color(theme.border)
            .child(
                Button::new("sign-in-again")
                    .primary()
                    .label("Sign in again")
                    .on_click(cx.listener(move |this, _, window, cx| this.sign_in_again(&id, window, cx))),
            )
            .child(
                Button::new("close-ended")
                    .label("Close tab")
                    .on_click(cx.listener(move |this, _, window, cx| this.close_tab(index, window, cx))),
            )
    }

    fn submit_sign_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sign_in) = self.sign_in.take() else { return };
        let Some(mut connection) = self.connection(&sign_in.connection_id).cloned() else { return };
        let account = sign_in.account.read(cx).value().to_string();
        let password = sign_in.password.read(cx).value().to_string();
        connection.set_account(&account);
        if sign_in.save {
            if let Err(error) = secrets::set_password(&connection.id, &password) {
                self.notice = Some(format!("The password could not be saved: {error:#}"));
            }
            self.library.upsert(connection.clone());
            self.transient.retain(|c| c.id != connection.id);
            self.save();
        }
        self.start_session(&connection, password, window, cx);
    }

    fn start_session(&mut self, connection: &Connection, password: String, window: &mut Window, cx: &mut Context<Self>) {
        // Ask for a desktop that fills the session area of the window as it is now, in device
        // pixels, so the picture is sharp on HiDPI displays.
        let scale = window.scale_factor().clamp(1., 3.);
        let viewport = window.viewport_size();
        let logical_width = (f32::from(viewport.width) - SIDEBAR_WIDTH).clamp(800., 3840.);
        let logical_height =
            (f32::from(viewport.height) - HEADER_HEIGHT - TAB_BAR_HEIGHT - STATUS_BAR_HEIGHT).clamp(600., 2160.);
        let width = (logical_width * scale).min(8192.) as u16 & !1;
        let height = (logical_height * scale).min(8192.) as u16 & !1;
        // Debug builds only: start at the wrong size so the resize path can be exercised unattended.
        let (width, height) = if cfg!(debug_assertions) && std::env::var_os("RDM_TEST_RESIZE").is_some() {
            (1280, 800)
        } else {
            (width, height)
        };
        let params = ConnectParams {
            host: connection.host.clone(),
            port: connection.port,
            username: connection.username.clone(),
            password,
            domain: connection.domain.clone(),
            width,
            height,
            scale_percent: (scale * 100.).round() as u32,
        };
        let handle = rdm_rdp::connect(runtime().handle(), params);
        let trusted = self.library.trusted_certificates.get(&connection.endpoint()).cloned();
        let title: SharedString = connection.name.clone().into();
        let follow_window = connection.resize_with_window;
        let view = cx.new(|cx| SessionView::new(title, handle, trusted, follow_window, window, cx));
        cx.observe(&view, |_, _, cx| cx.notify()).detach();
        let endpoint = connection.endpoint();
        cx.subscribe(&view, move |this, _, event: &CertificateTrusted, cx| {
            this.library.trusted_certificates.insert(endpoint.clone(), event.fingerprint.clone());
            this.save();
            cx.notify();
        })
        .detach();
        self.tabs.push(Tab { connection_id: connection.id.clone(), view });
        self.active_tab = Some(self.tabs.len() - 1);
        self.selected = Some(connection.id.clone());
        self.editor = None;
        self.sign_in = None;
        cx.notify();
    }

    fn close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index >= self.tabs.len() {
            return;
        }
        let tab = self.tabs.remove(index);
        tab.view.read(cx).disconnect();
        self.active_tab = match self.active_tab {
            Some(active) if active > index => Some(active - 1),
            Some(active) if active == index && !self.tabs.is_empty() => Some(active.min(self.tabs.len() - 1)),
            Some(active) if active == index => None,
            other => other,
        };
        if let Some(active) = self.active_tab {
            let focus = self.tabs[active].view.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        }
        cx.notify();
    }

    fn edit(&mut self, connection_id: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        let existing = connection_id.and_then(|id| self.library.get(id)).cloned();
        let c = existing.clone().unwrap_or_else(|| Connection::new("", ""));
        self.editor = Some(Editor {
            id: existing.map(|c| c.id),
            name: input(window, cx, &c.name, "Name shown in the list", false),
            host: input(window, cx, &c.host, "Host name or IP address", false),
            port: input(window, cx, &c.port.to_string(), "3389", false),
            group: input(window, cx, &c.group, "Group, for example Production", false),
            account: input(window, cx, &c.account(), "User name, or DOMAIN\\user", false),
            password: input(window, cx, "", "Leave empty to keep the saved password", true),
            resize_with_window: c.resize_with_window,
            error: None,
        });
        self.active_tab = None;
        self.sign_in = None;
        cx.notify();
    }

    fn save_editor(&mut self, connect: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.editor.as_mut() else { return };
        let text = |state: &Entity<InputState>, cx: &App| state.read(cx).value().trim().to_owned();
        let host = text(&editor.host, cx);
        let port = text(&editor.port, cx);
        let Ok(port) = (if port.is_empty() { Ok(3389) } else { port.parse::<u16>() }) else {
            editor.error = Some("Port must be a number from 1 to 65535.".into());
            cx.notify();
            return;
        };
        if host.is_empty() || port == 0 {
            editor.error = Some("Enter a host name or IP address.".into());
            cx.notify();
            return;
        }
        let mut connection = match &editor.id {
            Some(id) => self.library.get(id).cloned().unwrap_or_else(|| Connection::new("", "")),
            None => Connection::new("", ""),
        };
        let name = text(&editor.name, cx);
        connection.name = if name.is_empty() { host.clone() } else { name };
        connection.host = host;
        connection.port = port;
        connection.group = text(&editor.group, cx);
        connection.set_account(&text(&editor.account, cx));
        connection.resize_with_window = editor.resize_with_window;
        let password = editor.password.read(cx).value().to_string();
        if !password.is_empty() {
            if let Err(error) = secrets::set_password(&connection.id, &password) {
                self.notice = Some(format!("The password could not be saved: {error:#}"));
            }
        }
        let id = connection.id.clone();
        // Apply the display choice to a session that is already open.
        if let Some(index) = self.tab_for(&id) {
            let follow = connection.resize_with_window;
            self.tabs[index].view.update(cx, |view, _| view.set_follow_window(follow));
        }
        self.library.upsert(connection);
        self.save();
        self.editor = None;
        self.selected = Some(id.clone());
        if connect {
            self.open(&id, window, cx);
        }
        cx.notify();
    }

    fn delete(&mut self, connection_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        while let Some(index) = self.tab_for(connection_id) {
            self.close_tab(index, window, cx);
        }
        if let Some(connection) = self.library.remove(connection_id) {
            self.library.trusted_certificates.remove(&connection.endpoint());
            if let Err(error) = secrets::delete_password(connection_id) {
                self.notice = Some(format!("The saved password could not be removed: {error:#}"));
            }
        }
        self.save();
        self.editor = None;
        self.selected = None;
        cx.notify();
    }

    fn status_color(&self, connection_id: &str, cx: &App) -> u32 {
        match self.tab_for(connection_id).map(|i| &self.tabs[i].view.read(cx).status) {
            Some(Status::Connected) => CONNECTED,
            Some(Status::Connecting) => CONNECTING,
            _ => IDLE,
        }
    }

    fn dot(color: u32) -> Div {
        div().size(px(8.)).rounded_full().flex_none().bg(rgb(color))
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let current = self.library.theme;
        let choice = |id: &'static str, label: &'static str, value: ThemeChoice| {
            let button = Button::new(id).label(label).small();
            let button = if value == current { button.primary() } else { button.ghost() };
            button.on_click(cx.listener(move |this, _, window, cx| this.set_theme(value, window, cx)))
        };
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_3()
            .h(px(HEADER_HEIGHT))
            .px_3()
            .border_b_1()
            .border_color(theme.border)
            .bg(theme.title_bar)
            .child(div().font_weight(FontWeight::SEMIBOLD).child("Remote Desktop Manager"))
            .child(div().flex_1())
            .child(
                Button::new("quick-connect")
                    .small()
                    .label(if cfg!(target_os = "macos") { "Search or connect   ⌘K" } else { "Search or connect   Ctrl K" })
                    .on_click(cx.listener(|this, _, window, cx| this.open_palette(window, cx))),
            )
            .child(div().flex_1())
            .child(
                div()
                    .flex()
                    .gap_1()
                    .child(choice("theme-system", "System", ThemeChoice::System))
                    .child(choice("theme-light", "Light", ThemeChoice::Light))
                    .child(choice("theme-dark", "Dark", ThemeChoice::Dark)),
            )
            .child(
                Button::new("new-connection")
                    .primary()
                    .small()
                    .label("New connection")
                    .on_click(cx.listener(|this, _, window, cx| this.edit(None, window, cx))),
            )
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let mut list = div().id("connections").flex_1().min_h_0().overflow_y_scroll().p_2().flex().flex_col();
        if self.library.connections.is_empty() {
            list = list.child(
                div()
                    .p_2()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("No connections yet. Choose New connection to add your first computer."),
            );
        }
        for (group, connections) in self.library.grouped() {
            let heading = if group.is_empty() { "Ungrouped".to_owned() } else { group };
            list = list.child(
                div()
                    .px_2()
                    .pt_3()
                    .pb_1()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.muted_foreground)
                    .child(heading.to_uppercase()),
            );
            for connection in connections {
                let id = connection.id.clone();
                let selected = self.selected.as_deref() == Some(connection.id.as_str());
                list = list.child(
                    div()
                        .id(SharedString::from(format!("connection-{id}")))
                        .flex()
                        .items_center()
                        .gap_2()
                        .h(px(28.))
                        .px_2()
                        .rounded_md()
                        .cursor_pointer()
                        .when(selected, |el| el.bg(theme.list_active))
                        .when(!selected, |el| el.hover(|style| style.bg(theme.list_hover)))
                        .child(Self::dot(self.status_color(&connection.id, cx)))
                        .child(div().flex_1().truncate().text_sm().child(connection.name.clone()))
                        .child(div().text_xs().text_color(theme.muted_foreground).child("RDP"))
                        .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                            if event.click_count() >= 2 {
                                this.open(&id, window, cx);
                            } else {
                                this.select(&id, window, cx);
                            }
                        })),
                );
            }
        }
        div()
            .w(px(SIDEBAR_WIDTH))
            .flex_none()
            .flex()
            .flex_col()
            .border_r_1()
            .border_color(theme.border)
            .bg(theme.title_bar)
            .child(list)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_3()
                    .py_2()
                    .border_t_1()
                    .border_color(theme.border)
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(div().flex().items_center().gap_1().child(Self::dot(CONNECTED)).child("Connected"))
                    .child(div().flex().items_center().gap_1().child(Self::dot(CONNECTING)).child("Connecting"))
                    .child(div().flex().items_center().gap_1().child(Self::dot(IDLE)).child("Idle")),
            )
    }

    fn render_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let mut bar = div()
            .flex()
            .flex_none()
            .h(px(TAB_BAR_HEIGHT))
            .border_b_1()
            .border_color(theme.border)
            .bg(theme.title_bar)
            .overflow_hidden();
        for (index, tab) in self.tabs.iter().enumerate() {
            let active = self.active_tab == Some(index);
            let title = tab.view.read(cx).title.clone();
            bar = bar.child(
                div()
                    .id(("tab", index))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .border_r_1()
                    .border_color(theme.border)
                    .text_sm()
                    .cursor_pointer()
                    .when(active, |el| el.bg(theme.background))
                    .when(!active, |el| el.text_color(theme.muted_foreground))
                    .child(Self::dot(self.status_color(&tab.connection_id, cx)))
                    .child(title)
                    .child(
                        Button::new(("close-tab", index))
                            .ghost()
                            .xsmall()
                            .label("×")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.close_tab(index, window, cx);
                            })),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| this.activate_tab(index, window, cx))),
            );
        }
        bar
    }

    fn field(label: &'static str, state: &Entity<InputState>, cx: &App) -> Div {
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(div().text_xs().text_color(cx.theme().muted_foreground).child(label))
            .child(Input::new(state))
    }

    fn render_editor(&self, editor: &Editor, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let existing = editor.id.clone();
        div().size_full().flex().justify_center().pt_8().child(
            div()
                .w(px(460.))
                .flex()
                .flex_col()
                .gap_3()
                .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child(if existing.is_some() {
                    "Edit connection"
                } else {
                    "New connection"
                }))
                .child(Self::field("Name", &editor.name, cx))
                .child(
                    div()
                        .flex()
                        .gap_3()
                        .child(Self::field("Host name or IP address", &editor.host, cx).flex_1())
                        .child(Self::field("Port", &editor.port, cx).w(px(90.))),
                )
                .child(Self::field("Group", &editor.group, cx))
                .child(Self::field("User name", &editor.account, cx))
                .child(Self::field("Password (saved in the OS keychain)", &editor.password, cx))
                .child(
                    Checkbox::new("resize-with-window")
                        .label("Resize the remote desktop when the window changes size")
                        .checked(editor.resize_with_window)
                        .on_click(cx.listener(|this, checked: &bool, _, cx| {
                            if let Some(editor) = this.editor.as_mut() {
                                editor.resize_with_window = *checked;
                            }
                            cx.notify();
                        })),
                )
                .child(div().text_xs().text_color(theme.muted_foreground).child(
                    "When off, the desktop keeps the size it had when you connected and is scaled to fit the window.",
                ))
                .when_some(editor.error.clone(), |el, error| el.child(div().text_sm().text_color(theme.danger).child(error)))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .pt_2()
                        .when_some(existing, |el, id| {
                            el.child(
                                Button::new("delete")
                                    .danger()
                                    .label("Delete")
                                    .on_click(cx.listener(move |this, _, window, cx| this.delete(&id, window, cx))),
                            )
                        })
                        .child(div().flex_1())
                        .child(Button::new("cancel").label("Cancel").on_click(cx.listener(|this, _, _, cx| {
                            this.editor = None;
                            cx.notify();
                        })))
                        .child(
                            Button::new("save")
                                .label("Save")
                                .on_click(cx.listener(|this, _, window, cx| this.save_editor(false, window, cx))),
                        )
                        .child(
                            Button::new("save-connect")
                                .primary()
                                .label("Save and connect")
                                .on_click(cx.listener(|this, _, window, cx| this.save_editor(true, window, cx))),
                        ),
                ),
        )
    }

    fn render_sign_in(&self, sign_in: &SignIn, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let connection = self.connection(&sign_in.connection_id);
        let name = connection.map(|c| c.name.clone()).unwrap_or_default();
        let endpoint = connection.map(|c| c.endpoint()).unwrap_or_default();
        div().size_full().flex().justify_center().pt_8().child(
            div()
                .w(px(380.))
                .flex()
                .flex_col()
                .gap_3()
                .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child(format!("Sign in to {name}")))
                .child(div().text_sm().text_color(theme.muted_foreground).child(endpoint))
                .child(Self::field("User name", &sign_in.account, cx))
                .child(Self::field("Password", &sign_in.password, cx))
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
                )
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap_2()
                        .pt_2()
                        .child(Button::new("cancel-sign-in").label("Cancel").on_click(cx.listener(|this, _, _, cx| {
                            this.sign_in = None;
                            cx.notify();
                        })))
                        .child(
                            Button::new("connect")
                                .primary()
                                .label("Connect")
                                .on_click(cx.listener(|this, _, window, cx| this.submit_sign_in(window, cx))),
                        ),
                ),
        )
    }

    fn render_details(&self, connection: &Connection, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let id = connection.id.clone();
        let edit_id = connection.id.clone();
        let trusted = self.library.trusted_certificates.get(&connection.endpoint()).cloned();
        let row = |label: &'static str, value: String| {
            div()
                .flex()
                .gap_3()
                .text_sm()
                .child(div().w(px(110.)).flex_none().text_color(theme.muted_foreground).child(label))
                .child(div().flex_1().child(value))
        };
        div().size_full().flex().justify_center().pt_8().child(
            div()
                .w(px(460.))
                .flex()
                .flex_col()
                .gap_3()
                .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child(connection.name.clone()))
                .child(row("Address", connection.endpoint()))
                .child(row("Protocol", "RDP".into()))
                .child(row("Group", if connection.group.is_empty() { "Ungrouped".into() } else { connection.group.clone() }))
                .child(row(
                    "User",
                    if connection.username.is_empty() { "Asked when connecting".into() } else { connection.account() },
                ))
                .child(row("Certificate", trusted.unwrap_or_else(|| "Not trusted yet".into())))
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .pt_2()
                        .child(
                            Button::new("connect-selected")
                                .primary()
                                .label("Connect")
                                .on_click(cx.listener(move |this, _, window, cx| this.open(&id, window, cx))),
                        )
                        .child(
                            Button::new("edit-selected")
                                .label("Edit")
                                .on_click(cx.listener(move |this, _, window, cx| this.edit(Some(&edit_id), window, cx))),
                        ),
                ),
        )
    }

    fn render_status_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let text = match self.active_tab.map(|i| &self.tabs[i]) {
            Some(tab) => {
                let view = tab.view.read(cx);
                let endpoint = self.connection(&tab.connection_id).map(|c| c.endpoint()).unwrap_or_default();
                let size = view.remote_size();
                match &view.status {
                    Status::Connecting => format!("Connecting to {endpoint}"),
                    Status::Connected => format!("Connected to {endpoint} · {} × {}", size.width, size.height),
                    Status::Ended(reason) => format!("{endpoint} · {reason}"),
                }
            }
            None => format!("{} connections", self.library.connections.len()),
        };
        div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(STATUS_BAR_HEIGHT))
            .px_3()
            .border_t_1()
            .border_color(theme.border)
            .bg(theme.title_bar)
            .text_xs()
            .text_color(theme.muted_foreground)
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
        let theme = cx.theme();
        let (background, foreground, muted_foreground, danger) =
            (theme.background, theme.foreground, theme.muted_foreground, theme.danger);
        let ended_tab = self
            .active_tab
            .filter(|_| self.editor.is_none() && self.sign_in.is_none())
            .filter(|&index| matches!(self.tabs[index].view.read(cx).status, Status::Ended(_)));
        let content = div().flex_1().min_h_0().map(|el| {
            if let Some(editor) = &self.editor {
                el.child(self.render_editor(editor, cx))
            } else if let Some(sign_in) = &self.sign_in {
                el.child(self.render_sign_in(sign_in, cx))
            } else if let Some(index) = self.active_tab {
                el.child(self.tabs[index].view.clone())
            } else if let Some(connection) = self.selected.as_deref().and_then(|id| self.library.get(id)) {
                el.child(self.render_details(connection, cx))
            } else {
                el.child(
                    div()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(muted_foreground)
                        .child("Select a connection, or double-click one to connect."),
                )
            }
        });
        div()
            .id("root")
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(background)
            .text_color(foreground)
            .on_action(cx.listener(|this, _: &QuickConnect, window, cx| {
                if this.palette.is_some() { this.close_palette(window, cx) } else { this.open_palette(window, cx) }
            }))
            .child(self.render_header(cx))
            .when_some(self.notice.clone(), |el, notice| {
                el.child(div().flex_none().px_3().py_2().text_sm().text_color(danger).child(notice))
            })
            .child(
                div().flex_1().min_h_0().flex().child(self.render_sidebar(cx)).child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .when(!self.tabs.is_empty(), |el| el.child(self.render_tabs(cx)))
                        .child(content)
                        .when_some(ended_tab, |el, index| el.child(self.render_ended_actions(index, cx)))
                        .child(self.render_status_bar(cx)),
                ),
            )
            .when_some(self.palette.as_ref(), |el, palette| el.child(self.render_palette(palette, cx)))
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: that would also import GPUI's own `test` attribute macro.
    use super::{PaletteAction, palette_items, parse_endpoint};
    use rdm_core::{Connection, Library};

    fn library() -> Library {
        let mut library = Library::default();
        for (name, host, group) in [("sql-primary", "sql.corp.example", "Production"), ("stg-sql", "10.1.1.5", "Staging"), ("web-01", "web.corp.example", "")] {
            let mut c = Connection::new(name, host);
            c.group = group.into();
            library.upsert(c);
        }
        library
    }

    #[test]
    fn endpoints_parse_with_and_without_a_port() {
        assert_eq!(parse_endpoint("host"), Some(("host".into(), 3389)));
        assert_eq!(parse_endpoint(" 10.0.0.1:3390 "), Some(("10.0.0.1".into(), 3390)));
        assert_eq!(parse_endpoint("host:notaport"), None);
        assert_eq!(parse_endpoint("two words"), None);
        assert_eq!(parse_endpoint(""), None);
    }

    #[test]
    fn empty_query_lists_saved_connections_only() {
        let items = palette_items(&library(), "");
        assert_eq!(items.len(), 3);
        assert!(items.iter().all(|i| matches!(i.action, PaletteAction::Open(_))));
    }

    #[test]
    fn query_matches_name_or_host_with_prefix_matches_first() {
        let items = palette_items(&library(), "SQL");
        let labels: Vec<_> = items.iter().map(|i| i.label.as_str()).collect();
        assert_eq!(&labels[..2], ["sql-primary", "stg-sql"]);
        assert_eq!(items[2].action, PaletteAction::Direct { host: "SQL".into(), port: 3389 });
        assert_eq!(items[3].action, PaletteAction::New("SQL".into()));
        // Matching by host, not name.
        assert_eq!(palette_items(&library(), "10.1.1")[0].label, "stg-sql");
    }
}
