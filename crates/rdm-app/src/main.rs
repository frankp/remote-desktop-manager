mod app;
mod keymap;
mod session_view;

use gpui_kit::*;

fn main() {
    tracing_subscriber::fmt().with_env_filter(std::env::var("RDM_LOG").unwrap_or_else(|_| "warn".into())).init();
    gpui_kit::application().run(move |cx| {
        gpui_kit::init(cx);
        app::bind_keys(cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(1360.), px(880.)), cx))),
            titlebar: Some(TitlebarOptions { title: Some("Remote Desktop Manager".into()), ..Default::default() }),
            ..Default::default()
        };
        gpui_kit::open_window(options, cx, |window, cx| cx.new(|cx| app::RdmApp::new(window, cx))).detach();
        cx.activate(true);
    });
}
