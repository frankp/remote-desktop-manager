# Remote desktop manager — build plan

A cross-platform (macOS, Windows, Linux) remote desktop manager written in Rust with GPUI. RDP first; the session layer is abstracted so other protocols can follow.

Mockups: https://claude.ai/artifact/52eNkMQuM4RvEhoNW6LgW7

## Stack

| Concern | Choice | Notes |
| --- | --- | --- |
| UI | `gpui` | Zed moved GPUI to its own repo with a crates.io release in Dec 2026. Pin an exact version; the API still moves. |
| Widgets | `gpui-component` (Longbridge) | Tree, tabs, inputs, selects, modals, dock. Confirm its current release targets the same `gpui` version before committing. |
| RDP | IronRDP (Devolutions) | `ironrdp-connector`, `-session`, `-tokio`, `-tls`, `-cliprdr`, `-rdpdr`, `-rdpsnd`, `-displaycontrol`, `-mstsgu` (RD Gateway). CredSSP/NLA via `sspi`. |
| Async I/O | `tokio` on a background runtime | GPUI has its own executor; sessions run on tokio and talk to the UI over channels. |
| Storage | SQLite (`rusqlite`, bundled) in the OS config folder | Connections, groups, trusted certificate fingerprints, settings. No secrets. Libraries from JSON versions are imported once. |
| Secrets | `keyring` | Keychain / Credential Manager / Secret Service. |
| Packaging | `cargo-packager` or per-OS tools | Signed `.dmg`, MSI, AppImage + `.deb`. |

## Architecture

```
crates/
  rdm-core      models (Connection, Group with inherited settings), store, .rdp import
  rdm-secrets   keyring wrapper
  rdm-session   protocol-neutral trait: commands in (input, resize, clipboard, disconnect),
                events out (frame damage, cursor, clipboard, state, errors)
  rdm-rdp       IronRDP implementation of rdm-session
  rdm-gliff     Gliff (Omarchy) implementation of rdm-session, over ssh
  rdm-app       GPUI views: sidebar tree, tabs, session view, dialogs, palette
```

- Each session is a tokio task that owns the socket and IronRDP state machine. It writes decoded pixels into a shared framebuffer and sends damage rectangles to the UI.
- The session view coalesces damage to one repaint per display frame, and translates GPUI mouse and key events into RDP input.
- UI code depends only on `rdm-session`, so VNC or SSH can be added as new crates later.

## Status (14 Dec 2026)

- Spike 0.1 passed: `cargo run -p rdm-rdp --example screenshot` connects to the local xrdp test server and saves a PNG.
- Spike 0.2 partly passed: the GPUI window shows a live 1280x800 session on macOS. Not yet measured at 60 fps, on Windows or on Linux.
- Spike 0.3 started: key names map to US-layout scancodes (`crates/rdm-app/src/keymap.rs`); other layouts and system shortcuts are open.
- `gpui-component` 0.13 pins its own GPUI snapshot (`gpui-pre` 0.3.16), so the app depends on `gpui-kit` rather than `gpui` 0.3.0 directly.
- The `ironrdp` meta crate lags its parts; depend on `ironrdp-connector`, `ironrdp-session`, `ironrdp-tokio` etc. directly.

- Phase 2 started: saved connections (JSON file, not SQLite: small, readable and easy to back up), groups in a sidebar, session tabs, new/edit form, sign-in prompt, OS keychain, and remembered certificate fingerprints. Still to do from phase 2: quick-connect palette, environment colour tags, group-level inherited settings.
- Sign-in with NLA works against a real Windows server (user's own test, 14 Dec 2026). NTLM only; Kerberos-only and Entra ID accounts are not supported yet.
- The desktop is requested in device pixels with the display's scale factor, so it is sharp on HiDPI screens.
- Quick-connect palette (Cmd/Ctrl+K) done.
- Resize-with-window is written but unproven: the xrdp test server opens the display control channel and then ignores resize requests, so the re-activation path has never run. Needs a Windows host.
- Window now follows the mockups: app-drawn title bar, bundled Inter and JetBrains Mono (OFL), sidebar with filter and collapsible groups, library table with details, new/edit/sign-in/delete as dialogs, right-click menu. Not built from the mockups yet:, import, and the Local resources and Gateway sections of the edit dialog.
- `RDM_TEST_VIEW` (debug builds) opens a screen at launch for screenshots, for example `edit:<name>`, `delete:<name>`, `filter:<text>`.
- Clipboard text works both ways (checked against xrdp). Local changes are noticed when the session gets focus and every second while it has it. On macOS, Cmd+key is sent as Ctrl+key; Cmd tapped alone is the Windows key. `RDM_TEST_CLIPBOARD` (debug builds) stands in for the OS clipboard.
- Full screen: toolbar button, Cmd+Ctrl+F (macOS) or Ctrl+Alt+Enter (elsewhere), or the window's own control. With a session in front only the session shows; a bar appears at the top edge. `RDM_TEST_VIEW=fullscreen` / `bar` lays this out without taking over the display. The real OS full-screen switch is untested by me.
- Automatic reconnect: after a working session loses the network (reset, timeout, unreachable), it retries up to 20 times over about four minutes, signing in with the same credentials, with a Stop button. Sign-in refusals, server logoffs and a first connection that fails are not retried. TCP keepalive notices a silently dropped network within about 30 seconds; connection steps time out after 15–30 seconds. Checked by dropping `test/xrdp/relay.py` (127.0.0.1:3391 → 3390); killing xrdp's own connection process does not work as a test because Docker Desktop's port forwarding keeps the Mac side open.
- Linux: builds and passes tests on stable Rust 1.100 (aarch64, in Docker via `test/linux/check.sh`), and ran under Xvfb with software Vulkan, connecting to the test server. Build packages: pkg-config, libxkbcommon(-x11), wayland, x11-xcb, xcb, fontconfig, freetype, vulkan, dbus, zstd. Not tried: x86_64, Wayland, a real desktop, the Secret Service keychain.
- Windows: not built yet. Compiling from macOS fails because C dependencies (zlib and others) need the Windows SDK headers.
- Drawing: the picture is a grid of 256-px GPU tiles and only changed tiles are re-uploaded. With a terminal scrolling nonstop over about half of a 2220×1484 desktop (xrdp, `--profile profiling`): CPU 49% → 39% of a core, GPU uploads ~900 → ~370 MB/s. Small changes (typing, a clock) now cost one or two tiles instead of the whole desktop. `RDM_LOG=rdm::perf=debug` logs tiles and MB per second.
- Pointer: IronRDP draws the remote pointer into the picture and moves it locally on every mouse move (no network wait). On macOS the system arrow is now hidden over a connected session so only the remote pointer shows; it reappears over prompts, the full-screen bar and outside the session. GPUI has no hidden cursor style, so this calls NSCursor directly. Not done on Windows or Linux yet (both pointers show there).
- Favourites and group colours: star a connection from its right-click menu or the star button in the details panel. Favourites get their own collapsible section at the top of the sidebar, a star in the library, and come first in the quick-connect palette. Right-click a group heading to give it a colour (red, orange, yellow, green, blue, purple or none). The colour shows as a square in the sidebar, library and details, a stripe on every tab of that group, and a badge with the group's name in the session toolbar and the full-screen bar. Duplicates are not favourites. Test hooks: `favorite:<name>`, `colour:<group>=<colour>`.
- Keyboard: GPUI reports keys by the character on them, not their position, so on a non-US layout the old US-position table typed the wrong keys (Y/Z swapped on German, wrong symbols). New per-connection setting under Local resources: "Type characters" (default) sends what was typed as Unicode, with shortcuts (Ctrl/Cmd/Alt), Enter, Tab, arrows and function keys still sent by position; on a Mac the Option key is held back as Alt until a shortcut or click needs it, so Option-typed characters (German @, {) arrive as characters. "Match key positions" is the old behaviour, for VM consoles and games. Tested against xrdp 0.9 with `RDM_TEST_TYPE`: ASCII text and symbols arrive in both modes; xrdp 0.9 drops characters outside its own keymap (ü), which Windows accepts. Not tested: a real non-US Mac layout, dead keys, Windows/Linux AltGr.
- Group settings: right-click a group heading, Group settings… sets the group's name (renaming moves its connections, colour, settings and password), colour, sign-in (user, domain, password in the keychain as `group:<name>`), display, clipboard, keyboard and reconnect. In a grouped connection's editor each of those has "Use the setting from <group>"; ticked, the group's value shows instead of the control. The details panel marks values that come from the group. Signing in with the group's account saves the password for the group; another account becomes the connection's own. Libraries from before this convert on load (format version 1): settings left at their defaults switch to the group's, which with no group settings yet are the same defaults, so nothing changes until a group is given settings. New connections take everything from their group. Test hooks: `group:<name>`, `general`.
- .rdp import: "Import .rdp files" on the library page, or drop .rdp files onto the window. Reads UTF-16 (Windows) and UTF-8 files: address and port, user and domain, clipboard, dynamic resolution / smart sizing, auto-reconnect; the file name becomes the connection name. A report lists each file: added, added with warnings (RD Gateway, encrypted saved password, RemoteApp, multiple monitors, drives: not supported yet), skipped because the same name and address are already saved, or unreadable. Tested with sample files through `import:<paths>`; an imported connection connected to the test server. Not tested: the file picker and dropping, which need a person.
- Older servers: when a server refuses modern TLS during the handshake (Windows Server 2012 R2 and earlier offer only CBC, RSA key exchange or small DH, which rustls leaves out), the session reconnects once with the OS TLS library (Security framework, SChannel, OpenSSL) and the toolbar shows "Older encryption" with an explanation. The certificate still goes through the OS trust store, then remembered fingerprints and the trust prompt. Tested against xrdp limited to TLS 1.2 with AES256-GCM-SHA384 only: fallback, trust prompt and connection worked; modern servers connect as before with no label. Linux now needs libssl-dev to build.
- Resolution (Display settings, per connection or group): "Match the window" (the default: the window's size in points, scale 100%, enlarged on HiDPI screens), "Match the window, sharp" (every screen pixel, Windows asked to scale to match; what every connection did before), or a fixed size (1280×720 to 2560×1440, or the size from an imported .rdp file whose desktop does not follow the window), scaled to fit. Tiles carry a 2-pixel border from their neighbours so the enlarged picture has no seams. Checked against xrdp: 1110×742 standard, 2220×1484 sharp, 1280×720 fixed. The test xrdp (0.9) does not resize during a session in any mode; resizing was confirmed earlier on Windows.
- Installers and updates (see RELEASING.md): a version tag builds an Apple Silicon macOS .dmg (Intel Macs dropped from 0.1.3), .deb and AppImage for x86_64 and ARM, and publishes them to GitHub Releases with a signed latest.json. Release builds check it at start-up and daily, show "Update available", and install and restart on request after checking the minisign signature (bound to the file name and version). Tested on macOS end to end with a local feed: found, verified, swapped the bundle, restarted. Unsigned for Apple until a Developer ID exists. Linux packages built in a container (arm64): the .deb installs on clean Debian with its dependencies and starts; the binary starts with no system fonts at all. Known: gpui-component's start-up font probe crashes on a system that has fonts but none of GPUI's fallbacks (DejaVu, Noto, Ubuntu, Cantarell, Arial...), so the .deb depends on fonts-dejavu-core; an AppImage cannot. Not tested yet: the workflows, which need the repository on GitHub.
- Menus and Settings: the system menu bar on macOS (app menu with About, Check for Updates, Settings ⌘,, Hide, Quit; File: New Connection ⌘N, Quick Connect, Import .rdp Files ⌘O, Disconnect; Edit; View: Connection Library, Appearance, Full Screen; Window). On Windows and Linux the same menus (File, View, Help) are drawn in the title bar. Settings is a dialog with the theme (moved out of the title bar) and updates (check automatically, check now, version). ⌘N/⌘O and every Ctrl shortcut on Windows/Linux are ignored while a session has focus, so the remote desktop still gets Ctrl+N and the like; ⌘, ⌘Q ⌘H ⌘M always work. Test hooks: `settings`, `about`. Checked on macOS by screenshot; the Windows/Linux menu bar compiles on Linux but has not been looked at.
- Storage moved from `library.json` to SQLite (`library.db` in the same folder: `~/Library/Application Support/rdm` on macOS, `%APPDATA%\rdm` on Windows, `~/.config/rdm` on Linux; `RDM_LIBRARY` overrides the path). Real tables: connections, group settings, group colours, collapsed groups, trusted certificates, settings; schema version in `PRAGMA user_version`, and a database from a newer app version is refused rather than damaged. The app still holds the library in memory; `Store::save` writes only rows that changed since the last save, in one transaction, so two copies of the app no longer wipe out each other's changes (WAL mode, 5-second busy wait). While the database is empty, a `library.json` beside it is imported and renamed `library.json.imported`; an unreadable one stops start-up with a notice and is left alone. Checked by importing a copy of a real library. Not done: a running copy does not see another copy's changes until it restarts.
- Gliff (Omarchy's remote desktop) works beside RDP: `rdm-gliff` runs `gliff-server` on the remote over the system `ssh` and reuses upstream's protocol, transport and CPU decoder crates, pinned to one commit. Mirror or private screen, mouse, keyboard, clipboard text and the remote pointer were checked against a real Omarchy machine (15 Dec 2026). Signs in with SSH keys only, and an unknown host must first be accepted with `ssh` in a terminal. Typing covers the characters on a US keyboard; others need an XKB keymap sent to the server. Not done: clipboard files and images, hardware decoding, choosing which monitor to mirror, Gliff in quick connect. `cargo run --release -p rdm-gliff --example gliff_screenshot -- <host>` prints frame rate and decode times.

Test server: `./test/xrdp/run.sh` (localhost:3390, user `rdm`, password `rdm`).
Run the app: `cargo run -p rdm-app`.

## Phases

Durations assume one developer and are rough.

### 0. Spikes (1–2 weeks) — do these before anything else
These three decide whether the stack holds up.
1. **Headless RDP**: connect to a Windows host with IronRDP (NLA), save a frame as PNG.
2. **Frame blit in GPUI**: paint a changing 1920×1080 RGBA buffer at 60 fps on all three OSes. Measure CPU. GPUI is built for UI, not video, so the open question is how cheaply a full-frame texture can be re-uploaded; fallbacks are tiling the framebuffer or a custom element.
3. **Keyboard**: map GPUI key events to RDP scancodes, including modifier-only presses and non-US layouts. Check what each OS lets the app capture (Alt+Tab, Win/Cmd key).

### 1. Single-session MVP (3–4 weeks)
Host/user/password form → connect → render → mouse and keyboard → disconnect. Certificate prompt with trust-on-first-use. Clear error states (auth failed, unreachable, NLA required).

### 2. The manager (3–4 weeks)
Connection store and groups with inherited settings, sidebar tree, tabbed sessions, edit dialog, OS keychain, quick-connect palette, environment colour tags. Dark and light themes from one set of colour tokens, with a three-way System / Light / Dark control in the title bar. System follows the OS appearance setting and is the default.

### 3. Session quality (3–4 weeks)
Resize with the window (display control channel), HiDPI scale, remote cursor shapes, clipboard text, full screen, automatic reconnect, Ctrl+Alt+Del and other special keys.

### 4. Resources and gateway (4–6 weeks)
RD Gateway, clipboard files, folder-as-drive redirection, audio playback, `.rdp` import/export.

### 5. Ship (2–3 weeks)
CI build matrix, code signing and notarisation, installers, auto-update, crash logs.

### Menus and Settings: ideas not built yet
Menu items:
- **File**: Open Recent (the last few connections), Export as .rdp File…, Duplicate Connection, Edit Connection… (⌘E), Delete Connection.
- **Session** (a new menu, enabled while a session tab is in front): Reconnect, Send Ctrl+Alt+Del, Send other special keys (Windows key, Alt+Tab, Print Screen), Take Screenshot, Share Clipboard on/off for this session.
- **View**: Show/Hide Sidebar, Show/Hide Details Panel, Favourites Only, Collapse/Expand All Groups.
- **Window**: Next/Previous Tab (Ctrl+Tab, Ctrl+Shift+Tab), a list of open sessions to jump to, Merge All Windows once sessions can be torn off.
- **Help**: Release Notes, Report a Problem (opens a GitHub issue with the version filled in), Show Log Folder.

Settings:
- **Library**: show where the library is kept, with Reveal in Finder / Open Folder; re-read it when the window comes to the front, so another running copy's changes show up without a restart.
- **New connections**: defaults for resolution, clipboard sharing, auto-reconnect and keyboard layout (today they come from group settings or the built-in defaults).
- **Sessions**: ask before quitting or closing the window while sessions are open; what to do when a session disconnects (keep the tab, close it, reconnect); reopen the sessions that were open at the last quit.
- **Appearance**: interface density or text size.

### Later
Multi-monitor, session thumbnails/tiling, microphone and smart cards, VNC and SSH, shared team libraries.

## Risks

| Risk | Mitigation |
| --- | --- |
| Frame rendering cost in GPUI | Spike 0.2 first; tile the framebuffer; cap repaint rate. |
| Codec coverage in IronRDP (RemoteFX is supported; H.264/EGFX status needs checking) | Verify in spike 0.1 against Windows Server 2019/2022 and Windows 11; negotiate a supported codec. |
| Keyboard fidelity and system shortcuts | Spike 0.3; may need small per-OS native hooks. |
| GPUI and gpui-component API churn | Pin versions; keep UI thin over `rdm-session`. |
| Linux variety (X11/Wayland, no Secret Service) | Test both; fall back to prompting when no keyring exists. |

## Test hosts
Windows 11, Windows Server 2022, and `xrdp` on Linux, plus one RD Gateway. Run the headless connect test in CI against an `xrdp` container.
