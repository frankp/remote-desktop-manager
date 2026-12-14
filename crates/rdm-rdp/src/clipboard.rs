//! Clipboard text over the RDP clipboard channel (MS-RDPECLIP).
//!
//! IronRDP calls the backend from inside `ActiveStage::process`, where the channel itself
//! cannot be used, so the backend only queues what happened. The session loop drains the
//! queue with [`Clipboard::drain`] and answers through the channel.

use std::sync::mpsc;

use anyhow::{Context as _, Result};
use ironrdp_cliprdr::backend::CliprdrBackend;
use ironrdp_cliprdr::pdu::{
    ClipboardFormat, ClipboardFormatId, ClipboardGeneralCapabilityFlags, FileContentsRequest,
    FileContentsResponse, FormatDataRequest, FormatDataResponse, LockDataId,
    OwnedFormatDataResponse,
};
use ironrdp_cliprdr::{CliprdrClient, CliprdrSvcMessages};
use ironrdp_session::ActiveStage;

/// What the channel reported, for the session loop to act on.
#[derive(Debug, PartialEq)]
pub(crate) enum Happened {
    /// The channel wants to know what is on this computer's clipboard.
    FormatListWanted,
    /// The channel finished starting up.
    Ready,
    /// Something was copied on the remote computer; `true` when it includes text.
    RemoteCopied(bool),
    /// The remote computer is pasting and wants our clipboard in this format.
    DataWanted(ClipboardFormatId),
    /// The text we asked for after a remote copy; `None` when it could not be read.
    RemoteText(Option<String>),
}

#[derive(Debug)]
pub(crate) struct Backend {
    happened: mpsc::Sender<Happened>,
}

ironrdp_core::impl_as_any!(Backend);

impl CliprdrBackend for Backend {
    fn temporary_directory(&self) -> &str {
        // Only used for file transfers, which are not offered.
        ".cliprdr"
    }

    fn client_capabilities(&self) -> ClipboardGeneralCapabilityFlags {
        ClipboardGeneralCapabilityFlags::empty()
    }

    fn on_ready(&mut self) {
        let _ = self.happened.send(Happened::Ready);
    }

    fn on_request_format_list(&mut self) {
        let _ = self.happened.send(Happened::FormatListWanted);
    }

    fn on_process_negotiated_capabilities(
        &mut self,
        _capabilities: ClipboardGeneralCapabilityFlags,
    ) {
    }

    fn on_remote_copy(&mut self, available_formats: &[ClipboardFormat]) {
        let has_text = available_formats
            .iter()
            .any(|format| format.id == ClipboardFormatId::CF_UNICODETEXT);
        let _ = self.happened.send(Happened::RemoteCopied(has_text));
    }

    fn on_format_data_request(&mut self, request: FormatDataRequest) {
        let _ = self.happened.send(Happened::DataWanted(request.format));
    }

    fn on_format_data_response(&mut self, response: FormatDataResponse<'_>) {
        let text = (!response.is_error()).then(|| decode_text(response.data()));
        let _ = self.happened.send(Happened::RemoteText(text));
    }

    fn on_file_contents_request(&mut self, _request: FileContentsRequest) {}

    fn on_file_contents_response(&mut self, _response: FileContentsResponse<'_>) {}

    fn on_lock(&mut self, _data_id: LockDataId) {}

    fn on_unlock(&mut self, _data_id: LockDataId) {}
}

/// The session loop's side: the text this computer offers and the queue from [`Backend`].
pub(crate) struct Clipboard {
    happened: mpsc::Receiver<Happened>,
    /// Text on this computer's clipboard, offered to the remote computer.
    local_text: Option<String>,
}

/// Creates the channel processor to register with the connector, and its session-loop side.
pub(crate) fn channel() -> (CliprdrClient, Clipboard) {
    let (sender, receiver) = mpsc::channel();
    let processor = CliprdrClient::new(Box::new(Backend { happened: sender }));
    (
        processor,
        Clipboard {
            happened: receiver,
            local_text: None,
        },
    )
}

impl Clipboard {
    /// Takes everything the backend queued since the last call.
    pub(crate) fn drain(&self) -> Vec<Happened> {
        self.happened.try_iter().collect()
    }

    /// Remembers new local text; returns the format list to send when the channel is up.
    pub(crate) fn set_local_text(
        &mut self,
        stage: &mut ActiveStage,
        text: String,
    ) -> Result<Option<Vec<u8>>> {
        self.local_text = Some(text);
        let Some(channel) = stage.get_svc_processor_mut::<CliprdrClient>() else {
            return Ok(None);
        };
        if !channel.is_ready() {
            // The list goes out when the channel asks for it during start-up.
            return Ok(None);
        }
        let messages = channel
            .initiate_copy(&self.formats())
            .context("could not offer the clipboard")?;
        encode(stage, messages).map(Some)
    }

    /// Answers one queued event. Returns bytes to send to the server, and text copied on the
    /// remote computer for the local clipboard.
    pub(crate) fn handle(
        &mut self,
        stage: &mut ActiveStage,
        happened: Happened,
    ) -> Result<(Option<Vec<u8>>, Option<String>)> {
        let formats = self.formats();
        let response = match &happened {
            Happened::DataWanted(format) => match (
                &self.local_text,
                *format == ClipboardFormatId::CF_UNICODETEXT,
            ) {
                (Some(text), true) => OwnedFormatDataResponse::new_data(encode_text(text)),
                _ => OwnedFormatDataResponse::new_error(),
            },
            _ => OwnedFormatDataResponse::new_error(),
        };
        let Some(channel) = stage.get_svc_processor_mut::<CliprdrClient>() else {
            return Ok((None, None));
        };
        let messages = match happened {
            Happened::FormatListWanted => channel
                .initiate_copy(&formats)
                .context("could not offer the clipboard")?,
            // Local text that arrived during start-up has not been offered yet.
            Happened::Ready if !formats.is_empty() => channel
                .initiate_copy(&formats)
                .context("could not offer the clipboard")?,
            Happened::Ready => return Ok((None, None)),
            Happened::RemoteCopied(true) => {
                // Fetch at once, so the text is ready on this computer's clipboard to paste anywhere.
                channel
                    .initiate_paste(ClipboardFormatId::CF_UNICODETEXT)
                    .context("could not read the remote clipboard")?
            }
            Happened::RemoteCopied(false) => return Ok((None, None)),
            Happened::DataWanted(_) => channel
                .submit_format_data(response)
                .context("could not send the clipboard")?,
            Happened::RemoteText(text) => return Ok((None, text)),
        };
        Ok((Some(encode(stage, messages)?), None))
    }

    fn formats(&self) -> Vec<ClipboardFormat> {
        match &self.local_text {
            Some(_) => vec![ClipboardFormat::new(ClipboardFormatId::CF_UNICODETEXT)],
            None => Vec::new(),
        }
    }
}

fn encode(
    stage: &ActiveStage,
    messages: CliprdrSvcMessages<ironrdp_cliprdr::Client>,
) -> Result<Vec<u8>> {
    stage
        .process_svc_processor_messages(messages)
        .context("could not encode clipboard data")
}

/// Text for Windows: UTF-16LE with CRLF line ends and a terminating NUL.
pub(crate) fn encode_text(text: &str) -> Vec<u8> {
    let normalized = text.replace("\r\n", "\n").replace('\n', "\r\n");
    normalized
        .encode_utf16()
        .chain(std::iter::once(0))
        .flat_map(u16::to_le_bytes)
        .collect()
}

/// Text from Windows: UTF-16LE up to the first NUL, with LF line ends.
pub(crate) fn decode_text(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .take_while(|&unit| unit != 0)
        .collect();
    String::from_utf16_lossy(&units).replace("\r\n", "\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_round_trips_with_windows_line_ends_and_a_terminator() {
        let bytes = encode_text("café\nline two 🙂");
        assert_eq!(&bytes[bytes.len() - 2..], [0, 0]);
        // "\n" went out as "\r\n".
        assert!(bytes.windows(4).any(|w| w == [b'\r', 0, b'\n', 0]));
        assert_eq!(decode_text(&bytes), "café\nline two 🙂");
    }

    #[test]
    fn decoding_stops_at_the_first_nul_and_ignores_a_stray_byte() {
        let mut bytes = encode_text("ab");
        bytes.extend_from_slice(&[b'z', 0, 7]);
        assert_eq!(decode_text(&bytes), "ab");
    }

    #[test]
    fn existing_crlf_is_not_doubled() {
        assert_eq!(decode_text(&encode_text("a\r\nb")), "a\nb");
        assert_eq!(encode_text("a\r\nb"), encode_text("a\nb"));
    }
}
