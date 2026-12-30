# Third-Party Licenses & Notices

Antinomy Mod Manager is licensed under the **GNU General Public License v3.0 (GPL-3.0)** — see [LICENSE](LICENSE).

This project bundles or depends on the following third-party software. The copy of this file that comes with the
installed app also lists every Rust library, with the text of its license, and holds the texts in [licenses](licenses).

---

## Bundled Binaries

### 7-Zip (`tools/7z.exe`, `tools/7z.dll`)
- **Author:** Igor Pavlov
- **Website:** https://www.7-zip.org/
- **License:** GNU LGPL v2.1+ (with unRAR license restriction for RAR decompression code; some parts under BSD 3-Clause / public domain).
- **License texts:** [licenses/7-Zip.txt](licenses/7-Zip.txt) and [licenses/LGPL-2.1.txt](licenses/LGPL-2.1.txt)
- **Source Code:** Available from https://www.7-zip.org/download.html (version 26.01, unmodified). Under GNU LGPL v2.1 (§4/§6), a written offer is hereby made, valid for at least three years from distribution of this binary, to provide the exact corresponding source code for bundled 7-Zip 26.01 (`7z2601-src.7z`) upon request via https://github.com/Expectationn/AntinomyModManager for no more than the cost of physically performing source distribution.
- **Notice:** The unRAR decompression code included in 7-Zip may not be used to reverse-engineer the RAR compression algorithm.

### WebView2 Loader
- **Owner:** Microsoft Corporation
- **License:** BSD 3-Clause, see [licenses/WebView2-Loader.txt](licenses/WebView2-Loader.txt)
- **Note:** Built into the app by the `webview2-com` library. It finds the WebView2 Runtime on the PC.

---

## Artwork

### Feather Icons (`ui/icons`, except the app's own icon)
- **Author:** Cole Bemis and contributors
- **Website:** https://feathericons.com/
- **License:** MIT, see [licenses/Feather.txt](licenses/Feather.txt)
- **Note:** Some icons were changed or drawn in the same style.

---

## Code

### Python's `difflib` (`src/diff.rs`)
- **Owner:** Python Software Foundation
- **Copyright:** © 2001 Python Software Foundation; All Rights Reserved
- **Website:** https://github.com/python/cpython
- **License:** PSF License Version 2, see [licenses/Python.txt](licenses/Python.txt)
- **Note:** Comparing texts follows `SequenceMatcher` and its helpers, rewritten in Rust with some changes. Python itself is not included.

---

## Main Libraries

| Library | License | Project URL |
| :--- | :--- | :--- |
| **Slint** | GNU GPL v3.0 | https://slint.dev/ |
| **wry** & **tao** | Apache-2.0 / MIT | https://github.com/tauri-apps/ |
| **image** | Apache-2.0 / MIT | https://github.com/image-rs/image |
| **scraper** | ISC | https://github.com/rust-scraper/scraper |
| **ureq** | Apache-2.0 / MIT | https://github.com/algesten/ureq |
| **windows** | Apache-2.0 / MIT | https://github.com/microsoft/windows-rs |

---

## Not Bundled

### Microsoft Edge WebView2
- **Owner:** Microsoft Corporation
- **Note:** The sign-in windows use the WebView2 Runtime that is part of Windows 11 and can be added to Windows 10.

### SteamCMD
- **Owner:** Valve Corporation
- **Note:** SteamCMD is **not** bundled with Antinomy Mod Manager. If a user invokes SteamCMD downloads, it is downloaded directly from Valve's CDN and remains subject to Valve's Steam Subscriber Agreement.
