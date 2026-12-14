//! Checks for, downloads, verifies and installs new versions.
//!
//! Release builds made by CI know where the update manifest lives (`RDM_UPDATE_FEED` at
//! build time); other builds never check. Every download must carry a minisign signature
//! from the key in `packaging/update.pub`, made for that exact file and version, before it
//! is installed.

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use rdm_core::update::{Asset, Manifest, Platform, file_name, is_newer, trusted_comment};

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

const PUBLIC_KEY: &str = include_str!("../../../packaging/update.pub");

/// Where the update manifest is, if this build checks for updates.
pub fn feed() -> Option<String> {
    // Debug builds can be pointed elsewhere at run time, for testing.
    if cfg!(debug_assertions) {
        if let Ok(feed) = std::env::var("RDM_UPDATE_FEED") {
            return Some(feed);
        }
    }
    option_env!("RDM_UPDATE_FEED")
        .filter(|feed| !feed.is_empty())
        .map(str::to_owned)
}

/// How this copy of the app was installed, which decides how it can be updated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Install {
    /// A macOS app bundle at this path, replaced as a whole.
    Bundle(PathBuf),
    /// An AppImage at this path, replaced as a whole.
    AppImage(PathBuf),
    /// A package manager or a plain binary: the person installs updates themselves.
    Manual,
}

impl Install {
    pub fn detect() -> Self {
        if cfg!(target_os = "macos") {
            // <name>.app/Contents/MacOS/rdm
            let bundle = std::env::current_exe().ok().and_then(|exe| {
                let bundle = exe.parent()?.parent()?.parent()?.to_path_buf();
                bundle
                    .extension()
                    .is_some_and(|ext| ext == "app")
                    .then_some(bundle)
            });
            if let Some(bundle) = bundle {
                return Install::Bundle(bundle);
            }
        }
        if cfg!(target_os = "linux") {
            // The AppImage runtime names the file it was started from.
            if let Some(path) = std::env::var_os("APPIMAGE") {
                return Install::AppImage(PathBuf::from(path));
            }
        }
        Install::Manual
    }

    fn platform(&self) -> Option<Platform> {
        match self {
            Install::Bundle(_) => Some(Platform::MacOs(std::env::consts::ARCH)),
            Install::AppImage(_) => Some(Platform::AppImage(std::env::consts::ARCH)),
            Install::Manual => None,
        }
    }
}

/// A newer version, and the file this install can update itself from, if any.
#[derive(Clone, Debug)]
pub struct Offer {
    pub manifest: Manifest,
    pub asset: Option<Asset>,
}

fn client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .user_agent(concat!("rdm/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(std::time::Duration::from_secs(15))
        .build()?)
}

/// Reads a URL; `file://` URLs read from disk, for testing a release before publishing it.
async fn fetch(url: &str, progress: &(dyn Fn(f32) + Send + Sync)) -> Result<Vec<u8>> {
    if let Some(path) = url.strip_prefix("file://") {
        return Ok(std::fs::read(path)?);
    }
    let mut response = client()?
        .get(url)
        .send()
        .await?
        .error_for_status()
        .with_context(|| format!("could not download {url}"))?;
    let total = response.content_length();
    let mut bytes = Vec::with_capacity(total.unwrap_or(0) as usize);
    while let Some(chunk) = response.chunk().await? {
        bytes.extend_from_slice(&chunk);
        if let Some(total) = total.filter(|&total| total > 0) {
            progress(bytes.len() as f32 / total as f32);
        }
    }
    Ok(bytes)
}

/// Asks the feed for the latest version; `None` when this one is current.
pub async fn check(feed: &str, install: &Install) -> Result<Option<Offer>> {
    let body = fetch(feed, &|_| {}).await?;
    let manifest: Manifest =
        serde_json::from_slice(&body).context("the update information is unreadable")?;
    if !is_newer(&manifest.version, CURRENT_VERSION) {
        return Ok(None);
    }
    let asset = install
        .platform()
        .and_then(|platform| manifest.platforms.get(&platform.key()).cloned());
    Ok(Some(Offer { manifest, asset }))
}

/// Checks that `bytes` are the file the manifest names, signed with the update key for
/// this version.
pub fn verify(bytes: &[u8], asset: &Asset, version: &str) -> Result<()> {
    let key = minisign_verify::PublicKey::decode(PUBLIC_KEY.trim())
        .map_err(|error| anyhow::anyhow!("the built-in update key is unreadable: {error}"))?;
    let signature = minisign_verify::Signature::decode(asset.signature.trim())
        .map_err(|error| anyhow::anyhow!("the update's signature is unreadable: {error}"))?;
    if signature.trusted_comment() != trusted_comment(version, file_name(&asset.url)) {
        bail!("the update's signature is for a different file or version");
    }
    key.verify(bytes, &signature, false)
        .map_err(|_| anyhow::anyhow!("the update's signature does not match; it was not installed"))
}

/// Downloads and verifies the update, reporting progress from 0 to 1.
pub async fn download(offer: &Offer, progress: &(dyn Fn(f32) + Send + Sync)) -> Result<Vec<u8>> {
    let asset = offer
        .asset
        .as_ref()
        .context("there is no update file for this kind of install")?;
    let bytes = fetch(&asset.url, progress).await?;
    verify(&bytes, asset, &offer.manifest.version)?;
    Ok(bytes)
}

/// Puts the verified update in place of the installed app. The running copy keeps going
/// until it quits.
pub fn install(install: &Install, bytes: &[u8]) -> Result<()> {
    match install {
        Install::Bundle(bundle) => replace_bundle(bundle, bytes),
        Install::AppImage(path) => replace_file(path, bytes),
        Install::Manual => bail!("this copy cannot update itself"),
    }
    .map_err(|error| {
        let denied = error.chain().any(|cause| {
            cause
                .downcast_ref::<std::io::Error>()
                .is_some_and(|io| io.kind() == std::io::ErrorKind::PermissionDenied)
        });
        if denied {
            error.context(
                "this account cannot change the installed app; install the new version from \
                 the download page, or ask an administrator",
            )
        } else {
            error
        }
    })
}

fn replace_bundle(bundle: &Path, archive: &[u8]) -> Result<()> {
    let parent = bundle.parent().context("the app has no folder")?;
    // Unpack next to the app so the final moves stay on one disk and are atomic.
    let staging = parent.join(format!(".rdm-update-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir(&staging)?;
    let result = (|| -> Result<()> {
        let archive_path = staging.join("update.tar.gz");
        std::fs::write(&archive_path, archive)?;
        let status = std::process::Command::new("/usr/bin/tar")
            .arg("-xzf")
            .arg(&archive_path)
            .arg("-C")
            .arg(&staging)
            .status()?;
        if !status.success() {
            bail!("the update could not be unpacked");
        }
        let new_bundle = std::fs::read_dir(&staging)?
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .find(|path| path.extension().is_some_and(|ext| ext == "app"))
            .context("the update has no app in it")?;
        let old = staging.join("previous.app");
        std::fs::rename(bundle, &old)?;
        if let Err(error) = std::fs::rename(&new_bundle, bundle) {
            let _ = std::fs::rename(&old, bundle);
            return Err(error.into());
        }
        Ok(())
    })();
    let _ = std::fs::remove_dir_all(&staging);
    result
}

fn replace_file(path: &Path, bytes: &[u8]) -> Result<()> {
    let staged = path.with_extension("update");
    std::fs::write(&staged, bytes)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755))?;
    }
    std::fs::rename(&staged, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&staged);
    })?;
    Ok(())
}

/// Starts the installed app again once this process has exited.
pub fn relaunch(install: &Install) -> Result<()> {
    let start = match install {
        Install::Bundle(bundle) => format!("open {}", shell_quote(bundle)),
        Install::AppImage(path) => format!("{} >/dev/null 2>&1 &", shell_quote(path)),
        Install::Manual => return Ok(()),
    };
    let script = format!(
        "while kill -0 {pid} 2>/dev/null; do sleep 0.2; done; {start}",
        pid = std::process::id()
    );
    std::process::Command::new("/bin/sh")
        .arg("-c")
        .arg(script)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    Ok(())
}

fn shell_quote(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', r"'\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting_survives_spaces_and_quotes() {
        assert_eq!(
            shell_quote(Path::new("/Applications/Remote Desktop Manager.app")),
            "'/Applications/Remote Desktop Manager.app'"
        );
        assert_eq!(shell_quote(Path::new("/tmp/it's")), r"'/tmp/it'\''s'");
    }

    #[test]
    fn rejects_files_not_signed_for_this_version() {
        let asset = Asset {
            url: "https://example.com/rdm-9.9.9.AppImage".into(),
            signature: "untrusted comment: nothing\nRUSUtXpkVT3mTA==\ntrusted comment: x\nAAAA"
                .into(),
        };
        assert!(verify(b"data", &asset, "9.9.9").is_err());
    }

    #[test]
    fn swaps_a_bundle_for_the_one_in_the_archive() {
        let root = std::env::temp_dir().join(format!("rdm-swap-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        // The installed app, and an archive holding a new one under a different name.
        let installed = root.join("installed/My App.app");
        std::fs::create_dir_all(installed.join("Contents")).unwrap();
        std::fs::write(installed.join("Contents/version"), "old").unwrap();
        let source = root.join("source");
        std::fs::create_dir_all(source.join("New.app/Contents")).unwrap();
        std::fs::write(source.join("New.app/Contents/version"), "new").unwrap();
        let archive = root.join("update.tar.gz");
        let status = std::process::Command::new("tar")
            .arg("-czf")
            .arg(&archive)
            .arg("-C")
            .arg(&source)
            .arg("New.app")
            .status()
            .unwrap();
        assert!(status.success());
        if cfg!(target_os = "macos") {
            replace_bundle(&installed, &std::fs::read(&archive).unwrap()).unwrap();
            assert_eq!(
                std::fs::read_to_string(installed.join("Contents/version")).unwrap(),
                "new"
            );
            // Nothing left behind next to the app.
            let leftovers: Vec<_> = std::fs::read_dir(root.join("installed")).unwrap().collect();
            assert_eq!(leftovers.len(), 1);
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}
