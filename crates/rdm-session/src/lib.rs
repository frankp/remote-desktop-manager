//! Protocol-neutral session types shared by the UI and protocol backends.
//!
//! A backend (RDP today) runs the connection on its own runtime and talks to
//! the UI only through a [`SessionHandle`]: commands in, events out, and a
//! shared framebuffer the UI reads when told it changed.

use std::sync::{Arc, Mutex};

#[derive(Clone, Debug)]
pub struct ConnectParams {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: String,
    pub domain: Option<String>,
    /// Desktop size in remote pixels.
    pub width: u16,
    pub height: u16,
    /// Display scaling to ask the server for, in percent (100 = none, 200 = Retina).
    pub scale_percent: u32,
    /// Share clipboard text with the remote computer.
    pub clipboard: bool,
}

/// Pixels of the remote desktop, BGRA8, row-major, no padding.
pub struct FrameBuffer {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
    /// Bumped on every change so readers can skip unchanged frames.
    pub generation: u64,
    /// Areas changed since the reader last took them.
    damage: Vec<Rect>,
}

/// An area of the frame, in remote pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Rect {
    fn union(self, other: Rect) -> Rect {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        let right = (self.x + self.width).max(other.x + other.width);
        let bottom = (self.y + self.height).max(other.y + other.height);
        Rect {
            x,
            y,
            width: right - x,
            height: bottom - y,
        }
    }
}

/// Past this many separate areas, they are merged into one covering box.
const MAX_DAMAGE_RECTS: usize = 128;

impl FrameBuffer {
    /// A black frame, all of it marked as changed.
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            data: vec![0; (width * height * 4) as usize],
            generation: 0,
            damage: vec![Rect {
                x: 0,
                y: 0,
                width,
                height,
            }],
        }
    }

    /// Records that an area changed.
    pub fn mark_damaged(&mut self, rect: Rect) {
        if rect.width == 0 || rect.height == 0 {
            return;
        }
        if self.damage.len() >= MAX_DAMAGE_RECTS {
            let all = self.damage.drain(..).fold(rect, Rect::union);
            self.damage.push(all);
        } else {
            self.damage.push(rect);
        }
        self.generation += 1;
    }

    /// The areas changed since the last call.
    pub fn take_damage(&mut self) -> Vec<Rect> {
        std::mem::take(&mut self.damage)
    }
}

pub type SharedFrame = Arc<Mutex<FrameBuffer>>;

/// What the server presented when its certificate did not validate.
#[derive(Clone, Debug)]
pub struct CertificateInfo {
    pub host: String,
    /// SHA-256 of the DER certificate, upper-case hex pairs joined by `:`.
    pub fingerprint: String,
    pub der: Vec<u8>,
}

/// The remote pointer's picture, BGRA8 with straight alpha, row-major, no padding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PointerImage {
    pub width: u32,
    pub height: u32,
    /// The pixel that points.
    pub hot_x: i32,
    pub hot_y: i32,
    pub data: Vec<u8>,
}

#[derive(Debug)]
pub enum SessionEvent {
    Connecting,
    /// The certificate is not trusted by the OS. Reply `true` to continue.
    CertificatePrompt {
        info: CertificateInfo,
        reply: flume::Sender<bool>,
    },
    Connected {
        width: u32,
        height: u32,
        /// The server only offered older TLS ciphers, so the OS TLS library was used.
        older_tls: bool,
    },
    Disconnected {
        reason: String,
    },
    /// The session could not start or broke. `lost` is true when the network connection
    /// failed (unreachable, reset, timed out), where trying again may help.
    Failed {
        error: String,
        lost: bool,
    },
    /// Text was copied on the remote computer; put it on this computer's clipboard.
    RemoteClipboard {
        text: String,
    },
    /// The remote pointer is not part of the picture: show this one where the mouse is, or
    /// this computer's own while it is `None`. Backends whose picture has the pointer in it
    /// never send this.
    RemotePointer(Option<PointerImage>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Middle,
    Right,
}

#[derive(Clone, Copy, Debug)]
pub enum InputEvent {
    MouseMove {
        x: u16,
        y: u16,
    },
    MouseButton {
        button: MouseButton,
        pressed: bool,
    },
    /// Positive is up / right, in wheel units (120 per notch).
    Wheel {
        vertical: bool,
        delta: i16,
    },
    /// PC/AT set 1 scancode; extended keys carry the 0xE000 prefix.
    Key {
        scancode: u16,
        pressed: bool,
    },
    Unicode {
        ch: char,
        pressed: bool,
    },
}

#[derive(Debug)]
pub enum SessionCommand {
    Input(InputEvent),
    /// Releases every key and button held on the remote side, for when the view loses focus.
    ReleaseInput,
    /// This computer's clipboard now holds this text; offer it to the remote computer.
    LocalClipboard(String),
    /// Asks the server to change the desktop size (remote pixels). Servers may ignore it.
    Resize {
        width: u16,
        height: u16,
        scale_percent: u32,
    },
    Disconnect,
}

/// The UI's end of a running session.
pub struct SessionHandle {
    pub events: flume::Receiver<SessionEvent>,
    /// Fires (coalesced) whenever [`SessionHandle::frame`] changed.
    pub frame_dirty: flume::Receiver<()>,
    pub frame: SharedFrame,
    commands: flume::Sender<SessionCommand>,
}

impl SessionHandle {
    pub fn send(&self, command: SessionCommand) {
        let _ = self.commands.send(command);
    }

    pub fn input(&self, event: InputEvent) {
        self.send(SessionCommand::Input(event));
    }

    pub fn disconnect(&self) {
        self.send(SessionCommand::Disconnect);
    }
}

/// The backend's end of a session; created together with the handle.
pub struct SessionBackend {
    pub events: flume::Sender<SessionEvent>,
    pub frame_dirty: flume::Sender<()>,
    pub frame: SharedFrame,
    pub commands: flume::Receiver<SessionCommand>,
}

pub fn session_pair(width: u32, height: u32) -> (SessionHandle, SessionBackend) {
    let (event_tx, event_rx) = flume::unbounded();
    let (dirty_tx, dirty_rx) = flume::bounded(1);
    let (command_tx, command_rx) = flume::unbounded();
    let frame = Arc::new(Mutex::new(FrameBuffer::new(width, height)));
    (
        SessionHandle {
            events: event_rx,
            frame_dirty: dirty_rx,
            frame: frame.clone(),
            commands: command_tx,
        },
        SessionBackend {
            events: event_tx,
            frame_dirty: dirty_tx,
            frame,
            commands: command_rx,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_frame_is_all_damaged_and_taking_damage_clears_it() {
        let mut frame = FrameBuffer::new(10, 8);
        assert_eq!(
            frame.take_damage(),
            [Rect {
                x: 0,
                y: 0,
                width: 10,
                height: 8
            }]
        );
        assert!(frame.take_damage().is_empty());
        frame.mark_damaged(Rect {
            x: 1,
            y: 2,
            width: 3,
            height: 4,
        });
        frame.mark_damaged(Rect {
            x: 5,
            y: 5,
            width: 0,
            height: 4,
        });
        assert_eq!(
            frame.take_damage(),
            [Rect {
                x: 1,
                y: 2,
                width: 3,
                height: 4
            }]
        );
    }

    #[test]
    fn too_many_areas_merge_into_one_box() {
        let mut frame = FrameBuffer::new(1000, 1000);
        frame.take_damage();
        for i in 0..MAX_DAMAGE_RECTS as u32 + 1 {
            frame.mark_damaged(Rect {
                x: i,
                y: 2 * i,
                width: 1,
                height: 1,
            });
        }
        let last = MAX_DAMAGE_RECTS as u32;
        assert_eq!(
            frame.take_damage(),
            [Rect {
                x: 0,
                y: 0,
                width: last + 1,
                height: 2 * last + 1
            }]
        );
    }
}
