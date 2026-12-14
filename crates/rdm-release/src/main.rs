//! Release tooling.
//!
//!   rdm-release keygen <dir>
//!       Writes update.key (secret: keep it out of the repository) and update.pub.
//!   rdm-release sign <version> <file>...
//!       Signs each file into <file>.sig with the secret key in $RDM_UPDATE_KEY (the
//!       key file's contents) or the file named by $RDM_UPDATE_KEY_FILE.
//!   rdm-release manifest <version> <base-url> <page-url> <notes-file> <out> <platform>=<file>...
//!       Writes the update manifest, reading each file's signature from <file>.sig.
//!   rdm-release verify <public-key-file> <version> <file>
//!       Checks a signature the way the app does.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context as _, Result, bail};
use minisign::{KeyPair, PublicKeyBox, SecretKey, SecretKeyBox, SignatureBox};
use rdm_core::update::{Asset, Manifest, file_name, parse_version, trusted_comment};

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["keygen", dir] => keygen(Path::new(dir)),
        ["sign", version, files @ ..] if !files.is_empty() => sign(version, files),
        ["manifest", version, base, page, notes, out, assets @ ..] if !assets.is_empty() => {
            manifest(
                version,
                base,
                page,
                Path::new(notes),
                Path::new(out),
                assets,
            )
        }
        ["verify", key, version, file] => verify(Path::new(key), version, Path::new(file)),
        _ => bail!("usage: see the comment at the top of crates/rdm-release/src/main.rs"),
    }
}

fn keygen(dir: &Path) -> Result<()> {
    let secret_path = dir.join("update.key");
    let public_path = dir.join("update.pub");
    if secret_path.exists() {
        bail!(
            "{} already exists; not replacing a key",
            secret_path.display()
        );
    }
    std::fs::create_dir_all(dir)?;
    let pair = KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519)?;
    let secret = pair
        .sk
        .to_box(Some("rdm update signing key"))?
        .into_string();
    let public = pair.pk.to_box()?.into_string();
    write_private(&secret_path, secret.as_bytes())?;
    std::fs::write(&public_path, public)?;
    println!("secret key: {}", secret_path.display());
    println!("public key: {}", public_path.display());
    Ok(())
}

#[cfg(unix)]
fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(bytes)?;
    Ok(())
}

#[cfg(not(unix))]
fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    Ok(std::fs::write(path, bytes)?)
}

fn secret_key() -> Result<SecretKey> {
    let text = match std::env::var("RDM_UPDATE_KEY") {
        Ok(text) if !text.trim().is_empty() => text,
        _ => {
            let path = std::env::var("RDM_UPDATE_KEY_FILE")
                .context("set RDM_UPDATE_KEY or RDM_UPDATE_KEY_FILE")?;
            std::fs::read_to_string(&path).with_context(|| format!("reading {path}"))?
        }
    };
    Ok(SecretKey::from_unencrypted_box(SecretKeyBox::from_string(
        &text,
    )?)?)
}

fn sign(version: &str, files: &[&str]) -> Result<()> {
    if parse_version(version).is_none() {
        bail!("{version} is not MAJOR.MINOR.PATCH");
    }
    let key = secret_key()?;
    for file in files {
        let path = Path::new(file);
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .context("file name")?;
        let comment = trusted_comment(version, name);
        let data = std::fs::File::open(path).with_context(|| format!("opening {file}"))?;
        let signature = minisign::sign(None, &key, data, Some(&comment), None)?;
        std::fs::write(format!("{file}.sig"), signature.into_string())?;
        println!("signed {name}");
    }
    Ok(())
}

fn manifest(
    version: &str,
    base: &str,
    page: &str,
    notes: &Path,
    out: &Path,
    assets: &[&str],
) -> Result<()> {
    let mut platforms = BTreeMap::new();
    for asset in assets {
        let (platform, file) = asset
            .split_once('=')
            .with_context(|| format!("{asset}: expected <platform>=<file>"))?;
        let name = Path::new(file)
            .file_name()
            .and_then(|n| n.to_str())
            .context("file name")?;
        let signature = std::fs::read_to_string(format!("{file}.sig"))
            .with_context(|| format!("no signature for {file}; run sign first"))?;
        let url = format!("{}/{name}", base.trim_end_matches('/'));
        debug_assert_eq!(file_name(&url), name);
        platforms.insert(platform.to_owned(), Asset { url, signature });
    }
    let manifest = Manifest {
        version: version.trim_start_matches('v').to_owned(),
        notes: std::fs::read_to_string(notes)
            .unwrap_or_default()
            .trim()
            .to_owned(),
        page: page.to_owned(),
        platforms,
    };
    std::fs::write(out, serde_json::to_string_pretty(&manifest)?)?;
    println!("wrote {}", out.display());
    Ok(())
}

fn verify(key: &Path, version: &str, file: &Path) -> Result<()> {
    let public =
        minisign::PublicKey::from_box(PublicKeyBox::from_string(&std::fs::read_to_string(key)?)?)?;
    let signature =
        SignatureBox::from_string(&std::fs::read_to_string(format!("{}.sig", file.display()))?)?;
    let name = file
        .file_name()
        .and_then(|n| n.to_str())
        .context("file name")?;
    if signature.trusted_comment()? != trusted_comment(version, name) {
        bail!("the signature is for another file or version");
    }
    minisign::verify(
        &public,
        &signature,
        std::fs::File::open(file)?,
        true,
        false,
        false,
    )?;
    println!("{name}: good signature for version {version}");
    Ok(())
}
