mod keymap;
mod session_view;

use std::sync::OnceLock;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, Theme, ThemeMode};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rdm_session::ConnectParams;

use session_view::{SessionView, Status};

static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();

fn runtime() -> &'static tokio::runtime::Runtime {
    RUNTIME.get_or_init(|| tokio::runtime::Runtime::new().expect("tokio runtime"))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ThemeChoice {
    System,
    Light,
    Dark,
}

struct RdmApp {
    theme: ThemeChoice,
    host: Entity<InputState>,
    port: Entity<InputState>,
    username: Entity<InputState>,
    password: Entity<InputState>,
    session: Option<Entity<SessionView>>,
}

impl RdmApp {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let field = |window: &mut Window, cx: &mut Context<Self>, value: String, placeholder: &'static str, masked| {
            cx.new(|cx| InputState::new(window, cx).default_value(value).placeholder(placeholder).masked(masked))
        };
        let env = |name: &str| std::env::var(name).unwrap_or_default();
        let this = Self {
            theme: ThemeChoice::System,
            host: field(window, cx, env("RDM_HOST"), "Host name or IP address", false),
            port: field(window, cx, std::env::var("RDM_PORT").unwrap_or_else(|_| "3389".into()), "Port", false),
            username: field(window, cx, env("RDM_USER"), "User name", false),
            password: field(window, cx, env("RDM_PASSWORD"), "Password", true),
            session: None,
        };
        // Follow the OS appearance while "System" is selected.
        cx.observe_window_appearance(window, |this, window, cx| {
            if this.theme == ThemeChoice::System {
                Theme::sync_system_appearance(Some(window), cx);
            }
        })
        .detach();
        Theme::sync_system_appearance(Some(window), cx);
        this
    }

    fn set_theme(&mut self, choice: ThemeChoice, window: &mut Window, cx: &mut Context<Self>) {
        self.theme = choice;
        match choice {
            ThemeChoice::System => Theme::sync_system_appearance(Some(window), cx),
            ThemeChoice::Light => Theme::change(ThemeMode::Light, Some(window), cx),
            ThemeChoice::Dark => Theme::change(ThemeMode::Dark, Some(window), cx),
        }
        cx.notify();
    }

    fn connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let host = self.host.read(cx).value().trim().to_owned();
        if host.is_empty() {
            return;
        }
        let port = self.port.read(cx).value().trim().parse().unwrap_or(3389);
        let user = self.username.read(cx).value().trim().to_owned();
        let (domain, username) = match user.split_once('\\') {
            Some((domain, name)) => (Some(domain.to_owned()), name.to_owned()),
            None => (None, user),
        };
        let params = ConnectParams {
            host: host.clone(),
            port,
            username,
            password: self.password.read(cx).value().to_string(),
            domain,
            width: 1280,
            height: 800,
        };
        let handle = rdm_rdp::connect(runtime().handle(), params);
        let view = cx.new(|cx| SessionView::new(host.into(), handle, window, cx));
        cx.observe(&view, |_, _, cx| cx.notify()).detach();
        self.session = Some(view);
        cx.notify();
    }

    fn close_session(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = self.session.take() {
            session.read(cx).disconnect();
        }
        cx.notify();
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let choice = |id: &'static str, label: &'static str, value: ThemeChoice, current: ThemeChoice| {
            let button = Button::new(id).label(label).small();
            if value == current { button.primary() } else { button.ghost() }
        };
        let current = self.theme;
        let status = self.session.as_ref().map(|session| {
            let session = session.read(cx);
            let state = match &session.status {
                Status::Connecting => "connecting",
                Status::Connected => "connected",
                Status::Ended(_) => "ended",
            };
            format!("{} · {state}", session.title)
        });
        div()
            .flex()
            .items_center()
            .gap_3()
            .h(px(40.))
            .px_3()
            .border_b_1()
            .border_color(theme.border)
            .bg(theme.title_bar)
            .child(div().font_weight(FontWeight::SEMIBOLD).child("Remote Desktop Manager"))
            .when_some(status, |el, status| el.child(div().text_sm().text_color(theme.muted_foreground).child(status)))
            .child(div().flex_1())
            .child(
                div()
                    .flex()
                    .gap_1()
                    .child(choice("theme-system", "System", ThemeChoice::System, current).on_click(cx.listener(
                        |this, _, window, cx| this.set_theme(ThemeChoice::System, window, cx),
                    )))
                    .child(choice("theme-light", "Light", ThemeChoice::Light, current).on_click(cx.listener(
                        |this, _, window, cx| this.set_theme(ThemeChoice::Light, window, cx),
                    )))
                    .child(choice("theme-dark", "Dark", ThemeChoice::Dark, current).on_click(cx.listener(
                        |this, _, window, cx| this.set_theme(ThemeChoice::Dark, window, cx),
                    ))),
            )
            .when(self.session.is_some(), |el| {
                el.child(
                    Button::new("disconnect")
                        .label("Disconnect")
                        .small()
                        .danger()
                        .on_click(cx.listener(|this, _, _, cx| this.close_session(cx))),
                )
            })
    }

    fn render_form(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let label = |text: &'static str| div().text_xs().text_color(theme.muted_foreground).child(text);
        div().size_full().flex().items_center().justify_center().child(
            div()
                .w(px(380.))
                .flex()
                .flex_col()
                .gap_2()
                .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child("Connect to a computer"))
                .child(label("Host name or IP address"))
                .child(Input::new(&self.host))
                .child(label("Port"))
                .child(Input::new(&self.port))
                .child(label("User name (DOMAIN\\user for a domain account)"))
                .child(Input::new(&self.username))
                .child(label("Password"))
                .child(Input::new(&self.password))
                .child(
                    div().flex().justify_end().pt_2().child(
                        Button::new("connect")
                            .primary()
                            .label("Connect")
                            .on_click(cx.listener(|this, _, window, cx| this.connect(window, cx))),
                    ),
                ),
        )
    }
}

impl Render for RdmApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(self.render_header(cx))
            .child(div().flex_1().min_h_0().map(|el| match &self.session {
                Some(session) => el.child(session.clone()),
                None => el.child(self.render_form(cx)),
            }))
    }
}

fn main() {
    tracing_subscriber::fmt().with_env_filter(std::env::var("RDM_LOG").unwrap_or_else(|_| "warn".into())).init();
    let autoconnect = std::env::args().any(|arg| arg == "--connect");
    gpui_kit::application().run(move |cx| {
        gpui_kit::init(cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(1320.), px(880.)), cx))),
            titlebar: Some(TitlebarOptions { title: Some("Remote Desktop Manager".into()), ..Default::default() }),
            ..Default::default()
        };
        gpui_kit::open_window(options, cx, move |window, cx| {
            cx.new(|cx| {
                let mut app = RdmApp::new(window, cx);
                if autoconnect {
                    app.connect(window, cx);
                }
                app
            })
        })
        .detach();
        cx.activate(true);
    });
}
