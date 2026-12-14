mod app;
mod cursor;
mod keymap;
mod menus;
mod session_view;
mod theme;
mod tiles;
mod updater;

use gpui_kit::*;

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(std::env::var("RDM_LOG").unwrap_or_else(|_| "warn".into()))
        .init();
    // `Assets` holds the icons the components draw; without it they render blank.
    let app = gpui_kit::application().with_assets(gpui_kit::assets::Assets);
    // macOS keeps the app running when its window closes; clicking it in the Dock then opens
    // a new window.
    app.on_reopen(|cx| {
        if cx.windows().is_empty() {
            open_main_window(cx);
            cx.activate(true);
        }
    });
    app.run(move |cx| {
        gpui_kit::init(cx);
        app::bind_keys(cx);
        menus::init(cx);
        theme::load_fonts(cx);
        // Elsewhere there is no Dock to bring the app back from, so closing its window quits.
        #[cfg(not(target_os = "macos"))]
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        open_main_window(cx);
        cx.activate(true);
    });
}

fn open_main_window(cx: &mut App) {
    // The app draws its own title bar so it takes the theme's colours; the system only adds
    // the window buttons.
    let mut options = gpui_kit::component::TitleBar::window_options();
    options.window_bounds = Some(WindowBounds::Windowed(Bounds::centered(
        None,
        size(px(1360.), px(880.)),
        cx,
    )));
    options.window_min_size = Some(size(px(900.), px(560.)));
    if let Some(titlebar) = options.titlebar.as_mut() {
        titlebar.traffic_light_position = Some(point(px(12.), px(12.)));
    }
    gpui_kit::open_window(options, cx, |window, cx| {
        cx.new(|cx| app::RdmApp::new(window, cx))
    })
    .detach();
}
