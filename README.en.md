<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/logo-dark.svg">
    <img src="docs/logo.svg" height="88" alt="Hayate Library">
  </picture>
</h1>

Hayate Library is an app for organizing and finding your e-books on a bookshelf.
You can add a library folder managed by an app such as calibre or an ordinary folder of EPUBs and comics.
It is a lightweight app for Windows, macOS, and Linux.

[![CI](https://github.com/hayatedayon/hayate-library/actions/workflows/ci.yml/badge.svg)](https://github.com/hayatedayon/hayate-library/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/hayatedayon/hayate-library?sort=semver&display_name=tag)](https://github.com/hayatedayon/hayate-library/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/hayatedayon/hayate-library/total)](https://github.com/hayatedayon/hayate-library/releases)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](LICENSE)
<br>
![Platforms](https://img.shields.io/badge/platform-Windows%20%7C%20macOS%20%7C%20Linux-555)
[![Rust](https://img.shields.io/badge/Rust-1.96%2B-DEA584?logo=rust&logoColor=white)](https://www.rust-lang.org)

<a href="https://slint.dev"><img src="https://raw.githubusercontent.com/slint-ui/slint/master/logo/MadeWithSlint-logo-whitebg.png" alt="Made with Slint" height="48"></a>

[日本語](README.md) | **English**

[Installation](#-installation) · [Usage](#-usage) · [Features](#-features) · [User guide](docs/en/usage.md) · [Project page](https://hayatedayon.github.io/hayate-library/en/) · [Development](#%EF%B8%8F-development)

## 📦 Installation

Download the file for your OS from the [release page](https://github.com/hayatedayon/hayate-library/releases/latest).

Starting with 0.1.1, the file name lists the app, version, OS and CPU architecture in that order. Windows installers include `-setup` and portable builds include `-portable`. On macOS, choose `macos-arm64` for Apple silicon or `macos-x64` for Intel. For portable builds, choose `-portable.zip` on Windows or `-portable.tar.gz` on Linux.

| OS | File | Requirements |
| --- | --- | --- |
| Windows (x64) | `.msi` or `.exe` (NSIS installer) | Windows 10 or later |
| Windows (32-bit) | `.msi` or `.exe` with `x86` in the file name | 32-bit Windows 10 |
| macOS (Apple Silicon / Intel) | `.dmg` | macOS 10.15 or later |
| Linux (x64) | `.deb` / `.rpm` / `.AppImage` | glibc 2.35 or later (Ubuntu 22.04 equivalent), X11 or Wayland |
| Windows / Linux (no install) | `…-portable.zip` / `…-portable.tar.gz` | Same as above |

> [!NOTE]
> Release files are unsigned, so macOS and Windows ask for confirmation on first launch.
>
> - **macOS**: open **Privacy & Security** in **System Settings** (**Security & Privacy** in **System Preferences** on macOS 12 and earlier), then choose **Open Anyway**.
> - **Windows**: on the confirmation screen, select **More info** and then **Run anyway**.

<details>
<summary>Tested environments</summary>

- We tested the app on Linux and Windows (64-bit and 32-bit) hardware.
- GitHub Actions builds and tests the macOS version. Testing on Mac hardware is still pending.
- If you try the app on macOS, please report how it went in [Issues](https://github.com/hayatedayon/hayate-library/issues/new/choose).

</details>

<details>
<summary>Package details</summary>

Use the installer for your OS. You do not need to install Node.js, a browser, or a WebView separately.
The app uses [Slint](https://slint.dev) to draw the interface and can use software rendering when OpenGL is unavailable. For the Linux setting, see [Troubleshooting](docs/en/usage.md#troubleshooting).

- To run the app from a USB drive, choose a portable archive containing a single executable.
  Extract the archive and run the executable. It requires no installation and makes no registry changes.
  Settings and cache files use the same user data folder as the installed version.
- On Linux, the package manager installs required libraries such as fontconfig when you use a `.deb` or `.rpm` package.
  The `.AppImage` uses fontconfig, FreeType, and the X11 or Wayland libraries from your desktop environment.
- On Linux, the folder picker uses xdg-desktop-portal, which comes with desktop environments such as GNOME and KDE.
  If the picker is unavailable, enter the library folder’s path in the location field.
- To open EPUBs in your system’s default app, associate `.epub` files with an EPUB reader.
  For Japanese vertical text, we recommend the companion app [Hayate Reader](https://github.com/hayatedayon/hayate-reader).

</details>

## 🚀 Usage

1. On the library setup screen that appears the first time you launch the app, click **Choose folder**. Select a folder managed by an e-book app or a folder of EPUBs and comics, then press **Save and scan**.
2. Select a book in the cover grid. For books other than ZIP files, press **Open in app** to open it in your system's default app (see [What happens when a book is opened](docs/en/usage.md#what-happens-when-a-book-is-opened) for details).
   - If Hayate Reader is available, the button changes to **Open in Hayate Reader**.
   - For books other than ZIP files, press **Open in another app** next to it to use your system’s default app.

Find the app version in the **About** tab in Settings and use **Copy for report** to copy the details for a bug report.

### [User guide](docs/en/usage.md)

<details>
<summary>User guide contents</summary>

- [Library layout](docs/en/usage.md#️-library-layout)
- [Reading progress and records](docs/en/usage.md#reading-progress-and-records)
- [Syncing between computers](docs/en/usage.md#syncing-between-computers)
- [Data locations](docs/en/usage.md#data-locations)
- [Security](docs/en/usage.md#-security)
- [⚠️ Known limitations](docs/en/usage.md#️-known-limitations)
- [Troubleshooting](docs/en/usage.md#troubleshooting)
- [Verifying downloads](docs/en/usage.md#verifying-downloads)

</details>

## ✨ Features

<img src="docs/screenshot-library.png" alt="Library view" width="860">

<details>
<summary>Book details, bookmarks and highlights, and list view</summary>

![Book details](docs/screenshot-detail.png)

![Bookmarks, notes and highlights made in Hayate Reader](docs/screenshot-marks.png)

![List view](docs/screenshot-list.png)

</details>

<sub>The screenshots show public-domain books. The covers and metadata were created as examples.</sub>

### 📚 calibre libraries and ordinary folders of books

Hayate Library reads cover images and parses `metadata.opf` directly for the title, author, series, tags, publisher, and description. To open a library managed by an app such as calibre, select its folder. You can do this without installing that app.

Without a manager, a folder of EPUB and comic (`.cbz`) files works too: their details and covers are read from inside the files. Register several libraries, such as novels and comics, and switch between them.

Add Aozora Bunko text files (`.txt`) to a folder to list them by title and author. Hayate Library checks the contents of ZIP files from Aozora Bunko and ZIP comics to determine which books to list.

### 🔎 Substring search that works for Japanese

Queries of one or two characters work too. Queries of three or more characters use the SQLite FTS5 trigram tokenizer. Combine it with filters for tags, author, publisher and reading status.

### 🗂️ Group books by series

Group a series, such as a comic series, under a single cover. Open the group to see the volumes in order. If the metadata has no series information, the app can infer the series from titles such as “Hayate Detectives 10 (Hayate Comics).” In an open series, **Continue** opens the next volume to read. The book details also show the next volume.

### ⚡ Stays fast with large libraries

Incremental rescans skip books whose files have not changed. Covers are scaled to fit their cards before they are displayed.

<details>
<summary>How covers are cached and displayed</summary>

The app reuses recently displayed covers, so it can read fewer original images when you return to a shelf. If you save thumbnails to disk, the app can reuse them the next time you launch it. After a scan, the app prepares thumbnails for newly added books in the background.

Even scrolling to the end of tens of thousands of books, only the books near the screen are drawn, the covers you are looking at come first, and memory is given back once it is no longer used.

</details>

### 📖 Opens books in your own reader

Books open in [Hayate Reader](https://github.com/hayatedayon/hayate-reader) if it is installed, or in your system’s default app for that file type. Books in `.zip` files require Hayate Reader.

Books you read in Hayate Reader show how far you got on their cover, and their details offer to continue reading. The bookmarks, notes and highlights you made in Hayate Reader are listed there too, and open the book where they were made. When a book's folder is renamed (as e-book managers do when a title is corrected), its reading records follow it.

Reading statistics count at most one completion per book per day.

### 🔒 Fully local, defense in depth

The app makes no network connections and runs no HTTP server. It applies multiple checks to crafted book data. See [Security](docs/en/usage.md#-security).

When you choose a sync folder, the app writes its records there and your file sync service copies them to your other devices. Hayate has no sync server of its own.

### Formats you can shelve

<details>
<summary>Format requirements</summary>

| Format | Shelved contents |
| --- | --- |
| EPUB (`.epub`) / comic (`.cbz`) | Details and covers are read even in a plain folder |
| Aozora Bunko text (`.txt`) | A notation legend near the start, or a colophon near the start or end |
| Aozora Bunko `.zip` | One visible `.txt` in the Aozora Bunko format |
| MOBI, KFX, PDF and CBT (`.mobi`, `.azw3`, `.kfx`, `.pdf`, `.cbt` and so on) | Put in a folder, they are shelved when their first bytes match; their details and covers are not read |
| Comic `.zip` | At least one image and no `.txt` files, or at least 10 images with all `.txt` files outside the Aozora Bunko format |
| Single text outside the Aozora Bunko format in a `.zip` (fewer than 10 pictures) | Not shelved; can be opened in Hayate Reader |

</details>

## 🛠️ Development

[CONTRIBUTING.md](CONTRIBUTING.md) covers building from source, the development workflow, the app’s architecture, CI checks, and how to build the project page (`site/`).

## 🤝 Contributing

Use the [Issues](https://github.com/hayatedayon/hayate-library/issues/new/choose) templates to report bugs or request features.
Reports from macOS users and details about libraries that do not scan correctly are also welcome.

We accept pull requests with code changes from collaborators only.
See [CONTRIBUTING.md](CONTRIBUTING.md) for details.

## 🧩 The Hayate family

| | App | What it does |
| :---: | --- | --- |
| <img src="https://raw.githubusercontent.com/hayatedayon/hayate-reader/main/src-tauri/icons/128x128.png" width="40" alt=""> | **[Hayate Reader](https://github.com/hayatedayon/hayate-reader)** | EPUB and comic reader with Japanese vertical text support. Read your books |
| <img src="icons/128x128.png" width="40" alt=""> | **Hayate Library** (this repository) | A bookshelf for your e-book library or folders of books. Find a book and open it in your reader |

## 📄 License

The source code is available under the [MIT License](LICENSE) (© hayatedayon).

The app name, logo and icon fall outside the scope of the MIT License.
If you distribute a version with changes to its appearance or features without permission to use the official name or icon, change the name, icon and app identifier.
See [TRADEMARKS.md](TRADEMARKS.md) for the full terms. It ships with the installers and portable builds.

The interface uses [Slint](https://slint.dev) under the [Slint Royalty-free License 2.0](https://github.com/slint-ui/slint/blob/master/LICENSES/LicenseRef-Slint-Royalty-free-2.0.md).
To meet its attribution requirements, the app credits Slint under **Settings** → **Licenses**, and this page displays the “Made with Slint” badge.

<details>
<summary>Bundled software and licenses</summary>

The main dependencies [rusqlite](https://github.com/rusqlite/rusqlite), [quick-xml](https://github.com/tafia/quick-xml), [rayon](https://github.com/rayon-rs/rayon), and [serde](https://github.com/serde-rs/serde) are available under the MIT or Apache-2.0 licenses.
The database uses SQLite, which is in the public domain.
The executable includes [Dokusho UD Gothic](https://github.com/hayatedayon/dokusho-ud-fonts) as its default font ([SIL Open Font License 1.1](https://openfontlicense.org/)).
The app uses system fonts for characters the bundled font doesn’t cover, such as Hangul and Simplified Chinese.

See [THIRD_PARTY_LICENSES.txt](THIRD_PARTY_LICENSES.txt) or the app’s **Licenses** screen for the copyright notices and license texts of bundled software.
The file ships with the installers and portable builds.
Its location depends on the package.

- Windows: the app’s installation folder
- macOS: `Hayate Library.app/Contents/Resources`
- Linux (deb): `/usr/lib/hayate-library`
- Linux (rpm): `/usr/share/doc/hayate-library`
- Portable builds: next to the executable

The Linux AppImage includes system libraries such as libpng. Their licenses are in the AppImage and in `BUNDLED_LIBRARIES.txt` attached to the release. Their source code is in the release’s `*_linux-x64-appimage-sources.tar`.

</details>

Hayate Library is an independent project and is not affiliated with or endorsed by calibre.
Operating system and software names mentioned here are trademarks or registered trademarks of their respective owners.
