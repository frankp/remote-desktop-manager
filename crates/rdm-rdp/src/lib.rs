//! RDP backend for `rdm-session`, built on IronRDP.

mod clipboard;

use std::sync::Arc;

use anyhow::{Context as _, Result, bail};
use ironrdp_connector::connection_activation::ConnectionActivationState;
use ironrdp_connector::{
    ClientConnector, Config, ConnectionOutcome, Credentials, DesktopSize, ServerName,
};
use ironrdp_core::WriteBuf;
use ironrdp_displaycontrol::client::DisplayControlClient;
use ironrdp_dvc::DrdynvcClient;
use ironrdp_graphics::image_processing::PixelFormat;
use ironrdp_input::{
    Database, MouseButton as RdpButton, MousePosition, Operation, Scancode, WheelRotations,
};
use ironrdp_pdu::gcc::{ConnectionType, KeyboardType};
use ironrdp_pdu::geometry::InclusiveRectangle;
use ironrdp_pdu::rdp::capability_sets::{MajorPlatformType, RailSupportLevel};
use ironrdp_pdu::rdp::client_info::{PerformanceFlags, TimezoneInfo};
use ironrdp_session::image::DecodedImage;
use ironrdp_session::{ActiveStageBuilder, ActiveStageOutput};
use ironrdp_tokio::reqwest::ReqwestNetworkClient;
use ironrdp_tokio::{FramedWrite as _, TokioFramed};
use rdm_session::{
    CertificateInfo, ConnectParams, InputEvent, MouseButton, SessionBackend, SessionCommand,
    SessionEvent, SessionHandle, session_pair,
};
use sha2::{Digest as _, Sha256};
use tokio::net::TcpStream;

/// Starts an RDP session on `runtime` and returns the UI's handle to it.
pub fn connect(runtime: &tokio::runtime::Handle, params: ConnectParams) -> SessionHandle {
    // rustls needs one process-wide crypto provider; ignore "already installed".
    // ring is what IronRDP's HTTP client is built against, so use it everywhere.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let (handle, backend) = session_pair(u32::from(params.width), u32::from(params.height));
    runtime.spawn(async move {
        let events = backend.events.clone();
        let _ = events.send(SessionEvent::Connecting);
        match run(params, backend).await {
            Ok(reason) => {
                let _ = events.send(SessionEvent::Disconnected { reason });
            }
            Err(error) => {
                let lost = is_network_failure(&error);
                tracing::error!(?error, lost, "RDP session failed");
                let _ = events.send(SessionEvent::Failed {
                    error: describe_failure(&format!("{error:#}")),
                    lost,
                });
            }
        }
    });
    handle
}

/// Whether the failure was the network rather than the server saying no, so that trying
/// again later may work.
pub fn is_network_failure(error: &anyhow::Error) -> bool {
    use std::io::ErrorKind::*;
    error.chain().any(|cause| {
        cause.downcast_ref::<std::io::Error>().is_some_and(|io| {
            matches!(
                io.kind(),
                ConnectionReset
                    | ConnectionAborted
                    | ConnectionRefused
                    | NotConnected
                    | BrokenPipe
                    | TimedOut
                    | UnexpectedEof
                    | HostUnreachable
                    | NetworkUnreachable
                    | NetworkDown
                    | AddrNotAvailable
            )
        })
    }) || format!("{error}").starts_with("could not reach")
}

/// Turns the common Windows sign-in status codes into something a person can act on.
/// Anything unrecognised is returned unchanged so no detail is lost.
pub fn describe_failure(technical: &str) -> String {
    let known = [
        (
            "STATUS_LOGON_FAILURE",
            "The server rejected the user name or password. For a domain account, enter the user name as \
             DOMAIN\\user or user@domain. Accounts that only allow Kerberos sign-in are not supported yet.",
        ),
        (
            "STATUS_ACCOUNT_LOCKED_OUT",
            "This account is locked out. Wait, or ask an administrator to unlock it.",
        ),
        ("STATUS_ACCOUNT_DISABLED", "This account is disabled."),
        (
            "STATUS_PASSWORD_EXPIRED",
            "The password for this account has expired and must be changed first.",
        ),
        (
            "STATUS_PASSWORD_MUST_CHANGE",
            "The password for this account must be changed before signing in.",
        ),
        (
            "STATUS_ACCOUNT_RESTRICTION",
            "The server's policy does not allow this account to sign in this way.",
        ),
        (
            "STATUS_LOGON_TYPE_NOT_GRANTED",
            "This account is not allowed to sign in through Remote Desktop.",
        ),
    ];
    match known.iter().find(|(code, _)| technical.contains(code)) {
        Some((code, message)) => format!("{message} ({code})"),
        None => technical.to_owned(),
    }
}

fn build_config(params: &ConnectParams) -> Config {
    Config {
        desktop_size: DesktopSize {
            width: params.width,
            height: params.height,
        },
        monitor_layout: None,
        // Windows only honours a desktop scale together with a device scale of 100, 140 or 180.
        desktop_scale_factor: if params.scale_percent > 100 {
            params.scale_percent.clamp(100, 500)
        } else {
            0
        },
        desktop_physical_size: None,
        desktop_orientation: None,
        device_scale_factor: match params.scale_percent {
            0..=100 => None,
            101..=159 => Some(140),
            _ => Some(180),
        },
        monitor_extended_layout: None,
        relative_mouse_input: false,
        enable_tls: true,
        enable_credssp: true,
        enable_standard_rdp_security: false,
        credentials: Credentials::UsernamePassword {
            username: params.username.clone(),
            password: params.password.clone(),
        },
        domain: params.domain.clone(),
        client_build: 0,
        client_name: "rdm".to_owned(),
        keyboard_type: KeyboardType::IBM_ENHANCED,
        keyboard_subtype: 0,
        keyboard_functional_keys_count: 12,
        keyboard_layout: 0,
        connection_type: ConnectionType::Lan,
        ime_file_name: String::new(),
        bitmap: None,
        dig_product_id: String::new(),
        client_dir: "C:\\Windows\\System32\\mstscax.dll".to_owned(),
        alternate_shell: String::new(),
        work_dir: String::new(),
        remote_application_mode: false,
        rail_support_level: RailSupportLevel::empty(),
        platform: if cfg!(target_os = "macos") {
            MajorPlatformType::MACINTOSH
        } else if cfg!(target_os = "windows") {
            MajorPlatformType::WINDOWS
        } else {
            MajorPlatformType::UNIX
        },
        hardware_id: None,
        request_data: None,
        autologon: true,
        enable_audio_playback: false,
        enable_audio_capture: false,
        performance_flags: PerformanceFlags::default(),
        license_cache: None,
        timezone_info: TimezoneInfo::default(),
        compression_type: None,
        enable_server_pointer: true,
        pointer_software_rendering: true,
        multitransport_flags: None,
        support_dyn_vc_gfx_protocol: false,
    }
}

pub fn fingerprint(der: &[u8]) -> String {
    Sha256::digest(der)
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(":")
}

/// Longest wait for one step of connecting. The TLS step has none: it may be waiting for
/// the user to decide about a certificate.
const STEP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

/// Runs a step, turning a server that never answers into a timed-out I/O error, which
/// counts as a network failure.
async fn within<T, E>(
    limit: std::time::Duration,
    step: impl std::future::Future<Output = Result<T, E>>,
) -> Result<T>
where
    E: Into<anyhow::Error>,
{
    match tokio::time::timeout(limit, step).await {
        Ok(result) => result.map_err(Into::into),
        Err(_) => Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "the server did not answer in time",
        )
        .into()),
    }
}

/// Which TLS library one connection attempt uses, and how it checks the certificate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TlsMode {
    /// rustls: modern ciphers only. Certificates the OS does not trust go to the prompt.
    Modern,
    /// The OS TLS library, which still offers the older ciphers some servers need (Windows
    /// Server 2012 R2 and earlier), with the OS's usual certificate checks.
    OlderChecked,
    /// The OS TLS library accepting any certificate, so that a remembered fingerprint or the
    /// prompt decides, as with rustls.
    OlderPrompt,
}

/// The server hung up or refused during a modern TLS handshake: it may only offer older ciphers.
#[derive(Debug)]
struct ModernTlsRefused;

impl std::fmt::Display for ModernTlsRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the server refused modern encryption")
    }
}

/// The OS TLS handshake failed.
#[derive(Debug)]
struct TlsStepFailed;

impl std::fmt::Display for TlsStepFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the TLS handshake failed")
    }
}

/// Whether a rustls handshake failed in the way a server with only older ciphers fails: it
/// resets the connection, or answers with a handshake or version alert.
fn refused_modern_tls(error: &std::io::Error) -> bool {
    use std::io::ErrorKind::*;
    if matches!(
        error.kind(),
        ConnectionReset | ConnectionAborted | UnexpectedEof
    ) {
        return true;
    }
    use rustls::AlertDescription::*;
    match error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<rustls::Error>())
    {
        Some(rustls::Error::AlertReceived(
            HandshakeFailure | InsufficientSecurity | ProtocolVersion,
        )) => true,
        Some(rustls::Error::PeerIncompatible(_)) => true,
        _ => false,
    }
}

/// TCP wrapped in either TLS library. A concrete type rather than a boxed trait object,
/// which the compiler cannot prove `Send` across the session loop's awaits.
enum TlsConnection {
    Modern(ironrdp_tls::TlsStream<TcpStream>),
    Older(tokio_native_tls::TlsStream<TcpStream>),
}

impl tokio::io::AsyncRead for TlsConnection {
    fn poll_read(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        match self.get_mut() {
            TlsConnection::Modern(stream) => std::pin::Pin::new(stream).poll_read(cx, buf),
            TlsConnection::Older(stream) => std::pin::Pin::new(stream).poll_read(cx, buf),
        }
    }
}

impl tokio::io::AsyncWrite for TlsConnection {
    fn poll_write(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        match self.get_mut() {
            TlsConnection::Modern(stream) => std::pin::Pin::new(stream).poll_write(cx, buf),
            TlsConnection::Older(stream) => std::pin::Pin::new(stream).poll_write(cx, buf),
        }
    }

    fn poll_flush(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        match self.get_mut() {
            TlsConnection::Modern(stream) => std::pin::Pin::new(stream).poll_flush(cx),
            TlsConnection::Older(stream) => std::pin::Pin::new(stream).poll_flush(cx),
        }
    }

    fn poll_shutdown(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        match self.get_mut() {
            TlsConnection::Modern(stream) => std::pin::Pin::new(stream).poll_shutdown(cx),
            TlsConnection::Older(stream) => std::pin::Pin::new(stream).poll_shutdown(cx),
        }
    }
}

/// A connection that has finished negotiation and encryption, ready to sign in.
struct Established {
    framed: TokioFramed<TlsConnection>,
    connector: ClientConnector,
    upgraded: ironrdp_tokio::Upgraded,
    server_public_key: Vec<u8>,
    clipboard: Option<clipboard::Clipboard>,
    /// Whether the OS TLS library was needed for the server's older ciphers.
    older_tls: bool,
}

/// TLS through the OS library (Security framework, SChannel or OpenSSL). With
/// `any_certificate`, every certificate is accepted here and the caller decides.
async fn native_tls_upgrade(
    stream: TcpStream,
    host: &str,
    any_certificate: bool,
) -> std::io::Result<(
    tokio_native_tls::TlsStream<TcpStream>,
    x509_cert::Certificate,
)> {
    use tokio::io::AsyncWriteExt as _;
    use x509_cert::der::Decode as _;
    let mut builder = tokio_native_tls::native_tls::TlsConnector::builder();
    if any_certificate {
        builder.danger_accept_invalid_certs(true);
        builder.danger_accept_invalid_hostnames(true);
        builder.use_sni(false);
    }
    let connector = builder
        .build()
        .map(tokio_native_tls::TlsConnector::from)
        .map_err(std::io::Error::other)?;
    let mut tls = connector
        .connect(host, stream)
        .await
        .map_err(std::io::Error::other)?;
    tls.flush().await?;
    let der = tls
        .get_ref()
        .peer_certificate()
        .map_err(std::io::Error::other)?
        .ok_or_else(|| std::io::Error::other("the server sent no certificate"))?
        .to_der()
        .map_err(std::io::Error::other)?;
    let certificate = x509_cert::Certificate::from_der(&der).map_err(std::io::Error::other)?;
    Ok((tls, certificate))
}

/// Connects with modern TLS, falling back to the OS TLS library for servers that only offer
/// older ciphers.
async fn establish_with_fallback(
    params: ConnectParams,
    events: flume::Sender<SessionEvent>,
) -> Result<Established> {
    let modern = establish(params.clone(), events.clone(), TlsMode::Modern).await;
    let refused =
        matches!(&modern, Err(error) if error.downcast_ref::<ModernTlsRefused>().is_some());
    if !refused {
        return modern;
    }
    drop(modern);
    tracing::info!("the server refused modern TLS; trying the OS TLS library");
    let checked = establish(params.clone(), events.clone(), TlsMode::OlderChecked).await;
    // The OS rejected the certificate (or its name): ask, as for any other server.
    let tls_failed =
        matches!(&checked, Err(error) if error.downcast_ref::<TlsStepFailed>().is_some());
    if !tls_failed {
        return checked;
    }
    drop(checked);
    establish(params, events, TlsMode::OlderPrompt).await
}

/// Connects, negotiates and sets up encryption in the given TLS mode.
async fn establish(
    params: ConnectParams,
    events: flume::Sender<SessionEvent>,
    mode: TlsMode,
) -> Result<Established> {
    let params = &params;
    let tcp = within(
        STEP_TIMEOUT,
        TcpStream::connect((params.host.as_str(), params.port)),
    )
    .await
    .with_context(|| format!("could not reach {}:{}", params.host, params.port))?;
    tcp.set_nodelay(true)?;
    // Notice a network that disappeared silently (Wi-Fi gone, laptop asleep) within about
    // half a minute; an idle RDP session otherwise sends nothing that could fail.
    let keepalive = socket2::TcpKeepalive::new()
        .with_time(std::time::Duration::from_secs(10))
        .with_interval(std::time::Duration::from_secs(5))
        .with_retries(3);
    socket2::SockRef::from(&tcp)
        .set_tcp_keepalive(&keepalive)
        .context("could not enable keepalive")?;
    let client_addr = tcp.local_addr()?;

    let mut framed = TokioFramed::new(tcp);
    // The display control channel lets the desktop follow the window size.
    let dynamic_channels =
        DrdynvcClient::new().with_dynamic_channel(DisplayControlClient::new(|_| Ok(Vec::new())));
    let mut connector = ClientConnector::new(build_config(&params), client_addr)
        .with_static_channel(dynamic_channels);
    let clipboard = if params.clipboard {
        let (channel, clipboard) = clipboard::channel();
        connector.attach_static_channel(channel);
        Some(clipboard)
    } else {
        None
    };
    let should_upgrade = within(
        STEP_TIMEOUT,
        ironrdp_tokio::connect_begin(&mut framed, &mut connector),
    )
    .await
    .context("RDP negotiation failed")?;

    // The callback only runs when the OS trust store rejects the certificate.
    let prompt_events = events.clone();
    let prompt_host = params.host.clone();
    let on_untrusted: ironrdp_tls::CertificateValidationCallback =
        Arc::new(move |der, _server_name, _endpoint| {
            let (reply_tx, reply_rx) = flume::bounded(1);
            let info = CertificateInfo {
                host: prompt_host.clone(),
                fingerprint: fingerprint(der),
                der: der.to_vec(),
            };
            if prompt_events
                .send(SessionEvent::CertificatePrompt {
                    info,
                    reply: reply_tx,
                })
                .is_err()
            {
                return false;
            }
            reply_rx.recv().unwrap_or(false)
        });
    let stream = framed.into_inner_no_leftover();
    let (tls, certificate): (TlsConnection, x509_cert::Certificate) = match mode {
        TlsMode::Modern => {
            let (tls, certificate) = ironrdp_tls::upgrade_with_certificate_validation_callback(
                stream,
                &params.host,
                on_untrusted,
            )
            .await
            .map_err(|error| {
                if refused_modern_tls(&error) {
                    anyhow::Error::new(error).context(ModernTlsRefused)
                } else {
                    anyhow::Error::new(error)
                        .context("could not set up encryption, or the certificate was not trusted")
                }
            })?;
            (TlsConnection::Modern(tls), certificate)
        }
        TlsMode::OlderChecked | TlsMode::OlderPrompt => {
            let any_certificate = mode == TlsMode::OlderPrompt;
            let (tls, certificate) = native_tls_upgrade(stream, &params.host, any_certificate)
                .await
                .map_err(|error| {
                    anyhow::Error::new(error).context(TlsStepFailed).context(
                        "the server closed the connection while setting up encryption, even with \
                         older encryption allowed",
                    )
                })?;
            if any_certificate {
                use x509_cert::der::Encode as _;
                let der = certificate
                    .to_der()
                    .context("unreadable server certificate")?;
                let host = params.host.clone();
                let accepted = tokio::task::spawn_blocking(move || on_untrusted(&der, &host, ""))
                    .await
                    .unwrap_or(false);
                if !accepted {
                    bail!("the certificate was not trusted");
                }
            }
            (TlsConnection::Older(tls), certificate)
        }
    };
    let upgraded = ironrdp_tokio::mark_as_upgraded(should_upgrade, &mut connector);
    let server_public_key = ironrdp_tls::extract_tls_server_public_key(&certificate)
        .context("server certificate has no public key")?
        .to_vec();
    Ok(Established {
        framed: TokioFramed::new(tls),
        connector,
        upgraded,
        server_public_key,
        clipboard,
        older_tls: mode != TlsMode::Modern,
    })
}

async fn run(params: ConnectParams, backend: SessionBackend) -> Result<String> {
    let SessionBackend {
        events,
        frame_dirty,
        frame,
        commands,
    } = backend;

    let Established {
        mut framed,
        connector,
        upgraded,
        server_public_key,
        mut clipboard,
        older_tls,
    } = establish_with_fallback(params.clone(), events.clone()).await?;
    let mut network_client = ReqwestNetworkClient::new();
    let outcome = within(
        STEP_TIMEOUT * 2,
        ironrdp_tokio::connect_finalize(
            upgraded,
            connector,
            &mut framed,
            &mut network_client,
            ServerName::new(params.host.clone()),
            server_public_key,
            None,
        ),
    )
    .await
    .context("sign-in failed")?;
    let result = match outcome {
        ConnectionOutcome::Connected(result) => result,
        ConnectionOutcome::Redirected(_) => {
            bail!("the server redirected the connection, which is not supported yet")
        }
    };

    let mut width = result.desktop_size.width;
    let mut height = result.desktop_size.height;
    let activation_factory = result.activation_factory;
    let (io_channel_id, user_channel_id) = (result.io_channel_id, result.user_channel_id);
    {
        let mut shared = frame.lock().unwrap();
        *shared = rdm_session::FrameBuffer::new(u32::from(width), u32::from(height));
    }
    let _ = events.send(SessionEvent::Connected {
        width: u32::from(width),
        height: u32::from(height),
        older_tls,
    });

    let mut image = DecodedImage::new(PixelFormat::BgrA32, width, height);
    let mut stage = ActiveStageBuilder {
        static_channels: result.static_channels,
        user_channel_id: result.user_channel_id,
        io_channel_id: result.io_channel_id,
        message_channel_id: result.message_channel_id,
        share_id: result.share_id,
        compression_type: result.compression_type,
        enable_server_pointer: result.enable_server_pointer,
        pointer_software_rendering: result.pointer_software_rendering,
    }
    .build();

    let mut input = Database::new();

    loop {
        let outputs = tokio::select! {
            pdu = framed.read_pdu() => {
                let (action, payload) = pdu.context("connection lost")?;
                stage.process(&mut image, action, &payload, None).context("protocol error")?
            }
            command = commands.recv_async() => match command {
                Ok(SessionCommand::Input(event)) => {
                    let events = input.apply(std::iter::once(to_operation(event)));
                    stage.process_fastpath_input(&mut image, &events).context("could not send input")?
                }
                Ok(SessionCommand::Resize { width, height, scale_percent }) => {
                    // `None` means the server has no display control channel; then the size stays.
                    match stage.encode_resize(u32::from(width), u32::from(height), Some(scale_percent.clamp(100, 500)), None) {
                        Some(frame) => vec![ActiveStageOutput::ResponseFrame(frame.context("could not request a resize")?)],
                        None => Vec::new(),
                    }
                }
                Ok(SessionCommand::LocalClipboard(text)) => match clipboard.as_mut().map(|c| c.set_local_text(&mut stage, text)) {
                    Some(Ok(Some(bytes))) => vec![ActiveStageOutput::ResponseFrame(bytes)],
                    Some(Err(error)) => {
                        tracing::warn!(?error, "clipboard");
                        Vec::new()
                    }
                    _ => Vec::new(),
                },
                Ok(SessionCommand::ReleaseInput) => {
                    let events = input.release_all();
                    stage.process_fastpath_input(&mut image, &events).context("could not send input")?
                }
                Ok(SessionCommand::Disconnect) | Err(_) => {
                    for output in stage.graceful_shutdown().unwrap_or_default() {
                        if let ActiveStageOutput::ResponseFrame(bytes) = output {
                            let _ = framed.write_all(&bytes).await;
                        }
                    }
                    return Ok("Disconnected".to_owned());
                }
            },
        };

        let mut dirty = false;
        for output in outputs {
            match output {
                ActiveStageOutput::ResponseFrame(bytes) => {
                    framed.write_all(&bytes).await.context("connection lost")?
                }
                ActiveStageOutput::GraphicsUpdate(rect) => {
                    copy_rect(&image, &rect, &frame);
                    dirty = true;
                }
                ActiveStageOutput::Terminate(reason) => return Ok(reason.description()),
                ActiveStageOutput::DeactivateAll => {
                    // The server is changing the desktop (usually a resize we asked for):
                    // run the capability exchange again, then continue with the new size.
                    let mut sequence = activation_factory.create();
                    let mut buffer = WriteBuf::new();
                    let (new_size, share_id, chunk_size, server_pointer, software_pointer) = loop {
                        ironrdp_tokio::single_sequence_step(
                            &mut framed,
                            &mut sequence,
                            &mut buffer,
                        )
                        .await
                        .context("the session could not be re-activated")?;
                        if let ConnectionActivationState::Finalized {
                            desktop_size,
                            share_id,
                            static_channel_chunk_size,
                            enable_server_pointer,
                            pointer_software_rendering,
                            ..
                        } = sequence.connection_activation_state()
                        {
                            break (
                                desktop_size,
                                share_id,
                                static_channel_chunk_size,
                                enable_server_pointer,
                                pointer_software_rendering,
                            );
                        }
                    };
                    stage.reactivate(
                        io_channel_id,
                        user_channel_id,
                        share_id,
                        server_pointer,
                        software_pointer,
                        chunk_size,
                    );
                    width = new_size.width;
                    height = new_size.height;
                    image = DecodedImage::new(PixelFormat::BgrA32, width, height);
                    *frame.lock().unwrap() =
                        rdm_session::FrameBuffer::new(u32::from(width), u32::from(height));
                    let _ = events.send(SessionEvent::Connected {
                        width: u32::from(width),
                        height: u32::from(height),
                        older_tls,
                    });
                    dirty = true;
                    // Outputs after this one belonged to the old activation.
                    break;
                }
                _ => {}
            }
        }
        // A clipboard problem should not end the session, so it is only logged.
        if let Some(clipboard) = clipboard.as_mut() {
            for happened in clipboard.drain() {
                match clipboard.handle(&mut stage, happened) {
                    Ok((bytes, text)) => {
                        if let Some(bytes) = bytes {
                            framed.write_all(&bytes).await.context("connection lost")?;
                        }
                        if let Some(text) = text {
                            let _ = events.send(SessionEvent::RemoteClipboard { text });
                        }
                    }
                    Err(error) => tracing::warn!(?error, "clipboard"),
                }
            }
        }
        if dirty {
            let _ = frame_dirty.try_send(());
        }
    }
}

fn to_operation(event: InputEvent) -> Operation {
    match event {
        InputEvent::MouseMove { x, y } => Operation::MouseMove(MousePosition { x, y }),
        InputEvent::MouseButton { button, pressed } => {
            let button = match button {
                MouseButton::Left => RdpButton::Left,
                MouseButton::Middle => RdpButton::Middle,
                MouseButton::Right => RdpButton::Right,
            };
            if pressed {
                Operation::MouseButtonPressed(button)
            } else {
                Operation::MouseButtonReleased(button)
            }
        }
        InputEvent::Wheel { vertical, delta } => Operation::WheelRotations(WheelRotations {
            is_vertical: vertical,
            rotation_units: delta,
        }),
        InputEvent::Key { scancode, pressed } => {
            let scancode = Scancode::from_u16(scancode);
            if pressed {
                Operation::KeyPressed(scancode)
            } else {
                Operation::KeyReleased(scancode)
            }
        }
        InputEvent::Unicode { ch, pressed } => {
            if pressed {
                Operation::UnicodeKeyPressed(ch)
            } else {
                Operation::UnicodeKeyReleased(ch)
            }
        }
    }
}

/// Copies one damaged rectangle from the decoder's image into the shared frame.
fn copy_rect(image: &DecodedImage, rect: &InclusiveRectangle, frame: &rdm_session::SharedFrame) {
    let stride = image.stride();
    let src = image.data();
    let mut shared = frame.lock().unwrap();
    let width = shared.width as usize;
    let height = shared.height as usize;
    let left = usize::from(rect.left).min(width);
    let right = (usize::from(rect.right) + 1).min(width);
    let top = usize::from(rect.top).min(height);
    let bottom = (usize::from(rect.bottom) + 1).min(height);
    if left >= right || top >= bottom {
        return;
    }
    for y in top..bottom {
        let from = y * stride + left * 4;
        let to = y * width * 4 + left * 4;
        let len = (right - left) * 4;
        shared.data[to..to + len].copy_from_slice(&src[from..from + len]);
    }
    shared.mark_damaged(rdm_session::Rect {
        x: left as u32,
        y: top as u32,
        width: (right - left) as u32,
        height: (bottom - top) as u32,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn network_failures_are_told_apart_from_refusals() {
        let reset = anyhow::Error::from(std::io::Error::from(std::io::ErrorKind::ConnectionReset))
            .context("connection lost");
        assert!(is_network_failure(&reset));
        let unreachable = anyhow::anyhow!("no route").context("could not reach host:3389");
        assert!(is_network_failure(&unreachable));
        // A rejected certificate surfaces as an I/O error too, but trying again will not help.
        let certificate = anyhow::Error::from(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "bad certificate",
        ));
        assert!(!is_network_failure(&certificate));
        assert!(!is_network_failure(
            &anyhow::anyhow!("STATUS_LOGON_FAILURE").context("sign-in failed")
        ));
    }

    #[test]
    fn logon_failure_is_explained_and_keeps_its_code() {
        let text = describe_failure(
            "sign-in failed: [CredSSP] status is STATUS_LOGON_FAILURE [0xc000006d]",
        );
        assert!(text.starts_with("The server rejected the user name or password."));
        assert!(text.contains("DOMAIN\\user"));
        assert!(text.ends_with("(STATUS_LOGON_FAILURE)"));
    }

    #[test]
    fn unknown_failures_pass_through_unchanged() {
        assert_eq!(
            describe_failure("could not reach host:3389"),
            "could not reach host:3389"
        );
    }

    #[test]
    fn fingerprint_is_colon_separated_upper_hex() {
        let text = fingerprint(b"abc");
        assert!(text.starts_with("BA:78:16:BF"));
        assert_eq!(text.len(), 32 * 3 - 1);
    }
}
