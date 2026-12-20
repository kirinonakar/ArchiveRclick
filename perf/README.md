# ArchiveRclick performance probe

Run from the repository root on Windows:

```powershell
powershell -ExecutionPolicy Bypass -File perf/ArchiveRclick.Perf.ps1 `
  -EntryCount 100000 -PayloadMiB 128 -StartupRuns 5
```

The script creates a deterministic TAR fixture under `perf/work`, builds the
release application and `perf_engine` example, then writes JSON results to
`perf/results/latest.json`. It measures:

- process launch to visible main-window handle;
- idle working-set and private memory after a configurable settling interval;
- libarchive listing time for a large metadata-only archive;
- root model preparation time and row count;
- extraction time and throughput for the configured payload.

Use a supported runtime with `-LibArchivePath C:\path\to\archive.dll`. For local
development only, `-AllowUnsupportedRuntime` permits the Windows
`archiveint.dll` fallback. That fallback is not suitable for release validation.

Generated fixtures, extracted data, and result JSON are ignored by Git. `Prepare`,
`Engine`, and `App` modes are available when only one stage needs to be rerun.


## ZIP backend comparison (CLI only)

After `cargo build --release --locked`, run:

```powershell
python perf/compare_zip_backends.py --runs 3 --threads 4 --level 5
```

This compares `7z`, `zlib-ng`, and `zlib-rs` on text, incompressible data,
and many small files, rotating backend order between runs. Every archive is
read by Python's independent ZIP reader and checked against source SHA-256
hashes. JSON contains raw timings, medians, archive sizes, and platform details
under `perf/results/zip-backends-*`. Measurements include CLI startup and file
I/O, use warm caches, and are not a general CPU or compression ranking.

Add `--extract` to time and SHA-256-verify extraction with the same selected
backend, or `--case small-files` to focus on scheduling/allocation overhead.
Keep a baseline CLI and its runtime DLLs and pass `--cli <baseline-path>` to run
the same deterministic fixtures against the previous implementation. Benchmark
without builds or other disk-heavy jobs running in parallel.

## Native 7z stream comparison

Build `cargo build --release --locked --example create_perf --example extract_perf`
before and after the change. Preserve the baseline executables and runtime DLLs
in a separate directory, then run:

```powershell
python perf/compare_sevenzip.py --baseline target/perf-sevenzip-baseline `
  --candidate target/release/examples --runs 3 --mib 32 --data random `
  --output perf/results/sevenzip-random.json
```

Repeat with `--data text` and a different output filename for compressible data.
The probe compares levels 0 and 5 with four threads, single-volume creation, and
single/split-volume extraction. Split inputs are identical archive bytes divided
into 4 MiB parts. Every extraction is SHA-256 checked against its source. It
excludes one warm-up, alternates executable order, and saves raw measurements and
medians. Timings measure the engine call with warm OS caches; they do not measure
GUI startup, cold storage, or split-volume creation. Fixtures live in a private
temporary directory and are removed after the run.

## Windows CLI comparison

Build with `cargo build --release --locked --bin archive-rclick-cli`. Install
7-Zip and Bandizip under Program Files and KingZip under LocalAppData.

```powershell
python perf/compare_tools.py --runs 3
python perf/compare_tools.py --extract-only --case single --case large --case select-many --runs 5
python perf/compare_tools.py --extract-only --case bulk-flat --case bulk --case bulk-deep --runs 3
python perf/compare_tools.py --case single --case random --case large --case mixed --runs 3
python perf/compare_tools.py --case random --case gzip --case hybrid --case mixed --case single --runs 3
python perf/compare_tools.py --case selective --case select100k --case select-nested --case select-many --runs 5
python perf/compare_tools.py --case select-deflate --case tiny --case small --case mixed --case single --runs 3
python perf/compare_tools.py --local-only --zlib-ng --case mixed --case single --runs 5
```

Use `--baseline path/to/archive-rclick-cli.exe` to include a previous release
build with its DLLs alongside it. The default cases cover 600 small text files,
64 MiB of mixed SQL and deterministic random bytes in 16 files (ZIP and 7z),
and one 64 MiB SQL file (ZIP). The optional large and random cases use one 256 MiB SQL file and one 64 MiB
seeded random file respectively. The gzip case compresses 64 MiB of seeded
hexadecimal text with gzip before benchmarking. The hybrid case alternates
2 MiB random and SQL regions in a single 64 MiB file.
For full extraction timings, `--extract-only` skips timed creation. The single
and large inputs are checked to contain exactly one DEFLATE file. The
extraction-only bulk-flat and bulk cases contain 2,000 files in one directory
and 5,000 files across 50 subdirectories respectively. The bulk-deep case
interleaves 2,000 files across 200 leaf directories, five levels below the
output root. Each file is a 2 KiB
DEFLATE-compressed log. The expected digest is computed from the source bytes.

The selection cases use stored ZIP entries with short numeric payloads to
isolate metadata and file creation costs. The selective case extracts the
last of 20,000 entries. select100k and select-nested extract the last of
100,000 entries with flat and nested paths respectively. select-many extracts
the last 100 of 20,000 files. select-deflate uses 100,000 DEFLATE-compressed
2 KiB log files and extracts the last one. tiny extracts all 600 numeric entries. Repeat `--case` to combine cases.

The benchmark rotates tool order and reports medians after one warm-up.
It times process startup and I/O with warm OS caches and no forced flush.
Each tool uses level 5 and automatic threading. ArchiveRclick uses zlib-rs
for ZIP. Use `--zlib-ng` to also time its alternative ZIP codec.
Codecs and compression ratios can vary at the same nominal level.
All tools read the same input archive for each extraction case. Python
creates the selection, tiny and bulk fixtures. 7-Zip creates the other inputs. Outside the
timed section, file paths and SHA-256 digests are compared with the originals
for both extracted files and newly created archives (Python zipfile or 7-Zip).
Raw milliseconds and archive bytes go to `perf/results/tools-*.json`.
Iteration zero is the warm-up.
