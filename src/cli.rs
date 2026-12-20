//! Console frontend for the same archive engines used by the desktop app.
mod cli_password;
use archive_rclick_core::{
    archive::{libarchive::LibArchiveEngine, *},
    tasks::{CancellationToken, ProgressSnapshot},
};
use std::{
    collections::HashSet,
    fs,
    io::{self, IsTerminal, Write},
    path::{Path, PathBuf},
};

const HELP: &str = r#"Usage: archive-rclick-cli <command> [switches] <archive> [files...]

Commands:
  a  Create a NEW archive (existing archive updates are not supported)
  x  Extract with full paths
  e  Extract files without directory paths
  l  List archive contents
  t  Test archive integrity
  i  Show engine versions and writable formats

Switches:
  -t7z | -tzip | -ttar | -ttar.gz | -ttar.xz | -ttar.zst
  -o{directory}       Extraction directory (default: current directory)
  -p{password}        Archive password (-p prompts for a password)
  -mx=0..9           Compression level (default: 5)
  -zip-backend=7z|zlib-ng|zlib-rs  ZIP create/extract backend (default: saved setting or zlib-rs)
  -mmt=on|off|N      Compression / flate2 ZIP extraction threads
  -mhe=on|off        Encrypt 7z headers
  -v{size}           Split ZIP/7z, e.g. -v100m or -v1g
  -y / -aoa          Overwrite existing extracted files
  -aos               Skip existing extracted files
  -incompatible=skip|fail  Windows-incompatible names (default: skip + warning)
  -links=skip|fail    Links and special files (default: skip + warning)
  -max-total={bytes} Maximum extracted bytes (default: 512 GiB)
  -max-file={bytes}  Maximum bytes per file (default: 128 GiB)
  -max-entries={N}   Maximum selected entries (default: 1000000)
  -r                 Search input wildcard patterns recursively
  -slt               Technical listing
  -bsp0 / -bd        Disable progress
  -sccUTF-8          UTF-8 console output (always used)
  --                 Stop parsing switches
  -h / --help / -?   Show help

Files accept * and ? wildcards; @listfile reads UTF-8 paths, one per line.
Without input files, a archives the current directory's contents.
Default archive type is 7z; recognized extensions select their format.
Unknown commands/switches fail rather than being silently ignored.
Exit codes: 0 success, 1 warning, 2 error, 7 command-line error, 255 cancelled.
"#;

struct Args {
    command: String,
    archive: PathBuf,
    output: PathBuf,
    files: Vec<String>,
    create: CreateOptions,
    extract: ExtractOptions,
    recursive: bool,
    technical: bool,
    progress: bool,
}

fn usage(message: impl Into<String>) -> (i32, String) {
    (7, message.into())
}
fn failure(error: impl std::fmt::Display) -> (i32, String) {
    (2, error.to_string())
}
fn archive_error(error: ArchiveError) -> (i32, String) {
    (
        if matches!(error, ArchiveError::Cancelled) {
            255
        } else {
            2
        },
        error.to_string(),
    )
}
fn format(name: &str) -> Result<CreateFormat, (i32, String)> {
    match name.to_ascii_lowercase().as_str() {
        "7z" => Ok(CreateFormat::SevenZip),
        "zip" => Ok(CreateFormat::Zip),
        "tar" => Ok(CreateFormat::Tar),
        "tar.gz" | "tgz" => Ok(CreateFormat::TarGzip),
        "tar.xz" | "txz" => Ok(CreateFormat::TarXz),
        "tar.zst" | "tzst" => Ok(CreateFormat::TarZstd),
        _ => Err(usage("Unsupported archive type")),
    }
}
fn parse(raw: Vec<String>) -> Result<Args, (i32, String)> {
    let mut args = Args {
        command: String::new(),
        archive: PathBuf::new(),
        output: PathBuf::from("."),
        files: Vec::new(),
        create: CreateOptions {
            preserve_root: true,
            zip_backend: ZipBackend::from_registry_key(
                &archive_rclick_core::platform::load_zip_backend_preference(),
            ),
            format: CreateFormat::SevenZip,
            ..Default::default()
        },
        extract: ExtractOptions {
            copy_zone_identifier:
                archive_rclick_core::platform::load_copy_zone_identifier_preference(),
            zip_backend: ZipBackend::from_registry_key(
                &archive_rclick_core::platform::load_zip_backend_preference(),
            ),
            ..Default::default()
        },
        recursive: false,
        technical: false,
        progress: true,
    };
    let mut positional = Vec::new();
    let mut switches = true;
    let mut explicit_format = false;
    for arg in raw {
        if switches && arg == "--" {
            switches = false;
            continue;
        }
        if switches && arg.starts_with('-') {
            match arg.as_str() {
                "-y" | "-aoa" => args.extract.conflict_policy = InitialConflictPolicy::OverwriteAll,
                "-aos" => args.extract.conflict_policy = InitialConflictPolicy::SkipAll,
                "-incompatible=skip" => {
                    args.extract.incompatible_names = UnsupportedEntryPolicy::Skip
                }
                "-incompatible=fail" => {
                    args.extract.incompatible_names = UnsupportedEntryPolicy::Fail
                }
                "-links=skip" => args.extract.unsupported_entries = UnsupportedEntryPolicy::Skip,
                "-links=fail" => args.extract.unsupported_entries = UnsupportedEntryPolicy::Fail,
                "-r" => args.recursive = true,
                "-slt" => args.technical = true,
                "-bsp0" | "-bd" => args.progress = false,
                "-sccUTF-8" => {}
                "-mhe=on" => args.create.encrypt_headers = true,
                "-mhe=off" => args.create.encrypt_headers = false,
                _ if arg.starts_with("-max-total=")
                    || arg.starts_with("-max-file=")
                    || arg.starts_with("-max-entries=") =>
                {
                    let (name, value) =
                        arg.split_once('=').ok_or_else(|| usage("Missing limit"))?;
                    let value = value
                        .parse::<u64>()
                        .ok()
                        .filter(|value| *value > 0)
                        .ok_or_else(|| {
                            usage("Extraction limits require a positive integer (sizes in bytes)")
                        })?;
                    match name {
                        "-max-total" => args.extract.max_total_bytes = value,
                        "-max-file" => args.extract.max_file_bytes = value,
                        _ => args.extract.max_entries = value,
                    }
                }
                _ if arg.starts_with("-zip-backend=") => {
                    args.create.zip_backend = match &arg[13..] {
                        "7z" => ZipBackend::SevenZip,
                        "zlib-ng" => ZipBackend::ZlibNg,
                        "zlib-rs" => ZipBackend::ZlibRs,
                        _ => return Err(usage("ZIP backend must be 7z, zlib-ng, or zlib-rs")),
                    };
                    args.extract.zip_backend = args.create.zip_backend;
                }
                _ if arg.starts_with("-mmt=") => {
                    args.create.threads = match &arg[5..] {
                        "on" => ThreadCount::Auto,
                        "off" => ThreadCount::Exact(1),
                        value => ThreadCount::Exact(
                            value
                                .parse::<u32>()
                                .ok()
                                .filter(|n| *n > 0 && *n <= 1024)
                                .ok_or_else(|| usage("-mmt requires on, off, or 1..1024"))?,
                        ),
                    };
                    args.extract.threads = args.create.threads;
                }
                _ if arg.starts_with("-mx=") => {
                    args.create.compression_level = arg[4..]
                        .parse::<u8>()
                        .ok()
                        .filter(|n| *n <= 9)
                        .ok_or_else(|| usage("-mx requires 0..9"))?
                }
                _ if arg.starts_with("-o") && arg.len() > 2 => {
                    args.output = PathBuf::from(&arg[2..]);
                }
                _ if arg.starts_with("-p") => {
                    let password = if arg.len() == 2 {
                        if !io::stdin().is_terminal() {
                            return Err(usage("Use -p{password} when stdin is redirected"));
                        }
                        cli_password::prompt().map_err(failure)?
                    } else {
                        arg[2..].to_owned()
                    };
                    args.create.password = Some(password.clone());
                    args.extract.password = Some(password);
                }
                _ if arg.starts_with("-t") => {
                    args.create.format = format(&arg[2..])?;
                    explicit_format = true;
                }
                _ if arg.starts_with("-v") => {
                    args.create.split_size = Some(
                        parse_volume_size(&arg[2..])
                            .ok_or_else(|| usage("Invalid split size (minimum 1 KiB)"))?,
                    )
                }
                _ => return Err(usage(format!("Unsupported switch: {arg}"))),
            }
        } else {
            positional.push(arg);
        }
    }
    if positional.is_empty() {
        return Err(usage("Missing command"));
    }
    args.command = positional.remove(0);
    if !["a", "x", "e", "l", "t", "i"].contains(&args.command.as_str()) {
        return Err(usage(format!("Unsupported command: {}", args.command)));
    }
    if args.command == "i" {
        if !positional.is_empty() {
            return Err(usage("i does not accept an archive"));
        }
        return Ok(args);
    }
    if positional.is_empty() {
        return Err(usage("Missing archive path"));
    }
    args.archive = PathBuf::from(positional.remove(0));
    if args.command == "a" {
        if !explicit_format {
            let name = args.archive.to_string_lossy().to_ascii_lowercase();
            for ext in [
                "tar.gz", "tar.xz", "tar.zst", "tgz", "txz", "tzst", "zip", "7z", "tar",
            ] {
                if name.ends_with(&format!(".{ext}")) {
                    args.create.format = format(ext)?;
                    break;
                }
            }
        }
        if args.archive.extension().is_none() {
            args.archive
                .set_extension(args.create.format.default_extension());
        }
    }
    if args.command == "t" && !positional.is_empty() {
        return Err(usage(
            "t tests the entire archive; file filters are not supported",
        ));
    }
    for path in positional {
        if let Some(list) = path.strip_prefix('@') {
            let text = fs::read_to_string(list).map_err(failure)?;
            let before = args.files.len();
            args.files.extend(
                text.trim_start_matches('\u{feff}')
                    .lines()
                    .map(str::trim)
                    .map(|s| s.trim_matches('"'))
                    .filter(|s| !s.trim().is_empty())
                    .map(str::to_owned),
            );
            if args.files.len() == before {
                return Err(usage(format!("Empty file list: {list}")));
            }
        } else {
            args.files.push(path);
        }
    }
    Ok(args)
}

/// 7-Zip style wildcard matching, including extensionless files for *.*.
fn normalized(value: &str) -> String {
    value.replace('\\', "/").to_lowercase()
}

fn compile_mask(pattern: &str) -> Vec<char> {
    normalized(if pattern == "*.*" { "*" } else { pattern })
        .chars()
        .collect()
}

fn wildcard(p: &[char], v: &[char]) -> bool {
    let (mut i, mut j, mut star, mut retry) = (0, 0, None, 0);
    while j < v.len() {
        if i < p.len() && (p[i] == '?' || p[i] == v[j]) {
            i += 1;
            j += 1;
        } else if i < p.len() && p[i] == '*' {
            star = Some(i);
            i += 1;
            retry = j;
        } else if let Some(s) = star {
            retry += 1;
            j = retry;
            i = s + 1;
        } else {
            return false;
        }
    }
    while i < p.len() && p[i] == '*' {
        i += 1;
    }
    i == p.len()
}
// Keep exact file matching case-insensitive and directory prefix matching
// component-based, as in the original per-pattern scan.
#[derive(Default)]
struct Filters {
    names: HashSet<String>,
    prefixes: HashSet<PathBuf>,
    zip_candidates: HashSet<String>,
    masks: Vec<Vec<char>>,
}

impl Filters {
    fn new(patterns: &[String]) -> Self {
        let mut filters = Self::default();
        for pattern in patterns {
            if pattern.contains(['*', '?']) {
                filters.masks.push(compile_mask(pattern));
            } else {
                let name = normalized(pattern);
                filters.zip_candidates.insert(
                    name.split('/')
                        .filter(|p| !p.is_empty() && *p != ".")
                        .collect::<Vec<_>>()
                        .join("/"),
                );
                filters.names.insert(name);
                filters.prefixes.insert(PathBuf::from(pattern));
            }
        }
        filters
    }

    fn matches_name(&self, value: &str) -> bool {
        let owned;
        let name =
            if value.is_ascii() && !value.bytes().any(|b| b == b'\\' || b.is_ascii_uppercase()) {
                value
            } else {
                owned = normalized(value);
                &owned
            };
        if self.names.contains(name) {
            return true;
        }
        if self.masks.is_empty() {
            return false;
        }
        let chars: Vec<_> = name.chars().collect();
        self.masks.iter().any(|mask| wildcard(mask, &chars))
    }

    fn matches_zip(&self, name: &str, recursive: bool, pruning: bool) -> bool {
        if pruning {
            // Wildcards and recursive masks need the complete parent context.
            if recursive || !self.masks.is_empty() || self.zip_candidates.contains("") {
                return true;
            }
            let owned;
            let name =
                if name.is_ascii() && !name.bytes().any(|b| b == b'\\' || b.is_ascii_uppercase()) {
                    name
                } else {
                    owned = normalized(name);
                    &owned
                };
            // Keep children of matching folders, including explicit directory
            // entries that occur later and selectors with trailing separators.
            return self.zip_candidates.contains(name)
                || name.match_indices('/').enumerate().any(|(depth, (i, _))| {
                    depth >= 32 || self.zip_candidates.contains(&name[..i])
                });
        }
        self.matches(name, Path::new(name), recursive)
    }

    fn matches(&self, name: &str, path: &Path, recursive: bool) -> bool {
        self.matches_name(name)
            || (recursive
                && self.matches_name(&path.file_name().unwrap_or_default().to_string_lossy()))
            || (!self.prefixes.is_empty() && path.ancestors().any(|p| self.prefixes.contains(p)))
    }
}

fn expand(pattern: &str, recursive: bool) -> Result<Vec<PathBuf>, (i32, String)> {
    if !pattern.contains(['*', '?']) && pattern != "." {
        return Ok(vec![PathBuf::from(pattern)]);
    }
    let path = Path::new(pattern);
    let (parent, mask) = if pattern == "." {
        (Path::new("."), "*")
    } else {
        (
            path.parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new(".")),
            path.file_name()
                .and_then(|s| s.to_str())
                .ok_or_else(|| usage("Invalid input pattern"))?,
        )
    };
    if parent.to_string_lossy().contains(['*', '?']) {
        return Err(usage("Wildcards in directory components are not supported"));
    }
    let mask = compile_mask(mask);
    let mut pending = vec![parent.to_owned()];
    let mut found = Vec::new();
    while let Some(dir) = pending.pop() {
        for item in fs::read_dir(&dir).map_err(failure)? {
            let item = item.map_err(failure)?;
            let metadata = fs::symlink_metadata(item.path()).map_err(failure)?;
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                if metadata.file_attributes() & 0x400 != 0 {
                    continue;
                }
            }
            if wildcard(
                &mask,
                &normalized(&item.file_name().to_string_lossy())
                    .chars()
                    .collect::<Vec<_>>(),
            ) {
                found.push(item.path());
            } else if recursive && metadata.is_dir() {
                pending.push(item.path());
            }
        }
    }
    found.sort();
    if found.is_empty() {
        return Err(failure(format!("No files match: {pattern}")));
    }
    Ok(found)
}

struct ConsoleConflict;
impl ConflictResolver for ConsoleConflict {
    fn resolve(&self, destination: &Path) -> ConflictChoice {
        if !io::stdin().is_terminal() {
            eprintln!("File exists: {} (use -aoa or -aos)", destination.display());
            return ConflictChoice::Cancel;
        }
        eprint!(
            "Overwrite {}? [y]es/[n]o/[a]ll/[s]kip all/[q]uit: ",
            destination.display()
        );
        let _ = io::stderr().flush();
        let mut answer = String::new();
        if io::stdin().read_line(&mut answer).is_err() {
            return ConflictChoice::Cancel;
        }
        match answer.trim().to_ascii_lowercase().as_str() {
            "y" | "yes" => ConflictChoice::Overwrite,
            "n" | "no" => ConflictChoice::Skip,
            "a" => ConflictChoice::OverwriteAll,
            "s" => ConflictChoice::SkipAll,
            _ => ConflictChoice::Cancel,
        }
    }
}
fn run(mut args: Args) -> Result<i32, (i32, String)> {
    let cwd = std::env::current_dir().map_err(failure)?;
    args.archive = cwd.join(&args.archive);
    args.output = cwd.join(&args.output);
    let engine = CompositeEngine::new(
        LibArchiveEngine::load().map_err(archive_error)?,
        Some(SevenZipEngine::load().map_err(archive_error)?),
    );
    if args.command == "i" {
        println!(
            "{}\nWritable formats: {:?}",
            engine.version(),
            engine.writable_formats()
        );
        return Ok(0);
    }
    let cancel = CancellationToken::new();
    let show_progress = args.progress && io::stderr().is_terminal();
    let progress = |p: ProgressSnapshot| {
        if show_progress {
            eprint!(
                "\r{:3.0}% {}                    ",
                p.fraction() * 100.0,
                p.phase.label()
            );
        }
    };
    let summary = match args.command.as_str() {
        "a" => {
            if args.archive.exists()
                || PathBuf::from(format!("{}.001", args.archive.display())).exists()
            {
                return Err(failure(
                    "Archive already exists. Updating existing archives is not supported; choose a new output path.",
                ));
            }
            if args.files.is_empty() {
                args.files.push("*".to_owned());
            }
            let mut files = Vec::new();
            for input in &args.files {
                files.extend(expand(input, args.recursive)?);
            }
            files.sort();
            files.dedup();
            let mut names = std::collections::HashSet::new();
            for file in &files {
                let name = file
                    .file_name()
                    .ok_or_else(|| usage("Input needs a file name"))?
                    .to_string_lossy()
                    .to_lowercase();
                if !names.insert(name) {
                    return Err(usage(
                        "Input files have duplicate base names; select their common parent directory",
                    ));
                }
            }
            engine
                .create(&args.archive, &files, &args.create, &progress, &cancel)
                .map_err(archive_error)?
        }
        "t" => engine
            .test(
                &args.archive,
                args.extract.password.as_deref(),
                &progress,
                &cancel,
            )
            .map_err(archive_error)?,
        _ => 'extract: {
            args.extract.flatten_paths = args.command == "e";
            if args.command == "l" || !args.files.is_empty() {
                let filters = Filters::new(&args.files);
                #[cfg(windows)]
                if args.command != "l"
                    && let Some(result) = engine
                        .try_extract_filtered_zip(
                            &args.archive,
                            &args.output,
                            &args.extract,
                            &progress,
                            &ConsoleConflict,
                            &cancel,
                            &|name, pruning| filters.matches_zip(name, args.recursive, pruning),
                        )
                        .map_err(archive_error)?
                {
                    break 'extract result;
                }
                let listing = engine
                    .list(
                        &args.archive,
                        args.extract.password.as_deref(),
                        0,
                        &progress,
                        &cancel,
                    )
                    .map_err(archive_error)?;
                let selected = listing.entries.into_iter().filter(|entry| {
                    args.files.is_empty()
                        || filters.matches(&entry.display_path, &entry.path, args.recursive)
                });
                if args.command == "l" {
                    println!(
                        "\nPath = {}\nType = {}\n",
                        args.archive.display(),
                        listing.format_name
                    );
                    for e in selected {
                        if args.technical {
                            println!(
                                "Path = {}\nSize = {}\nPacked Size = {}\nFolder = {}\nEncrypted = {}\n",
                                e.display_path,
                                e.size.unwrap_or(0),
                                e.compressed_size.unwrap_or(0),
                                if e.kind == ArchiveEntryKind::Directory {
                                    "+"
                                } else {
                                    "-"
                                },
                                if e.encrypted { "+" } else { "-" }
                            );
                        } else {
                            println!(
                                "{:>12}  {}  {}",
                                e.size.unwrap_or(0),
                                if e.kind == ArchiveEntryKind::Directory {
                                    "D"
                                } else {
                                    "F"
                                },
                                e.display_path
                            );
                        }
                    }
                    if let Some(warning) = listing.warning {
                        eprintln!("WARNING: {warning}");
                        return Ok(1);
                    }
                    return Ok(0);
                }
                let paths: HashSet<_> = selected.map(|e| e.path).collect();
                if paths.is_empty() {
                    return Err(failure("No archive entries match the file filters"));
                }
                args.extract.selection = ExtractSelection::Indexed(paths.into());
            }
            engine
                .extract(
                    &args.archive,
                    &args.output,
                    &args.extract,
                    &progress,
                    &ConsoleConflict,
                    &cancel,
                )
                .map_err(archive_error)?
        }
    };
    if show_progress {
        eprintln!();
    }
    println!(
        "Files: {}\nSize: {}\nSkipped: {}",
        summary.entries_processed, summary.bytes_processed, summary.entries_skipped
    );
    if let Some(warning) = summary.warning {
        eprintln!("WARNING: {warning}");
        Ok(1)
    } else {
        println!("Everything is Ok");
        Ok(0)
    }
}
fn main() {
    archive_rclick_core::diagnostics::install_panic_hook();
    let raw: Vec<_> = std::env::args().skip(1).collect();
    if raw.is_empty() || (raw.len() == 1 && ["-h", "--help", "-?"].contains(&raw[0].as_str())) {
        println!("ArchiveRclick CLI {}\n\n{HELP}", env!("CARGO_PKG_VERSION"));
        return;
    }
    match parse(raw).and_then(run) {
        Ok(code) => std::process::exit(code),
        Err((code, message)) => {
            eprintln!("\nERROR: {message}");
            archive_rclick_core::diagnostics::log(&format!("CLI error: {message}"));
            std::process::exit(code);
        }
    }
}

#[cfg(test)]
mod zip_backend_tests {
    use super::*;

    #[test]
    fn empty_lists_never_expand_to_all() {
        let dir = tempfile::tempdir().unwrap();
        let list = dir.path().join("list.txt");
        for text in ["", "\u{feff} \r\n\t", "\"\"\n\"  \""] {
            fs::write(&list, text).unwrap();
            for command in ["a", "x", "e", "l"] {
                let err = parse(vec![
                    command.into(),
                    "test.zip".into(),
                    format!("@{}", list.display()),
                ])
                .err()
                .unwrap();
                assert_eq!(err.0, 7);
                assert!(err.1.contains("Empty file list"));
            }
        }
    }

    #[test]
    fn extraction_limits_are_configurable_and_reject_invalid_values() {
        let args = parse(vec![
            "x".into(),
            "test.zip".into(),
            "-max-total=4096".into(),
            "-max-file=1024".into(),
            "-max-entries=7".into(),
        ])
        .unwrap();
        assert_eq!(
            (
                args.extract.max_total_bytes,
                args.extract.max_file_bytes,
                args.extract.max_entries
            ),
            (4096, 1024, 7)
        );
        for value in ["0", "-1", "abc", "18446744073709551616"] {
            for name in ["total", "file", "entries"] {
                assert_eq!(
                    parse(vec![
                        "x".into(),
                        "test.zip".into(),
                        format!("-max-{name}={value}")
                    ])
                    .err()
                    .unwrap()
                    .0,
                    7
                );
            }
        }
    }

    #[test]
    fn extraction_policy_switches_allow_strict_and_default_modes() {
        let args = parse(vec![
            "x".into(),
            "test.zip".into(),
            "-incompatible=fail".into(),
            "-links=fail".into(),
        ])
        .unwrap();
        assert_eq!(
            args.extract.incompatible_names,
            UnsupportedEntryPolicy::Fail
        );
        assert_eq!(
            args.extract.unsupported_entries,
            UnsupportedEntryPolicy::Fail
        );
        for invalid in ["-links=sanitize", "-incompatible=unknown"] {
            assert_eq!(
                parse(vec!["x".into(), "test.zip".into(), invalid.into()])
                    .err()
                    .unwrap()
                    .0,
                7
            );
        }
    }

    #[test]
    fn explicit_zip_backend_overrides_saved_preference() {
        for backend in ZipBackend::ALL {
            let args = parse(vec![
                "a".into(),
                "test.zip".into(),
                format!("-zip-backend={}", backend.registry_key()),
            ])
            .unwrap();
            assert_eq!(args.create.zip_backend, backend);
            assert_eq!(args.extract.zip_backend, backend);
        }
    }

    #[test]
    fn zip_pruning_keeps_possible_descendants() {
        let filters = Filters::new(&["DIR/".into(), "sub\\File.txt".into()]);
        assert!(filters.matches_zip("dir/child", false, true));
        assert!(filters.matches_zip("sub/file.txt", false, true));
        assert!(!filters.matches_zip("directory/child", false, true));
        assert!(filters.matches_zip("deep/sub/file.txt", true, true));
    }

    #[test]
    fn invalid_zip_backend_is_a_command_line_error() {
        for value in ["", "zlib", "ZLIB-NG", "unknown"] {
            let error = parse(vec![
                "a".into(),
                "test.zip".into(),
                format!("-zip-backend={value}"),
            ])
            .err()
            .unwrap();
            assert_eq!(error.0, 7);
            assert!(error.1.contains("ZIP backend"));
        }
    }
}
