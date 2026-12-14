# Releasing

Releases are built by GitHub Actions (`.github/workflows/release.yml`) when a version tag
is pushed, and published as a GitHub Release with:

| File | For |
|---|---|
| `rdm-<version>-macos-aarch64.dmg` | macOS install (Apple Silicon; Intel Macs are not supported) |
| `rdm-<version>-macos-aarch64.app.tar.gz` | macOS self-update |
| `rdm_<version>_amd64.deb`, `rdm_<version>_arm64.deb` | Debian and Ubuntu |
| `rdm-<version>-linux-x86_64.AppImage`, `…-aarch64.AppImage` | other Linux; self-updates |
| `latest.json` | the update manifest the app checks |

## One-time setup

1. Push the repository to GitHub.
2. Add the repository secret `RDM_UPDATE_KEY` (Settings → Secrets and variables → Actions)
   with the contents of the update-signing secret key, `~/.config/rdm-release/update.key`.
   Keep a copy of that file somewhere safe: installed copies only accept updates signed
   with it. Its public half is `packaging/update.pub`, built into the app.
3. Add the secrets for the macOS code-signing certificate, a self-signed one in
   `~/.config/rdm-release/` (made with `openssl`, valid until 2036):
   - `MACOS_CERTIFICATE`: `base64 -i ~/.config/rdm-release/macos-signing.p12`
   - `MACOS_CERTIFICATE_PASSWORD`: the contents of `macos-signing.password`

   Keep copies of both files. Every release must be signed with this certificate: macOS
   remembers a user's "Always Allow" for keychain access by certificate and bundle ID, so a
   new certificate, or a new bundle ID, makes it ask again for every saved password.

## How changes reach main

`main` is protected: changes arrive only through pull requests, whose "CI result" check
must pass before they can be merged. It passes when the build and tests on Linux pass, or straight away for a pull request that only changes documentation
(`*.md`) or version numbers (see `.github/needs-tests.sh`). CI doesn't test on macOS:
GitHub's macOS runners are often unavailable, so run `cargo test --locked --workspace` on
a Mac before opening a pull request. Force pushes and deleting
`main` are blocked. Only repository admins can create, move or delete `v*` tags.

## Making a release

1. In a pull request, set `version` in `crates/rdm-app/Cargo.toml` and run
   `cargo build` to update `Cargo.lock`. Merge it.
2. Tag the merged commit on `main`; the tag's message becomes the release notes shown
   in the app:

       git tag -a v0.2.0 -m "Resolution choice per connection
       Older servers connect with the OS TLS library"
       git push origin v0.2.0

The workflow refuses a tag that is not on `main` or does not match the version.

## How updates work

Release builds check `latest.json` five seconds after starting and then daily. When a
newer version is listed, an "Update available" button appears in the title bar; its
dialog shows the notes and offers "Install and restart". The download must carry a
signature from the update key made for that file name and version, so neither a
tampered file nor an older release can be installed. The macOS app replaces its own
bundle; an AppImage replaces its own file. A .deb install, or a build without a feed,
links to the release page instead. Builds made outside the release workflow do not check.

## Building locally

- macOS: `packaging/macos/build.sh` (Apple Silicon).
- Linux: `packaging/linux/build.sh` on Debian or Ubuntu with the build packages from
  `test/linux/check.sh`.
- Set `RDM_UPDATE_FEED` while building to make the build check a feed; a `file://` URL
  works for testing (`crates/rdm-release` signs files and writes a manifest).

## Not yet

- Developer ID signing and notarisation for macOS: the self-signed certificate keeps
  keychain access across updates, but macOS still treats the app as from an unidentified
  developer, so the first launch of a downloaded copy needs right-click → Open (updates
  installed by the app are not affected). Switching certificates resets keychain access
  once.
- Windows installer.
- The app's final name and bundle identifier (`packaging/app.env`).
