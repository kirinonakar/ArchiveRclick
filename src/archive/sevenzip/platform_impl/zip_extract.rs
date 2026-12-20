//! Selected flate2 ZIP decoding, with shared metadata and bounded parallel I/O.
use super::*;
use crate::archive::path_safety::{OutputPath, inspect_output_path};
use crate::archive::{ExtractSelection, ZipBackend, libarchive::output};
use rayon::prelude::*;
use std::{collections::HashMap, io, os::windows::fs::FileExt};
use zip::{CompressionMethod, ZipArchive, read::ZipReadOptions};

// Clones share immutable handles, but maintain independent logical positions.
// Explicit-offset reads avoid races on the OS file cursor and central-directory
// reparsing. Denying writes/deletes keeps the metadata and payload consistent.
#[derive(Clone, Debug)]
struct ZipInput {
    files: Arc<Vec<File>>,
    starts: Arc<Vec<u64>>,
    length: u64,
    position: u64,
    cache_start: u64,
    cache: Vec<u8>,
    cancel: CancellationToken,
}

impl ZipInput {
    fn open(path: &Path, cancel: &CancellationToken) -> ArchiveResult<Self> {
        let paths = split_volume_paths(path).unwrap_or_else(|| vec![path.to_owned()]);
        let mut files = Vec::new();
        let mut starts = Vec::new();
        let mut length = 0u64;
        for part in paths {
            check_cancel(cancel)?;
            let file = OpenOptions::new()
                .read(true)
                .share_mode(1)
                .open(&part)
                .map_err(|e| ArchiveError::io(&part, e))?;
            let size = file
                .metadata()
                .map_err(|e| ArchiveError::io(&part, e))?
                .len();
            starts.push(length);
            length = length
                .checked_add(size)
                .ok_or_else(|| ArchiveError::LimitExceeded("ZIP volume size overflow".into()))?;
            files.push(file);
        }
        Ok(Self {
            files: Arc::new(files),
            starts: Arc::new(starts),
            length,
            position: 0,
            cache_start: 0,
            cache: Vec::new(),
            cancel: cancel.clone(),
        })
    }
}

impl Read for ZipInput {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        if self.cancel.is_cancelled() {
            return Err(io::Error::other("operation cancelled"));
        }
        if bytes.is_empty() || self.position >= self.length {
            return Ok(0);
        }
        // Central directory records and nearby local headers otherwise require
        // several synchronous Windows reads per entry. Keep offsets logical so
        // seeks and volume boundaries need no special invalidation.
        let offset = self.position.wrapping_sub(self.cache_start);
        if offset < self.cache.len() as u64 {
            let amount = (&self.cache[offset as usize..]).read(bytes)?;
            self.position += amount as u64;
            return Ok(amount);
        }
        let index = self
            .starts
            .partition_point(|start| *start <= self.position)
            .saturating_sub(1);
        let end = self.starts.get(index + 1).copied().unwrap_or(self.length);
        let count = bytes
            .len()
            .min((end - self.position).min(usize::MAX as u64) as usize);
        let file = &self.files[index];
        let local = self.position - self.starts[index];
        let amount = if count < 4096 {
            let size = (end - self.position).min(32 * 1024) as usize;
            self.cache_start = self.position;
            self.cache.resize(size, 0);
            let result = file.seek_read(&mut self.cache, local);
            self.cache.truncate(result.as_ref().copied().unwrap_or(0));
            result?;
            self.cache.as_slice().read(bytes)?
        } else {
            file.seek_read(&mut bytes[..count], local)?
        };
        self.position += amount as u64;
        Ok(amount)
    }
}

impl Seek for ZipInput {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        let position = match from {
            SeekFrom::Start(value) => value as i128,
            SeekFrom::Current(value) => self.position as i128 + value as i128,
            SeekFrom::End(value) => self.length as i128 + value as i128,
        };
        self.position =
            u64::try_from(position).map_err(|_| io::Error::other("invalid ZIP seek"))?;
        Ok(self.position)
    }
}

fn zip_error(path: &Path, error: zip::result::ZipError) -> ArchiveError {
    use zip::result::ZipError;
    match error {
        ZipError::InvalidPassword => ArchiveError::PasswordRequired,
        ZipError::UnsupportedArchive(message) if message == ZipError::PASSWORD_REQUIRED => {
            ArchiveError::PasswordRequired
        }
        ZipError::UnsupportedArchive(message) if message.starts_with("ZIP metadata") => {
            ArchiveError::LimitExceeded(message.into())
        }
        ZipError::UnsupportedArchive(message) => ArchiveError::UnsupportedOption(message.into()),
        ZipError::Io(error) => ArchiveError::io(path, error),
        _ => ArchiveError::InvalidArchive(path.to_owned()),
    }
}

/// Original ZIP names for libarchive. Its narrow getter can return a lossy
/// locale conversion rather than the original header bytes. Match by payload
/// offset, since libarchive may visit a different order from the central directory.
pub(crate) struct ZipPathnames {
    _archive: ZipArchive<ZipInput>, // keep source handles locked against mutation
    records: Vec<format::ZipNameRecord>,
    offsets: std::collections::HashMap<u64, usize>,
    codepage: Option<(u32, u32)>,
}

impl ZipPathnames {
    pub(crate) fn open(path: &Path, cancel: &CancellationToken) -> ArchiveResult<Self> {
        let input = ZipInput::open(path, cancel)?;
        let mut archive = ZipArchive::with_config(
            zip::read::Config {
                max_entries: Some(MAX_LIST_ENTRIES as usize),
                max_metadata_bytes: Some(MAX_LIST_PATH_BYTES),
                ..Default::default()
            },
            input,
        )
        .map_err(|error| zip_error(path, error))?;
        let mut records = Vec::with_capacity(archive.len());
        let mut offsets = std::collections::HashMap::with_capacity(archive.len());
        for index in 0..archive.len() {
            check_cancel(cancel)?;
            // Raw access reads the local header without decrypting/decoding data.
            let entry = archive
                .by_index_raw(index)
                .map_err(|error| zip_error(path, error))?;
            let offset = entry
                .data_start()
                .ok_or_else(|| ArchiveError::InvalidArchive(path.to_owned()))?;
            if offsets.insert(offset, index).is_some() {
                return Err(ArchiveError::InvalidArchive(path.to_owned()));
            }
            records.push(zip_name_record(entry.name_raw(), entry.has_unicode_name()));
        }
        Ok(Self {
            _archive: archive,
            records,
            offsets,
            codepage: None,
        })
    }

    pub(crate) fn path_at(&mut self, offset: u64, requested: u32) -> Option<PathBuf> {
        let &index = self.offsets.get(&offset)?;
        let codepage = match self.codepage {
            Some((previous, effective)) if previous == requested => effective,
            _ => {
                let effective =
                    effective_zip_codepage(ReadFormat::Zip, requested, Some(&self.records));
                self.codepage = Some((requested, effective));
                effective
            }
        };
        format::decode_zip_name(&self.records[index], codepage).map(PathBuf::from)
    }
}

fn decoded_name<'a>(
    archive: &ZipArchive<ZipInput>,
    path: &Path,
    index: usize,
    raw: &'a [u8],
    codepage: u32,
) -> ArchiveResult<std::borrow::Cow<'a, str>> {
    if codepage == 0 && plain_ascii(raw) {
        return Ok(String::from_utf8_lossy(raw));
    }
    let entry = archive
        .by_index_data(index)
        .map_err(|e| zip_error(path, e))?;
    if entry.has_unicode_name() {
        return Ok(String::from_utf8_lossy(raw));
    }
    let name = match encoding::decode_name_with_codepage(raw, codepage) {
        Some(name) => name,
        None => entry.name().map_err(|e| zip_error(path, e))?.into_owned(),
    };
    Ok(std::borrow::Cow::Owned(name))
}

fn plain_ascii(raw: &[u8]) -> bool {
    raw.is_ascii() && !raw.contains(&0x1b) // ISO-2022-JP escapes are seven-bit too.
}

fn zip_name_record(raw_name: &[u8], has_unicode_name: bool) -> format::ZipNameRecord {
    format::ZipNameRecord {
        raw_name: raw_name.to_vec(),
        flags: if has_unicode_name { 0x800 } else { 0 },
        unicode_name: has_unicode_name.then(|| String::from_utf8_lossy(raw_name).into_owned()),
    }
}

#[derive(Clone)]
struct Job {
    index: usize,
    relative: PathBuf,
    size: u64,
    directory: bool,
    deflated: bool,
    modified: Option<SystemTime>,
}

fn modified_time(stamp: zip::DateTime) -> Option<SystemTime> {
    use windows::Win32::{
        Foundation::{FILETIME, SYSTEMTIME},
        System::Time::{SystemTimeToFileTime, TzSpecificLocalTimeToSystemTime},
    };
    let local = SYSTEMTIME {
        wYear: stamp.year(),
        wMonth: stamp.month() as u16,
        wDay: stamp.day() as u16,
        wHour: stamp.hour() as u16,
        wMinute: stamp.minute() as u16,
        wSecond: stamp.second() as u16,
        ..Default::default()
    };
    let mut utc = SYSTEMTIME::default();
    let mut filetime = FILETIME::default();
    // SAFETY: all inputs and output structures remain live for these calls.
    unsafe {
        TzSpecificLocalTimeToSystemTime(None, &local, &mut utc).ok()?;
        SystemTimeToFileTime(&utc, &mut filetime).ok()?;
    }
    let ticks = (u64::from(filetime.dwHighDateTime) << 32) | u64::from(filetime.dwLowDateTime);
    let seconds = ticks / 10_000_000;
    if seconds >= FILETIME_EPOCH_SECONDS as u64 {
        UNIX_EPOCH.checked_add(Duration::from_secs(seconds - FILETIME_EPOCH_SECONDS as u64))
    } else {
        UNIX_EPOCH.checked_sub(Duration::from_secs(FILETIME_EPOCH_SECONDS as u64 - seconds))
    }
}

struct ExtractProgress<'a> {
    snapshot: Mutex<ProgressSnapshot>,
    sink: ThrottledProgress<'a>,
    max_bytes: u64,
    stop: AtomicBool,
}

impl ExtractProgress<'_> {
    fn advance(&self, job: &Job, current: u64, amount: u64, finished: bool) -> ArchiveResult<()> {
        let mut snapshot = self.snapshot.lock().unwrap_or_else(|p| p.into_inner());
        snapshot.bytes_processed = checked_add_with_limit(
            snapshot.bytes_processed,
            amount,
            self.max_bytes,
            "ZIP extracted bytes",
        )?;
        snapshot.current_file = job.relative.display().to_string();
        snapshot.current_file_bytes_processed = current;
        snapshot.current_file_total_bytes = Some(job.size);
        snapshot.entries_processed += u64::from(finished);
        self.sink.report(snapshot.clone(), false);
        Ok(())
    }
}

// A DEFLATE stream must decode in order. While the decoder fills one half
// of the existing buffer, the writer drains the other half in FIFO order.
// Joining before return keeps cleanup, CRC failure and cancellation atomic
// with respect to writes from this worker.
fn write_overlapped(
    buffer: &mut [u8],
    mut fill: impl FnMut(&mut [u8]) -> ArchiveResult<usize>,
    mut write: impl FnMut(&[u8]) -> ArchiveResult<()> + Send,
) -> ArchiveResult<()> {
    use std::sync::mpsc::sync_channel;
    std::thread::scope(|scope| {
        let (free, ready) = sync_channel(2);
        let (send, pending) = sync_channel::<(&mut [u8], usize)>(1);
        let (a, b) = buffer.split_at_mut(buffer.len() / 2);
        free.send(a).unwrap();
        free.send(b).unwrap();
        let writer = std::thread::Builder::new()
            .name("zip-output".into())
            .spawn_scoped(scope, move || -> ArchiveResult<()> {
                for (block, n) in pending {
                    write(&block[..n])?;
                    if free.send(block).is_err() {
                        break;
                    }
                }
                Ok(())
            })
            .map_err(|e| ArchiveError::Worker(e.to_string()))?;
        let result = loop {
            let Ok(block) = ready.recv() else {
                break Ok(());
            };
            match fill(block) {
                Ok(0) => break Ok(()),
                Ok(n) => {
                    if send.send((block, n)).is_err() {
                        break Ok(());
                    }
                }
                Err(e) => break Err(e),
            }
        };
        drop(send);
        writer
            .join()
            .map_err(|_| ArchiveError::Worker("ZIP writer panicked".into()))??;
        result
    })
}

fn extract_file(
    archive: &mut ZipArchive<ZipInput>,
    root: &Path,
    verified_root: &output::ExtractionRoot,
    job: &Job,
    replace: bool,
    overlap: bool,
    options: &ExtractOptions,
    progress: &ExtractProgress<'_>,
    cancel: &CancellationToken,
    buffer: &mut [u8],
    zone_identifier: &crate::archive::zone_identifier::ZoneIdentifier,
) -> ArchiveResult<()> {
    check_cancel(cancel)?;
    let target = root.join(&job.relative);
    let read_options = ZipReadOptions::new()
        .password(options.password.as_deref().map(str::as_bytes))
        .zlib_ng(options.zip_backend == ZipBackend::ZlibNg);
    let mut input = archive
        .by_index_with_options(job.index, read_options)
        .map_err(|e| zip_error(&target, e))?;
    // A new file can be streamed directly, with the same cleanup guard, avoiding
    // a temporary-name rename/fsync per tiny entry. Existing files always stage
    // separately so CRC failures and cancellation preserve their old contents.
    let (mut temporary, direct) = match OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&target)
    {
        Ok(file) => (
            output::TemporaryPath {
                path: target.clone(),
                file: Some(file),
                armed: true,
            },
            true,
        ),
        Err(error) if replace && error.kind() == io::ErrorKind::AlreadyExists => (
            output::temporary_file(target.parent().expect("validated target"))?,
            false,
        ),
        Err(error) => return Err(ArchiveError::io(&target, error)),
    };
    verified_root.verify(root, temporary.file(), &temporary.path)?;
    let mut current = 0u64;
    let mut fill = |buffer: &mut [u8]| -> ArchiveResult<usize> {
        check_cancel(cancel)?;
        if progress.stop.load(Ordering::Relaxed) {
            return Err(ArchiveError::Cancelled);
        }
        let amount = input
            .read(buffer)
            .map_err(|e| ArchiveError::io(&target, e))?;
        if amount == 0 {
            return Ok(0);
        } // CRC/AES authentication must complete before installing.
        current = checked_add_with_limit(
            current,
            amount as u64,
            options.max_file_bytes,
            "ZIP file bytes",
        )?;
        if current > job.size {
            return Err(ArchiveError::InvalidArchive(target.clone()));
        }
        progress.advance(job, current, amount as u64, false)?;
        Ok(amount)
    };
    let mut write = |bytes: &[u8]| {
        temporary
            .file_mut()
            .write_all(bytes)
            .map_err(|e| ArchiveError::io(&temporary.path, e))
    };
    if overlap && job.deflated && job.size >= 8 * 1024 * 1024 {
        write_overlapped(buffer, fill, write)?;
    } else {
        loop {
            let n = fill(buffer)?;
            if n == 0 {
                break;
            }
            write(&buffer[..n])?;
        }
    }
    if current != job.size {
        return Err(ArchiveError::InvalidArchive(target));
    }
    if let Some(modified) = job.modified {
        temporary
            .file()
            .set_modified(modified)
            .map_err(|e| ArchiveError::io(&target, e))?;
    }
    check_cancel(cancel)?;
    if progress.stop.load(Ordering::Relaxed) {
        return Err(ArchiveError::Cancelled);
    }
    zone_identifier.apply(&temporary.path, &target);
    temporary.close_file();
    if !direct {
        output::install_temporary(root, &temporary.path, &target)?;
    }
    temporary.disarm();
    progress.advance(job, current, 0, true)
}

// Directory setup costs scale with the number of distinct parents, not
// the number of small files. Limit the handles to one batch and only skip
// per-file probes for parents that we created and verified ourselves.
fn prepare_fresh_folders(
    batch: &[Job],
    root: &Path,
    verified_root: &output::ExtractionRoot,
    pool: &rayon::ThreadPool,
    cancel: &CancellationToken,
) -> ArchiveResult<HashMap<PathBuf, File>> {
    let parents: HashSet<_> = batch
        .iter()
        .filter(|job| !job.directory)
        .filter_map(|job| job.relative.parent())
        .filter(|parent| !parent.as_os_str().is_empty())
        .collect();
    ensure_no_reparse_ancestors(root, root)?;
    pool.install(|| {
        parents
            .into_par_iter()
            .map(|parent| {
                check_cancel(cancel)?;
                let path = root.join(parent);
                if !matches!(inspect_output_path(root, &path, true)?, OutputPath::Missing) {
                    return Ok(None);
                }
                Ok(verified_root
                    .create_empty_parent(root, &path)?
                    .map(|handle| (path, handle)))
            })
            .collect::<ArchiveResult<Vec<_>>>()
    })
    .map(|folders| folders.into_iter().flatten().collect())
}

/// None requests the native fallback for ZIP methods other than STORE/DEFLATE.
/// Unsupported methods are detected before creating any output paths.
pub(super) fn extract(
    path: &Path,
    destination: &Path,
    options: &ExtractOptions,
    sink: &dyn ProgressSink,
    conflicts: &dyn ConflictResolver,
    cancel: &CancellationToken,
    filter: Option<&dyn Fn(&str, bool) -> bool>,
) -> ArchiveResult<Option<OperationSummary>> {
    check_cancel(cancel)?;
    let includes = options.selection.matcher();
    let zone_identifier =
        crate::archive::zone_identifier::ZoneIdentifier::read(path, options.copy_zone_identifier)?;
    let input = ZipInput::open(path, cancel)?;
    let config = zip::read::Config {
        max_entries: Some(MAX_LIST_ENTRIES as usize),
        max_metadata_bytes: Some(MAX_LIST_PATH_BYTES),
        ..Default::default()
    };
    let selected = filter.is_some() || !matches!(options.selection, ExtractSelection::All);
    let archive = if selected && options.pathname_codepage == 0 {
        ZipArchive::with_config_filtered(config, input, &|raw, utf8| {
            // Never discard traversal candidates or bytes that may influence
            // codepage detection. Complex names go through the full policy.
            if (!utf8 && !plain_ascii(raw)) || raw.is_empty() || raw.contains(&b':') {
                return true;
            }
            let Ok(name) = std::str::from_utf8(raw) else {
                return true;
            };
            if name
                .split(['/', '\\'])
                .any(|part| matches!(part, "" | "." | ".."))
            {
                return true;
            }
            // A filter matching an explicit directory also selects children,
            // even when the directory entry occurs later in the archive.
            match filter {
                Some(matches) => matches(name, true),
                None => includes(Path::new(name)),
            }
        })
    } else {
        ZipArchive::with_config(config, input)
    }
    .map_err(|e| zip_error(path, e))?;
    check_cancel(cancel)?;

    // Only legacy names contribute to auto-detection. Avoid a copy of every
    // ASCII/UTF-8 name and keep borrowed names for the common case.
    let mut legacy = Vec::new();
    if options.pathname_codepage == 0 {
        for (index, raw) in archive.file_names_raw().enumerate() {
            check_cancel(cancel)?;
            if !plain_ascii(raw)
                && !archive
                    .by_index_data(index)
                    .map_err(|e| zip_error(path, e))?
                    .has_unicode_name()
            {
                legacy.push(zip_name_record(raw, false));
            }
        }
    }
    let codepage =
        effective_zip_codepage(ReadFormat::Zip, options.pathname_codepage, Some(&legacy));
    drop(legacy);
    let mut paths = HashSet::new();
    if let Some(matches) = filter {
        for (index, raw) in archive.file_names_raw().enumerate() {
            check_cancel(cancel)?;
            let name = decoded_name(&archive, path, index, raw, codepage)?;
            if matches(&name, false) {
                paths.insert(PathBuf::from(name.as_ref()));
            }
        }
        if paths.is_empty() {
            return Err(ArchiveError::InvalidInput(
                "No archive entries match the file filters".into(),
            ));
        }
    }
    let selected_path = |path: &Path| {
        includes(path) && (filter.is_none() || path.ancestors().any(|p| paths.contains(p)))
    };
    let mut jobs = Vec::new();
    let mut total = 0;
    let mut compatibility = OperationSummary::default();
    for (index, raw) in archive.file_names_raw().enumerate() {
        check_cancel(cancel)?;
        let entry = archive
            .by_index_data(index)
            .map_err(|e| zip_error(path, e))?;
        let name = decoded_name(&archive, path, index, raw, codepage)?;
        let kind = if entry.is_symlink()
            || entry
                .unix_mode()
                .is_some_and(|mode| !matches!(mode & 0o170000, 0 | 0o100000 | 0o040000))
        {
            ArchiveEntryKind::Other
        } else if entry.is_dir() {
            ArchiveEntryKind::Directory
        } else {
            ArchiveEntryKind::File
        };
        let Some(relative) = crate::archive::extraction_policy::selected_path(
            Path::new(name.as_ref()),
            kind,
            options,
            &selected_path,
            &mut compatibility,
        )?
        else {
            continue;
        };
        if !matches!(
            entry.compression(),
            CompressionMethod::Stored | CompressionMethod::Deflated
        ) {
            return Ok(None);
        }
        if options.flatten_paths && entry.is_dir() {
            continue;
        }
        if jobs.len() as u64 >= options.max_entries || entry.size() > options.max_file_bytes {
            return Err(ArchiveError::LimitExceeded(
                "ZIP entry count or file size exceeds configured limits".into(),
            ));
        }
        total = checked_add_with_limit(
            total,
            entry.size(),
            options.max_total_bytes,
            "ZIP declared bytes",
        )?;
        jobs.push(Job {
            index,
            relative: if options.flatten_paths {
                PathBuf::from(relative.file_name().expect("validated path"))
            } else {
                relative
            },
            size: entry.size(),
            directory: entry.is_dir(),
            deflated: entry.compression() == CompressionMethod::Deflated,
            modified: entry.last_modified().and_then(modified_time),
        });
    }
    drop(paths);
    ensure_no_reparse_ancestors(destination, destination)?;
    fs::create_dir_all(destination).map_err(|e| ArchiveError::io(destination, e))?;
    let root = fs::canonicalize(destination).map_err(|e| ArchiveError::io(destination, e))?;
    let verified_root = output::ExtractionRoot::open(&root)?;
    let effective_options =
        crate::archive::disk_space::extraction_options(&root, Some(total), options)?;
    let options = &effective_options;
    let mut snapshot = ProgressSnapshot::new(ProgressPhase::Extracting);
    snapshot.total_bytes = Some(total);
    snapshot.total_entries = Some(jobs.len() as u64);
    let progress = ExtractProgress {
        snapshot: Mutex::new(snapshot),
        sink: ThrottledProgress::new(sink, PROGRESS_INTERVAL),
        max_bytes: options.max_total_bytes,
        stop: AtomicBool::new(false),
    };
    // Flattened duplicate names and file/parent collisions must retain archive order.
    let unique = !crate::archive::path_safety::has_output_path_conflict(
        jobs.iter()
            .map(|job| (job.relative.as_path(), job.directory)),
    );
    let budget = (options.threads.sevenzip_threads().unwrap_or(1) as usize).clamp(1, 32);
    let files = jobs.iter().filter(|job| !job.directory).count();
    let workers = if unique && (total >= 256 * 1024 || files >= 64) {
        budget.min(files.max(1))
    } else {
        1
    };
    let pool = (workers > 1)
        .then(|| rayon::ThreadPoolBuilder::new().num_threads(workers).build())
        .transpose()
        .map_err(|e| ArchiveError::Worker(e.to_string()))?;
    let mut policy = output::RuntimeConflictPolicy::from(options.conflict_policy);
    let mut prepared = HashSet::new();
    let mut skipped = 0;
    // Resolve conflicts serially, then decode distinct files in parallel. A shared
    // metadata clone is cheap; each chunk reuses its reader and 1 MiB output buffer.
    let nested_small = files >= 128
        && total <= files as u64 * 64 * 1024
        && jobs
            .iter()
            .any(|job| job.relative.components().nth(1).is_some());
    // Give work stealing several chunks per worker across directory boundaries.
    let batch_size = if workers == 1 {
        1
    } else if nested_small {
        (workers * 128).min(4096)
    } else {
        workers * 32
    };
    let mut sequential_archive = archive.clone();
    let sequential_size = if pool.is_none() {
        jobs.iter().map(|job| job.size).max().unwrap_or(0)
    } else {
        0
    };
    let mut sequential_buffer = vec![0; stream_buffer_size(sequential_size)];
    for batch in jobs.chunks(batch_size) {
        let fresh = if let Some(pool) = pool.as_ref().filter(|_| nested_small) {
            prepare_fresh_folders(batch, &root, &verified_root, pool, cancel)?
        } else {
            HashMap::new()
        };
        prepared.extend(fresh.keys().cloned());
        let mut ready = Vec::with_capacity(batch.len());
        // Only independent paths reach the pool. Inspect them concurrently,
        // but preserve archive order for prompts and directory creation.
        let inspect = |job: &Job| {
            check_cancel(cancel)?;
            let target = root.join(&job.relative);
            if !job.directory
                && !fresh.is_empty()
                && target.parent().is_some_and(|p| fresh.contains_key(p))
            {
                // extract_file still uses create_new and verifies the opened
                // handle before writing. A late collision cannot overwrite.
                return Ok((target, OutputPath::Missing));
            }
            ensure_no_reparse_ancestors(&root, &root)?;
            let status = inspect_output_path(&root, &target, job.directory)?;
            Ok::<_, ArchiveError>((target, status))
        };
        let checked = if let Some(pool) = &pool {
            pool.install(|| batch.par_iter().map(inspect).collect::<Vec<_>>())
        } else {
            vec![inspect(&batch[0])]
        };
        for (job, result) in batch.iter().zip(checked) {
            check_cancel(cancel)?;
            let (target, status) = result?;
            if matches!(status, OutputPath::Conflict) {
                compatibility.skip_entry("file/directory type conflict", &job.relative);
                continue;
            }
            if job.directory {
                match output::prepare_directory(&root, &target, &mut policy, conflicts)? {
                    output::ConflictAction::Overwrite => {
                        progress.advance(job, 0, 0, true)?;
                    }
                    output::ConflictAction::Skip => {
                        skipped += 1;
                    }
                }
            } else {
                let replace = matches!(status, OutputPath::Existing);
                if replace
                    && matches!(
                        output::resolve_existing(&target, &mut policy, conflicts)?,
                        output::ConflictAction::Skip
                    )
                {
                    skipped += 1;
                    continue;
                }
                let parent = target.parent().expect("validated target");
                if !prepared.contains(parent) {
                    output::ensure_parent_directories(&root, &target)?;
                    prepared.insert(parent.to_owned());
                }
                ready.push((job, replace));
            }
        }
        let results = if let Some(pool) = &pool {
            let chunk_size = ready.len().div_ceil(workers).clamp(1, 32);
            pool.install(|| {
                ready
                    .par_chunks(chunk_size)
                    .map(|chunk| {
                        let mut reader = archive.clone();
                        let largest = chunk.iter().map(|(job, _)| job.size).max().unwrap_or(0);
                        let mut buffer = vec![0; stream_buffer_size(largest)];
                        let result = chunk.iter().try_for_each(|&(job, replace)| {
                            extract_file(
                                &mut reader,
                                &root,
                                &verified_root,
                                job,
                                replace,
                                false,
                                options,
                                &progress,
                                cancel,
                                &mut buffer,
                                &zone_identifier,
                            )
                        });
                        if result.is_err() {
                            progress.stop.store(true, Ordering::Relaxed);
                        }
                        result
                    })
                    .collect::<Vec<_>>()
            })
        } else {
            vec![ready.iter().try_for_each(|&(job, replace)| {
                extract_file(
                    &mut sequential_archive,
                    &root,
                    &verified_root,
                    job,
                    replace,
                    budget > 1 && files == 1,
                    options,
                    &progress,
                    cancel,
                    &mut sequential_buffer,
                    &zone_identifier,
                )
            })]
        };
        check_cancel(cancel)?;
        let mut error = None;
        for result in results {
            if let Err(next) = result {
                if error.is_none() || matches!(error, Some(ArchiveError::Cancelled)) {
                    error = Some(next);
                }
            }
        }
        if let Some(error) = error {
            return Err(error);
        }
    }
    check_cancel(cancel)?;
    let mut snapshot = progress
        .snapshot
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone();
    let mut summary = OperationSummary {
        entries_processed: snapshot.entries_processed,
        bytes_processed: snapshot.bytes_processed,
        entries_skipped: skipped + compatibility.entries_skipped,
        warning: compatibility.warning,
        ..Default::default()
    };
    zone_identifier.report_warnings(&mut summary);
    snapshot.phase = ProgressPhase::Finished;
    snapshot.current_file.clear();
    progress.sink.report(snapshot, true);
    Ok(Some(summary))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlapped_writer_preserves_order_and_propagates_both_errors() {
        let mut buffer = [0; 64];
        let source: Vec<u8> = (0..251).collect();
        let mut input = source.as_slice();
        let mut output = Vec::new();
        write_overlapped(
            &mut buffer,
            |b| Ok(input.read(b).unwrap()),
            |b| {
                output.extend_from_slice(b);
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(output, source);
        assert!(matches!(
            write_overlapped(
                &mut buffer,
                |_| Ok(1),
                |_| Err(ArchiveError::Worker("disk".into()))
            ),
            Err(ArchiveError::Worker(_))
        ));
        assert!(matches!(
            write_overlapped(&mut buffer, |_| Err(ArchiveError::Cancelled), |_| Ok(())),
            Err(ArchiveError::Cancelled)
        ));
    }

    #[test]
    fn cached_reads_handle_seeks_clones_and_volume_boundaries() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("sample.zip.001");
        let data: Vec<u8> = (0..90000).map(|i| (i % 251) as u8).collect();
        fs::write(&first, &data[..40000]).unwrap();
        fs::write(dir.path().join("sample.zip.002"), &data[40000..]).unwrap();
        let mut input = ZipInput::open(&first, &CancellationToken::new()).unwrap();
        let mut buf = [0; 50];
        input.read_exact(&mut buf).unwrap();
        let mut other = input.clone();
        for start in [32750, 39980, 80000, 20, 100, 50] {
            input.seek(SeekFrom::Start(start)).unwrap();
            input.read_exact(&mut buf).unwrap();
            assert_eq!(buf, data[start as usize..start as usize + buf.len()]);
        }
        let mut rest = Vec::new();
        other.read_to_end(&mut rest).unwrap();
        assert_eq!(rest, data[50..]);
    }
}
