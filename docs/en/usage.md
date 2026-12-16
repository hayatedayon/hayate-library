# Hayate Library User guide

[README](../../README.en.md)

## 🚀 Usage

The controls are listed in the table below.

| Control | Action |
| --- | --- |
| Search box | Searches titles, authors, tags and series. Queries of three or more characters use the full-text index; shorter ones use a plain substring match. While searching or filtering, the number of matches is shown above the list. When nothing matches, the app says so and offers **Clear search** and **Clear all filters** |
| Search in | The select left of the search box switches between **Books** and **Notes & highlights** (<kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>F</kbd> also switches and goes to the search box; <kbd>↑</kbd> <kbd>↓</kbd> on the select). **Notes & highlights** searches, across all books and by substring, the text you highlighted in Hayate Reader, your notes, and the headings and openings of bookmarks (three or more characters use the full-text index; shorter ones use a plain substring match). Results come newest first with the book, authors, the matching passage (a little around it), the kind (bookmark, note or highlight, with its colour) and the date. Click one, or press <kbd>Enter</kbd>, to open the book in Hayate Reader at that place without opening the details (if Hayate Reader is not found, it goes to the book's details). <kbd>Shift</kbd>+<kbd>Enter</kbd> or **Book details** opens the details. What you marked on other computers is merged by the same rules as in the details. At most 200 results are shown. The words that matched are emphasised in bold and colour (in the passage, the note and the bookmark heading; case is ignored, while full-width and half-width forms and kana types are different characters, exactly as in the search itself) |
| **Books you are reading** | Above the list, the books you are partway through in Hayate Reader, most recently read first. Clicking one opens it from where you left off, without opening the details (when Hayate Reader is not found, it opens in the OS default app, like **Continue reading** in the details). The round **Details** button (an "i") on each book opens its details. Hidden while searching, filtering or inside a series, and when the window is short |
| Sort menu | Sort by title, author, recently added, or recently read. The order you choose is kept for the next launch. Numbers in titles sort as numbers (1, 2, 11). With series grouped, a series is placed by the volume you read most recently, and its volumes stay in volume order. Sorted by recently read, going back from a series re-sorts the list, so the books you just read move up |
| **Filter** | Combine tags, author, publisher, reading status, favorites, a minimum rating and a collection. Choosing several tags shows only books that have all of them. The button turns blue while a filter is on |
| View | Large, medium or small covers, or a list with one book to a row (with its series, volume and progress). The choice is kept for the next launch |
| **Group by series** | Collapse each series into a single cover (on by default). An open series offers **Continue** with the volume part read, or the one after the last volume finished |
| The cover in the details | Shows it at full size. Click it or press <kbd>Esc</kbd> to close |
| **Next volume** in the details | Moves to the details of the next volume of the series. Books opened in Hayate Reader offer the next volume at their last page too, all the way to the end of the series (see "What happens when a book is opened") |
| **Bookmarks, notes and highlights** in the details | The bookmarks, notes and highlights made in Hayate Reader, in the order of the book (a highlight shows the words it was drawn over, beside a bar of its colour). **Read from here** opens the book there in Hayate Reader |
| **Finished on / time spent reading** in the details | The days you finished the book that Hayate Reader recorded (several if you read it again) and the total time spent on it, including time read on other computers. A book you mark finished by hand counts that day as the day it was finished |
| **Export the book list** in the settings (**Data** tab) | Saves the books in the list you are looking at (with its search, filters and order; a series is listed volume by volume) with **Export as CSV** or **Export as JSON**. You choose where to save it in a dialog, and nothing is written until you do. To export every book, clear the search and filters first. The columns are title, authors (translators and others get their role, as in `Name (trl)`), series, volume, publisher, tags, format, path, status, favorite, rating, collections and finished (the latest day). The CSV is UTF-8 with a BOM, so Excel opens it as it is; a cell that begins with `=` `+` `-` `@` or their full-width forms `＝` `＋` `－` `＠` gets a leading `'` so a spreadsheet does not run it as a formula. The JSON keeps authors, tags, collections and every finished day as arrays |
| **Duplicate books** in the settings (**Data** tab) | Lists books you may have more than once, group by group: **Same file** (identical contents) and **Same title and author** (another format or edition; differences in full-width and half-width characters, case and spaces are ignored, and books without an author are not compared). Each book shows its place in the library, its format and its size, and pressing it (<kbd>Enter</kbd>) opens its details. **Nothing can be deleted here**: look at the files in your file manager and decide which to keep. The first time, only the books whose size matches another book and that have no fingerprint yet are read to make one (kept in the cache, so later openings read nothing); books that could not be read (for example a NAS that is disconnected) are only counted |
| **Reading statistics** | Books finished and time spent reading by year and by month, with the books finished in the chosen month (press one to open its details) and the time of each day, as bars and numbers (the numbers are always shown in text too). Move between rows with Tab and choose with Enter. Open it with the **Reading statistics** button above the library and close it with <kbd>Esc</kbd>. In a narrow window, the button is shown as a chart icon |
| **Show in folder** in the details | Opens the place where the book's file is in your file manager, with the file selected where possible (on Linux through `org.freedesktop.FileManager1`; if that is not available, the parent folder is opened). If the book is not found (a NAS or an external drive is disconnected), it says so and opens nothing. Reach the button with <kbd>Tab</kbd> and press it with <kbd>Enter</kbd> or <kbd>Space</kbd> |
| **Reading status** in the details | Mark a book unread, reading or finished by hand - handy for paper books or books read in another reader. Set it back to Automatic to follow Hayate Reader's record |
| **Favorites and ratings** in the details | Add or remove a favorite. Choose one to five stars or select No rating to clear it |
| **Collections** in the details | Enter a name and choose Create and add, or pick an existing collection to add or remove the book. A book can be in several collections. Add all volumes puts every currently indexed volume of the series in the selected collection |
| **Collections** in Settings (**Data** tab) | Select a collection to rename or delete it. Confirm deletion to remove the collection. The book files stay in the library |
| **Scan** | Refresh the list after adding, removing or moving books. The app also scans for changes in the background when it starts, and refreshes the list if books were added or removed |
| **Settings** (gear) | Split into **General**, **Library**, **Sync**, **Data** and **About** tabs (move between them with <kbd>←</kbd> <kbd>→</kbd>, <kbd>Home</kbd> and <kbd>End</kbd>); it opens on **General** each time. Add, switch or remove libraries, change the display language (日本語 / English), the theme (light / dark), whether scaled-down covers are kept, and the folder to sync between computers through. The language and the theme follow the OS by default |
| Books without a cover | Get a cover set with their title and author. Its colour comes from the title, so they stay easy to tell apart |
| Narrow windows | The header buttons shrink to icons one by one as the window narrows (hover over one for its name), and fit on one row under the search box. Book details and settings fill the window, and the books you are reading fold into one low row |
| Library switcher | Appears in the header once two or more libraries are registered. It shows the library's name (set one in the library list in **Settings**; without one, the folder name), and the open list shows each full location (a library that cannot be reached is marked as such). Each library keeps its own cache, so switching does not rescan |
| Window | Opens at the size and place it was last closed at. On Linux, the whole window is scaled to your desktop's text size setting (GNOME's "Large Text" / text scaling factor, and the like) |
| <kbd>/</kbd> / <kbd>Ctrl</kbd>+<kbd>F</kbd> | Go to the search box |
| <kbd>←</kbd> <kbd>→</kbd> <kbd>↑</kbd> <kbd>↓</kbd> | Move between the books in the list. <kbd>↓</kbd> in the search box goes to the first book, and <kbd>↑</kbd> on the top row goes back to the search box |
| <kbd>Home</kbd> / <kbd>End</kbd> | Go to the first / last loaded book |
| <kbd>PageUp</kbd> / <kbd>PageDown</kbd> | Scroll the list by a screen |
| <kbd>Enter</kbd> / <kbd>Space</kbd> | Open the details of the selected book. In **Books you are reading**, open the selected book from where you left off (<kbd>Tab</kbd> moves between buttons and fields) |
| <kbd>I</kbd> | In **Books you are reading**, open the details of the selected book |
| <kbd>Esc</kbd> / <kbd>Backspace</kbd> | Close the details or settings, close the filters, or go back from a series (<kbd>Backspace</kbd> only goes back from a series). In the search box, clears what you typed |

The app version appears in the “About” tab in Settings. Click “Copy for report” to copy the app name, version, OS and CPU architecture together.

## 🗃️ Library layout

Hayate Library reads both libraries of book folders with a `metadata.opf` each (as e-book managers such as calibre create them) and plain folders of books, even mixed in one library:

```
Library/
├── Author Name/
│   └── Book Title (123)/      an OPF book folder
│       ├── metadata.opf       required
│       ├── Book Title.epub    required (at least one book file; .cbz, .mobi, .kfx, .pdf and other formats work too)
│       └── cover.jpg          optional (jpg, jpeg, png, webp, or gif; the first of these in that order wins if several exist); otherwise the cover inside the book file
├── Comics/
│   └── Hayate Saga 01.cbz     a book just put in a folder; its details and cover are read from inside it
├── E-books/
│   └── novel.azw3         a book just put in a folder; MOBI, KFX, PDF and CBT are not read, and the title is the file name
└── Aozora Bunko/
    └── kokoro.txt             an Aozora Bunko text; its title and author are read from its header
```

- **OPF book folders**: a folder with both `metadata.opf` and a book file (an `.epub`, `.cbz`, `.cbt`, `.mobi`, `.azw`, `.azw3`, `.prc`, `.kfx`, `.azw8`, `.kfx-zip`, `.pdf`, or an Aozora Bunko text `.txt`). A folder without a book file is ignored. Several formats in one folder still make one book, and the list shows the file of the format that comes first (by default in the order EPUB, CBZ, KFX, AZW3, MOBI, PDF, CBT; see below). If a format has two or more files (for example `.mobi`, `.azw` and `.prc` are all MOBI), the first by extension in that order (by default `.mobi`, `.azw`, `.prc`) wins, and for the same extension, the first by file name. The title, author and other details come from `metadata.opf`, and the cover from `cover.jpg`. Without `cover.jpg`, an `.epub` or `.cbz` uses the cover inside it, and the other formats are not read and get a cover made from the title and author. A `.txt` counts as a book only when the folder has no other book file. A text book says "Format: Aozora Bunko text" in its details, and "Text" in the list view ("Comic" for a comic).
- **Plain folders**: the scan follows folders eight levels deep looking for `.epub`, `.cbz`, `.txt`, and `.zip` files. In a folder without a `metadata.opf`, each `.epub` and `.cbz` is a book of its own. An EPUB's details come from its own package document (EPUB 3 series included) along with its cover; a comic's come from its `ComicInfo.xml`, and its first page by name is the cover. A book without a title is called by its file name. A `.mobi`, `.azw`, `.azw3`, `.prc`, `.kfx`, `.azw8`, `.kfx-zip`, `.pdf` or `.cbt` put in a folder without a `metadata.opf` is also a book of its own. Only those whose first bytes match the format are shelved, and the inside of the book is not read, so the title is the file name (without the extension) and the cover is a stand-in cover made from the title. A `.kepub` or `.ibooks` is an EPUB inside, so its details and cover are read like those of an `.epub`; if that fails, it is shelved without being read. A MOBI, KFX, PDF or CBT file, such as a `.mobi` or `.pdf`, whose first bytes do not match its format is not shelved, and counts in the errors of the scan result.

When the same book is in several formats in the same folder, the list shows the file of the format that comes first in the order you set.
You change the order in Settings, under "Library", in "Formats to show first", with the up and down buttons of each item.
Unchanged, the order is EPUB, CBZ, KFX, AZW3, MOBI, PDF, CBT, Aozora Bunko text.
For EPUB, KFX and MOBI, the "File types" button opens the item so you can also reorder the extensions it contains (for MOBI, `.mobi`, `.azw` and `.prc`).
The files that are not shown in the list appear under "Other formats" in the book's details, in the same order.
A changed order is applied once, when you close the settings, and the folders are not read again.
Favorites, ratings, finished marks and collections belong to the book, so changing the order does not remove them.
The reading position, bookmarks and highlights, on the other hand, are kept for each file, so when the file shown in the list changes, you see the records of another file and the place you continue from may change.
This order is a setting of Hayate Library on this computer only; it does not affect Hayate Reader or syncing between computers.

### Aozora Bunko texts and ZIP files

- **Aozora Bunko texts**: a `.txt` in a plain folder is shelved only when it is laid out as an Aozora Bunko text (the notation legend "【テキスト中に現れる記号について】" near the top, or a "底本：" colophon near the start or end). Other `.txt` files are left alone, since a text file need not be a book. Both the Shift_JIS files Aozora Bunko publishes and copies converted to UTF-8 (or UTF-16 with a byte order mark) are read, with CRLF, LF or CR line breaks. The first line of the header is the title and its last line the author (when the last line is a translator, ending in 訳, the line before it is the author and the translator is listed after them; a run of 9 or more lines is not a header and gives no author). These books have no cover.
- **`.zip` files**: a zip in a plain folder is inspected for texts and pictures (JPEG, PNG, WebP, GIF, including folders; `__MACOSX` and hidden files do not count). A single text in the Aozora Bunko format is shelved as text, regardless of illustrations. With no Aozora Bunko text and at least 10 pictures, it is shelved as a comic even with two or more description texts. With no texts, one picture is enough. Several texts including an Aozora Bunko text are ambiguous and are not shelved. A single text outside that format with fewer than 10 pictures opens in Hayate Reader as text, but is not shelved here, just like an ordinary `.txt` placed in a folder. Other zips, including invalid ZIP files, are skipped without counting as errors. Each text is capped at 32 MiB after extraction. Zip books open only in Hayate Reader, to avoid sending them to the OS archive extractor.
### Folder locations and scanning rules

- On first launch, the setup screen is pre-filled with the default location (`Books` in your home folder) if that folder exists.
- A library on a network share, such as a NAS, can be used as well. On Linux, if you connected to it from your file manager ("Connect to Server"), you can enter the location your file manager shows, such as `smb://nas/books` — just connect to the share first. On Windows, enter `\\nas\books`.
- The scan skips books, covers, and folders that are symbolic links because they can point outside the library (see [Security](#-security) for the checks when opening a book).
- A package document or `ComicInfo.xml` that declares XML entities, or a package document larger than 2 MB, is not read (in an OPF book folder, it is counted as an error in the scan result). An EPUB or comic whose inside cannot be read is counted as an error too.

### What happens when a book is opened

- Pressing **Open in app** (**Open in another app**) opens the book with your system's default application, except for ZIP books, which open only in Hayate Reader.
- **Open in Hayate Reader** starts Hayate Reader directly and hands it the book.
- The default application for a text file is usually an editor, so text books are best opened in Hayate Reader.

- Hayate Reader is looked for in `reader-app.json`, which the reader leaves in the shared folder (see the table under "[Reading progress and records](#reading-progress-and-records)") when it starts, and in the places its installers use (`hayate-reader` on the `PATH` on Linux, `/Applications/Hayate Reader.app` on macOS, `Hayate Reader` under `%LOCALAPPDATA%` and `Program Files` on Windows). An AppImage or portable copy is found once it has been started. An executable that is not named after Hayate Reader is never started.

- When a book is opened in Hayate Reader, Hayate Library writes up to 100 links to the next volume, starting with the volume you opened, to `library-next.json` in the apps' shared data folder. The reader reads it at the last page and offers to open the next volume. Only this app writes the file; the reader only reads it. To open a book at one of its bookmarks, the reader is given `--bookmark=<the bookmark's id>`.
- Before opening, the app checks that the file is a ZIP archive (the EPUB container format). On Linux it also refuses files whose detected content type is not `application/epub+zip`. (A comic is refused unless it is detected as `application/vnd.comicbook+zip` or a ZIP.) This prevents, for example, a script renamed to `.epub` from being opened by something other than your reader. A text book is refused if its start holds a NUL byte (an executable, say) or begins with `#!` (a script), and on Linux if its detected type is not `text/`.
- On Linux, the app first checks that an application is associated with EPUB files. Without this check, a file manager may open the containing folder and the action would still appear to succeed. On Linux, if no app is associated with EPUB files, set a default reader with:

  ```sh
  xdg-mime default <your-reader>.desktop application/epub+zip
  ```

  Replace `<your-reader>.desktop` with your EPUB reader's `.desktop` file name.

## Reading progress and records

In the filter panel, besides reading status, favorites, rating, collections, author, publisher and tags, you can filter for **Unshelved** books (not in any collection) and **Duplicates** (same file or same normalized title and author).
Click **Select** in the stats bar to enter multi-select mode and add/remove selected books or series to/from a collection or update their reading status (Finished, Reading, Unread, Automatic) in one step. Inside a series view, **Batch edit** selects all volumes in that series for the same batch actions.

[Hayate Reader](https://github.com/hayatedayon/hayate-reader) records where you stopped reading, in a folder both apps share. This app reads it to draw a progress bar on the cover, mark finished books, and offer the "recently read" sort order.

| OS | Shared folder |
| --- | --- |
| Linux | `$XDG_DATA_HOME/com.hayatedayon.hayate-shared/` |
| macOS | `~/Library/Application Support/com.hayatedayon.hayate-shared/` |
| Windows | `%LOCALAPPDATA%\com.hayatedayon.hayate-shared\` |

In the apps' shared data folder on this computer, reading positions are in `reading-state.json`, and bookmarks, notes and highlights in the `annotations/` folder (one file per book, listed in its `index.json`).

- Only the reader writes the files of reading positions, bookmarks, notes and highlights; this app only reads them.
- Without Hayate Reader the file does not exist and nothing changes. Progress from other readers cannot be known.
- A reading status you set by hand in a book's details (unread, reading or finished) is saved in this app's own `reading-marks.json`, not in the shared file, and shown on top of the reader's record. Whichever happened last wins: read the book in Hayate Reader after marking it and the reader's record shows; mark it again and your mark shows.
- Hayate Reader's shared file keeps every book read, with no limit on their number, but the reader drops the oldest reading records first if `reading-state.json` would grow past 64 MiB. Removing a book from the reader's "Recently read" also removes its record from that file. So books the reader's record says you finished are noted in this app's `reading-history.json`, and still show as finished after the reader's record of them has gone. The note is used when there is no current Hayate Reader record. A status set by hand takes precedence if it is at least as recent as the reading time in the note.
### Time spent reading and dates finished

**The reading log** (the days you finished books and the time and characters read) is in `reading-log.json`. Hayate Reader writes only its own computer's part, and this app reads and adds them up (time is added across computers per day and per book, and the same book finished on another computer within 24 hours counts once, as the same read-through). The log is kept only on your computer and in the sync folder and is never sent anywhere; the location of a book file is not written to it. A book you marked finished by hand in the shelf counts the day you marked it (this computer's local date), unless Hayate Reader's record is within 24 hours of it, in which case only the reader's record counts. If `reading-log.json` is missing or damaged, or in a newer format than Hayate Library supports, Hayate Library treats it as empty.

### Searching annotations and matching moved books

- Bookmarks, notes and highlights are read from `annotations/`, one book's file at a time, when its details open.
- For searching notes and highlights across books, what is in `annotations/` is also copied into the cache (`library-*.db`) as a search index. It can be rebuilt; with 100,000 annotations on 3,000 of 20,000 books, the cache is about 130 MB (the index about 85 MB).
- Records are tied to books by path, but each also keeps the book file's fingerprint (made from its size and the contents of its beginning and end). When a book's path changes - an e-book manager renames a book's folder when its title is corrected, for instance - the next scan finds the book by its fingerprint and ties its reading position, bookmarks, the status you set by hand and the note of it being finished back to it. Statuses and notes made while their book could not be read (a disconnected NAS, say) are given a fingerprint after a scan too.
- What is read is copied into the cache to match it against your books, and re-read only when the file's timestamp changes.
- Once syncing between computers is set up, other computers' records are shown too (see "Syncing between computers" below).

## Syncing between computers

In **Settings**, "Sync between computers" takes a folder that something else keeps the same on your computers - a file sync service, a share on a NAS - and shares your records with your other computers through it. Both apps read the same `sync.json` in their [shared data folder](#reading-progress-and-records) on this computer, so changing it in either app changes it for both.

- A book read in Hayate Reader on another computer gets its progress bar or "finished" band here too, and its details list the bookmarks, notes and highlights made there (**Read from here** opens it there in the reader, which takes in the other computer's records as well). When several computers hold a record of the same book, the one read last is used, and for the same moment the one further along.
- The reading statuses you set by hand, and the note of the books you finished, are shared too. Where two computers set a status on the same book, the later one wins. Setting a book back to "Auto" is shared as well.
- Library also syncs favorites, ratings, collection names and memberships. The latest change to each item wins, including removals. Collections created separately with the same name keep their own IDs and appear as separate entries. Imported changes stay on this computer after syncing is turned off.
- A book is recognised by its file's fingerprint, so each computer can keep it in a different folder. Records from another computer are shown only if this computer's library has a file with the same fingerprint. A change such as rewriting a book's metadata makes it count as another book if it changes the fingerprint.
- The reading logs of other computers' Hayate Reader (`hayate-sync/devices/<computer's name>/reader/reading-log.json` in the sync folder) are added to the time spent in the details and to the statistics. They are only read, and this computer's copy in the folder is not read, so nothing is counted twice.
- In the folder, each computer gets a folder of its own (`hayate-sync/devices/<computer's name>/`), and this app writes only `library/marks.json` in it. Hayate Library only reads other computers' folders, so separate copies of the app cannot cause the syncing service to make a conflicted copy by writing to the same file. Where the books are kept is never written.
### When changes appear

- Library saves edits in input order and shows the saved values in the book's details. It writes to the sync folder after editing pauses. Closing the window waits for pending edits and the sync write to finish.
- Other computers' records are taken in again when you come back to the window, and every 10 seconds while it is open, if the folder's timestamps changed; the cards in the list and the open details show them (the order and the filters change the next time the list is shown again for reader progress and status). Open lists filtered by favorites, ratings or collection refresh when records arrive. What you read in Hayate Reader on this computer shows up at the same times.
- Stopping syncing takes other computers' reader records off the shelves. The statuses set by hand and the notes of finished books taken in so far stay, as this computer's own.

## Data locations

The two tables below show Hayate Library's files and where it stores them. Reading progress, and the sync setting `sync.json`, are in a separate folder shared with Hayate Reader.

| File | Contents |
| --- | --- |
| `library-lib-1.db`, `library-lib-2.db`, … | A cache for each library |
| `thumbnails-lib-1/`, … | The scaled-down covers |
| `settings.json` | The settings you save |
| `preferences.json` | The sort order, view and language |
| `reading-marks.json` | The reading statuses you set by hand |
| `book-organization.json` | Favorites, ratings, collections and their removal records |
| `reading-history.json` | The note of the books you finished |
| `window-state.json` | The window's size and place |

| OS | Location |
| --- | --- |
| Linux | `$XDG_DATA_HOME/com.hayatedayon.hayatelibrary` (usually `~/.local/share/com.hayatedayon.hayatelibrary`) |
| macOS | `~/Library/Application Support/com.hayatedayon.hayatelibrary` |
| Windows | `%LOCALAPPDATA%\com.hayatedayon.hayatelibrary` |

Since each library keeps its own cache, switching between libraries does not rescan; removing a library from the list deletes its cache and leaves the books themselves untouched. The database is only a cache; it can be deleted at any time and rebuilt by scanning again (statuses you set by hand live in `reading-marks.json` and are kept).

If `settings.json` does not exist, the app treats the launch as a first run and asks for your library location. Entering a folder that is not registered adds it as a library. On Linux and macOS, these files are created so that only your user account can read and write them; on Windows, they are stored in your per-user app data folder.

## 🔒 Security

Book titles, descriptions, and the files in your library are treated as untrusted data that anyone could have crafted. Hayate Library layers the following defenses.

| Layer | Defenses |
| --- | --- |
| **Architecture** | There is no HTTP server, so the app cannot be controlled over the network or from other applications or websites. The interface is a native one, not built on web technology (HTML or JavaScript), so there is nothing that could run a script from a book's data. The interface does not handle file locations; it refers to books by ID. |
| **User interface** | Titles, authors, descriptions and the like are all shown as plain text. Description HTML is turned into text that keeps only paragraphs, line breaks and lists; scripts and similar content are dropped entirely. No images or links are ever loaded. |
| **Files** | Only regular files whose resolved location (after following symbolic links) is inside the library folder are displayed or opened. This is checked every time a file is used, not only during scans. Books are opened without going through a shell, so characters such as `&` or `$` in a path are never interpreted. |
| **Stored data** | On Linux and macOS, the cache and settings files are created so that only your user account can read and write them. On Windows, they are stored in your per-user app data folder (`%LOCALAPPDATA%`). |

The main defenses are covered by automated Rust tests and by end-to-end tests that drive the real app. If you find a vulnerability, please report it privately as described in [SECURITY.md](../../SECURITY.md) instead of opening a public issue.

## ⚠️ Known limitations

- The macOS version has not been tested on real hardware yet (see "Installation" above). Neither has **Show in folder** on macOS (Finder) and Windows (Explorer) been tried on a real machine.
- If the process is force-quit, recent edits may be lost before they appear in the book's details. Edits saved on this computer reach the sync folder on the next launch.
- The author line of a card in the list is limited to two lines; with three or more long names the end is cut with "…" (the details show everyone).
- Covers are shown scaled down in the list. Click the cover in a book's details to see it at full size.
### Keeping and refreshing scaled-down covers

- Scaled-down covers are kept in the app data folder by default (this can be turned off in **Settings**). Expect around 100KB per book. The covers of books a scan adds (up to 60) are made and kept before they are shown; when more are added at once (a first scan, say), each is made when it is first shown.
- When you replace a cover, the next scan (including the background scan at every launch) replaces that book's scaled-down cover with the new one. Replacements are detected by the modification time and size of the cover file (such as `cover.jpg`) or the book file, so a replacement that leaves both unchanged goes unnoticed. Adding or removing a `cover.jpg` changes the book folder's modification time, so the next scan notices it (a book that used the cover inside its book file switches to the added `cover.jpg`, and switches back if you remove it). It goes unnoticed where the folder's modification time does not change (rewriting a file's contents in place) or the file system does not keep one. A loose EPUB, CBZ, or text file always uses the cover inside the book file, so this does not apply to them.

## Troubleshooting

### The app says "No app is registered to open EPUB files"

No EPUB reader is installed, or none is associated with `.epub` files. Install a reader such as [Hayate Reader](https://github.com/hayatedayon/hayate-reader). On Linux you can set the association with the command under "[What happens when a book is opened](#what-happens-when-a-book-is-opened)".

### The app does not start, or shows no window, on Linux

Make sure fontconfig is installed. Where OpenGL is not available (in a virtual machine or over remote desktop, for example), start the app with the environment variable `SLINT_BACKEND=winit-software` to draw in software.

### Nothing happens when I press "Choose folder" on Linux

The folder picker needs xdg-desktop-portal and a backend for your desktop (`xdg-desktop-portal-gtk`, `-kde`, `-gnome` and so on). You can also type the path of your library into the location field.

### No books appear in the list

Check the library location in **Settings** and press **Scan**. If the scan reports many errors, make sure your folders match the [Library layout](#%EF%B8%8F-library-layout).

### A `.zip` does not appear in the list

Check the kind and number of texts and the number of pictures against the table under [Formats you can shelve](../../README.en.md#formats-you-can-shelve). ZIP files with several texts and fewer than 10 pictures, or with no texts or pictures, are skipped without counting as errors.

### "No books were found in the library folder" appears

The list has books, but not one was found in the library folder. A disconnected NAS can make the folder look empty for a while, so the list is kept rather than cleared.

- If you use a share, check the connection, then press **Scan** again.
- If you really removed every book, remove the library in **Settings**.

Books that could not be read during a scan are kept in the list for the same reason (and counted as errors).

### On Linux, selecting a NAS share shows "This network share is not available as a folder" or "Folder not found"

When you enter a location such as `smb://nas/books` or a path under GVFS, the app needs GVFS's FUSE daemon (`gvfsd-fuse`) to read the share as an ordinary folder. Even if the share opens in your file manager, nothing appears under `/run/user/$UID/gvfs/` while `gvfsd-fuse` is stopped. Connect to the share in your file manager, then check for it and restart GVFS if needed:

```sh
ls /run/user/$UID/gvfs/          # empty means FUSE is not running
systemctl --user restart gvfs-daemon
```

## Verifying downloads

- Compare the download's SHA-256 with `SHA256SUMS.txt` attached to the release.
- To check that GitHub Actions built the file, run `gh attestation verify` as described in [SECURITY.md](../../SECURITY.md#検証済みのリリース--verifying-releases).
- Each release also carries one SBOM (software bill of materials, CycloneDX 1.6 JSON) per platform, `hayate-library-<version>-<platform>.cdx.json`. It lists the Rust crates in the executable with versions and licenses; development-only dependencies and dependencies of other operating systems are left out.
- To confirm that GitHub Actions attested the SBOM for an installer, run `gh attestation verify <installer> --repo hayatedayon/hayate-library --predicate-type https://cyclonedx.org/bom` (see [SECURITY.md](../../SECURITY.md#検証済みのリリース--verifying-releases)).
