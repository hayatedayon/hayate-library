# Security and read limits

[README](../../README.en.md)

Hayate Library reads the files inside a library (a `metadata.opf` with titles and descriptions, EPUBs, comic images and so on) as untrusted data that anyone could have crafted.
To keep a crafted file from crashing the app, freezing it for a long time or using up memory, it limits how much it reads and how many items it accepts.

## Limits

The limits are set so that real books do not hit them. When something goes over, only that file or field is skipped or cut off, and the rest of the library keeps working.

| What | Limit | Why |
| --- | --- | --- |
| Width and height of a cover image | 20,000 px | Rejects images that are tiny as files but huge once decoded |
| Memory used to decode a cover | 256 MiB | Keeps decoding, progressive JPEG included, within this memory |
| Intermediate image enlarged to fill a frame | 8 million pixels (24 MiB as RGB) | Enlarging an extremely thin image to fill a frame would take several GB, so past this only the part that shows in the frame is cut out first |
| One cover file | 20 MiB | Size of a file read as a cover |
| Size at which a cover that is already narrow enough is used as it is | 2 MiB | Larger ones are re-encoded as JPEG so they do not fill the in-memory and on-disk cover stores |
| One shrunk cover saved on disk | 8 MiB | Even a file the app wrote itself may be damaged, so the size read back is bounded |
| Total of covers kept in memory | 32 MiB | When full, the least recently used covers are dropped |
| Title and series name | 1,000 characters | Stops series detection from slowing down with the square of the title length |
| One author or publisher name / number of authors | 200 characters / 500 | Even large anthologies have about 100 authors |
| One tag / number of tags | 100 characters / 200 | Well above the tags of real books |
| One language entry / number of languages | 40 characters / 8 | Language tags are up to about 35 characters |
| Publication date | 64 characters | A length that still reads as a date |
| Description | 50,000 characters | The screen shows up to 20,000 characters |
| `metadata.opf` | 2 MiB | Size of a file that holds only titles, authors and descriptions |
| Entries in an EPUB or CBZ / size of its directory | 100,000 entries / 64 MiB | A zip with an extreme number of entries is refused before its directory is read |
| Entries in a zip book | 20,000 entries | Shared with Hayate Reader |
| Folder depth when looking for books | 8 levels | Does not keep walking down deep folders |
| Devices in the sync folder | 64 | Shared with Hayate Reader |
| Records from other devices (one book / this app's records) | 65 MiB / 64 MiB | One book's record is usually under 1 MiB. Shared with Hayate Reader |
| Total read from other devices in one import | 128 MiB (book records) / 512 MiB (this app's records and reading logs) | When exceeded, the remaining devices are skipped this time. Shared with Hayate Reader |
| Connections read at once when checking for a running copy / wait | 8 / 2 seconds | A peer that connects and stays silent cannot stop the notice from a second launch |

## A book's fingerprint does not protect against tampering

A book's fingerprint is a value for recognizing a book that has moved. It does not protect against tampering.
It is computed from the file length and the first and last 64 KiB with a non-cryptographic hash (64-bit FNV-1a), so changing the middle of a file, or crafting a file to get the same value, may leave the fingerprint unchanged.
If someone places a different book with the same fingerprint, reading positions and bookmarks may attach to that book. When a file is opened, though, the app checks the real path inside the library rather than the fingerprint, so a file outside the library is never opened.
The calculation must match Hayate Reader's, and changing it after release would make saved records point at other books, so it is left as it is.
