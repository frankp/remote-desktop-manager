//! Headless spike: connect to a Gliff host, watch for a while, save a PNG.
//! Prints frame rate, bandwidth and decode time once a second while the screen changes.
//!
//! cargo run --release -p rdm-gliff --example gliff_screenshot -- <[user@]host> [out.png]
//!     [--private] [--sharp] [--seconds N]

use std::time::{Duration, Instant};

use rdm_gliff::{GliffParams, Screen};
use rdm_session::SessionEvent;

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter("warn,rdm_gliff=debug")
        .init();
    let (mut names, mut private, mut sharp, mut seconds) = (Vec::new(), false, false, 5);
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--private" => private = true,
            "--sharp" => sharp = true,
            "--seconds" => seconds = args.next().unwrap_or_default().parse()?,
            _ => names.push(arg),
        }
    }
    anyhow::ensure!(
        !names.is_empty(),
        "usage: gliff_screenshot <[user@]host> [out.png] [--private] [--sharp] [--seconds N]"
    );
    let out = names.get(1).map_or("screenshot.png", String::as_str);

    let started = Instant::now();
    let session = rdm_gliff::connect(GliffParams {
        target: names[0].clone(),
        username: None,
        port: None,
        clipboard: false,
        screen: if private {
            Screen::Private
        } else {
            Screen::Mirror
        },
        sharp_colour: sharp,
        width: 1920,
        height: 1200,
        scale_percent: 100,
    });
    let mut pictures = 0u32;
    let mut until = None;
    while until.is_none_or(|t| Instant::now() < t) {
        while let Ok(event) = session.events.try_recv() {
            match event {
                SessionEvent::Connected { width, height, .. } => {
                    println!("connected: {width}x{height} after {:?}", started.elapsed());
                    until = Some(Instant::now() + Duration::from_secs(seconds));
                }
                SessionEvent::Failed { error, .. } => anyhow::bail!("failed: {error}"),
                SessionEvent::Disconnected { reason } => anyhow::bail!("disconnected: {reason}"),
                _ => {}
            }
        }
        while session.frame_dirty.try_recv().is_ok() {
            if pictures == 0 {
                println!("first picture after {:?}", started.elapsed());
            }
            pictures += 1;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    session.disconnect();
    // Wait for the goodbye, so the remote cleans up a private screen.
    let _ = session.events.recv_timeout(Duration::from_secs(2));

    anyhow::ensure!(pictures > 0, "connected, but no picture arrived");
    let frame = session.frame.lock().unwrap();
    let mut rgba = frame.data.clone();
    for px in rgba.chunks_exact_mut(4) {
        px.swap(0, 2);
        px[3] = 255;
    }
    image::RgbaImage::from_raw(frame.width, frame.height, rgba)
        .expect("frame size matches")
        .save(out)?;
    println!("{pictures} pictures, saved {out}");
    Ok(())
}
