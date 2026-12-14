//! The app's own look: the palette and type from the mockups, in dark and light.

use std::borrow::Cow;

use gpui_kit::component::{ActiveTheme as _, Theme, ThemeMode};
use gpui_kit::*;
use rdm_core::{TagColor, ThemeChoice};

pub const SANS: &str = "Inter";
pub const MONO: &str = "JetBrains Mono";

/// Every colour the window uses. Names follow the mockups' CSS variables.
#[derive(Clone, Copy)]
pub struct Colors {
    /// Main surface.
    pub bg: Hsla,
    /// Behind dialogs.
    pub back: Hsla,
    /// Title bar, sidebar, tab bar, dialogs.
    pub panel: Hsla,
    /// Toolbars and table headings.
    pub panel2: Hsla,
    /// Buttons and other controls.
    pub ctl: Hsla,
    /// Selected row.
    pub sel: Hsla,
    /// Hover, and selection in tables.
    pub sel2: Hsla,
    pub line: Hsla,
    pub line2: Hsla,
    pub text: Hsla,
    pub strong: Hsla,
    pub text2: Hsla,
    pub mute: Hsla,
    pub faint: Hsla,
    pub idle: Hsla,
    pub ok: Hsla,
    pub okdot: Hsla,
    pub warn: Hsla,
    pub warndot: Hsla,
    pub danger: Hsla,
    pub dangerline: Hsla,
    pub accent: Hsla,
    pub accent_hover: Hsla,
    pub on_accent: Hsla,
}

fn hex(value: u32) -> Hsla {
    rgb(value).into()
}

fn dark() -> Colors {
    Colors {
        bg: hex(0x0f1115),
        back: hex(0x0a0c10),
        panel: hex(0x151820),
        panel2: hex(0x12151b),
        ctl: hex(0x1b1f29),
        sel: hex(0x232a3a),
        sel2: hex(0x1c2433),
        line: hex(0x262b37),
        line2: hex(0x2f3544),
        text: hex(0xe6e8ee),
        strong: hex(0xffffff),
        text2: hex(0xc9cfdb),
        mute: hex(0x9aa3b5),
        faint: hex(0x8791a5),
        idle: hex(0x4a5163),
        ok: hex(0x7fdcaa),
        okdot: hex(0x4cc38a),
        warn: hex(0xf0c674),
        warndot: hex(0xe5b454),
        danger: hex(0xff9aa2),
        dangerline: hex(0x5a2c33),
        accent: hex(0x2f6de0),
        accent_hover: hex(0x3d7bee),
        on_accent: hex(0xffffff),
    }
}

fn light() -> Colors {
    Colors {
        bg: hex(0xffffff),
        back: hex(0xd5d9e1),
        panel: hex(0xf5f6f8),
        panel2: hex(0xeef0f3),
        ctl: hex(0xffffff),
        sel: hex(0xdce6fb),
        sel2: hex(0xe8effc),
        line: hex(0xdfe2e8),
        line2: hex(0xc6ccd6),
        text: hex(0x1a1d24),
        strong: hex(0x0b0d12),
        text2: hex(0x3a4150),
        mute: hex(0x5b6475),
        faint: hex(0x606a7d),
        idle: hex(0xa3aaba),
        ok: hex(0x19663f),
        okdot: hex(0x2e9e68),
        warn: hex(0x8a5200),
        warndot: hex(0xd99a1c),
        danger: hex(0xb3261e),
        dangerline: hex(0xe6b4b0),
        accent: hex(0x2f6de0),
        accent_hover: hex(0x2560cc),
        on_accent: hex(0xffffff),
    }
}

/// The palette for the mode that is active now.
/// How a group colour is drawn.
#[derive(Clone, Copy)]
pub struct Tag {
    /// Square in the sidebar, stripe on tabs.
    pub swatch: Hsla,
    /// Badge background and text.
    pub badge_bg: Hsla,
    pub badge_text: Hsla,
}

/// A group colour in the current theme. Badge text passes 4.5:1 on its background in both.
pub fn tag(color: TagColor, cx: &App) -> Tag {
    let dark = cx.theme().mode.is_dark();
    let (swatch, dark_bg, dark_text, light_bg, light_text) = match color {
        TagColor::Red => (0xe5534b, 0x3d1d21, 0xff9aa2, 0xfde2e1, 0xa3221b),
        TagColor::Orange => (0xe5744f, 0x3a2018, 0xff9d7a, 0xfde6dc, 0xa03a14),
        TagColor::Yellow => (0xd9a31c, 0x382d12, 0xf0c674, 0xfbefd0, 0x7a5200),
        TagColor::Green => (0x3fb37f, 0x15301f, 0x7fdcaa, 0xdcf3e6, 0x19663f),
        TagColor::Blue => (0x6aa6ff, 0x172a45, 0x8ab8ff, 0xdce8fd, 0x1f5fd0),
        TagColor::Purple => (0xa77bf3, 0x2a1f45, 0xc6a8ff, 0xece3fd, 0x5b2fb0),
    };
    if dark {
        Tag {
            swatch: hex(swatch),
            badge_bg: hex(dark_bg),
            badge_text: hex(dark_text),
        }
    } else {
        Tag {
            swatch: hex(swatch),
            badge_bg: hex(light_bg),
            badge_text: hex(light_text),
        }
    }
}

pub fn colors(cx: &App) -> Colors {
    if cx.theme().mode.is_dark() {
        dark()
    } else {
        light()
    }
}

/// Registers the bundled fonts. Call once at startup.
pub fn load_fonts(cx: &mut App) {
    let fonts: Vec<Cow<'static, [u8]>> = vec![
        Cow::Borrowed(include_bytes!("../assets/fonts/Inter.ttf")),
        Cow::Borrowed(include_bytes!("../assets/fonts/JetBrainsMono.ttf")),
    ];
    if let Err(error) = cx.text_system().add_fonts(fonts) {
        tracing::warn!(
            "bundled fonts could not be loaded, falling back to system fonts: {error:#}"
        );
        return;
    }
    // Use them from the first frame. The component library's defaults are system fonts
    // (DejaVu on Linux), and a system with none of them installed would stop the app.
    Theme::update(cx, use_bundled_fonts);
}

/// Points the component library at the bundled fonts. `Theme::update` passes them on to
/// the base layer that text views read.
fn use_bundled_fonts(theme: &mut Theme) {
    theme.font_family = SANS.into();
    theme.mono_font_family = MONO.into();
}

/// Switches mode, then lays the app's palette over the component library's defaults so
/// its inputs, menus and checkboxes match the rest of the window.
pub fn apply(choice: ThemeChoice, window: &mut Window, cx: &mut App) {
    match choice {
        ThemeChoice::System => Theme::sync_system_appearance(Some(window), cx),
        ThemeChoice::Light => Theme::change(ThemeMode::Light, Some(window), cx),
        ThemeChoice::Dark => Theme::change(ThemeMode::Dark, Some(window), cx),
    }
    let c = colors(cx);
    Theme::update(cx, |theme| {
        use_bundled_fonts(theme);
        theme.font_size = px(13.);
        theme.radius = px(6.);
        theme.background = c.bg;
        theme.foreground = c.text;
        theme.border = c.line2;
        theme.muted = c.panel2;
        theme.muted_foreground = c.mute;
        theme.popover = c.panel;
        theme.popover_foreground = c.text;
        theme.accent = c.sel;
        theme.accent_foreground = c.strong;
        theme.list_active = c.sel;
        theme.list_hover = c.sel2;
        theme.title_bar = c.panel;
        theme.title_bar_border = c.line;
        theme.primary = c.accent;
        theme.primary_hover = c.accent_hover;
        theme.primary_active = c.accent;
        theme.primary_foreground = c.on_accent;
        theme.ring = c.accent;
        theme.caret = c.text;
        theme.danger = c.danger;
    });
    window.refresh();
}
