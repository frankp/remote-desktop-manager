//! The update manifest (`latest.json`) published with each release, and the rules for
//! trusting what it points to. Written by `rdm-release`, read by the app.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    /// The release's version, `MAJOR.MINOR.PATCH`.
    pub version: String,
    /// Release notes, plain text.
    #[serde(default)]
    pub notes: String,
    /// Where people can read about and download the release by hand.
    #[serde(default)]
    pub page: String,
    /// Installable files by platform (see [`Platform::key`]).
    pub platforms: BTreeMap<String, Asset>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Asset {
    pub url: String,
    /// A minisign signature of the file, whose trusted comment is [`trusted_comment`].
    pub signature: String,
}

/// The kinds of install that can update themselves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    /// An app bundle for the given CPU (`aarch64`); the update is the bundle as a `.tar.gz`.
    /// Releases before 0.1.3 were universal and look for `macos-universal`.
    MacOs(&'static str),
    /// An AppImage for the given CPU (`x86_64`, `aarch64`); the update is the AppImage.
    AppImage(&'static str),
}

impl Platform {
    pub fn key(self) -> String {
        match self {
            Platform::MacOs(arch) => format!("macos-{arch}"),
            Platform::AppImage(arch) => format!("linux-{arch}-appimage"),
        }
    }
}

/// The signed comment that binds a signature to one file of one version, so an older
/// release's file cannot be passed off as a newer one.
pub fn trusted_comment(version: &str, file_name: &str) -> String {
    format!("rdm-update version:{version} file:{file_name}")
}

/// Parses `MAJOR.MINOR.PATCH`, ignoring a leading `v`.
pub fn parse_version(text: &str) -> Option<(u64, u64, u64)> {
    let mut parts = text.trim().trim_start_matches('v').split('.');
    let mut next = || parts.next()?.parse().ok();
    let version = (next()?, next()?, next()?);
    parts.next().is_none().then_some(version)
}

/// Whether `offered` is newer than `current`. Unreadable versions are never newer.
pub fn is_newer(offered: &str, current: &str) -> bool {
    match (parse_version(offered), parse_version(current)) {
        (Some(offered), Some(current)) => offered > current,
        _ => false,
    }
}

/// The file name at the end of a URL.
pub fn file_name(url: &str) -> &str {
    url.rsplit('/').next().unwrap_or(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_numerically() {
        assert!(is_newer("0.10.0", "0.9.9"));
        assert!(is_newer("v1.0.0", "0.99.0"));
        assert!(!is_newer("0.1.0", "0.1.0"));
        assert!(!is_newer("0.1.0", "0.2.0"));
        assert!(!is_newer("garbage", "0.1.0"));
        assert!(!is_newer("1.0", "0.1.0"), "two parts is not a version");
        assert!(!is_newer("1.0.0.1", "0.1.0"));
    }

    #[test]
    fn manifest_round_trips() {
        let mut platforms = BTreeMap::new();
        platforms.insert(
            Platform::AppImage("x86_64").key(),
            Asset {
                url: "https://example.com/rdm-0.2.0-x86_64.AppImage".into(),
                signature: "untrusted comment: x\nRWQ...".into(),
            },
        );
        let manifest = Manifest {
            version: "0.2.0".into(),
            notes: "Fixes".into(),
            page: "https://example.com/releases/v0.2.0".into(),
            platforms,
        };
        let json = serde_json::to_string(&manifest).unwrap();
        assert!(json.contains("linux-x86_64-appimage"));
        assert_eq!(serde_json::from_str::<Manifest>(&json).unwrap(), manifest);
        assert_eq!(
            file_name(&manifest.platforms["linux-x86_64-appimage"].url),
            "rdm-0.2.0-x86_64.AppImage"
        );
    }
}
