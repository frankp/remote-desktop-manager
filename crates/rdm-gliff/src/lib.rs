//! Gliff backend: shows the Hyprland desktop of an Omarchy computer.
//!
//! Runs `gliff-server --stdio` on the remote over the system's `ssh` and speaks Gliff's
//! protocol over that pipe. Sign-in is whatever `ssh` is set up to do without asking
//! (keys or an agent).
//!
//! View only so far: keyboard, mouse, clipboard and the remote pointer are not wired up.

use std::process::Stdio;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, bail, ensure};
use gliff_proto::msg::{
    ChromaMode, ClientCaps, ClientMsg, Codec, PROTOCOL_VERSION, ServerMsg, version_mismatch,
};
use gliff_transport::Framed;
use rdm_session::{
    FrameBuffer, Rect, SessionBackend, SessionCommand, SessionEvent, SessionHandle, session_pair,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite};
use tokio::process::{Child, Command};

/// Largest stream side we accept; Gliff itself never sends more than 4096.
const MAX_SIDE: u32 = 4096;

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
    pub screen: Screen,
    /// Full-resolution colour (4:4:4): sharper coloured text, twice the decoding.
    pub sharp_colour: bool,
    /// Wanted size of a private screen, in remote pixels.
    pub width: u32,
    pub height: u32,
    pub scale_percent: u32,
}

/// Starts a session on its own thread, since decoding keeps a core busy.
pub fn connect(params: GliffParams) -> SessionHandle {
    let (handle, backend) = session_pair(params.width, params.height);
    std::thread::spawn(move || {
        let result = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .context("start the session runtime")
            .and_then(|runtime| runtime.block_on(run(&params, &backend)));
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
        Err(error) => Err(explain(error, &mut child).await),
        ok => ok,
    }
}

fn ssh_command(params: &GliffParams) -> Command {
    let mut command = Command::new("ssh");
    // BatchMode: fail instead of asking, as there is no terminal to ask on. That covers
    // unknown host keys too, which are refused rather than trusted.
    command.args(["-T", "-o", "BatchMode=yes", "-o", "ConnectTimeout=15"]);
    command.args(["-o", "Compression=no", "-o", "IPQoS=lowdelay"]);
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
async fn explain(error: anyhow::Error, child: &mut Child) -> anyhow::Error {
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
    match String::from_utf8_lossy(&text).trim() {
        "" => error,
        text => error.context(text.to_owned()),
    }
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
    let (out, mut outgoing) = tokio::sync::mpsc::unbounded_channel::<ClientMsg>();
    // Writing has its own task so that a blocked write never stops us draining video.
    // A failed write needs no report: the read side ends with the connection.
    let writing = tokio::spawn(async move {
        while let Some(message) = outgoing.recv().await {
            if writer.write_msg(&message).await.is_err() {
                break;
            }
        }
    });

    let chroma = if params.sharp_colour {
        vec![ChromaMode::Dual420, ChromaMode::Single420]
    } else {
        vec![ChromaMode::Single420]
    };
    let _ = out.send(ClientMsg::Hello {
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
        let _ = out.send(resize(params.width, params.height, params.scale_percent));
    }

    let mut decoder: Option<gliff_sw::Decoder> = None;
    let mut stream = None;
    let mut connected = false;
    let mut stats = Stats::new();
    let mut drain_at = tokio::time::Instant::now() + IDLE_DRAIN;
    loop {
        let message = tokio::select! {
            message = reader.read_msg::<ServerMsg>() => message?,
            command = backend.commands.recv_async() => match command {
                Ok(SessionCommand::Resize { width, height, scale_percent }) => {
                    if matches!(params.screen, Screen::Private) {
                        let _ = out.send(resize(width.into(), height.into(), scale_percent));
                    }
                    continue;
                }
                Ok(SessionCommand::Disconnect) | Err(_) => {
                    let _ = out.send(ClientMsg::Bye);
                    drop(out);
                    // Give the goodbye a moment to leave before ssh is stopped.
                    let _ = tokio::time::timeout(Duration::from_millis(500), writing).await;
                    return Ok(());
                }
                Ok(_) => continue,
            },
            _ = tokio::time::sleep_until(drain_at),
                if decoder.as_ref().is_some_and(|d| d.has_pending()) =>
            {
                drain_at = tokio::time::Instant::now() + IDLE_DRAIN;
                match decoder.as_mut().map(|d| d.flush()) {
                    Some(Ok(Some(picture))) => show(backend, picture),
                    Some(Err(error)) => {
                        tracing::warn!(%error, "could not drain the decoder");
                        let _ = out.send(ClientMsg::RequestKeyframe);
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
            }
            ServerMsg::StreamConfig {
                codec,
                chroma,
                pipeline,
                width,
                height,
                scale_milli,
                fps_cap,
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
                // Changes of pace or scale alone keep the decoder and its history.
                if stream != Some((width, height, chroma)) {
                    let dual = chroma != ChromaMode::Single420;
                    decoder = Some(gliff_sw::Decoder::new(dual, width, height)?);
                    stream = Some((width, height, chroma));
                }
                if !connected {
                    connected = true;
                    let _ = backend.events.send(SessionEvent::Connected {
                        width,
                        height,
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
                let _ = out.send(ClientMsg::FrameAck {
                    frame_id,
                    decoded_at_ms: now_ms(),
                });
                match picture {
                    Ok(Some(picture)) => show(backend, picture),
                    Ok(None) => {}
                    Err(error) => {
                        tracing::warn!(%error, "could not decode a frame");
                        let _ = out.send(ClientMsg::RequestKeyframe);
                    }
                }
                drain_at = tokio::time::Instant::now() + IDLE_DRAIN;
                stats.report();
            }
            ServerMsg::Ping { t } => {
                let _ = out.send(ClientMsg::Pong { t });
            }
            ServerMsg::Error { code, message, .. } => bail!("{message} (Gliff error {code})"),
            // Pointer and clipboard; any payload left unread is skipped by the reader.
            _ => {}
        }
    }
}

fn valid_size(width: u32, height: u32) -> bool {
    let side = |n: u32| n > 0 && n <= MAX_SIDE && n.is_multiple_of(2);
    side(width) && side(height)
}

fn show(backend: &SessionBackend, picture: gliff_sw::BgraFrame) {
    let (width, height) = (picture.width, picture.height);
    {
        let mut frame = backend.frame.lock().unwrap();
        if (frame.width, frame.height) != (width, height) {
            let generation = frame.generation;
            *frame = FrameBuffer::new(width, height);
            frame.generation = generation;
        }
        frame.data = picture.pixels;
        frame.mark_damaged(Rect {
            x: 0,
            y: 0,
            width,
            height,
        });
    }
    let _ = backend.frame_dirty.try_send(());
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(target: &str) -> GliffParams {
        GliffParams {
            target: target.into(),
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
