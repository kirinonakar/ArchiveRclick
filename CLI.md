# ArchiveRclick CLI

A console program that uses the same `7z.dll` / libarchive engine as the GUI.
It works without installing `7z.exe`. Keep the DLL shipped with the executable in the same folder.

```powershell
.\archive-rclick-cli.exe a backup.7z .\my-folder -mx=5
.\archive-rclick-cli.exe a backup.zip .\file1.txt .\file2.txt
.\archive-rclick-cli.exe a fast.zip .\my-folder -zip-backend=zlib-ng -mmt=8
.\archive-rclick-cli.exe a rust.zip .\my-folder -zip-backend=zlib-rs
.\archive-rclick-cli.exe a original.zip .\my-folder -zip-backend=7z
.\archive-rclick-cli.exe a secret.7z .\my-folder -p -mhe=on
.\archive-rclick-cli.exe a split.7z .\my-folder -v100m -mmt=8
.\archive-rclick-cli.exe x backup.7z "-o.\output" -y
.\archive-rclick-cli.exe e backup.zip "-o.\flat" -aos
.\archive-rclick-cli.exe l backup.7z
.\archive-rclick-cli.exe l backup.7z -slt
.\archive-rclick-cli.exe t backup.7z
.\archive-rclick-cli.exe x backup.7z "*.txt" -r "-o.\text"
.\archive-rclick-cli.exe --help
```

- The basic syntax is `archive-rclick-cli <command> [options] <archive> [files...]`.
- `a` creates a new archive. If the extension is missing, `.7z` is appended.
  When you specify a folder, the folder name itself is included in the archive. If no input is given, the contents of the current folder are used.
- `x` extracts while preserving the folder structure, while `e` extracts using file names only.
  The default output location is the current folder. Conflicts are confirmed in the terminal;
  for automated runs, specify overwrite `-y`/`-aoa` or skip `-aos`.
- `l` lists contents, `t` performs a full integrity check, and `i` prints the engine version and the formats that can be created.
- For `.tar.gz`, the outer compression is decompressed first to obtain the `.tar` (like the existing GUI engine), and then `x` is run again on that `.tar` to extract the inner files.
  `.tar.xz` and `.tar.zst` extract the inner files directly.
- Creation formats: `-t7z`, `-tzip`, `-ttar`, `-ttar.gz`, `-ttar.xz`, `-ttar.zst`.
  Password, header encryption, and splitting are only possible in combinations supported by the corresponding engine and format.
- `-p` prompts with console echo disabled and restores the console mode afterward.
  `-p{password}` remains supported for compatibility, but puts the password in command history and process arguments.
- Extraction limits can be set per invocation with `-max-total={bytes}`, `-max-file={bytes}`,
  and `-max-entries={N}` (positive integers). Defaults remain 512 GiB, 128 GiB, and 1,000,000 entries.
  ZIP/7z extraction checks the selected declared size against the destination volume's available
  space before writing files. Streaming formats use a loaded size hint when available and check
  each file before writing it. Actual output is also capped at the available space measured at start.
  These checks cannot reserve disk space against other processes or filesystem overhead.
  A disk-full error leaves completed files in place and removes incomplete output.
- With zlib-rs or zlib-ng, a single file of at least 8 MiB can use multiple threads for ZIP compression. The writer joins independent 2 MiB DEFLATE chunks into one standard entry. Resetting the dictionary at chunk boundaries can change the compression ratio. Use `-mmt=off` for single-threaded compression. Store mode (`-mx=0`) and the 7-Zip backend are unchanged.
- For zlib-rs and zlib-ng, buffers of at least 64 KiB are checked for repeated sequences and uneven byte frequencies. Data unlikely to shrink can use uncompressed blocks inside the standard DEFLATE stream. Parallel chunks are evaluated independently. In sequential mode the check stops after the first buffer sent to the compressor. The heuristic can miss small compression gains.
- Supports `-mx=0`~`-mx=9`, `-mmt=on|off|<number>`, `-mhe=on|off`, `-v100m`, etc.
- An empty or whitespace-only @listfile returns exit code 7. Omit file arguments to select everything.
- Split creation requires a new base name. Existing numbered parts, including isolated .002 files, are preserved. If publication fails, the program rolls back newly installed parts and reports any files it cannot restore.
- Supports `*`, `?`, and UTF-8 `@listfile`. When creating, use wildcards only in the last path element.
  Directory inputs include their sub-items, and `-r` expands the wildcard search scope.
- Arguments after `--` are not interpreted as options. Wrap paths containing spaces in quotes.
- Output is UTF-8. You can disable progress with `-bd` / `-bsp0`.

This is not a full command-compatible implementation of 7-Zip. Adding to/updating/deleting existing archives (update via `a`, `u`, `d`), standard input/output compression streams, SFX, etc. are not supported. Running `a` on an existing archive returns an error without modifying the files. If the same file/folder name exists across different input paths, specify the common parent folder as the input.
`t` checks the entire archive, not selected files.

Exit codes: `0` success, `1` warning, `2` operation failed, `7` invalid command/option, `255` canceled.

## Build and MSIX

```powershell
.\package-msix.ps1
```

The GUI, `archive-rclick-cli.exe`, the shared DLLs, and this document are all included in the same MSIX.
It uses the existing output path `dist\msix` and does not create a CLI-only deployment folder.
You can run the package configuration files directly from `dist\msix\package`.
After installing the MSIX, you can call it from a terminal using the execution alias `archive-rclick-cli.exe`.

## ZIP backends

`-zip-backend=7z|zlib-ng|zlib-rs` selects the ZIP creation/extraction engine for that command.
An explicit value overrides the saved Settings > ZIP backend preference. When
omitted, the saved preference is used; unset or unrecognized saved settings use
`zlib-rs`. Other archive formats, listing, and integrity tests retain the
existing engines. Invalid CLI backend names return exit code 7.

- `7z`: the existing native engine and compression behavior.
- `zlib-ng`: flate2 with its native `zlib-ng` backend, statically linked.
- `zlib-rs` (default): flate2 with its Rust `zlib-rs` backend.

Both flate2 choices support levels 0–9 (0 stores without compression), AES-256
passwords (ASCII, matching the native ZIP writer), ZIP64, Unicode names, empty directories, and the existing numbered
split-volume convention. They use runtime CPU feature detection for SIMD and
checksum acceleration; no `target-cpu=native` or GPU is required.

`-mmt=on|off|N` controls file-level parallel compression and extraction for these backends.
The worker count is limited to the number of entries and 32 to bound memory.
Small inputs below 256 KiB and single-worker jobs write directly to the archive.
Compression groups up to 256 entries per job and reuses each worker’s codec
allocations between independent ZIP members. Parallel jobs retain up to 8 MiB
of compressed data per worker in memory and spill
larger entries to temporary disk on the destination drive. One large file uses
one codec stream. Temporary disk space must accommodate outstanding compressed
entries in addition to the final output. Runtime speed and compression ratio
vary by CPU, data, level, and storage device.

ZIP passwords containing non-ASCII characters are rejected before writing: the
bundled Windows 7-Zip reader uses a different password encoding from UTF-8 ZIP
writers. Use the 7z archive format for Unicode passwords.

```powershell
.\archive-rclick-cli.exe x backup.zip -zip-backend=zlib-ng -mmt=4 -ooutput -y
.\archive-rclick-cli.exe e backup.zip -zip-backend=zlib-rs -ooutput -y
```

The selected flate2 backend decodes ZIP STORE/DEFLATE entries, including AES,
ZIP64 and numbered split streams. Other ZIP methods (such as Deflate64 or BZip2)
use the existing native engine; this is detected before any files are written.
Extraction shares the central directory and read-only file handles across workers,
keeps per-reader offsets independent, and validates CRC/authentication before
replacing each destination. Selection, legacy filename code pages, size limits,
conflicts and cancellation remain supported. Colliding flattened paths are
processed sequentially to preserve archive order.
