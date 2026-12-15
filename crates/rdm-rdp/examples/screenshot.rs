//! Headless spike: connect, wait for the desktop to paint, save a PNG.
//!
//! RDM_PASSWORD=... cargo run -p rdm-rdp --example screenshot -- <host> <port> <user> [out.png]

use std::time::Duration;

use rdm_session::{ConnectParams, SessionEvent};

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter("warn,rdm_rdp=debug")
        .init();
    let args: Vec<String> = std::env::args().collect();
    anyhow::ensure!(
        args.len() >= 4,
        "usage: screenshot <host> <port> <user> [out.png]"
    );
    let out = args
        .get(4)
        .cloned()
        .unwrap_or_else(|| "screenshot.png".to_owned());
    let params = ConnectParams {
        clipboard: false,
        host: args[1].clone(),
        port: args[2].parse()?,
        username: args[3].clone(),
        password: std::env::var("RDM_PASSWORD").unwrap_or_default(),
        domain: None,
        width: 1280,
        height: 800,
        scale_percent: 100,
    };

    let runtime = tokio::runtime::Runtime::new()?;
    let session = rdm_rdp::connect(runtime.handle(), params);

    let mut updates = 0u32;
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    let mut settle_until = None;
    loop {
        while let Ok(event) = session.events.try_recv() {
            match event {
                SessionEvent::CertificatePrompt { info, reply } => {
                    println!(
                        "untrusted certificate for {}: {}",
                        info.host, info.fingerprint
                    );
                    let _ = reply.send(true);
                }
                SessionEvent::Connected { width, height, .. } => {
                    println!("connected: {width}x{height}");
                    settle_until = Some(std::time::Instant::now() + Duration::from_secs(4));
                }
                SessionEvent::Failed { error, .. } => anyhow::bail!("failed: {error}"),
                SessionEvent::Disconnected { reason } => anyhow::bail!("disconnected: {reason}"),
                SessionEvent::Connecting => println!("connecting"),
                SessionEvent::RemoteClipboard { .. } | SessionEvent::RemotePointer(_) => {}
            }
        }
        while session.frame_dirty.try_recv().is_ok() {
            updates += 1;
        }
        let now = std::time::Instant::now();
        if settle_until.is_some_and(|t| now > t) || now > deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }

    let frame = session.frame.lock().unwrap();
    let mut rgba = frame.data.clone();
    for px in rgba.chunks_exact_mut(4) {
        px.swap(0, 2);
        px[3] = 255;
    }
    image::RgbaImage::from_raw(frame.width, frame.height, rgba)
        .expect("frame size matches")
        .save(&out)?;
    println!("{updates} frame notifications, saved {out}");
    session.disconnect();
    std::thread::sleep(Duration::from_millis(200));
    Ok(())
}
