//! Shows one remote session: paints its framebuffer and forwards input.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rdm_session::{
    CertificateInfo, InputEvent, MouseButton as RemoteButton, PointerImage, SessionCommand,
    SessionEvent, SessionHandle,
};

use crate::cursor;
use crate::keymap;
use crate::tiles::TileGrid;

/// Emitted when the user chooses to trust the server's certificate.
pub struct CertificateTrusted {
    pub fingerprint: String,
}

impl EventEmitter<CertificateTrusted> for SessionView {}

pub enum Status {
    Connecting,
    Connected,
    /// The network dropped; trying again. `attempt` counts from 1.
    Reconnecting {
        attempt: u32,
    },
    Ended(String),
}

/// Starts a new connection with the same settings at the given desktop size.
/// Starts a new connection at the given width, height and scale (percent).
pub type Reconnect = Rc<dyn Fn(u16, u16, u32) -> SessionHandle>;

/// The desktop size (pixels) and Windows scale (percent) to ask for, given the space for
/// the picture in points and the screen's pixels per point.
pub fn desktop_size(
    resolution: rdm_core::Resolution,
    points: (f32, f32),
    device_scale: f32,
) -> (u16, u16, u32) {
    use rdm_core::Resolution;
    let device_scale = device_scale.clamp(1., 3.);
    let (pixels_per_point, scale) = match resolution {
        Resolution::Fixed { width, height } => return (width & !1, height, 100),
        Resolution::Standard => (1., 100),
        Resolution::Sharp => (device_scale, (device_scale * 100.).round() as u32),
    };
    // RDP wants an even width; keep within what servers accept.
    let width = (points.0 * pixels_per_point).clamp(640., 8192.) as u16 & !1;
    let height = (points.1 * pixels_per_point).clamp(480., 8192.) as u16;
    (width, height, scale)
}

/// How many times to try before giving up (about four minutes in all).
pub const RECONNECT_ATTEMPTS: u32 = 20;

/// Wait before each attempt: quick at first, then every 15 seconds.
fn reconnect_delay(attempt: u32) -> Duration {
    Duration::from_secs(match attempt {
        0 | 1 => 1,
        2 => 2,
        3 => 4,
        4 => 8,
        _ => 15,
    })
}

/// Where the pointer seen over the session comes from.
enum Pointer {
    /// The remote draws it into the picture.
    InPicture,
    /// This computer's own pointer shows.
    Local,
    /// Drawn here, where the mouse is: the image, its size and its hot spot in remote pixels.
    Remote {
        image: Arc<RenderImage>,
        size: (f32, f32),
        hot: (f32, f32),
    },
}

pub struct SessionView {
    pub title: SharedString,
    pub status: Status,
    session: Arc<SessionHandle>,
    focus: FocusHandle,
    /// The remote picture, as GPU images per tile.
    tiles: TileGrid,
    /// Replaced images wait here until the next paint can free their texture.
    stale: Vec<Arc<RenderImage>>,
    remote_size: Size<u32>,
    /// Where the remote image was last painted, in window coordinates.
    painted: Rc<Cell<Bounds<Pixels>>>,
    modifiers: Modifiers,
    /// The platform key (Cmd / Win) is only sent once another key is pressed with it,
    /// so local shortcuts such as Cmd+K never reach the remote computer. Holds the key
    /// sent in its place, if any.
    platform_sent: Option<u16>,
    keyboard: rdm_core::KeyboardMode,
    /// The remote is an Omarchy desktop, where everything is done with Super: Cmd (or the
    /// Windows key) is Super there, in clicks and scrolling too.
    super_key: bool,
    pointer: Pointer,
    mouse: Point<Pixels>,
    /// The server needed older TLS ciphers; the toolbar says so.
    pub older_tls: bool,
    /// What each held key was sent as, so its release matches whatever modifiers do meanwhile.
    held_keys: std::collections::HashMap<String, keymap::KeyAction>,
    /// Whether Alt has been pressed on the remote computer for the Mac Option key, which in
    /// character mode is held back until a shortcut or click needs it.
    alt_sent: bool,
    /// Whether clipboard text is shared with the remote computer.
    share_clipboard: bool,
    /// The clipboard text last exchanged, so a change is offered once and not echoed back.
    last_clipboard: Option<String>,
    has_focus: bool,
    /// Whether the mouse is over the session.
    hovered: bool,
    /// Whether this view has hidden the system pointer (so it is shown again exactly once).
    cursor_hidden: bool,
    /// Uploads and bytes sent to the GPU since `stats_since`, logged at debug level.
    stats: (u32, usize),
    stats_since: std::time::Instant,
    /// Present when the connection should be restored automatically after a network drop.
    reconnect: Option<Reconnect>,
    /// Counts connections in this tab; events from an earlier one are ignored.
    generation: u64,
    /// Whether this tab has been connected at least once. A first attempt that fails is
    /// more likely a wrong address than a dropped network, so it is not retried.
    ever_connected: bool,
    /// Size of the view in points and the screen's pixels per point, as last painted.
    view_points: Rc<Cell<(f32, f32, f32)>>,
    /// The view size seen on the previous resize tick, to wait until the window settles.
    settling: (u32, u32),
    /// The last size asked of the server, so a refused resize is not repeated forever.
    requested: (u32, u32),
    /// Whether to ask the server to resize the desktop when the view changes size.
    follow_window: bool,
    resolution: rdm_core::Resolution,
    certificate: Option<(CertificateInfo, flume::Sender<bool>)>,
    /// Fingerprint the user trusted for this endpoint on an earlier visit.
    trusted_fingerprint: Option<String>,
    /// Focus and blur handlers, tied to the window the view is in.
    _focus_listeners: Vec<Subscription>,
}

/// Debug builds only: stands in for the OS clipboard, so automated runs leave the real one alone.
fn test_clipboard() -> Option<String> {
    if cfg!(debug_assertions) {
        std::env::var("RDM_TEST_CLIPBOARD").ok()
    } else {
        None
    }
}

impl SessionView {
    pub fn new(
        title: SharedString,
        session: SessionHandle,
        trusted_fingerprint: Option<String>,
        follow_window: bool,
        resolution: rdm_core::Resolution,
        share_clipboard: bool,
        keyboard: rdm_core::KeyboardMode,
        super_key: bool,
        reconnect: Option<Reconnect>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let session = Arc::new(session);
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let focus_listeners = Self::focus_listeners(&focus, window, cx);

        Self::listen(&session, 0, cx);

        // Follow the window: once its size has been stable for a moment, ask for a matching desktop.
        cx.spawn(async move |this, cx| {
            for tick in 0u64.. {
                cx.background_executor()
                    .timer(Duration::from_millis(300))
                    .await;
                let alive = this.update(cx, |this, cx| {
                    this.follow_view_size();
                    // Also notice text copied in another app while the session kept focus.
                    if tick % 3 == 0 && this.has_focus {
                        this.sync_clipboard(cx);
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();

        Self {
            title,
            status: Status::Connecting,
            session,
            focus,
            tiles: TileGrid::new(0, 0),
            stale: Vec::new(),
            remote_size: size(0, 0),
            painted: Rc::new(Cell::new(Bounds::default())),
            modifiers: Modifiers::default(),
            platform_sent: None,
            keyboard,
            super_key,
            pointer: Pointer::InPicture,
            mouse: Point::default(),
            older_tls: false,
            held_keys: Default::default(),
            alt_sent: false,
            share_clipboard,
            last_clipboard: None,
            has_focus: true,
            hovered: false,
            cursor_hidden: false,
            stats: (0, 0),
            stats_since: std::time::Instant::now(),
            reconnect,
            generation: 0,
            ever_connected: false,
            view_points: Rc::new(Cell::new((0., 0., 1.))),
            settling: (0, 0),
            requested: (0, 0),
            follow_window,
            resolution,
            certificate: None,
            trusted_fingerprint,
            _focus_listeners: focus_listeners,
        }
    }

    fn focus_listeners(
        focus: &FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Subscription> {
        vec![
            // Losing focus means key-up events go elsewhere, so let go of everything now.
            cx.on_blur(focus, window, |this, _, _| {
                this.has_focus = false;
                this.release_input();
            }),
            // Coming back to the session is when text copied elsewhere is most likely to be
            // pasted.
            cx.on_focus(focus, window, |this, _, cx| {
                this.has_focus = true;
                this.sync_clipboard(cx);
            }),
        ]
    }

    /// Lets go of the window the view was shown in, before it moves to another: its pictures
    /// leave that window's GPU memory, and the pointer shows again.
    pub fn leave_window(&mut self, window: &mut Window) {
        self.release_input();
        for (_, _, image) in self.tiles.pictures() {
            let _ = window.drop_image(image);
        }
        for image in self.stale.drain(..) {
            let _ = window.drop_image(image);
        }
        if let Pointer::Remote { image, .. } = &self.pointer {
            let _ = window.drop_image(image.clone());
        }
        self.hovered = false;
        if self.cursor_hidden {
            cursor::set_hidden(false);
            self.cursor_hidden = false;
        }
    }

    /// Shows the view in a window, with keyboard focus.
    pub fn enter_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self._focus_listeners = Self::focus_listeners(&self.focus, window, cx);
        window.focus(&self.focus, cx);
        self.has_focus = true;
        cx.notify();
    }

    /// The size of the view in points, as last painted.
    pub fn view_size(&self) -> (f32, f32) {
        let (width, height, _) = self.view_points.get();
        (width, height)
    }

    /// Forwards a connection's events and frames to this view, for as long as it is the
    /// current one.
    fn listen(session: &SessionHandle, generation: u64, cx: &mut Context<Self>) {
        let events = session.events.clone();
        cx.spawn(async move |this, cx| {
            while let Ok(event) = events.recv_async().await {
                let alive = this.update(cx, |this, cx| {
                    if this.generation == generation {
                        this.on_event(event, cx);
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();

        let dirty = session.frame_dirty.clone();
        cx.spawn(async move |this, cx| {
            while dirty.recv_async().await.is_ok() {
                let alive = this.update(cx, |this, cx| {
                    if this.generation == generation {
                        this.refresh_image(cx);
                    }
                });
                if alive.is_err() {
                    break;
                }
                // Coalesce bursts of damage into at most ~120 uploads a second.
                cx.background_executor()
                    .timer(Duration::from_millis(8))
                    .await;
            }
        })
        .detach();
    }

    /// Waits, then tries the next reconnection, unless something else happened meanwhile.
    fn schedule_reconnect(&mut self, cx: &mut Context<Self>) {
        let attempt = match self.status {
            Status::Reconnecting { attempt } => attempt + 1,
            _ => 1,
        };
        if attempt > RECONNECT_ATTEMPTS {
            self.status =
                Status::Ended("The connection was lost and could not be restored.".into());
            return;
        }
        tracing::info!(attempt, "connection lost, reconnecting");
        self.status = Status::Reconnecting { attempt };
        self.release_input();
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(reconnect_delay(attempt))
                .await;
            this.update(cx, |this, cx| {
                let still_waiting =
                    matches!(this.status, Status::Reconnecting { attempt: a } if a == attempt);
                if this.generation == generation && still_waiting {
                    this.reconnect_now(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn reconnect_now(&mut self, cx: &mut Context<Self>) {
        let Some(reconnect) = self.reconnect.clone() else {
            return;
        };
        // Match the view as it is now if the desktop follows the window; otherwise keep the size.
        let (points_wide, points_high, device_scale) = self.view_points.get();
        let (width, height, scale) = match self.wanted_size() {
            Some(wanted) => wanted,
            None => {
                let (_, _, scale) =
                    desktop_size(self.resolution, (points_wide, points_high), device_scale);
                (
                    self.remote_size.width.max(640) as u16,
                    self.remote_size.height.max(480) as u16,
                    scale,
                )
            }
        };
        self.session.disconnect();
        self.session = Arc::new(reconnect(width, height, scale));
        self.generation += 1;
        self.requested = (0, 0);
        // The new connection's clipboard channel starts empty; offer the local text again.
        self.last_clipboard = None;
        Self::listen(&self.session.clone(), self.generation, cx);
        cx.notify();
    }

    /// Gives up on reconnecting; the tab then offers to sign in again or close.
    pub fn stop_reconnecting(&mut self, cx: &mut Context<Self>) {
        if matches!(self.status, Status::Reconnecting { .. }) {
            self.generation += 1;
            self.session.disconnect();
            self.status = Status::Ended("The connection was lost.".into());
            cx.notify();
        }
    }

    pub fn remote_size(&self) -> Size<u32> {
        self.remote_size
    }

    pub fn disconnect(&self) {
        self.session.disconnect();
    }

    fn on_event(&mut self, event: SessionEvent, cx: &mut Context<Self>) {
        match event {
            // A reconnection attempt starting keeps the reconnecting state and its count.
            SessionEvent::Connecting => {
                if !matches!(self.status, Status::Reconnecting { .. }) {
                    self.status = Status::Connecting;
                }
            }
            SessionEvent::CertificatePrompt { info, reply } => {
                // Debug builds only: lets automated runs against the local test server skip the prompt.
                if cfg!(debug_assertions) && std::env::var_os("RDM_TEST_TRUST").is_some() {
                    let _ = reply.send(true);
                } else if self.trusted_fingerprint.as_deref() == Some(info.fingerprint.as_str()) {
                    let _ = reply.send(true);
                } else {
                    self.certificate = Some((info, reply));
                }
            }
            SessionEvent::Connected {
                width,
                height,
                older_tls,
            } => {
                self.older_tls = older_tls;
                self.status = Status::Connected;
                if !self.ever_connected {
                    self.run_test_typing(cx);
                }
                self.ever_connected = true;
                self.remote_size = size(width, height);
            }
            SessionEvent::Disconnected { reason } => self.status = Status::Ended(reason),
            SessionEvent::Failed { error, lost } => {
                if lost && self.ever_connected && self.reconnect.is_some() {
                    self.schedule_reconnect(cx);
                } else {
                    self.status = Status::Ended(error);
                }
            }
            SessionEvent::RemotePointer(image) => self.set_pointer(image),
            SessionEvent::RemoteClipboard { text } => {
                if test_clipboard().is_some() {
                    tracing::info!(
                        text,
                        "remote clipboard (test mode, not written to the OS clipboard)"
                    );
                } else if self.share_clipboard {
                    cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                    self.last_clipboard = Some(text);
                }
            }
        }
        cx.notify();
    }

    fn set_pointer(&mut self, image: Option<PointerImage>) {
        let new = image.and_then(|p| {
            let pixels = image::RgbaImage::from_raw(p.width, p.height, p.data)?;
            Some(Pointer::Remote {
                // BGRA, as GPUI expects despite the buffer's type.
                image: Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(
                    pixels
                )])),
                size: (p.width as f32, p.height as f32),
                hot: (p.hot_x as f32, p.hot_y as f32),
            })
        });
        let old = std::mem::replace(&mut self.pointer, new.unwrap_or(Pointer::Local));
        if let Pointer::Remote { image, .. } = old {
            self.stale.push(image);
        }
    }

    /// Hides the system pointer while it is over a working session, where the remote pointer
    /// shows instead; shows it again over prompts and messages, and everywhere else.
    fn update_cursor(&mut self) {
        let hide = self.hovered
            && matches!(self.status, Status::Connected)
            && self.certificate.is_none()
            && !matches!(self.pointer, Pointer::Local)
            && self.tiles.is_complete();
        if hide != self.cursor_hidden {
            cursor::set_hidden(hide);
            self.cursor_hidden = hide;
        }
    }

    /// Re-uploads the tiles that changed since the last call.
    fn refresh_image(&mut self, cx: &mut Context<Self>) {
        let shared = self.session.frame.clone();
        let mut frame = shared.lock().unwrap();
        let damage = frame.take_damage();
        let resized = (self.tiles.width, self.tiles.height) != (frame.width, frame.height);
        if resized {
            let old = std::mem::replace(&mut self.tiles, TileGrid::new(frame.width, frame.height));
            self.stale.extend(old.into_images());
        }
        // A new grid has no pictures yet, so every tile is needed whatever the damage says.
        let everything = [rdm_session::Rect {
            x: 0,
            y: 0,
            width: frame.width,
            height: frame.height,
        }];
        let touched = self
            .tiles
            .touched(if resized { &everything } else { &damage });
        let mut bytes = 0;
        for index in &touched {
            let (old, copied) = self.tiles.refresh(*index, &frame);
            self.stale.extend(old);
            bytes += copied;
        }
        self.remote_size = size(frame.width, frame.height);
        drop(frame);
        if !touched.is_empty() {
            self.count_upload(touched.len(), bytes);
            cx.notify();
        }
    }

    fn count_upload(&mut self, tiles: usize, bytes: usize) {
        self.stats.0 += tiles as u32;
        self.stats.1 += bytes;
        let elapsed = self.stats_since.elapsed();
        if elapsed >= Duration::from_secs(1) {
            let seconds = elapsed.as_secs_f64();
            tracing::debug!(
                target: "rdm::perf",
                tiles_per_second = format!("{:.0}", f64::from(self.stats.0) / seconds),
                megabytes_per_second = format!("{:.1}", self.stats.1 as f64 / seconds / 1e6),
                "frame uploads"
            );
            self.stats = (0, 0);
            self.stats_since = std::time::Instant::now();
        }
    }

    fn answer_certificate(&mut self, trust: bool, cx: &mut Context<Self>) {
        if let Some((info, reply)) = self.certificate.take() {
            let _ = reply.send(trust);
            if trust {
                self.trusted_fingerprint = Some(info.fingerprint.clone());
                cx.emit(CertificateTrusted {
                    fingerprint: info.fingerprint,
                });
            }
        }
        cx.notify();
    }

    /// Converts a window position to remote desktop pixels.
    fn remote_point(&self, position: Point<Pixels>) -> Option<(u16, u16)> {
        let painted = self.painted.get();
        if painted.size.width <= px(0.) || self.remote_size.width == 0 {
            return None;
        }
        let fx = f32::from(position.x - painted.origin.x) / f32::from(painted.size.width);
        let fy = f32::from(position.y - painted.origin.y) / f32::from(painted.size.height);
        let x = (fx.clamp(0., 1.) * (self.remote_size.width.saturating_sub(1)) as f32).round();
        let y = (fy.clamp(0., 1.) * (self.remote_size.height.saturating_sub(1)) as f32).round();
        Some((x as u16, y as u16))
    }

    fn mouse_move(&mut self, position: Point<Pixels>) {
        if let Some((x, y)) = self.remote_point(position) {
            self.session.input(InputEvent::MouseMove { x, y });
        }
    }

    fn mouse_button(&mut self, button: MouseButton, position: Point<Pixels>, pressed: bool) {
        let button = match button {
            MouseButton::Left => RemoteButton::Left,
            MouseButton::Right => RemoteButton::Right,
            MouseButton::Middle => RemoteButton::Middle,
            _ => return,
        };
        self.mouse_move(position);
        if pressed {
            // Option+click is Alt+click.
            self.send_held_alt();
            self.send_held_super();
        }
        self.session
            .input(InputEvent::MouseButton { button, pressed });
    }

    /// Sends the secure attention sequence, which the local OS would otherwise intercept.
    pub fn send_ctrl_alt_del(&self) {
        const DELETE: u16 = 0xE053;
        for pressed in [true, false] {
            for scancode in [keymap::LEFT_CONTROL, keymap::LEFT_ALT, DELETE] {
                self.session.input(InputEvent::Key { scancode, pressed });
            }
        }
    }

    /// The size to ask for when the desktop follows the view, if it does.
    fn wanted_size(&self) -> Option<(u16, u16, u32)> {
        let (width, height, device_scale) = self.view_points.get();
        let follows =
            self.follow_window && !matches!(self.resolution, rdm_core::Resolution::Fixed { .. });
        (follows && width > 0.)
            .then(|| desktop_size(self.resolution, (width, height), device_scale))
    }

    /// Applies changed display settings to the open session. A new fixed size waits for
    /// the next connection.
    pub fn set_display(&mut self, follow: bool, resolution: rdm_core::Resolution) {
        self.follow_window = follow;
        self.resolution = resolution;
        // Forget the last request so turning this back on resizes straight away.
        self.requested = (0, 0);
    }

    fn follow_view_size(&mut self) {
        if !self.follow_window || !matches!(self.status, Status::Connected) {
            return;
        }
        let Some((width, height, scale_percent)) = self.wanted_size() else {
            return;
        };
        let wanted = (u32::from(width), u32::from(height));
        if wanted != self.settling {
            self.settling = wanted;
            return;
        }
        let current = (self.remote_size.width, self.remote_size.height);
        if wanted != current && wanted != self.requested {
            self.requested = wanted;
            self.session.send(SessionCommand::Resize {
                width,
                height,
                scale_percent,
            });
        }
    }

    /// Offers this computer's clipboard text to the remote computer when it has changed.
    fn sync_clipboard(&mut self, cx: &mut Context<Self>) {
        if !self.share_clipboard || matches!(self.status, Status::Ended(_)) {
            return;
        }
        let Some(text) =
            test_clipboard().or_else(|| cx.read_from_clipboard().and_then(|item| item.text()))
        else {
            return;
        };
        if self.last_clipboard.as_deref() != Some(text.as_str()) {
            self.last_clipboard = Some(text.clone());
            self.session.send(SessionCommand::LocalClipboard(text));
        }
    }

    fn release_input(&mut self) {
        self.session.send(SessionCommand::ReleaseInput);
        self.modifiers = Modifiers::default();
        self.platform_sent = None;
        self.held_keys.clear();
        self.alt_sent = false;
    }

    /// In character mode on a Mac, Option types characters, so Alt is only sent once a
    /// shortcut or a click needs it.
    /// Debug builds only: `RDM_TEST_TYPE=<text>` types the text into the session a few seconds
    /// after connecting, as key presses from a layout whose keys print those characters.
    /// `\n` presses Enter.
    fn run_test_typing(&self, cx: &mut Context<Self>) {
        let Some(text) = std::env::var("RDM_TEST_TYPE")
            .ok()
            .filter(|_| cfg!(debug_assertions))
        else {
            return;
        };
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(5)).await;
            this.update(cx, |this, _| {
                for ch in text.chars() {
                    let keystroke = if ch == '\n' {
                        Keystroke {
                            modifiers: Modifiers::default(),
                            key: "enter".into(),
                            key_char: None,
                        }
                    } else {
                        Keystroke {
                            modifiers: Modifiers::default(),
                            key: ch.to_lowercase().to_string(),
                            key_char: Some(ch.to_string()),
                        }
                    };
                    this.key(&keystroke, true);
                    this.key(&keystroke, false);
                }
            })
            .ok();
        })
        .detach();
    }

    fn option_types(&self) -> bool {
        cfg!(target_os = "macos") && self.keyboard == rdm_core::KeyboardMode::Characters
    }

    fn send_held_alt(&mut self) {
        if self.option_types() && self.modifiers.alt && !self.alt_sent {
            self.session.input(InputEvent::Key {
                scancode: keymap::LEFT_ALT,
                pressed: true,
            });
            self.alt_sent = true;
        }
    }

    /// Presses the key that stands for Cmd (or the Windows key) if it is held but has not
    /// been sent yet.
    fn send_held_platform(&mut self) {
        if !self.modifiers.platform || self.platform_sent.is_some() {
            return;
        }
        let scancode = if self.super_key {
            keymap::LEFT_META
        } else {
            keymap::platform_combo_scancode()
        };
        // Already held for real: nothing to press, and nothing to release later.
        if !(scancode == keymap::LEFT_CONTROL && self.modifiers.control) {
            self.session.input(InputEvent::Key {
                scancode,
                pressed: true,
            });
        }
        self.platform_sent = Some(scancode);
    }

    /// Super with a click or the wheel moves windows and switches workspaces on Omarchy.
    fn send_held_super(&mut self) {
        if self.super_key {
            self.send_held_platform();
        }
    }

    fn send_key_action(&self, action: keymap::KeyAction, pressed: bool) {
        self.session.input(match action {
            keymap::KeyAction::Scancode(scancode) => InputEvent::Key { scancode, pressed },
            keymap::KeyAction::Character(ch) => InputEvent::Unicode { ch, pressed },
        });
    }

    fn key(&mut self, keystroke: &Keystroke, pressed: bool) {
        if pressed {
            self.send_held_platform();
        }
        let held = keymap::Held {
            control: self.modifiers.control,
            alt: self.modifiers.alt,
            platform: self.modifiers.platform,
        };
        let (keyboard, option_types) = (self.keyboard, self.option_types());
        let translate = || {
            keymap::translate(
                &keystroke.key,
                keystroke.key_char.as_deref(),
                held,
                keyboard,
                option_types,
            )
        };
        if pressed {
            let Some(action) = translate() else { return };
            if matches!(action, keymap::KeyAction::Scancode(_)) {
                self.send_held_alt();
            }
            self.send_key_action(action, true);
            if self.super_key && self.modifiers.platform {
                // macOS does not report keys let go while Cmd is held, and the remote would
                // repeat a key it thinks is still down, so a shortcut is a quick tap.
                self.send_key_action(action, false);
            } else {
                self.held_keys.insert(keystroke.key.clone(), action);
            }
        } else if let Some(action) = self.held_keys.remove(&keystroke.key).or_else(translate) {
            self.send_key_action(action, false);
        }
    }

    fn modifiers_changed(&mut self, now: Modifiers) {
        let before = self.modifiers;
        if self.option_types() && before.alt && !now.alt && std::mem::take(&mut self.alt_sent) {
            self.session.input(InputEvent::Key {
                scancode: keymap::LEFT_ALT,
                pressed: false,
            });
        }
        for (was, is, scancode) in [
            (before.shift, now.shift, keymap::LEFT_SHIFT),
            (before.control, now.control, keymap::LEFT_CONTROL),
            (before.alt, now.alt, keymap::LEFT_ALT),
        ] {
            if scancode == keymap::LEFT_ALT && self.option_types() {
                continue;
            }
            if was != is {
                self.session.input(InputEvent::Key {
                    scancode,
                    pressed: is,
                });
            }
        }
        if before.platform && !now.platform {
            match self.platform_sent.take() {
                // Released on its own: send it as a tap (opens the Start menu, as on a PC keyboard).
                None => {
                    self.session.input(InputEvent::Key {
                        scancode: keymap::LEFT_META,
                        pressed: true,
                    });
                    self.session.input(InputEvent::Key {
                        scancode: keymap::LEFT_META,
                        pressed: false,
                    });
                }
                Some(scancode) if scancode == keymap::LEFT_CONTROL && now.control => {}
                Some(scancode) => self.session.input(InputEvent::Key {
                    scancode,
                    pressed: false,
                }),
            }
        }
        self.modifiers = now;
    }

    fn render_certificate(
        &self,
        info: &CertificateInfo,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme.background.opacity(0.6))
            .child(
                div()
                    .w(px(460.))
                    .p_4()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.popover)
                    .text_color(theme.popover_foreground)
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(if self.trusted_fingerprint.is_some() {
                        "This computer's certificate has changed"
                    } else {
                        "This computer's identity can't be verified"
                    }))
                    .child(div().text_sm().text_color(theme.muted_foreground).child(format!(
                        "The certificate from {} is not trusted by this computer. Compare the fingerprint with one \
                         from the server's administrator before you trust it.",
                        info.host
                    )))
                    .child(div().text_xs().text_color(theme.muted_foreground).child("SHA-256 fingerprint"))
                    .child(div().text_xs().font_family("JetBrains Mono").child(info.fingerprint.clone()))
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap_2()
                            .child(
                                Button::new("trust")
                                    .label("Trust and connect")
                                    .small()
                                    .on_click(cx.listener(|this, _, _, cx| this.answer_certificate(true, cx))),
                            )
                            .child(
                                Button::new("reject")
                                    .primary()
                                    .label("Don't connect")
                                    .small()
                                    .on_click(cx.listener(|this, _, _, cx| this.answer_certificate(false, cx))),
                            ),
                    ),
            )
    }
}

impl Focusable for SessionView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for SessionView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.update_cursor();
        let pictures = self.tiles.pictures();
        let has_picture = self.tiles.is_complete();
        let stale = std::mem::take(&mut self.stale);
        let remote = self.remote_size;
        let painted = self.painted.clone();
        let view_points = self.view_points.clone();
        // A sharp desktop maps one remote pixel to one screen pixel at most; the others to
        // one point, so a standard-size desktop fills the window on a HiDPI screen.
        let sharp = self.resolution == rdm_core::Resolution::Sharp;

        let pointer = match &self.pointer {
            Pointer::Remote { image, size, hot } if self.cursor_hidden => {
                Some((image.clone(), *size, *hot, self.mouse))
            }
            _ => None,
        };

        let message = match &self.status {
            Status::Connecting => Some("Connecting…".to_owned()),
            Status::Connected if !has_picture => Some("Waiting for the first frame…".to_owned()),
            Status::Connected => None,
            Status::Reconnecting { .. } => Some("Connection lost. Reconnecting…".to_owned()),
            Status::Ended(reason) => Some(reason.clone()),
        };
        // The last picture stays visible behind the message while reconnecting.
        let dim = matches!(self.status, Status::Reconnecting { .. }) && has_picture;

        div()
            .id("session")
            .key_context(crate::menus::SESSION_CONTEXT)
            .relative()
            .size_full()
            // Dark in both themes, like the bezel around a screen.
            .bg(rgb(0x0a0c10))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                this.key(&event.keystroke, true);
                cx.stop_propagation();
            }))
            .on_key_up(cx.listener(|this, event: &KeyUpEvent, _, cx| {
                this.key(&event.keystroke, false);
                cx.stop_propagation();
            }))
            .on_modifiers_changed(cx.listener(|this, event: &ModifiersChangedEvent, _, _| {
                this.modifiers_changed(event.modifiers);
            }))
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                this.hovered = *hovered;
                this.update_cursor();
                cx.notify();
            }))
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                this.mouse = event.position;
                this.mouse_move(event.position);
                if matches!(this.pointer, Pointer::Remote { .. }) {
                    cx.notify();
                }
            }))
            .on_any_mouse_down(cx.listener(|this, event: &MouseDownEvent, window, cx| {
                window.focus(&this.focus, cx);
                this.mouse_button(event.button, event.position, true);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, event: &MouseUpEvent, _, _| {
                    this.mouse_button(event.button, event.position, false)
                }),
            )
            .on_mouse_up(
                MouseButton::Right,
                cx.listener(|this, event: &MouseUpEvent, _, _| {
                    this.mouse_button(event.button, event.position, false)
                }),
            )
            .on_mouse_up(
                MouseButton::Middle,
                cx.listener(|this, event: &MouseUpEvent, _, _| {
                    this.mouse_button(event.button, event.position, false)
                }),
            )
            .on_scroll(cx.listener(|this, event: &ScrollEvent, _, _| {
                let (dx, dy) = match event.delta {
                    ScrollDelta::Lines(lines) => (lines.x * 120., lines.y * 120.),
                    ScrollDelta::Pixels(pixels) => {
                        (f32::from(pixels.x) * 3., f32::from(pixels.y) * 3.)
                    }
                };
                this.send_held_super();
                if dy != 0. {
                    this.session.input(InputEvent::Wheel {
                        vertical: true,
                        delta: dy.clamp(-1200., 1200.) as i16,
                    });
                }
                if dx != 0. {
                    this.session.input(InputEvent::Wheel {
                        vertical: false,
                        delta: dx.clamp(-1200., 1200.) as i16,
                    });
                }
            }))
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        for old in stale {
                            let _ = window.drop_image(old);
                        }
                        let device_scale = window.scale_factor();
                        view_points.set((
                            f32::from(bounds.size.width),
                            f32::from(bounds.size.height),
                            device_scale,
                        ));
                        if pictures.is_empty() || remote.width == 0 || remote.height == 0 {
                            return;
                        }
                        // Fit inside the view, never enlarging past one remote pixel per device pixel.
                        let (rw, rh) = (remote.width as f32, remote.height as f32);
                        let scale = (f32::from(bounds.size.width) / rw)
                            .min(f32::from(bounds.size.height) / rh)
                            .min(if sharp { 1. / device_scale } else { 1. });
                        let fitted = size(px(rw * scale), px(rh * scale));
                        // Edges land on whole device pixels so neighbouring tiles meet without seams.
                        let snap = |logical: f32| (logical * device_scale).round() / device_scale;
                        let left = snap(f32::from(
                            bounds.origin.x + (bounds.size.width - fitted.width) / 2.,
                        ));
                        let top = snap(f32::from(
                            bounds.origin.y + (bounds.size.height - fitted.height) / 2.,
                        ));
                        painted.set(Bounds {
                            origin: point(px(left), px(top)),
                            size: fitted,
                        });
                        let place = |rect: rdm_session::Rect| {
                            let x0 = snap(left + rect.x as f32 * scale);
                            let y0 = snap(top + rect.y as f32 * scale);
                            let x1 = snap(left + (rect.x + rect.width) as f32 * scale);
                            let y1 = snap(top + (rect.y + rect.height) as f32 * scale);
                            Bounds {
                                origin: point(px(x0), px(y0)),
                                size: size(px(x1 - x0), px(y1 - y0)),
                            }
                        };
                        for (shown, held, image) in pictures {
                            // Draw the image with its border, showing only the tile's own area.
                            let target = place(shown);
                            let whole = place(held);
                            let _ = window.paint_image(
                                target,
                                whole,
                                Corners::default(),
                                image,
                                0,
                                false,
                            );
                        }
                        if let Some((image, (width, height), (hot_x, hot_y), mouse)) = pointer {
                            let bounds = Bounds {
                                origin: point(
                                    px(snap(f32::from(mouse.x) - hot_x * scale)),
                                    px(snap(f32::from(mouse.y) - hot_y * scale)),
                                ),
                                size: size(px(width * scale), px(height * scale)),
                            };
                            let _ = window.paint_image(
                                bounds,
                                bounds,
                                Corners::default(),
                                image,
                                0,
                                false,
                            );
                        }
                    },
                )
                .size_full(),
            )
            .when_some(message, |el, message| {
                el.child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(dim, |el| {
                            el.bg(rgb(0x0a0c10).opacity(0.7)).text_color(rgb(0xe6e8ee))
                        })
                        .when(!dim, |el| el.text_color(rgb(0x9aa3b5)))
                        .child(div().max_w(px(560.)).text_center().child(message)),
                )
            })
            .when_some(
                self.certificate.as_ref().map(|(info, _)| info.clone()),
                |el, info| el.child(self.render_certificate(&info, cx)),
            )
    }
}

impl Drop for SessionView {
    /// A tab closed with the mouse over it must not leave the pointer hidden.
    fn drop(&mut self) {
        if self.cursor_hidden {
            cursor::set_hidden(false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::desktop_size;
    use rdm_core::Resolution;

    #[test]
    fn desktop_size_follows_the_resolution_choice() {
        // A 1110 × 742 point area on a Retina (2×) screen.
        let area = (1110., 742.);
        assert_eq!(
            desktop_size(Resolution::Standard, area, 2.),
            (1110, 742, 100)
        );
        assert_eq!(desktop_size(Resolution::Sharp, area, 2.), (2220, 1484, 200));
        assert_eq!(
            desktop_size(
                Resolution::Fixed {
                    width: 1600,
                    height: 900
                },
                area,
                2.
            ),
            (1600, 900, 100)
        );
        // Odd widths are made even and tiny areas still get a usable desktop.
        assert_eq!(
            desktop_size(Resolution::Standard, (1001., 300.), 1.),
            (1000, 480, 100)
        );
    }
}
