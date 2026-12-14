# Releasing

Releases are built by GitHub Actions (`.github/workflows/release.yml`) when a version tag
is pushed, and published as a GitHub Release with:

| File | For |
|---|---|
| `rdm-<version>-macos-universal.dmg` | macOS install (Apple Silicon and Intel) |
| `rdm-<version>-macos-universal.app.tar.gz` | macOS self-update |
| `rdm_<version>_amd64.deb`, `rdm_<version>_arm64.deb` | Debian and Ubuntu |
| `rdm-<version>-linux-x86_64.AppImage`, `…-aarch64.AppImage` | other Linux; self-updates |
| `latest.json` | the update manifest the app checks |

## One-time setup

1. Push the repository to GitHub.
2. Add the repository secret `RDM_UPDATE_KEY` (Settings → Secrets and variables → Actions)
   with the contents of the update-signing secret key, `~/.config/rdm-release/update.key`.
   Keep a copy of that file somewhere safe: installed copies only accept updates signed
   with it. Its public half is `packaging/update.pub`, built into the app.

## Making a release

1. Set `version` in `crates/rdm-app/Cargo.toml`, run `cargo build` to update
   `Cargo.lock`, and commit.
2. Tag it; the tag's message becomes the release notes shown in the app:

       git tag -a v0.2.0 -m "Resolution choice per connection
       Older servers connect with the OS TLS library"
       git push origin v0.2.0

The workflow refuses a tag that does not match the version.

## How updates work

Release builds check `latest.json` five seconds after starting and then daily. When a
newer version is listed, an "Update available" button appears in the title bar; its
dialog shows the notes and offers "Install and restart". The download must carry a
signature from the update key made for that file name and version, so neither a
tampered file nor an older release can be installed. The macOS app replaces its own
bundle; an AppImage replaces its own file. A .deb install, or a build without a feed,
links to the release page instead. Builds made outside the release workflow do not check.

## Building locally

- macOS: `packaging/macos/build.sh` (universal if both Rust targets are installed).
- Linux: `packaging/linux/build.sh` on Debian or Ubuntu with the build packages from
  `test/linux/check.sh`.
- Set `RDM_UPDATE_FEED` while building to make the build check a feed; a `file://` URL
  works for testing (`crates/rdm-release` signs files and writes a manifest).

## Not yet

- Developer ID signing and notarisation for macOS: until then, the first launch of a
  downloaded copy needs right-click → Open (updates installed by the app are not affected).
  `MACOS_SIGNING_IDENTITY` already switches the build script to a real certificate.
- Windows installer.
- The app's final name and bundle identifier (`packaging/app.env`).
