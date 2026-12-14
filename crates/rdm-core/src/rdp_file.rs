//! Reads Microsoft `.rdp` connection files into connections.
//!
//! An `.rdp` file is lines of `name:type:value`, where type is `s` (text), `i` (number) or
//! `b` (binary). Windows writes them as UTF-16 with a byte-order mark; other tools often
//! write UTF-8.

use std::collections::BTreeMap;

use anyhow::{Result, bail};

use crate::{Connection, Resolution};

/// A connection read from a file, and what in the file it could not use.
#[derive(Debug)]
pub struct Imported {
    pub connection: Connection,
    /// Plain sentences, such as "Uses an RD Gateway, which is not supported yet."
    pub warnings: Vec<String>,
}

/// Parses the file's bytes. `name` (usually the file name without `.rdp`) names the connection.
pub fn parse(name: &str, bytes: &[u8]) -> Result<Imported> {
    let text = decode(bytes);
    let mut values = BTreeMap::new();
    for line in text.lines() {
        let mut parts = line.trim().splitn(3, ':');
        if let (Some(key), Some(_kind), Some(value)) = (parts.next(), parts.next(), parts.next()) {
            values.insert(key.trim().to_ascii_lowercase(), value.trim().to_owned());
        }
    }
    let text_value = |key: &str| {
        values
            .get(key)
            .map(String::as_str)
            .filter(|v| !v.is_empty())
    };
    let number = |key: &str| text_value(key).and_then(|v| v.parse::<i64>().ok());

    let Some(address) = text_value("full address").or(text_value("alternate full address")) else {
        bail!("it has no computer address (\"full address\")");
    };
    let (host, port) = split_address(address);
    let port = port
        .or_else(|| number("server port").and_then(|p| u16::try_from(p).ok()))
        .unwrap_or(3389);
    if host.is_empty() {
        bail!("its computer address is empty");
    }

    let mut connection = Connection::new(name.trim(), host);
    connection.port = port;
    if let Some(user) = text_value("username") {
        connection.set_account(user);
        if connection.domain.is_none() {
            connection.domain = text_value("domain").map(str::to_owned);
        }
    }
    if let Some(clipboard) = number("redirectclipboard") {
        connection.share_clipboard = clipboard != 0;
    }
    // "dynamic resolution" follows the window; "smart sizing" alone scales a fixed desktop.
    match (number("dynamic resolution"), number("smart sizing")) {
        (Some(dynamic), _) => connection.resize_with_window = dynamic != 0,
        (None, Some(smart)) if smart != 0 => connection.resize_with_window = false,
        _ => {}
    }
    // A desktop that does not follow the window keeps the size the file names.
    let size = |key| {
        number(key)
            .and_then(|n| u16::try_from(n).ok())
            .filter(|n| (200..=8192).contains(n))
    };
    if let (false, Some(width), Some(height)) = (
        connection.resize_with_window,
        size("desktopwidth"),
        size("desktopheight"),
    ) {
        connection.resolution = Resolution::Fixed {
            width: width & !1,
            height,
        };
    }
    if let Some(reconnect) = number("autoreconnection enabled") {
        connection.auto_reconnect = reconnect != 0;
    }
    connection.inherit = connection.default_valued();

    let mut warnings = Vec::new();
    // gatewayusagemethod 0 or 4 means the gateway is not used.
    let gateway_used = !matches!(number("gatewayusagemethod"), Some(0 | 4));
    if let Some(gateway) = text_value("gatewayhostname").filter(|_| gateway_used) {
        warnings.push(format!(
            "Uses the RD Gateway {gateway}, which is not supported yet."
        ));
    }
    if text_value("password 51").is_some() {
        warnings.push(
            "Its saved password is encrypted for one Windows account and was not imported.".into(),
        );
    }
    if text_value("remoteapplicationprogram").is_some()
        || number("remoteapplicationmode") == Some(1)
    {
        warnings.push(
            "Opens a single remote app, which is not supported yet: it will open the full desktop."
                .into(),
        );
    }
    if number("use multimon") == Some(1) {
        warnings.push("Uses several monitors, which is not supported yet.".into());
    }
    if text_value("drivestoredirect").is_some() {
        warnings.push("Shares local drives, which is not supported yet.".into());
    }
    Ok(Imported {
        connection,
        warnings,
    })
}

/// Text from UTF-16 (with or without a byte-order mark) or UTF-8.
fn decode(bytes: &[u8]) -> String {
    let utf16 = |bytes: &[u8], little: bool| {
        let units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|pair| {
                if little {
                    u16::from_le_bytes([pair[0], pair[1]])
                } else {
                    u16::from_be_bytes([pair[0], pair[1]])
                }
            })
            .collect();
        String::from_utf16_lossy(&units)
    };
    match bytes {
        [0xFF, 0xFE, rest @ ..] => utf16(rest, true),
        [0xFE, 0xFF, rest @ ..] => utf16(rest, false),
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        // UTF-16 without a mark: ASCII text leaves every other byte zero.
        [_, 0, ..] => utf16(bytes, true),
        [0, _, ..] => utf16(bytes, false),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

/// `host`, `host:port`, `[ipv6]` or `[ipv6]:port`. A bare IPv6 address has no port.
fn split_address(address: &str) -> (&str, Option<u16>) {
    if let Some(rest) = address.strip_prefix('[') {
        return match rest.split_once(']') {
            Some((host, after)) => (host, after.strip_prefix(':').and_then(|p| p.parse().ok())),
            None => (rest, None),
        };
    }
    match address.split_once(':') {
        Some((host, port)) if !port.contains(':') => (host, port.parse().ok()),
        _ => (address, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{KeyboardMode, Setting};

    fn utf16_with_mark(text: &str) -> Vec<u8> {
        let mut bytes = vec![0xFF, 0xFE];
        for unit in text.encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        bytes
    }

    #[test]
    fn reads_a_file_saved_by_windows() {
        let file = "screen mode id:i:2\r\nfull address:s:sql01.corp.example:3390\r\nusername:s:CORP\\admin\r\n\
                    redirectclipboard:i:0\r\ndynamic resolution:i:0\r\nautoreconnection enabled:i:1\r\n\
                    gatewayhostname:s:\r\n";
        let imported = parse("sql01", &utf16_with_mark(file)).unwrap();
        let c = &imported.connection;
        assert_eq!(
            (c.name.as_str(), c.host.as_str(), c.port),
            ("sql01", "sql01.corp.example", 3390)
        );
        assert_eq!(c.account(), "CORP\\admin");
        assert!(!c.share_clipboard);
        assert!(!c.resize_with_window);
        assert!(c.auto_reconnect);
        assert_eq!(c.keyboard, KeyboardMode::Characters);
        // Its own account and the non-default choices are kept if it is moved into a group.
        assert!(!c.inherit.contains(&Setting::Account));
        assert!(!c.inherit.contains(&Setting::Clipboard));
        assert!(c.inherit.contains(&Setting::Reconnect));
        assert!(
            imported.warnings.is_empty(),
            "an empty gateway name is no gateway"
        );
    }

    #[test]
    fn reads_utf8_and_separate_port_and_domain_fields() {
        let file = "full address:s:web01\nserver port:i:3391\nusername:s:alice\ndomain:s:CORP\nsmart sizing:i:1\n\
                    desktopwidth:i:1600\ndesktopheight:i:900\n";
        let c = parse("web", file.as_bytes()).unwrap().connection;
        assert_eq!((c.host.as_str(), c.port), ("web01", 3391));
        assert_eq!(c.account(), "CORP\\alice");
        assert!(!c.resize_with_window, "smart sizing scales a fixed desktop");
        assert_eq!(
            c.resolution,
            Resolution::Fixed {
                width: 1600,
                height: 900
            }
        );
        assert!(!c.inherit.contains(&Setting::Display));
    }

    #[test]
    fn addresses_with_ipv6_and_without_ports() {
        assert_eq!(split_address("[fe80::1]:3390"), ("fe80::1", Some(3390)));
        assert_eq!(split_address("[fe80::1]"), ("fe80::1", None));
        assert_eq!(split_address("fe80::1"), ("fe80::1", None));
        assert_eq!(split_address("10.0.0.5"), ("10.0.0.5", None));
        assert_eq!(split_address("host:3390"), ("host", Some(3390)));
    }

    #[test]
    fn settings_it_cannot_use_become_warnings() {
        let file = "full address:s:app01\ngatewayhostname:s:rdgw.corp.example\ngatewayusagemethod:i:1\n\
                    password 51:b:01000000D08C9DDF\nuse multimon:i:1\n";
        let imported = parse("app01", file.as_bytes()).unwrap();
        assert_eq!(imported.warnings.len(), 3);
        assert!(imported.warnings[0].contains("rdgw.corp.example"));
        let unused = "full address:s:app01\ngatewayhostname:s:rdgw\ngatewayusagemethod:i:4\n";
        assert!(parse("x", unused.as_bytes()).unwrap().warnings.is_empty());
    }

    #[test]
    fn files_without_an_address_are_refused() {
        assert!(parse("x", b"username:s:bob\n").is_err());
        assert!(parse("x", b"").is_err());
    }
}
