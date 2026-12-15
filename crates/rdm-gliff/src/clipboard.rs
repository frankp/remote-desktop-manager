//! Shares clipboard text. Gliff announces a copy and sends its contents when asked; the app
//! wants the text itself, so remote text is fetched as soon as it is announced.

use std::time::{Duration, Instant};

use bytes::Bytes;
use gliff_proto::clipboard::{ClipboardItem, ClipboardMsg, TEXT_MIME, TEXT_MIMES, is_text_mime};
use gliff_transport::clipboard::{ChunkSink, Event, Outbound, ReadSource, Side, Transfers};
use rdm_session::SessionEvent;

/// Longest text taken from the remote computer.
const MAX_TEXT: u64 = 4 * 1024 * 1024;

/// The server announces what is already on the remote's clipboard when a session starts.
/// Within this time of connecting that is not a new copy, and must not replace what the
/// user has copied here.
const SETTLE: Duration = Duration::from_secs(2);

/// Set by password managers on what they copy.
const PASSWORD_HINT: &str = "x-kde-passwordManagerHint";

pub struct Clipboard {
    transfers: Transfers,
    events: flume::Sender<SessionEvent>,
    enabled: bool,
    started: Instant,
    /// This computer's text, and the number its offer went out under.
    local: Option<String>,
    serial: u32,
    /// The last remote offer seen. The server ignores an offer made before we saw its own.
    remote_serial: u32,
}

impl Clipboard {
    pub fn new(out: Outbound, events: flume::Sender<SessionEvent>, enabled: bool) -> Self {
        Self {
            transfers: Transfers::new(out, Side::Client),
            events,
            enabled,
            started: Instant::now(),
            local: None,
            serial: 0,
            remote_serial: 0,
        }
    }

    /// Offers this computer's text to the remote.
    pub fn copied_here(&mut self, text: String) {
        if self.enabled {
            self.local = Some(text);
            self.offer();
        }
    }

    fn offer(&mut self) {
        self.serial += 1;
        let offer = ClipboardMsg::Offer {
            serial: self.serial,
            seen_server: Some(self.remote_serial),
            mime_types: TEXT_MIMES.iter().map(|m| (*m).to_owned()).collect(),
            files: Vec::new(),
        };
        let transfers = self.transfers.clone();
        tokio::task::spawn_local(async move {
            let _ = transfers.send(offer).await;
        });
    }

    pub fn on_message(&mut self, message: ClipboardMsg, payload: Bytes) {
        match self.transfers.on_msg(message, payload) {
            Some(Event::Offer {
                serial,
                mime_types,
                files,
                ..
            }) => {
                self.remote_serial = serial;
                if !self.enabled {
                    return;
                }
                if self.started.elapsed() < SETTLE {
                    // Anything offered from here so far crossed with this, so offer it again.
                    if self.local.is_some() {
                        self.offer();
                    }
                    return;
                }
                let secret = mime_types.iter().any(|m| m == PASSWORD_HINT);
                if files.is_empty() && !secret && mime_types.iter().any(|m| is_text_mime(m)) {
                    self.fetch(serial);
                }
            }
            Some(Event::Request { id, serial, item }) => {
                let wants_text = matches!(&item, ClipboardItem::Mime(m) if is_text_mime(m));
                match &self.local {
                    Some(text) if wants_text && serial == self.serial => {
                        let text = std::io::Cursor::new(text.clone().into_bytes());
                        self.transfers.serve(id, ReadSource(text));
                    }
                    _ => self.transfers.refuse(id),
                }
            }
            None => {}
        }
    }

    fn fetch(&self, serial: u32) {
        let (transfers, events) = (self.transfers.clone(), self.events.clone());
        tokio::task::spawn_local(async move {
            let mut text = Vec::new();
            let item = ClipboardItem::Mime(TEXT_MIME.to_owned());
            let sink = Collect(&mut text);
            match transfers.fetch(item, serial, sink, Some(MAX_TEXT)).await {
                Ok(_) => {
                    let text = String::from_utf8_lossy(&text).into_owned();
                    let _ = events.send(SessionEvent::RemoteClipboard { text });
                }
                Err(error) => tracing::debug!(%error, "remote clipboard text was not fetched"),
            }
        });
    }
}

/// Gathers the fetched bytes where they can be read afterwards.
struct Collect<'a>(&'a mut Vec<u8>);

impl ChunkSink for Collect<'_> {
    async fn write(&mut self, chunk: Bytes) -> std::io::Result<()> {
        self.0.extend_from_slice(&chunk);
        Ok(())
    }

    async fn finish(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gliff_transport::clipboard::outbound_channel;
    use tokio::sync::mpsc::Receiver;

    type Sent = Receiver<(ClipboardMsg, Bytes)>;

    fn clipboard(enabled: bool) -> (Clipboard, Sent, flume::Receiver<SessionEvent>) {
        let (out, sent) = outbound_channel();
        let (events, received) = flume::unbounded();
        let mut clipboard = Clipboard::new(out, events, enabled);
        clipboard.started = Instant::now() - SETTLE;
        (clipboard, sent, received)
    }

    fn remote_offer(serial: u32, mime_types: &[&str]) -> ClipboardMsg {
        ClipboardMsg::Offer {
            serial,
            seen_server: None,
            mime_types: mime_types.iter().map(|m| (*m).to_owned()).collect(),
            files: Vec::new(),
        }
    }

    fn run(test: impl Future<Output = ()>) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        tokio::task::LocalSet::new().block_on(&runtime, test);
    }

    #[test]
    fn text_copied_on_the_remote_is_fetched() {
        run(async {
            let (mut clipboard, mut sent, received) = clipboard(true);
            clipboard.on_message(remote_offer(5, &[TEXT_MIME]), Bytes::new());
            let Some((ClipboardMsg::Request { id, serial: 5, .. }, _)) = sent.recv().await else {
                panic!("no request");
            };
            let text = Bytes::from("héllo");
            let data = ClipboardMsg::Data {
                id,
                offset: 0,
                data_len: text.len() as u32,
                done: true,
            };
            clipboard.on_message(data, text);
            let event = received.recv_async().await.unwrap();
            assert!(matches!(event, SessionEvent::RemoteClipboard { text } if text == "héllo"));
        });
    }

    #[test]
    fn text_copied_here_is_offered_and_served() {
        run(async {
            let (mut clipboard, mut sent, _received) = clipboard(true);
            clipboard.copied_here("from here".into());
            let Some((ClipboardMsg::Offer { serial, .. }, _)) = sent.recv().await else {
                panic!("no offer");
            };
            let request = ClipboardMsg::Request {
                id: 2,
                serial,
                item: ClipboardItem::Mime("text/plain".into()),
            };
            clipboard.on_message(request, Bytes::new());
            let Some((ClipboardMsg::Data { id: 2, .. }, text)) = sent.recv().await else {
                panic!("no data");
            };
            assert_eq!(text, "from here");
        });
    }

    #[test]
    fn what_was_already_on_the_remote_passwords_and_images_are_left_alone() {
        run(async {
            let (mut clipboard, mut sent, _received) = clipboard(true);
            clipboard.started = Instant::now();
            clipboard.on_message(remote_offer(1, &[TEXT_MIME]), Bytes::new());
            clipboard.started = Instant::now() - SETTLE;
            clipboard.on_message(remote_offer(2, &[TEXT_MIME, PASSWORD_HINT]), Bytes::new());
            clipboard.on_message(remote_offer(3, &["image/png"]), Bytes::new());
            tokio::task::yield_now().await;
            assert!(sent.try_recv().is_err());
        });
    }

    #[test]
    fn nothing_is_shared_when_turned_off() {
        run(async {
            let (mut clipboard, mut sent, _received) = clipboard(false);
            clipboard.copied_here("secret".into());
            clipboard.on_message(remote_offer(1, &[TEXT_MIME]), Bytes::new());
            tokio::task::yield_now().await;
            assert!(sent.try_recv().is_err());
        });
    }
}
