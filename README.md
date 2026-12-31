# Antinomy Mod Manager

A launcher bringing streamlined mod downloading and installing from third-party websites and a set of mod tools to aid mod creators during development. The app has zero telemetry, any communication happens only between the client and mod hosting websites, apart from an optional update check on GitHub.

> **Disclaimer:** Antinomy Mod Manager is an unofficial, fan-made project. It is not affiliated with or endorsed by Paradox Interactive, Valve, Nexus Mods, ModDB, LoversLab, MEGA or any other website it works with. All names and trademarks belong to their respective owners.

![Antinomy Mod Manager — Playsets view](docs/screenshots/playsets.jpg)

## Features

**Supported games:** Crusader Kings III, Europa Universalis V, Victoria 3, Hearts of Iron IV and Europa Universalis IV, on Windows and Linux.

### Playsets

- Make, rename, duplicate and delete playsets for each game.
- Reorder mods by dragging, turn them on or off, and undo or redo changes.
- Import playsets from the Paradox Launcher, and export your own to share.
- Freeze Steam Workshop mods in a playset (or selected mods) into local snapshots so automatic Steam updates can't break an ongoing campaign, and unfreeze anytime to switch back and reclaim disk space.
- Changes are saved to the game's load order right away. Launch the game from the app, with debug mode if you want it.

### Downloading and installing

- **Paradox Mods, Nexus Mods and ModDB:** see mods with their pictures, descriptions and files in the app. The download itself happens on the site's own page, and the app installs the mod when it finishes. Paradox Mods has no EU5 mods in the app, and ModDB lists only its newest files.
- **Steam Workshop:** browse and search it in the app. Subscribing happens in Steam. Mods can also be downloaded with SteamCMD.
- **LoversLab (18+):** for CK3 only, and off by default. It needs a LoversLab account. Files hosted on MEGA work too.
- **Archives:** install `.zip`, `.7z` and `.rar` files you already have.
- Repair mods the game can't find, and uninstall the ones you don't want.
- Shows which mods are installed, and which have updates on Paradox Mods, Nexus Mods and LoversLab.

### Mod tools

- **Conflict Scanner:** finds files and objects that several mods change, and mod files that replace the game's own. Compares them side by side and can generate a compatch.
- **Mod Creator:** makes a new mod with its folders, descriptor, thumbnail and localization file.
- **Validator:** checks localization encoding, braces, the descriptor and missing texts. It can fix the encoding, add placeholder texts, and pack the mod into a `.zip` for release.
- **Log Viewer:** shows the game's logs with repeats collapsed, and filters them by mod.
- **Localization:** adds texts, copies missing ones to other languages, and finds unused keys.

## Installing

Get the latest version from the [Releases](https://github.com/Expectationn/AntinomyModManager/releases/latest) page.

### Windows

Run `AntinomyModManager-Setup-<version>.exe`. It doesn't need administrator rights.

The installer isn't signed, so Windows may warn about an unknown publisher. Signing in to mod websites needs Microsoft Edge WebView2, which comes with Windows 11.

To update, press **Update** in the app when it appears. To remove the app, use **Installed apps** in Windows' settings. Your playsets, settings and mods are kept either way.

### Linux

First install WebKitGTK 4.1 and 7-Zip:

| Distribution | Command |
|---|---|
| Ubuntu, Debian | `sudo apt install libwebkit2gtk-4.1-0 p7zip-full` |
| Fedora | `sudo dnf install webkit2gtk4.1 p7zip p7zip-plugins` |
| Arch | `sudo pacman -S webkit2gtk-4.1 7zip` |

Then use either the AppImage:

```bash
chmod +x AntinomyModManager-<version>-x86_64.AppImage
./AntinomyModManager-<version>-x86_64.AppImage
```

or the archive, which adds the app to your application menu:

```bash
tar -xzf AntinomyModManager-<version>-linux-x86_64.tar.gz
cd AntinomyModManager-<version>-linux-x86_64
./install.sh
```

To update, download the new version from the Releases page. To remove an app installed from the archive, run `~/.local/share/antinomy-mod-manager/uninstall.sh`. Your playsets, settings and mods are kept.

## Privacy

- The app collects nothing about you and sends nothing to its developer.
- It connects to the sites you use in it: Steam, Paradox Mods, Nexus Mods, ModDB, LoversLab and MEGA, and the servers their pages load from. They see your IP address and what you ask for, and their own privacy policies apply.
- When it opens, it asks GitHub whether there is a new version. You can turn this off in Settings.
- You sign in on each site's own page, and the app doesn't store your passwords. It never signs in to Steam.
- Sign-ins stay on your computer. To remove them, delete the `browser` folder in `%LOCALAPPDATA%\AntinomyModManager` on Windows or `~/.local/share/AntinomyModManager` on Linux.

## FAQ

**Q: Where is macOS support?**

A: As the only contributor of this project, a real obstacle is that shipping depends on what hardware (and in this case, software) I own. I don't own a Mac device, and neither do I want to ship something untested.

**Q: Will you increase support to more Paradox games in the future?**

A: In the future, yes, of course. I worked with the Paradox games I already own, which are the five games you see now. Whenever I get my hands on more games, I will introduce support for them, without a doubt.

**Q: Can I become a contributor for this project?**

A: Yes, of course. You can fork it as well.

1. For anything bigger than a small fix, [open an issue](https://github.com/Expectationn/AntinomyModManager/issues) first to talk it over.
2. Fork the repository and make a branch for your change.
3. Build the app as described [below](#building). [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md) explains how the code is laid out.
4. Run the tests with `cargo test --release`.
5. Open a pull request that says what you changed and how you tested it.

Contributions are released under the project's license, GPL-3.0.

## Building

You need [Rust](https://rustup.rs/) on both systems.

### Windows

You also need the Visual Studio build tools for C++.

```powershell
cargo run --release         # runs the app
.\build_installer.ps1       # builds the installer into dist\
```

If PowerShell blocks the script, run `powershell -ExecutionPolicy Bypass -File .\build_installer.ps1`.

### Linux

On Ubuntu or Debian:

```bash
sudo apt install libwebkit2gtk-4.1-dev libgtk-3-dev libssl-dev pkg-config \
  libfontconfig1-dev libxkbcommon-dev libwayland-dev libegl1-mesa-dev \
  p7zip-full desktop-file-utils python3 libfuse2

cargo run --release             # runs the app
bash linux/package_linux.sh     # builds the AppImage and the archive into dist/
```

## License

Copyright © 2026 Expectationn.

Licensed under the [GNU General Public License v3.0](LICENSE). Third-party software is listed in [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md).
