# ArchiveRclick CLI comparison on Windows

## Nested folders with small files

Core i5-13600K, ArchiveRclick 1.3.7 with zlib-rs, 7-Zip 26.06, Bandizip 7.47 Beta and KingZip 1.9.6. The saved 1.3.6 baseline includes the previous bulk extraction optimizations. The intervening commit fbabb3c only changed the package version. Both runs use compressed 2 KiB log files, a new output directory per run, automatic threading and warm caches. The first case uses consecutive names in each folder. The second interleaves 200 leaf folders under five levels of directories.

Median wall time in milliseconds includes process startup and extraction. Tool order rotates. All file names and SHA-256 hashes were checked after every run, including the excluded warm-up. Verification and cleanup are outside the timed interval.

| Files and leaf folders | Baseline | ArchiveRclick | 7-Zip | Bandizip | KingZip | Time saved vs baseline |
|---|---:|---:|---:|---:|---:|---:|
| 5,000 files in 50 folders | 1,692.25 | 1,057.78 | 3,171.79 | 2,473.66 | 1,339.24 | 37.5% |
| 2,000 files in 200 folders | 682.97 | 477.41 | 1,076.26 | 970.85 | 575.55 | 30.1% |


```powershell
python perf/compare_tools.py --baseline path/to/archive-rclick-cli.exe --extract-only --case bulk --case bulk-deep --runs 3
```

## Bulk extraction and single DEFLATE streams

Intel Core i5-13600K, ArchiveRclick 1.3.6 with zlib-rs, 7-Zip 26.06, Bandizip 7.47 Beta and KingZip 1.9.6. Baseline includes the selection changes from the preceding run. Medians in milliseconds include CLI launch and file I/O. Each case uses one shared input, a fresh output folder, rotating tool order and one excluded warm-up. Paths and SHA-256 hashes were checked outside the timed interval. OS caches were warm.

Python created the two sets of DEFLATE-compressed 2 KiB log files. The flat ZIP holds 2,000 files and the nested ZIP holds 5,000 across 50 subfolders. The selection case extracts 100 tiny stored entries from 20,000. The 64 MiB and 256 MiB SQL archives were built with 7-Zip level 5 and checked for one DEFLATE file each.

| Input | Runs | Baseline | ArchiveRclick | 7-Zip | Bandizip | KingZip |
|---|---:|---:|---:|---:|---:|---:|
| 64 MiB SQL | 5 | 72.60 | 53.08 | 128.55 | 139.93 | 55.06 |
| 256 MiB SQL | 5 | 259.26 | 173.16 | 489.52 | 393.42 | 174.20 |
| 100 of 20,000 | 5 | 76.86 | 36.86 | 95.37 | 321.98 | 240.04 |
| 2,000 files, flat | 3 | 758.60 | 502.16 | 1135.44 | 894.61 | 538.22 |
| 5,000 files, nested | 3 | 1904.44 | 1574.36 | 3245.65 | 2313.20 | 1390.80 |

To repeat these tests with a saved baseline CLI and its adjacent runtime DLLs, use the following commands.

```powershell
python perf/compare_tools.py --baseline path/to/archive-rclick-cli.exe --extract-only --case single --case large --case select-many --runs 5
python perf/compare_tools.py --baseline path/to/archive-rclick-cli.exe --extract-only --case bulk-flat --case bulk --runs 3
```

## ZIP extraction with selection during indexing

Intel Core i5-13600K, ArchiveRclick 1.3.6 with zlib-rs, 7-Zip 26.06, Bandizip 7.47 Beta and KingZip 1.9.6. The baseline is the CLI built before the selection changes (7f948a0). Median milliseconds include process launch and file I/O. Each case rotates tool order, excludes one warm-up and verifies the extracted paths and SHA-256 hashes. Each tool reads the same archive. These CLI measurements include savings from eliminating the preliminary CLI listing. The GUI already has a listing, so its gain needs separate measurement.

| ZIP input and selection | Runs | Baseline | ArchiveRclick | 7-Zip | Bandizip | KingZip |
|---|---:|---:|---:|---:|---:|---:|
| 1 of 20,000 | 5 | 94.88 | 13.91 | 24.95 | 29.42 | 38.76 |
| 1 of 100,000 | 5 | 417.51 | 27.27 | 65.02 | 100.45 | 123.40 |
| 1 of 100,000 nested | 5 | 466.87 | 29.60 | 101.42 | 117.72 | 135.26 |
| 100 of 20,000 | 5 | 166.27 | 68.35 | 89.97 | 321.93 | 236.78 |
| 1 of 100,000 DEFLATE | 3 | 398.04 | 24.26 | 64.43 | 89.90 | 118.05 |
| All 600 tiny files | 3 | 220.76 | 139.77 | 225.95 | 167.42 | 117.25 |
| All 600 text files | 3 | 159.84 | 210.15 | 421.92 | 257.82 | 168.71 |
| All 16 mixed files, 64 MiB | 3 | 32.58 | 36.91 | 103.11 | 60.97 | 52.28 |
| One SQL file, 64 MiB | 3 | 79.48 | 77.93 | 130.51 | 141.01 | 62.84 |

A separate 9-run comparison of the 600 text files gave 154.37 ms for the baseline and 151.73 ms for the new build. See [the benchmark instructions](README.md#windows-cli-comparison) for inputs and commands.

## Adaptive DEFLATE stored blocks

Intel Core i5-13600K, ArchiveRclick 1.3.6 (zlib-rs), 7-Zip 26.06, Bandizip 7.47 Beta and KingZip 1.9.6. Baseline includes parallel single-file compression without the incompressibility check. Each tool used level 5 and automatic threads. Medians include startup and I/O for three timed runs after one warm-up. Each extractor reads the same archive made by 7-Zip. File names and SHA-256 digests were verified outside the timed section.

The gzip input is a gzip file made from 64 MiB of hex text. The hybrid file alternates 2 MiB random and SQL regions. The mixed directory contains eight random files and eight SQL files. The heuristic checks repetition and byte distribution, so it may bypass small compression opportunities.

```powershell
python perf/compare_tools.py --baseline path/to/archive-rclick-cli.exe --case random --case gzip --case hybrid --case mixed --case single --runs 3
```

| Input | Tool | Create (ms) | Extract (ms) | Archive (bytes) |
|---|---|---:|---:|---:|
| 64 MiB random | ArchiveRclick | 42.88 | 35.31 | 67,114,360 |
| 64 MiB random | baseline | 116.59 | 36.03 | 67,129,880 |
| 64 MiB random | 7-Zip | 1,044.55 | 44.45 | 67,109,150 |
| 64 MiB random | Bandizip | 139.06 | 107.22 | 67,132,185 |
| 64 MiB random | KingZip | 44.49 | 38.66 | 67,109,238 |
| gzip | ArchiveRclick | 32.98 | 24.79 | 36,366,473 |
| gzip | baseline | 74.21 | 24.77 | 36,374,718 |
| gzip | 7-Zip | 573.4 | 28.84 | 36,363,513 |
| gzip | Bandizip | 85.46 | 61.38 | 36,375,998 |
| gzip | KingZip | 33.24 | 35.89 | 36,363,601 |
| 64 MiB hybrid | ArchiveRclick | 43.07 | 81.81 | 39,029,816 |
| 64 MiB hybrid | baseline | 103.77 | 80.24 | 39,037,576 |
| 64 MiB hybrid | 7-Zip | 1,637.21 | 89.58 | 37,522,177 |
| 64 MiB hybrid | Bandizip | 123.41 | 123.93 | 39,020,778 |
| 64 MiB hybrid | KingZip | 43.14 | 57.61 | 67,109,238 |
| 16 files, 64 MiB mixed | ArchiveRclick | 51.66 | 27.59 | 39,013,808 |
| 16 files, 64 MiB mixed | baseline | 103.03 | 28.61 | 39,021,352 |
| 16 files, 64 MiB mixed | 7-Zip | 246.71 | 93.53 | 37,496,796 |
| 16 files, 64 MiB mixed | Bandizip | 147.4 | 46.32 | 39,005,668 |
| 16 files, 64 MiB mixed | KingZip | 49.61 | 35.06 | 39,010,416 |
| 64 MiB SQL | ArchiveRclick | 49.62 | 70.75 | 10,904,011 |
| 64 MiB SQL | baseline | 49.47 | 71.25 | 10,904,011 |
| 64 MiB SQL | 7-Zip | 2,231.16 | 129.99 | 7,851,922 |
| 64 MiB SQL | Bandizip | 98.14 | 140.98 | 10,864,000 |
| 64 MiB SQL | KingZip | 67.37 | 57.66 | 10,899,877 |

## Parallel single-file ZIP compression

Intel Core i5-13600K, ArchiveRclick 1.3.6 (zlib-rs), 7-Zip 26.06, Bandizip 7.47 Beta and KingZip 1.9.6. Baseline includes the extraction changes below and predates parallel single-file compression. Level 5, automatic threads, warm caches and median of three timed runs after a warm-up. Timings include process startup and file I/O. Each extractor reads the same 7-Zip output. File names and SHA-256 digests were verified outside the timed section.

Reproduce with [compare_tools.py](compare_tools.py) and a copy of the prior CLI with its runtime DLLs.

```powershell
python perf/compare_tools.py --baseline path/to/archive-rclick-cli.exe --case single --case random --case large --case mixed --runs 3
```

| Input | Tool | Create (ms) | Extract (ms) | Archive (bytes) |
|---|---|---:|---:|---:|
| 64 MiB SQL | ArchiveRclick | 53.47 | 73.18 | 10,904,011 |
| 64 MiB SQL | baseline | 226.59 | 74.58 | 10,903,872 |
| 64 MiB SQL | 7-Zip | 2,216.54 | 129.14 | 7,851,922 |
| 64 MiB SQL | Bandizip | 102.23 | 139.85 | 10,864,000 |
| 64 MiB SQL | KingZip | 66.9 | 55.64 | 10,899,877 |
| 64 MiB random | ArchiveRclick | 129.62 | 44.73 | 67,129,880 |
| 64 MiB random | baseline | 988.27 | 42.1 | 67,129,563 |
| 64 MiB random | 7-Zip | 1,046.77 | 45.76 | 67,109,150 |
| 64 MiB random | Bandizip | 145.18 | 107.61 | 67,132,185 |
| 64 MiB random | KingZip | 40.41 | 41.42 | 67,109,238 |
| 256 MiB SQL | ArchiveRclick | 116.67 | 252.28 | 43,614,006 |
| 256 MiB SQL | baseline | 853.1 | 254.9 | 43,612,639 |
| 256 MiB SQL | 7-Zip | 8,838.9 | 484.46 | 31,403,818 |
| 256 MiB SQL | Bandizip | 290.74 | 394.51 | 43,451,241 |
| 256 MiB SQL | KingZip | 192.8 | 177.93 | 43,596,977 |
| 16 files, 64 MiB mixed | ArchiveRclick | 109.76 | 28.53 | 39,021,352 |
| 16 files, 64 MiB mixed | baseline | 106.85 | 27.52 | 39,021,352 |
| 16 files, 64 MiB mixed | 7-Zip | 238.58 | 92.87 | 37,496,796 |
| 16 files, 64 MiB mixed | Bandizip | 141.67 | 45.58 | 39,005,668 |
| 16 files, 64 MiB mixed | KingZip | 51.04 | 36.04 | 39,010,416 |

### Thread scaling

Direct 64 MiB SQL input with identical content, five timed runs per thread setting and a separate warm-up. Every ZIP was read back with Python and compared to the input by SHA-256.

| -mmt | Median create (ms) |
|---|---:|
| off | 222.05 |
| 2 | 128.3 |
| 4 | 73.89 |
| 8 | 54.64 |
| on | 48.57 |

## Initial extraction comparison

Intel Core i5-13600K, ArchiveRclick 1.3.6 (baseline e1d947a), 7-Zip 26.06, Bandizip 7.47 Beta and KingZip 1.9.6. See [benchmark instructions](README.md#windows-cli-comparison) for fixtures and verification.

One warm-up followed by three timed runs per tool. Times are medians in milliseconds including process launch and I/O. Lower is faster. All full extractions used the same 7-Zip-produced archive per case. Level 5 is a nominal setting and the resulting sizes differ. The main ZIP run used zlib-rs.

| Case | Tool | Create (ms) | Extract (ms) | Archive (bytes) |
|---|---|---:|---:|---:|
| selective | ArchiveRclick | — | 88.04 | — |
| selective | baseline | — | 142.94 | — |
| selective | 7-Zip | — | 24.45 | — |
| selective | Bandizip | — | 28.73 | — |
| selective | KingZip | — | 38.6 | — |
| mixed | ArchiveRclick | 109.28 | 29.12 | 39,021,352 |
| mixed | baseline | 107.51 | 28.16 | 39,021,352 |
| mixed | 7-Zip | 246.94 | 94.03 | 37,496,796 |
| mixed | Bandizip | 138.14 | 45.78 | 39,005,668 |
| mixed | KingZip | 51.79 | 34.12 | 39,010,416 |
| single | ArchiveRclick | 222.84 | 71.53 | 10,903,872 |
| single | baseline | 225.57 | 71.38 | 10,903,872 |
| single | 7-Zip | 2,217.69 | 129.69 | 7,851,922 |
| single | Bandizip | 102.71 | 141.04 | 10,864,000 |
| single | KingZip | 71.3 | 57.32 | 10,899,877 |
| small | ArchiveRclick | 25.15 | 150.14 | 84,488 |
| small | baseline | 24.28 | 162.36 | 84,488 |
| small | 7-Zip | 57.09 | 267.61 | 106,033 |
| small | Bandizip | 80.0 | 199.96 | 101,923 |
| small | KingZip | 40.87 | 155.75 | 123,560 |
| 7z | ArchiveRclick | 3,133.86 | 90.49 | 33,620,415 |
| 7z | baseline | 3,124.22 | 92.82 | 33,620,415 |
| 7z | 7-Zip | 3,131.71 | 89.15 | 33,620,486 |
| 7z | Bandizip | 3,257.72 | 97.45 | 33,620,483 |
| 7z | KingZip | 2,916.02 | 201.52 | 33,967,307 |

## Additional ZIP codec comparison

Five timed runs per codec after warm-up, measured separately from the comparison above.

| Case | Tool | Create (ms) | Extract (ms) | Archive (bytes) |
|---|---|---:|---:|---:|
| mixed | ArchiveRclick | 111.54 | 26.83 | 39,021,352 |
| mixed | ArchiveRclick-ng | 189.15 | 29.63 | 39,021,352 |
| single | ArchiveRclick | 222.31 | 73.93 | 10,903,872 |
| single | ArchiveRclick-ng | 664.65 | 103.8 | 10,903,872 |
