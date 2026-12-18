//! The menu bar: the system's own on macOS, drawn in the title bar on Windows and Linux.

use gpui_kit::component::input::{Copy, Cut, Paste, Redo, SelectAll, Undo};
use gpui_kit::*;
use rdm_core::ThemeChoice;

use crate::app::{MoveToNewWindow, MoveToTab, QuickConnect, ToggleFullScreen};

pub const APP_NAME: &str = "Remote Desktop Manager";

/// The key context of a session view. Shortcuts that a remote app is likely to want
/// (Ctrl+N, Ctrl+O and so on, which Cmd also sends on a Mac) are left to the session there.
pub const SESSION_CONTEXT: &str = "RemoteSession";
const OUTSIDE_SESSION: &str = "!RemoteSession";

actions!(
    rdm,
    [
        About,
        OpenSettings,
        CheckForUpdates,
        NewConnection,
        ImportRdpFiles,
        Disconnect,
        ShowLibrary,
        UseSystemTheme,
        UseLightTheme,
        UseDarkTheme,
        Minimize,
        Zoom,
        Hide,
        HideOthers,
        ShowAll,
        Quit,
    ]
);

/// Menu shortcuts and the actions that need no window.
pub fn init(cx: &mut App) {
    if cfg!(target_os = "macos") {
        cx.bind_keys([
            // The Mac's own conventions, kept even inside a session.
            KeyBinding::new("cmd-,", OpenSettings, None),
            KeyBinding::new("cmd-q", Quit, None),
            KeyBinding::new("cmd-h", Hide, None),
            KeyBinding::new("cmd-alt-h", HideOthers, None),
            KeyBinding::new("cmd-m", Minimize, None),
            KeyBinding::new("cmd-n", NewConnection, Some(OUTSIDE_SESSION)),
            KeyBinding::new("cmd-o", ImportRdpFiles, Some(OUTSIDE_SESSION)),
        ]);
    } else {
        cx.bind_keys([
            KeyBinding::new("ctrl-,", OpenSettings, Some(OUTSIDE_SESSION)),
            KeyBinding::new("ctrl-q", Quit, Some(OUTSIDE_SESSION)),
            KeyBinding::new("ctrl-n", NewConnection, Some(OUTSIDE_SESSION)),
            KeyBinding::new("ctrl-o", ImportRdpFiles, Some(OUTSIDE_SESSION)),
        ]);
    }
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
}

/// Builds the menus, with a tick by the theme in use. Call again when the theme changes.
pub fn set(theme: ThemeChoice, cx: &mut App) {
    let menus = menus(theme);
    if cfg!(target_os = "macos") {
        cx.set_menus(menus);
    } else {
        // Read by the title bar's `AppMenuBar` when it is created or reloaded.
        let owned = menus.into_iter().map(Menu::owned).collect();
        gpui_kit::component::GlobalState::global_mut(cx).set_app_menus(owned);
    }
}

fn checked(name: &'static str, action: impl Action, checked: bool) -> MenuItem {
    MenuItem::Action {
        name: name.into(),
        action: Box::new(action),
        os_action: None,
        checked,
        disabled: false,
    }
}

fn menus(theme: ThemeChoice) -> Vec<Menu> {
    let mac = cfg!(target_os = "macos");
    let appearance = Menu::new("Appearance").items([
        checked("System", UseSystemTheme, theme == ThemeChoice::System),
        checked("Light", UseLightTheme, theme == ThemeChoice::Light),
        checked("Dark", UseDarkTheme, theme == ThemeChoice::Dark),
    ]);
    let mut file = vec![
        MenuItem::action("New Connection…", NewConnection),
        MenuItem::action("Quick Connect…", QuickConnect),
        MenuItem::action("Import .rdp Files…", ImportRdpFiles),
        MenuItem::separator(),
        MenuItem::action("Disconnect", Disconnect),
    ];
    if !mac {
        file.extend([
            MenuItem::separator(),
            MenuItem::action("Settings…", OpenSettings),
            MenuItem::separator(),
            MenuItem::action("Exit", Quit),
        ]);
    }
    let mut view_items = vec![
        MenuItem::action("Connection Library", ShowLibrary),
        MenuItem::submenu(appearance),
        MenuItem::separator(),
        MenuItem::action(
            if mac {
                "Enter Full Screen"
            } else {
                "Full Screen"
            },
            ToggleFullScreen,
        ),
    ];
    // macOS has these in its Window menu.
    if !mac {
        view_items.extend([
            MenuItem::separator(),
            MenuItem::action("Move Session to New Window", MoveToNewWindow),
            MenuItem::action("Move Session to Tab", MoveToTab),
        ]);
    }
    let view = Menu::new("View").items(view_items);
    if mac {
        vec![
            Menu::new(APP_NAME).items([
                MenuItem::action(format!("About {APP_NAME}"), About),
                MenuItem::action("Check for Updates…", CheckForUpdates),
                MenuItem::separator(),
                MenuItem::action("Settings…", OpenSettings),
                MenuItem::separator(),
                MenuItem::os_submenu("Services", SystemMenuType::Services),
                MenuItem::separator(),
                MenuItem::action(format!("Hide {APP_NAME}"), Hide),
                MenuItem::action("Hide Others", HideOthers),
                MenuItem::action("Show All", ShowAll),
                MenuItem::separator(),
                MenuItem::action(format!("Quit {APP_NAME}"), Quit),
            ]),
            Menu::new("File").items(file),
            // The system's text commands, for the app's own text fields.
            Menu::new("Edit").items([
                MenuItem::os_action("Undo", Undo, OsAction::Undo),
                MenuItem::os_action("Redo", Redo, OsAction::Redo),
                MenuItem::separator(),
                MenuItem::os_action("Cut", Cut, OsAction::Cut),
                MenuItem::os_action("Copy", Copy, OsAction::Copy),
                MenuItem::os_action("Paste", Paste, OsAction::Paste),
                MenuItem::os_action("Select All", SelectAll, OsAction::SelectAll),
            ]),
            view,
            Menu::new("Window").items([
                MenuItem::action("Minimize", Minimize),
                MenuItem::action("Zoom", Zoom),
                MenuItem::separator(),
                MenuItem::action("Move Session to New Window", MoveToNewWindow),
                MenuItem::action("Move Session to Tab", MoveToTab),
            ]),
        ]
    } else {
        vec![
            Menu::new("File").items(file),
            view,
            Menu::new("Help").items([
                MenuItem::action("Check for Updates…", CheckForUpdates),
                MenuItem::separator(),
                MenuItem::action(format!("About {APP_NAME}"), About),
            ]),
        ]
    }
}
