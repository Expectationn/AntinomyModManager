# Antinomy Mod Manager

A modern, dark-themed Windows desktop application built with Rust and **Slint** for managing mod load orders, playsets, Steam Workshop items, Mod Tools, and third-party mod archives across **Crusader Kings III (CK3)**, **Europa Universalis V (EU5)**, **Victoria 3 (VIC3)**, **Hearts of Iron IV (HOI4)**, and **Europa Universalis IV (EU4)**.

---

## Disclaimer

Antinomy Mod Manager is an independent, fan-made utility and is **not affiliated with, endorsed by, or associated with Paradox Interactive AB, Valve Corporation, Nexus Mods, ModDB, LoversLab, MEGA or any other website it works with**. All game names, executables, and trademarks belong to their respective owners.

---

## Features

1. **Multi-Game Support & Dynamic Native Icons**
   - Customizable sidebar switcher for CK3, EU5, VIC3, HOI4, and EU4.
   - Automatically detects game user data folders, game binaries, and Steam Workshop content folders.
   - Extracts game icons directly from your installed `.exe` binaries (falling back to a short name when a game isn't installed).

2. **Persistent Playsets & Load Order Management**
   - Create, Rename, Duplicate, and Delete multiple playsets per game (`playsets.json`), plus a `-debug_mode` toggle.
   - All user configurations, playsets, cookies, profiles, and caches are stored persistently in `%LOCALAPPDATA%\AntinomyModManager` so rebuilding or updating the app never overwrites or loses your modlists.
   - Every change is saved to the game's load order (`dlc_load.json` or `content_load.json`) right away, and **Launch** starts the game executable directly.

3. **Mod Tools Suite**
   - **Conflict Scanner & Compatch Skeleton**: Detects file overrides across enabled mods with unified/side-by-side diffs and generates compatch skeletons.
   - **Mod Scaffolder**: Creates new mod structures with valid `descriptor.mod`, outer `.mod`, and UTF-8-BOM localization.
   - **Clausewitz Validator & BOM Fixer**: Checks localization encodings, bracket balance, descriptors, and missing localization keys.
   - **Live Log Inspector & Localization Studio**: Inspects `error.log`/`debug.log` and edits localization tables.

4. **Smart Mod Installer & Signature Tracking (`.pdx_loader.json`)**
   - Installs `.zip`, `.7z` and `.rar` archives with the bundled `7z.exe`, and repairs or uninstalls mods.
   - Stamps installed mod folders with `.pdx_loader.json` signatures for reliable tracking.

5. **Mod Websites**
   - **Paradox Mods**, **Nexus Mods** and **ModDB** each have a tab with a list of their mods, and a page for each mod with its pictures, description and files. Cards show what is installed, and on Paradox Mods and Nexus Mods what has an update.
   - **Download** opens the site at the right page, inside the app. You log in there the first time; Paradox Mods and ModDB then start by themselves, and on Nexus Mods you press **Slow download**. The app installs the mod and goes back to the list.
   - Paradox Mods and Nexus Mods can be searched and sorted in the app. ModDB only gives apps its newest files, so searching there opens its website.
   - Adult mods on Nexus Mods are left out of the list. **Go to Website** shows everything a site has.
   - Choose in Settings which tabs the top bar has, including the Steam Workshop.
   - **Block ads** in Settings hides the ads on these sites. It is off until you turn it on: ads help pay for the sites, and
     Nexus Mods says downloads are slower without them.

6. **Steam Workshop & Archive Integration**
   - Scans local Steam Workshop subscriptions, generates `ugc_<id>.mod` descriptors, and supports SteamCMD / online Workshop browsing. **Subscribe** opens the mod in Steam, where you subscribe and unsubscribe.
   - Multi-archive downloads (`.zip`, `.7z`, `.rar`, MEGA.nz), plus an optional 18+ third-party mod browser for CK3 (off until you turn it on in Settings, which asks for an adult with a LoversLab account).

---

## Installing

Run `AntinomyModManager-Setup-<version>.exe`. It installs for your Windows account only and needs no administrator rights.
Installing a newer version over an older one keeps everything.

The app looks for a new version when it opens, and shows **Update** at the top when there is one. Nothing is downloaded or
installed until you press it. You can turn the check off, or check by hand, at the bottom of Settings.

To remove the app, use **Installed apps** in Windows' settings;
your playsets, settings and mods stay.

The program isn't signed, so Windows may warn about an unknown publisher the first time.

Signing in to the mod websites needs Microsoft Edge WebView2, which is part of Windows 11.

---

## Privacy

The app has no account of its own, no ads and no usage tracking, and sends nothing to its developer.

- When it opens, it asks GitHub whether there is a new version. GitHub sees your IP address and the version you have. You can
  turn this off in Settings.
- Apart from that check, it contacts only the sites you use in it: Steam, Paradox Mods, Nexus Mods, ModDB, LoversLab and MEGA, and the servers their
  pages load from. Each sees your IP address and what you ask for, under its own privacy policy.
- You sign in on each site's own page. The app doesn't store your passwords. Sign-ins stay on this PC in
  `%LOCALAPPDATA%\AntinomyModManager\browser`; delete that folder to remove them. The app never signs in to Steam: subscribing
  happens in Steam itself.

What the sites show is provided as is, by them and by the mods' authors. Their terms apply when you use them through the app.

---

## Building

You need [Rust](https://rustup.rs/) and the Visual Studio build tools for C++.

```powershell
cargo run --release              # runs the app
.\build_installer.ps1            # builds dist\AntinomyModManager-Setup-<version>.exe
```

Tests, and how the code is laid out, are described in [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md).

---

## License

Copyright © 2026 Expectationn.

Antinomy Mod Manager is free and open-source software licensed under the **GNU General Public License v3.0 (GPL-3.0)**. See [LICENSE](LICENSE) for the full text and [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md) for bundled third-party software notices (including Slint, 7-Zip and Feather Icons).
