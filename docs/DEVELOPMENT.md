# Working on Antinomy Mod Manager

Settings, playsets and sign-ins are in `%LOCALAPPDATA%\AntinomyModManager` on Windows and `${XDG_DATA_HOME:-$HOME/.local/share}/AntinomyModManager` on Linux. Only one copy of the app can be open at a time.

- **Steam Workshop**: the app never signs in to Steam. Browsing needs no account, and subscribing and unsubscribing
  happen in Steam: the app opens the mod there (`steam://`), or its web page if Steam isn't installed. Steam's terms don't
  allow programs to act for an account, so keep it that way. SteamCMD downloads go through the download queue.
- **Paradox Mods**, **Nexus Mods** and **ModDB**: the lists and mod pages come from what the sites offer to programs, without
  an account: the public API of Nexus Mods, the one behind the Paradox Mods website (it has no documentation, so it can
  change), and ModDB's feed of its newest files. Nexus Mods wants apps to be registered with it before they are released to the
  public, and its rules forbid reading its web pages with a program.
- A download opens the site's own page. On Windows, the browser process puts it in the app's window as a child window, so nothing the app
  draws can be in front of it: it is hidden while a dialog is open. On Linux, it opens in a managed top-level WebKitGTK 4.1 window (Wayland-safe) using the same JSON protocol. The person signs in there and starts the download
  themselves (**Download** on Paradox Mods, **Slow download** on Nexus Mods; ModDB starts by itself).
  It takes over downloads of `.zip`, `.7z` and `.rar` files, refuses all others, and stops windows that open by themselves.
  To add a site, add it to `SITES` in `src/sites.rs` and to `src/listing.rs`.
- **Adult Mods (18+)** is off until someone who says they are an adult turns it on in Settings and signs in to LoversLab
  (`loverslab_allowed` in `config.json`). Without a sign-in its tab lists no mods.
- **Adult Mods (18+)** and **Downloads**: you sign in, and pass any browser check, yourself in a WebView2 (Windows) or WebKitGTK 4.1 (Linux) window; the app
  then reads pages and downloads through it, and installs what it downloads.

The browser windows keep their sign-ins in the `browser` folder there: `webview` for LoversLab, MEGA and the mod
sites. Delete it to sign out of all of them.

## Installer

    .\build_installer.ps1

(If PowerShell blocks local scripts, run `powershell -ExecutionPolicy Bypass -File .\build_installer.ps1`.)

builds `dist\AntinomyModManager-Setup-<version>.exe` from the app, `tools/7z.exe`, and the licenses of everything in it.
The version is in `Cargo.toml` and `installer/Cargo.toml`. The setup program and the uninstaller are in `installer/`:

- It installs to `%LOCALAPPDATA%\Programs\Antinomy Mod Manager`, for one account, without administrator rights.
- `--quiet` asks nothing, and `--folder PATH` chooses another folder.
- `--update` is how the app updates itself: it waits for the app to close, installs without asking, and opens it again.
- An update that fails puts the old files back. Uninstalling deletes only the files it installed, never settings or mods.
- With `ANTINOMY_SETUP_TEST` set to a folder, shortcuts go in there and the list of installed apps isn't touched.
- `cargo test --manifest-path installer/Cargo.toml` tests it in a temporary folder.

Neither program is signed.

## Linux Build, Packaging & CI

System build and runtime packages on Ubuntu 22.04 / Debian:

```bash
sudo apt-get install -y \
  libwebkit2gtk-4.1-dev libgtk-3-dev libssl-dev pkg-config \
  libfontconfig1-dev libxkbcommon-dev libwayland-dev libegl1-mesa-dev \
  p7zip-full xvfb libfuse2 file desktop-file-utils python3 curl
```

To build both Linux release packages locally:

```bash
bash linux/package_linux.sh
```

This builds the stripped release binary (with path prefixes remapped), generates a full Linux `THIRD_PARTY_LICENSES.md` from `cargo metadata` / `cargo tree` matching `build_installer.ps1`, validates `linux/antinomy-mod-manager.desktop`, and writes:

- `dist/AntinomyModManager-<version>-linux-x86_64.tar.gz` — binary, licenses, `.desktop` file, `256x256` icon, and user-local `install.sh` / `uninstall.sh` (no `sudo`; installs to `${XDG_DATA_HOME:-$HOME/.local/share}/antinomy-mod-manager` and never touches `${XDG_DATA_HOME:-$HOME/.local/share}/AntinomyModManager`).
- `dist/AntinomyModManager-<version>-x86_64.AppImage` — built via `appimagetool` with `APPIMAGE_EXTRACT_AND_RUN=1` (no FUSE mount required in CI). GTK3, WebKit2GTK 4.1, EGL, and OpenSSL stay system-linked so the AppImage stays small and uses the host distro's GPU/Wayland/WebKit stack.
- `dist/SHA256SUMS-linux.txt` — SHA-256 checksums for both artifacts.

**GitHub Actions CI (`.github/workflows/linux.yml`)** runs on pushes to `main` and `linux-port`, pull requests, and `workflow_dispatch`:

- `linux` (`ubuntu-22.04`, glibc 2.35 for broad compatibility across Ubuntu 22.04+, Debian 12+, Fedora, Arch, and SteamOS): validates desktop/shell files, runs `cargo check --release --all-targets`, `cargo test --release`, a software-rendered headless smoke check (`SLINT_BACKEND=winit-software` + `xvfb-run`), `linux/package_linux.sh`, a temporary-`HOME` smoke test of `install.sh` + `uninstall.sh` + AppImage extraction, and uploads the `dist/` artifacts.
- `windows` (`windows-latest`): runs `cargo test --release` and `cargo test --manifest-path installer/Cargo.toml` to catch Windows regressions.

## Releasing a new version

The app asks GitHub for the latest release of `Expectationn/AntinomyModManager` and offers it if its number is higher. This
works only while the repository is public. For version 1.1.0:

1. Set the version in `Cargo.toml` and `installer/Cargo.toml`, run the tests, and build the Windows installer (plus grab the Linux `.tar.gz`, `.AppImage`, and `SHA256SUMS-linux.txt` from CI or `bash linux/package_linux.sh`).
2. Publish a release with the tag `v1.1.0` and the release files attached:
   `gh release create v1.1.0 dist\AntinomyModManager-Setup-1.1.0.exe dist\AntinomyModManager-1.1.0-linux-x86_64.tar.gz dist\AntinomyModManager-1.1.0-x86_64.AppImage dist\SHA256SUMS-linux.txt --title 1.1.0 --notes "What is new"`

The tag has to be three numbers, and the file has to keep its name. Drafts and pre-releases are not offered. The app compares
the download with the SHA-256 checksum that GitHub gives for it. That finds damaged downloads; it doesn't help if someone
gets into the GitHub account, so protect that with two-factor sign-in.

A copy that setup didn't install, such as one from `cargo run`, opens the release's page instead of updating.

## Run

    cargo run --release                  # the app
    cargo test --release                 # runs the tests
    cargo run --release -- --bench 300   # timings with 300 copies of your mods (0 = your real list)

`$env:SLINT_BACKEND = "winit-software"` draws without the GPU and uses far less memory.

To try it on a copy of your data, set `ANTINOMY_APP_DATA` to a folder holding copies of `config.json` and
`playsets.json`. The game folders named in that `config.json` are still the ones it writes to.

## Tests

The app was first written in Python. Many tests compare with what that version did with the same input: its answers and the
files it wrote are in `tests/expected`. They can't be recorded again, so change one by hand if the app should behave
differently now, and say why in the test. In them, `<HERE>` stands for the test's own folder.

To check the screens without opening a window:

    cargo build --features headless --target-dir target/headless

This build reads commands such as `click 337 71`, `type hello` and `shot picture.png` from standard input, and draws to
picture files. `src/headless.rs` lists them all. It prints what it would open in Explorer instead of opening it, and only
starts with `ANTINOMY_APP_DATA` set. Every folder in that `config.json` has to exist: the app looks for the real one
otherwise. File dialogs still open, so don't press their buttons. The other browser windows
work but stay hidden. `ANTINOMY_TRIAL_SITE` set to an address replaces every mod site, for a made-up one on this PC,
and `ANTINOMY_TRIAL_LISTS` does so for their lists: `/nexus`, `/paradox_mods` and `/moddb` below it. `ANTINOMY_TRIAL_UPDATES` replaces the address of the latest
release; without it, this build doesn't look for updates when it opens.

## Layout

| File | What it does |
|---|---|
| `src/config.rs`, `src/games.rs` | Settings, finding games |
| `src/playsets.rs`, `src/order.rs` | Playset file, moving mods |
| `src/editor.rs` | Selection, undo, filtering, dragging |
| `src/load_order.rs` | Load-order files, launching |
| `src/scan.rs`, `src/workshop.rs` | Finds and classifies mods |
| `src/install.rs`, `src/archive.rs` | Installing, repairing, uninstalling; unpacking with `tools/7z.exe` |
| `src/records.rs`, `src/signature.rs` | Installed LoversLab mods and their updates |
| `src/category.rs`, `src/modpage.rs`, `src/description.rs` | Reads LoversLab's lists, mod pages and descriptions |
| `src/browser.rs` | The browser process: sign-in, pages, pictures, downloads |
| `src/sites.rs`, `src/app/mod_sites.rs` | The mod websites and their switches |
| `src/listing.rs`, `src/app/site_list.rs` | The lists and mod pages of the mod websites |
| `src/mega.rs` | Downloads from MEGA |
| `src/app/downloads.rs` | The download queue |
| `src/steam.rs`, `src/bbcode.rs` | Workshop lists and mod pages |
| `src/steamcmd.rs` | Downloads with SteamCMD |
| `src/app/workshop.rs` | The Workshop tab |
| `src/conflicts.rs`, `src/diff.rs` | Conflicts between mods, comparing and merging files, compatches |
| `src/creator.rs`, `src/loc.rs` | New mods, localization files |
| `src/validate.rs`, `src/release.rs` | Checks, fixes and release packages |
| `src/gamelog.rs` | Reads the game's logs |
| `src/app/tools/` | The Mod Tools tab |
| `src/updates.rs`, `src/app/updates.rs` | Finding and installing new versions of the app |
| `src/lock.rs` | One app at a time |
| `src/app/`, `ui/` | The window |
| `installer/` | The Windows setup program and uninstaller |
| `linux/` | Linux packaging (`package_linux.sh`), user-local `install.sh`/`uninstall.sh`, and `.desktop` entry |
| `.github/workflows/linux.yml` | GitHub Actions CI for Linux (`ubuntu-22.04`) and Windows (`windows-latest`) |
| `tests/` | The tests, with the first version's answers in `tests/expected` |
