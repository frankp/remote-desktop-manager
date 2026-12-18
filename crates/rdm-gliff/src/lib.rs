//! Gliff backend: shows the Hyprland desktop of an Omarchy computer.
//!
//! Runs `gliff-server --stdio` on the remote over the system's `ssh` and speaks Gliff's
//! protocol over that pipe. Sign-in is whatever `ssh` is set up to do without asking
//! (keys or an agent).

mod clipboard;
mod input;

use std::process::Stdio;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, bail, ensure};
use bytes::Bytes;
use gliff_proto::msg::{
    ChromaMode, ClientCaps, ClientMsg, ClipboardMsg, Codec, PROTOCOL_VERSION, ServerMsg,
    version_mismatch,
};
use gliff_transport::Framed;
use gliff_transport::clipboard::outbound_channel;
use rdm_session::{
    FrameBuffer, PointerImage, Rect, SessionBackend, SessionCommand, SessionEvent, SessionHandle,
    session_pair,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite};
use tokio::process::{Child, Command};

use crate::clipboard::Clipboard;
use crate::input::{Geometry, Input};

/// Largest stream side we accept; Gliff itself never sends more than 4096.
const MAX_SIDE: u32 = 4096;
const MAX_POINTER_SIDE: u32 = 1024;

/// The decoder can hold the newest picture until the next one arrives. After this long
/// without video it is asked for that picture, so a still screen is up to date.
const IDLE_DRAIN: Duration = Duration::from_millis(150);

#[derive(Clone, Debug)]
pub enum Screen {
    /// Show the monitor that has focus on the remote.
    Mirror,
    /// A separate screen on the remote that lasts as long as the session.
    Private,
}

#[derive(Clone, Debug)]
pub struct GliffParams {
    /// `host`, `user@host` or an alias from the ssh config.
    pub target: String,
    /// `None` leaves the user name and port to the ssh config.
    pub username: Option<String>,
    pub port: Option<u16>,
    pub screen: Screen,
    /// Full-resolution colour (4:4:4): sharper coloured text, twice the decoding.
    pub sharp_colour: bool,
    /// Wanted size of a private screen, in remote pixels.
    pub width: u32,
    pub height: u32,
    pub scale_percent: u32,
    /// Share clipboard text with the remote computer.
    pub clipboard: bool,
}

/// Starts a session on its own thread, since decoding keeps a core busy.
pub fn connect(params: GliffParams) -> SessionHandle {
    let (handle, backend) = session_pair(params.width, params.height);
    std::thread::spawn(move || {
        let result = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .context("start the session runtime")
            .and_then(|runtime| {
                // Clipboard transfers run as tasks beside the session, on this thread.
                let tasks = tokio::task::LocalSet::new();
                tasks.block_on(&runtime, run(&params, &backend))
            });
        let _ = backend.events.send(match result {
            Ok(()) => SessionEvent::Disconnected {
                reason: "Disconnected".into(),
            },
            Err(error) => SessionEvent::Failed {
                lost: error
                    .downcast_ref::<gliff_transport::Error>()
                    .is_some_and(|e| {
                        matches!(
                            e,
                            gliff_transport::Error::Closed | gliff_transport::Error::Io(_)
                        )
                    }),
                error: format!("{error:#}"),
            },
        });
    });
    handle
}

async fn run(params: &GliffParams, backend: &SessionBackend) -> anyhow::Result<()> {
    let _ = backend.events.send(SessionEvent::Connecting);
    let mut child = ssh_command(params).spawn().context("could not run ssh")?;
    let reader = child.stdout.take().context("ssh has no output pipe")?;
    let writer = child.stdin.take().context("ssh has no input pipe")?;
    let result = session(reader, writer, params, backend).await;
    match result {
        Err(error) => Err(explain(error, &mut child, params).await),
        ok => ok,
    }
}

fn ssh_command(params: &GliffParams) -> Command {
    let mut command = Command::new("ssh");
    // BatchMode: fail instead of asking, as there is no terminal to ask on. That covers
    // unknown host keys too, which are refused rather than trusted.
    command.args(["-T", "-o", "BatchMode=yes", "-o", "ConnectTimeout=15"]);
    command.args(["-o", "Compression=no", "-o", "IPQoS=lowdelay"]);
    // Notice within about 15 seconds that the network has gone.
    command.args(["-o", "ServerAliveInterval=5", "-o", "ServerAliveCountMax=3"]);
    if let Some(username) = &params.username {
        command.args(["-l", username]);
    }
    if let Some(port) = params.port {
        command.args(["-p", &port.to_string()]);
    }
    command.args(["--", &params.target, "gliff-server", "--stdio"]);
    if matches!(params.screen, Screen::Private) {
        command.arg("--headless");
    }
    if params.sharp_colour {
        command.arg("--full-chroma");
    }
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    command
}

/// When the pipe just closed, what ssh or the server printed says why.
async fn explain(error: anyhow::Error, child: &mut Child, params: &GliffParams) -> anyhow::Error {
    if !matches!(
        error.downcast_ref(),
        Some(gliff_transport::Error::Closed | gliff_transport::Error::Io(_))
    ) {
        return error;
    }
    let mut text = Vec::new();
    if let Some(stderr) = child.stderr.take() {
        let mut stderr = stderr.take(16 * 1024);
        let _ = tokio::time::timeout(Duration::from_secs(2), stderr.read_to_end(&mut text)).await;
    }
    let text = String::from_utf8_lossy(&text);
    match (advice(&text, &params.target), text.trim()) {
        // Trying again cannot help with these, so they do not count as a lost connection.
        (Some(advice), _) => anyhow::anyhow!(advice),
        (None, "") => error,
        (None, text) => error.context(text.to_owned()),
    }
}

/// What to do about the ssh failures people are most likely to meet.
fn advice(text: &str, target: &str) -> Option<String> {
    let has = |part: &str| text.contains(part);
    Some(if has("REMOTE HOST IDENTIFICATION HAS CHANGED") {
        format!(
            "{target}'s SSH host key has changed since you last connected. If you did not expect \
             that, someone may be intercepting the connection. Once you are sure it is right, \
             remove the old key with \"ssh-keygen -R {target}\"."
        )
    } else if has("Host key verification failed") {
        format!(
            "This computer has not connected to {target} over SSH before. Run \"ssh {target}\" in a \
             terminal once, check the fingerprint it shows and accept it, then connect again."
        )
    } else if has("Permission denied") {
        format!(
            "{target} did not accept an SSH key from this computer. Gliff signs in with SSH keys: \
             check that \"ssh {target}\" works in a terminal without asking for a password."
        )
    } else if has("gliff-server: command not found") || has("gliff-server: not found") {
        format!(
            "Gliff is not installed on {target}. On Omarchy, run \"omarchy pkg add gliff\" there."
        )
    } else {
        return None;
    })
}

struct Stats {
    since: Instant,
    frames: u32,
    bytes: u64,
    decode_ms: Vec<f32>,
}

impl Stats {
    fn new() -> Self {
        Self {
            since: Instant::now(),
            frames: 0,
            bytes: 0,
            decode_ms: Vec::new(),
        }
    }

    fn report(&mut self) {
        let seconds = self.since.elapsed().as_secs_f32();
        if seconds < 1.0 {
            return;
        }
        self.decode_ms.sort_by(f32::total_cmp);
        if let Some(max) = self.decode_ms.last() {
            tracing::debug!(
                fps = self.frames as f32 / seconds,
                mbit = self.bytes as f32 * 8e-6 / seconds,
                decode_p50_ms = self.decode_ms[self.decode_ms.len() / 2],
                decode_max_ms = max,
                "video"
            );
        }
        *self = Self::new();
    }
}

async fn session(
    reader: impl AsyncRead + Unpin,
    writer: impl AsyncWrite + Unpin + Send + 'static,
    params: &GliffParams,
    backend: &SessionBackend,
) -> anyhow::Result<()> {
    let mut reader = Framed::new(reader);
    let mut writer = Framed::new(writer);
    let (out, mut outgoing) = tokio::sync::mpsc::unbounded_channel::<(ClientMsg, Bytes)>();
    // Writing has its own task so that a blocked write never stops us draining video.
    // A failed write needs no report: the read side ends with the connection.
    let writing = tokio::spawn(async move {
        while let Some((message, payload)) = outgoing.recv().await {
            let payloads: &[&[u8]] = if payload.is_empty() { &[] } else { &[&payload] };
            let written = writer.write_msg_with_payloads(&message, payloads).await;
            if written.is_err() {
                break;
            }
        }
    });
    let send = |message: ClientMsg| {
        let _ = out.send((message, Bytes::new()));
    };
    // Clipboard data waits its turn in a short queue, so a large copy cannot fill memory.
    let (clipboard_out, mut clipboard_outgoing) = outbound_channel();
    let mut clipboard = Clipboard::new(clipboard_out, backend.events.clone(), params.clipboard);

    let chroma = if params.sharp_colour {
        vec![ChromaMode::Dual420, ChromaMode::Single420]
    } else {
        vec![ChromaMode::Single420]
    };
    send(ClientMsg::Hello {
        version: PROTOCOL_VERSION,
        keymap: String::new(),
        caps: ClientCaps {
            codecs: vec![Codec::H264],
            max_width: MAX_SIDE,
            max_height: 2304,
            chroma,
            features: Vec::new(),
        },
    });
    let resize = |width: u32, height: u32, scale_percent: u32| ClientMsg::Resize {
        width,
        height,
        scale: scale_percent as f32 / 100.0,
    };
    if matches!(params.screen, Screen::Private) {
        send(resize(params.width, params.height, params.scale_percent));
    }

    let mut decoder: Option<gliff_sw::Decoder> = None;
    let mut stream = None;
    let mut geometry: Option<Geometry> = None;
    let mut input = Input::default();
    // On a private screen the server draws the pointer into the picture.
    let mut private = matches!(params.screen, Screen::Private);
    let mut connected = false;
    let mut stats = Stats::new();
    let mut drain_at = tokio::time::Instant::now() + IDLE_DRAIN;
    loop {
        let message = tokio::select! {
            message = reader.read_msg::<ServerMsg>() => message?,
            command = backend.commands.recv_async() => match command {
                Ok(SessionCommand::Resize { width, height, scale_percent }) => {
                    if matches!(params.screen, Screen::Private) {
                        send(resize(width.into(), height.into(), scale_percent));
                    }
                    continue;
                }
                Ok(SessionCommand::Disconnect) | Err(_) => {
                    send(ClientMsg::Bye);
                    drop(out);
                    // Give the goodbye a moment to leave before ssh is stopped.
                    let _ = tokio::time::timeout(Duration::from_millis(500), writing).await;
                    return Ok(());
                }
                Ok(SessionCommand::Input(event)) => {
                    if let Some(geometry) = &geometry {
                        input.translate(event, geometry).into_iter().for_each(send);
                    }
                    continue;
                }
                Ok(SessionCommand::ReleaseInput) => {
                    input.release_all().into_iter().for_each(send);
                    continue;
                }
                Ok(SessionCommand::LocalClipboard(text)) => {
                    clipboard.copied_here(text);
                    continue;
                }
            },
            Some((message, payload)) = clipboard_outgoing.recv() => {
                let _ = out.send((message.into(), payload));
                continue;
            }
            _ = tokio::time::sleep_until(drain_at),
                if decoder.as_ref().is_some_and(|d| d.has_pending()) =>
            {
                drain_at = tokio::time::Instant::now() + IDLE_DRAIN;
                match decoder.as_mut().map(|d| d.flush()) {
                    Some(Ok(Some(picture))) => show(backend, picture, geometry.as_ref()),
                    Some(Err(error)) => {
                        tracing::warn!(%error, "could not drain the decoder");
                        send(ClientMsg::RequestKeyframe);
                    }
                    _ => {}
                }
                continue;
            }
        };
        match message {
            ServerMsg::HelloAck {
                version, session, ..
            } => {
                ensure!(
                    version == PROTOCOL_VERSION,
                    "{}",
                    version_mismatch(PROTOCOL_VERSION, version)
                );
                tracing::debug!(?session, "server answered");
                // With no monitor to mirror, the server makes a private screen instead.
                private = session.headless;
                if !private {
                    let _ = backend.events.send(SessionEvent::RemotePointer(None));
                }
            }
            ServerMsg::StreamConfig {
                codec,
                chroma,
                pipeline,
                width,
                height,
                scale_milli,
                fps_cap,
                view_width,
                view_height,
                ..
            } => {
                tracing::debug!(
                    width,
                    height,
                    scale_milli,
                    fps_cap,
                    ?chroma,
                    ?pipeline,
                    "stream"
                );
                ensure!(codec == Codec::H264, "unsupported video codec {codec:?}");
                ensure!(valid_size(width, height), "invalid size {width}x{height}");
                ensure!(
                    valid_size(view_width, view_height),
                    "invalid size {view_width}x{view_height}"
                );
                geometry = Some(Geometry {
                    view: (view_width, view_height),
                    stream: (width, height),
                    scale_milli,
                });
                // Changes of pace or scale alone keep the decoder and its history.
                if stream != Some((width, height, chroma)) {
                    let dual = chroma != ChromaMode::Single420;
                    decoder = Some(gliff_sw::Decoder::new(dual, width, height)?);
                    stream = Some((width, height, chroma));
                }
                if !connected {
                    connected = true;
                    let _ = backend.events.send(SessionEvent::Connected {
                        width: view_width,
                        height: view_height,
                        older_tls: false,
                    });
                }
            }
            ServerMsg::VideoFrame {
                frame_id,
                data_len,
                aux_len,
                ..
            } => {
                let main = reader.read_payload(data_len).await?;
                let aux = reader.read_payload(aux_len).await?;
                let decoder = decoder.as_mut().context("video before its settings")?;
                let started = Instant::now();
                let picture = decoder.decode(&main, &aux);
                stats
                    .decode_ms
                    .push(started.elapsed().as_secs_f32() * 1000.0);
                stats.frames += 1;
                stats.bytes += u64::from(data_len) + u64::from(aux_len);
                // The server paces itself by these.
                send(ClientMsg::FrameAck {
                    frame_id,
                    decoded_at_ms: now_ms(),
                });
                match picture {
                    Ok(Some(picture)) => show(backend, picture, geometry.as_ref()),
                    Ok(None) => {}
                    Err(error) => {
                        tracing::warn!(%error, "could not decode a frame");
                        send(ClientMsg::RequestKeyframe);
                    }
                }
                drain_at = tokio::time::Instant::now() + IDLE_DRAIN;
                stats.report();
            }
            ServerMsg::Ping { t } => {
                send(ClientMsg::Pong { t });
            }
            ServerMsg::Error { code, message, .. } => bail!("{message} (Gliff error {code})"),
            ServerMsg::CursorShape {
                width,
                height,
                hot_x,
                hot_y,
                argb_len,
                ..
            } if !private && pointer_fits(width, height, argb_len) => {
                let pixels = reader.read_payload(argb_len).await?;
                // Hyprland sends a blank shape when it has none to share: this computer's
                // own pointer shows then, or there would be none at all.
                let image = has_visible_shape(&pixels).then(|| PointerImage {
                    width,
                    height,
                    hot_x,
                    hot_y,
                    data: straight_alpha(&pixels),
                });
                let _ = backend.events.send(SessionEvent::RemotePointer(image));
            }
            // Any payload left unread is skipped by the reader.
            other => {
                if let Ok(message) = other.into_clipboard() {
                    let payload = match &message {
                        ClipboardMsg::Data { data_len, .. } => {
                            reader.read_payload(*data_len).await?
                        }
                        _ => Bytes::new(),
                    };
                    clipboard.on_message(message, payload);
                }
            }
        }
    }
}

fn valid_size(width: u32, height: u32) -> bool {
    let side = |n: u32| n > 0 && n <= MAX_SIDE && n.is_multiple_of(2);
    side(width) && side(height)
}

fn pointer_fits(width: u32, height: u32, bytes: u32) -> bool {
    let side = 1..=MAX_POINTER_SIDE;
    side.contains(&width) && side.contains(&height) && bytes == width * height * 4
}

/// Whether a pointer image shows anything: not fully transparent, nor one flat colour.
fn has_visible_shape(pixels: &[u8]) -> bool {
    let mut pixels = pixels.chunks_exact(4);
    let Some(first) = pixels.next() else {
        return false;
    };
    let opaque = first[3] != 0 || pixels.clone().any(|p| p[3] != 0);
    opaque && !pixels.all(|p| p == first)
}

/// Wayland multiplies colours by their alpha; the app wants them as they were.
fn straight_alpha(pixels: &[u8]) -> Vec<u8> {
    let mut out = pixels.to_vec();
    for pixel in out.chunks_exact_mut(4) {
        let alpha = u32::from(pixel[3]);
        if alpha != 0 && alpha != 255 {
            for colour in &mut pixel[..3] {
                *colour = (u32::from(*colour) * 255 / alpha).min(255) as u8;
            }
        }
    }
    out
}

/// Side of the squares compared to find what changed; matches the app's tiles.
const BLOCK: u32 = 256;

fn show(backend: &SessionBackend, picture: gliff_sw::BgraFrame, geometry: Option<&Geometry>) {
    let view = geometry.map_or((picture.width, picture.height), |g| g.view);
    // On a slow link the video shrinks; enlarge it so the desktop keeps its size here.
    let pixels = if (picture.width, picture.height) == view {
        picture.pixels
    } else {
        enlarge(&picture, view)
    };
    let (width, height) = view;
    {
        let mut frame = backend.frame.lock().unwrap();
        let resized = (frame.width, frame.height) != view;
        if resized {
            let generation = frame.generation;
            *frame = FrameBuffer::new(width, height);
            frame.generation = generation + 1;
        }
        let before = std::mem::replace(&mut frame.data, pixels);
        if !resized {
            for block in changed_blocks(&before, &frame.data, width, height) {
                frame.mark_damaged(block);
            }
        }
    }
    let _ = backend.frame_dirty.try_send(());
}

/// Video comes as whole pictures, most of them unchanged; finding what did change saves
/// the app drawing the rest again.
fn changed_blocks(before: &[u8], after: &[u8], width: u32, height: u32) -> Vec<Rect> {
    let mut changed = Vec::new();
    for y in (0..height).step_by(BLOCK as usize) {
        for x in (0..width).step_by(BLOCK as usize) {
            let rect = Rect {
                x,
                y,
                width: BLOCK.min(width - x),
                height: BLOCK.min(height - y),
            };
            let differs = (y..y + rect.height).any(|row| {
                let start = (row as usize * width as usize + x as usize) * 4;
                let end = start + rect.width as usize * 4;
                before[start..end] != after[start..end]
            });
            if differs {
                changed.push(rect);
            }
        }
    }
    changed
}

/// Repeats pixels to fill a larger picture.
fn enlarge(picture: &gliff_sw::BgraFrame, (width, height): (u32, u32)) -> Vec<u8> {
    let mut out = Vec::with_capacity(width as usize * height as usize * 4);
    for y in 0..height as usize {
        let row = y * picture.height as usize / height as usize * picture.width as usize;
        for x in 0..width as usize {
            let at = (row + x * picture.width as usize / width as usize) * 4;
            out.extend_from_slice(&picture.pixels[at..at + 4]);
        }
    }
    out
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

#[cfg(test)]
mod tests {

    #[test]
    fn blank_pointer_shapes_are_not_shown() {
        assert!(!has_visible_shape(&[]));
        assert!(!has_visible_shape(&[0; 48 * 48 * 4]));
        assert!(!has_visible_shape(&[255, 0, 0, 255].repeat(16)));
        let mut arrow = vec![0; 16 * 4];
        arrow[..4].copy_from_slice(&[255, 255, 255, 255]);
        assert!(has_visible_shape(&arrow));
    }
    use super::*;

    fn params(target: &str) -> GliffParams {
        GliffParams {
            target: target.into(),
            username: None,
            port: None,
            clipboard: true,
            screen: Screen::Mirror,
            sharp_colour: false,
            width: 1280,
            height: 800,
            scale_percent: 100,
        }
    }

    #[test]
    fn a_host_name_cannot_pass_options_to_ssh() {
        let command = ssh_command(&params("-oProxyCommand=true"));
        let args: Vec<_> = command.as_std().get_args().collect();
        let host = args
            .iter()
            .position(|a| *a == "-oProxyCommand=true")
            .unwrap();
        assert_eq!(args[host - 1], "--");
    }

    #[test]
    fn odd_empty_and_huge_streams_are_refused() {
        assert!(valid_size(1920, 1080));
        assert!(!valid_size(1919, 1080));
        assert!(!valid_size(0, 1080));
        assert!(!valid_size(4098, 1080));
    }

    #[test]
    fn only_changed_blocks_are_reported() {
        let before = vec![0; 600 * 300 * 4];
        let mut after = before.clone();
        assert!(changed_blocks(&before, &after, 600, 300).is_empty());
        after[(260 * 600 + 599) * 4] = 1;
        assert_eq!(
            changed_blocks(&before, &after, 600, 300),
            [Rect {
                x: 512,
                y: 256,
                width: 88,
                height: 44
            }]
        );
    }

    #[test]
    fn small_video_is_enlarged_to_the_desktop_size() {
        let picture = gliff_sw::BgraFrame {
            width: 2,
            height: 1,
            pixels: vec![1, 1, 1, 1, 2, 2, 2, 2],
        };
        let row = [[1; 8], [2; 8]].concat();
        assert_eq!(enlarge(&picture, (4, 2)), [row.clone(), row].concat());
    }

    #[test]
    fn ssh_failures_say_what_to_do() {
        let advice = |text| advice(text, "archer").unwrap_or_default();
        assert!(advice("Host key verification failed.").contains("ssh archer"));
        assert!(advice("me@archer: Permission denied (publickey).").contains("SSH key"));
        assert!(advice("bash: gliff-server: command not found").contains("not installed"));
        assert_eq!(advice("ssh: connect to host archer: timed out"), "");
    }

    /// A pretend server sends a real encoded picture; it must reach the shared frame.
    #[tokio::test]
    async fn a_picture_from_the_server_reaches_the_frame() {
        let (ours, theirs) = tokio::io::duplex(1 << 20);
        let (handle, backend) = session_pair(16, 16);
        let server = async move {
            let mut server = Framed::new(theirs);
            let hello: ClientMsg = server.read_msg().await.unwrap();
            assert!(matches!(hello, ClientMsg::Hello { .. }));
            let ack = ServerMsg::HelloAck {
                version: PROTOCOL_VERSION,
                session: gliff_proto::msg::SessionInfo {
                    headless: false,
                    output: "test".into(),
                },
                outputs: vec![],
                features: vec![],
            };
            server.write_msg(&ack).await.unwrap();
            let config = ServerMsg::StreamConfig {
                codec: Codec::H264,
                chroma: ChromaMode::Single420,
                pipeline: None,
                width: 64,
                height: 64,
                scale_milli: 1000,
                extradata: vec![],
                aux_extradata: None,
                view_width: 64,
                view_height: 64,
                fps_cap: 60,
            };
            server.write_msg(&config).await.unwrap();
            let settings = gliff_sw::EncoderSettings {
                width: 64,
                height: 64,
                bitrate: 5_000_000,
                framerate: 60,
            };
            let mut encoder = gliff_sw::Encoder::new(settings, false).unwrap();
            let encoded = encoder
                .encode_bgra(&[0, 0, 255, 255].repeat(64 * 64), true)
                .unwrap();
            let video = ServerMsg::VideoFrame {
                frame_id: 7,
                pts_us: 0,
                keyframe: true,
                damage: vec![],
                data_len: encoded.main.len() as u32,
                aux_len: 0,
            };
            server
                .write_msg_with_payloads(&video, &[&encoded.main])
                .await
                .unwrap();
            let reply: ClientMsg = server.read_msg().await.unwrap();
            assert!(matches!(reply, ClientMsg::FrameAck { frame_id: 7, .. }));
            handle.frame_dirty.recv_async().await.unwrap();
            {
                let frame = handle.frame.lock().unwrap();
                assert_eq!((frame.width, frame.height), (64, 64));
                let pixel = &frame.data[..4];
                assert!(
                    pixel[2] > 230 && pixel[0] < 25 && pixel[1] < 25,
                    "{pixel:?}"
                );
            }
            handle.disconnect();
            let reply: ClientMsg = server.read_msg().await.unwrap();
            assert!(matches!(reply, ClientMsg::Bye));
        };
        let (reader, writer) = tokio::io::split(ours);
        let params = params("test");
        let (result, ()) = tokio::join!(session(reader, writer, &params, &backend), server);
        result.unwrap();
    }
}
