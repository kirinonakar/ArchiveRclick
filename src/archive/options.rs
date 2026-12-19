use std::{
    collections::HashSet,
    fmt,
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InitialConflictPolicy {
    Ask,
    OverwriteAll,
    SkipAll,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictChoice {
    Overwrite,
    Skip,
    OverwriteAll,
    SkipAll,
    Cancel,
}

#[derive(Debug, Clone, Default)]
pub enum ExtractSelection {
    #[default]
    All,
    Paths(Vec<PathBuf>),
    /// Immutable snapshot shared with the GUI or prepared by the CLI.
    Indexed(Arc<HashSet<PathBuf>>),
}

impl ExtractSelection {
    /// Compile legacy vector selections once per extraction without copying paths.
    pub(crate) fn matcher(&self) -> impl Fn(&Path) -> bool + '_ {
        let index = match self {
            Self::Paths(paths) => Some(paths.iter().map(PathBuf::as_path).collect::<HashSet<_>>()),
            _ => None,
        };
        move |candidate| match &index {
            Some(paths) => candidate.ancestors().any(|p| paths.contains(p)),
            None => self.includes(candidate),
        }
    }

    pub fn includes(&self, candidate: &Path) -> bool {
        match self {
            Self::All => true,
            Self::Indexed(paths) => candidate.ancestors().any(|p| paths.contains(p)),
            Self::Paths(paths) => paths
                .iter()
                .any(|selected| candidate == selected || candidate.starts_with(selected)),
        }
    }
}

/// Policy for entries that cannot be represented safely as regular Windows files.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum UnsupportedEntryPolicy {
    Fail,
    #[default]
    Skip,
}

#[derive(Clone)]
pub struct ExtractOptions {
    /// Copy the archive download-origin stream to all extracted files.
    pub copy_zone_identifier: bool,
    pub incompatible_names: UnsupportedEntryPolicy,
    pub unsupported_entries: UnsupportedEntryPolicy,
    pub zip_backend: ZipBackend,
    pub threads: ThreadCount,
    /// Extract files directly into the destination (7-Zip's `e` command).
    pub flatten_paths: bool,
    pub selection: ExtractSelection,
    pub password: Option<String>,
    pub conflict_policy: InitialConflictPolicy,
    /// Windows code page used to decode legacy archive pathnames. Zero keeps
    /// the automatic detector.
    pub pathname_codepage: u32,
    /// Optional selected-entry total from an already-loaded listing.
    pub total_entries_hint: Option<u64>,
    /// Optional selected uncompressed-byte total from an already-loaded listing.
    pub total_bytes_hint: Option<u64>,
    pub max_entries: u64,
    pub max_total_bytes: u64,
    pub max_file_bytes: u64,
}

impl fmt::Debug for ExtractOptions {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ExtractOptions")
            .field("copy_zone_identifier", &self.copy_zone_identifier)
            .field("incompatible_names", &self.incompatible_names)
            .field("unsupported_entries", &self.unsupported_entries)
            .field("zip_backend", &self.zip_backend)
            .field("threads", &self.threads)
            .field("flatten_paths", &self.flatten_paths)
            .field("selection", &self.selection)
            .field("password", &self.password.as_ref().map(|_| "<redacted>"))
            .field("conflict_policy", &self.conflict_policy)
            .field("pathname_codepage", &self.pathname_codepage)
            .field("total_entries_hint", &self.total_entries_hint)
            .field("total_bytes_hint", &self.total_bytes_hint)
            .field("max_entries", &self.max_entries)
            .field("max_total_bytes", &self.max_total_bytes)
            .field("max_file_bytes", &self.max_file_bytes)
            .finish()
    }
}

impl Default for ExtractOptions {
    fn default() -> Self {
        Self {
            zip_backend: ZipBackend::default(),
            threads: ThreadCount::Auto,
            copy_zone_identifier: true,
            incompatible_names: UnsupportedEntryPolicy::Skip,
            unsupported_entries: UnsupportedEntryPolicy::Skip,
            flatten_paths: false,
            selection: ExtractSelection::All,
            password: None,
            conflict_policy: InitialConflictPolicy::Ask,
            pathname_codepage: 0,
            total_entries_hint: None,
            total_bytes_hint: None,
            max_entries: 1_000_000,
            max_total_bytes: 512 * 1024 * 1024 * 1024,
            max_file_bytes: 128 * 1024 * 1024 * 1024,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CreateFormat {
    Zip,
    SevenZip,
    Tar,
    TarGzip,
    TarXz,
    TarZstd,
}

impl CreateFormat {
    pub const ALL: [Self; 6] = [
        Self::Zip,
        Self::SevenZip,
        Self::Tar,
        Self::TarGzip,
        Self::TarXz,
        Self::TarZstd,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Zip => "ZIP",
            Self::SevenZip => "7z",
            Self::Tar => "TAR",
            Self::TarGzip => "TAR.GZ",
            Self::TarXz => "TAR.XZ",
            Self::TarZstd => "TAR.ZST",
        }
    }

    pub fn default_extension(self) -> &'static str {
        match self {
            Self::Zip => "zip",
            Self::SevenZip => "7z",
            Self::Tar => "tar",
            Self::TarGzip => "tar.gz",
            Self::TarXz => "tar.xz",
            Self::TarZstd => "tar.zst",
        }
    }

    pub fn from_ui_index(index: i32) -> Self {
        Self::ALL
            .get(index.max(0) as usize)
            .copied()
            .unwrap_or(Self::Zip)
    }
}

/// ZIP creation and DEFLATE extraction backend. Listing keeps the native engine.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ZipBackend {
    SevenZip,
    ZlibNg,
    #[default]
    ZlibRs,
}

impl ZipBackend {
    pub const ALL: [Self; 3] = [Self::SevenZip, Self::ZlibNg, Self::ZlibRs];

    pub fn registry_key(self) -> &'static str {
        match self {
            Self::SevenZip => "7z",
            Self::ZlibNg => "zlib-ng",
            Self::ZlibRs => "zlib-rs",
        }
    }

    pub fn from_registry_key(key: &str) -> Self {
        match key {
            "zlib-ng" => Self::ZlibNg,
            "zlib-rs" => Self::ZlibRs,
            "7z" => Self::SevenZip,
            _ => Self::default(),
        }
    }

    pub fn from_ui_index(index: i32) -> Self {
        Self::ALL.get(index as usize).copied().unwrap_or_default()
    }

    pub fn ui_index(self) -> i32 {
        Self::ALL.iter().position(|v| *v == self).unwrap_or(0) as i32
    }
}

/// Codec/worker count for archive creation and ZIP extraction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadCount {
    Exact(u32),
    Auto,
    Four,
    Six,
    Eight,
    Ten,
    Sixteen,
    All,
}

/// Volume sizes offered by the create dialog.  The values use the same
/// binary units as 7-Zip's volume-size input (1 GB = 1024^3 bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VolumeSizePreset {
    None,
    TenMb,
    FiftyMb,
    OneHundredMb,
    ThreeHundredMb,
    SixHundredFiftyMb,
    OneGb,
    FourGb,
    TwentyThreeGb,
    NinetyTwoPointFourGb,
}

impl VolumeSizePreset {
    pub const ALL: [Self; 10] = [
        Self::None,
        Self::TenMb,
        Self::FiftyMb,
        Self::OneHundredMb,
        Self::ThreeHundredMb,
        Self::SixHundredFiftyMb,
        Self::OneGb,
        Self::FourGb,
        Self::TwentyThreeGb,
        Self::NinetyTwoPointFourGb,
    ];

    pub fn bytes(self) -> Option<u64> {
        const MB: u64 = 1024 * 1024;
        const GB: u64 = 1024 * 1024 * 1024;

        match self {
            Self::None => None,
            Self::TenMb => Some(10 * MB),
            Self::FiftyMb => Some(50 * MB),
            Self::OneHundredMb => Some(100 * MB),
            Self::ThreeHundredMb => Some(300 * MB),
            Self::SixHundredFiftyMb => Some(650 * MB),
            Self::OneGb => Some(GB),
            Self::FourGb => Some(4 * GB),
            Self::TwentyThreeGb => Some(23 * GB),
            // 92.4 GiB, rounded to the nearest byte.  This corresponds to
            // the familiar 100 GB optical-media capacity label.
            Self::NinetyTwoPointFourGb => Some(99_213_744_538),
        }
    }

    pub fn from_ui_index(index: i32) -> Self {
        Self::ALL
            .get(index.max(0) as usize)
            .copied()
            .unwrap_or(Self::None)
    }

    pub fn ui_index(self) -> i32 {
        Self::ALL
            .iter()
            .position(|candidate| *candidate == self)
            .unwrap_or(0) as i32
    }
}

/// UI index of the trailing "custom" split-size entry in the create dialog
/// model; the dialog appends it after every preset entry.
pub const VOLUME_CUSTOM_UI_INDEX: i32 = VolumeSizePreset::ALL.len() as i32;

/// Smallest split volume the 7z backend accepts for multi-volume output.
const MINIMUM_VOLUME_SIZE: f64 = 1024.0;

/// Largest accepted split volume (1 PiB).
const MAXIMUM_VOLUME_SIZE: f64 = 1125899906842624.0;

/// Parses a free-form split size such as `"30MB"`, `"1GB"`, `"1.5GiB"`, or
/// `"1048576"`.  Units use the same binary multiples as 7-Zip's volume-size
/// input (1 GB = 1024^3 bytes), and a plain number is treated as bytes.
/// Returns `None` when the text is not a size between 1 KiB and 1 PiB.
pub fn parse_volume_size(input: &str) -> Option<u64> {
    let text = input.trim();
    if text.is_empty() {
        return None;
    }

    let number_end = text
        .find(|character: char| !(character.is_ascii_digit() || character == '.'))
        .unwrap_or(text.len());
    let value: f64 = text[..number_end].parse().ok()?;
    if !value.is_finite() || value <= 0.0 {
        return None;
    }

    let multiplier = match text[number_end..].trim().to_ascii_lowercase().as_str() {
        "" | "b" | "bytes" => 1.0,
        "k" | "kb" | "kib" => 1024.0,
        "m" | "mb" | "mib" => 1024.0 * 1024.0,
        "g" | "gb" | "gib" => 1024.0 * 1024.0 * 1024.0,
        "t" | "tb" | "tib" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    };

    let bytes = value * multiplier;
    if bytes < MINIMUM_VOLUME_SIZE || bytes > MAXIMUM_VOLUME_SIZE {
        return None;
    }
    Some(bytes.round() as u64)
}

impl ThreadCount {
    pub const ALL: [Self; 7] = [
        Self::Auto,
        Self::Four,
        Self::Six,
        Self::Eight,
        Self::Ten,
        Self::Sixteen,
        Self::All,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Exact(_) => "Custom",
            Self::Auto => "Auto",
            Self::Four => "4",
            Self::Six => "6",
            Self::Eight => "8",
            Self::Ten => "10",
            Self::Sixteen => "16",
            Self::All => "All",
        }
    }

    pub fn from_ui_index(index: i32) -> Self {
        Self::ALL
            .get(index.max(0) as usize)
            .copied()
            .unwrap_or(Self::Auto)
    }

    pub fn ui_index(self) -> i32 {
        Self::ALL
            .iter()
            .position(|candidate| *candidate == self)
            .unwrap_or(0) as i32
    }

    pub fn registry_key(self) -> &'static str {
        match self {
            Self::Exact(_) => "auto",
            Self::Auto => "auto",
            Self::Four => "4",
            Self::Six => "6",
            Self::Eight => "8",
            Self::Ten => "10",
            Self::Sixteen => "16",
            Self::All => "all",
        }
    }

    pub fn from_registry_key(key: &str) -> Self {
        match key {
            "4" => Self::Four,
            "6" => Self::Six,
            "8" => Self::Eight,
            "10" => Self::Ten,
            "16" => Self::Sixteen,
            "all" => Self::All,
            _ => Self::Auto,
        }
    }

    /// Number of codec worker threads requested from 7z.dll. Automatic and
    /// "All" explicitly resolve to the process-visible logical CPU count so
    /// ZIP follows the same `-mmt=on` behavior as the 7-Zip CLI.
    pub fn sevenzip_threads(self) -> Option<u32> {
        match self {
            Self::Exact(count) => Some(count.max(1)),
            Self::Auto | Self::All => std::thread::available_parallelism()
                .ok()
                .and_then(|count| u32::try_from(count.get()).ok()),
            Self::Four => Some(4),
            Self::Six => Some(6),
            Self::Eight => Some(8),
            Self::Ten => Some(10),
            Self::Sixteen => Some(16),
        }
    }
}

#[derive(Clone)]
pub struct CreateOptions {
    /// Preserve the selected directory itself, as the CLI does.
    pub preserve_root: bool,
    pub format: CreateFormat,
    pub compression_level: u8,
    pub zip_backend: ZipBackend,
    /// Optional maximum physical size of each output volume.  When set, the
    /// 7z backend writes `<archive>.<nnn>` parts through a multi-volume stream.
    pub split_size: Option<u64>,
    pub password: Option<String>,
    /// Encrypt 7z headers so filenames and directory names require the
    /// archive password to be listed.
    pub encrypt_headers: bool,
    pub threads: ThreadCount,
}

impl fmt::Debug for CreateOptions {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CreateOptions")
            .field("preserve_root", &self.preserve_root)
            .field("format", &self.format)
            .field("zip_backend", &self.zip_backend)
            .field("compression_level", &self.compression_level)
            .field("split_size", &self.split_size)
            .field("password", &self.password.as_ref().map(|_| "<redacted>"))
            .field("encrypt_headers", &self.encrypt_headers)
            .field("threads", &self.threads)
            .finish()
    }
}

impl Default for CreateOptions {
    fn default() -> Self {
        Self {
            preserve_root: false,
            format: CreateFormat::Zip,
            // 7-Zip's Normal preset is level 5. Level 6 switches LZMA2 to a
            // substantially slower mode on large inputs while often producing
            // the same output size, so keep both GUI and shell operations on
            // the upstream Normal default unless the user explicitly changes it.
            compression_level: 5,
            zip_backend: ZipBackend::default(),
            split_size: None,
            password: None,
            encrypt_headers: false,
            threads: ThreadCount::Auto,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Arc, CreateOptions, ExtractOptions, ExtractSelection, Path, PathBuf, VolumeSizePreset,
    };
    use super::{VOLUME_CUSTOM_UI_INDEX, parse_volume_size};

    #[test]
    fn large_selection_matches_only_exact_paths_and_descendants() {
        let paths: Vec<_> = (0..10000)
            .map(|i| PathBuf::from(format!("root/{i}")))
            .collect();
        let indexed = ExtractSelection::Indexed(Arc::new(paths.iter().cloned().collect()));
        for selection in [indexed, ExtractSelection::Paths(paths)] {
            let includes = selection.matcher();
            for i in 0..10000 {
                assert!(includes(Path::new(&format!("root/{i}/nested/item"))));
            }
            assert!(includes(Path::new("root/99")));
            assert!(!includes(Path::new("root/99999")));
            assert!(!includes(Path::new("root")));
        }
    }

    #[test]
    fn zip_backend_defaults_and_roundtrips() {
        assert_eq!(
            CreateOptions::default().zip_backend,
            super::ZipBackend::ZlibRs
        );
        assert_eq!(
            ExtractOptions::default().zip_backend,
            super::ZipBackend::ZlibRs
        );
        assert_eq!(
            super::ZipBackend::from_registry_key(""),
            super::ZipBackend::ZlibRs
        );
        for backend in super::ZipBackend::ALL {
            assert_eq!(
                super::ZipBackend::from_registry_key(backend.registry_key()),
                backend
            );
            assert_eq!(
                super::ZipBackend::from_ui_index(backend.ui_index()),
                backend
            );
        }
        assert_eq!(
            super::ZipBackend::from_registry_key("unknown"),
            super::ZipBackend::ZlibRs
        );
        assert_eq!(
            super::ZipBackend::from_ui_index(-1),
            super::ZipBackend::ZlibRs
        );
    }

    #[test]
    fn create_options_default_to_normal_compression() {
        assert_eq!(CreateOptions::default().compression_level, 5);
    }

    #[test]
    fn extract_options_debug_redacts_password() {
        let secret = "extract-password-that-must-not-appear";
        let options = ExtractOptions {
            password: Some(secret.to_owned()),
            ..ExtractOptions::default()
        };

        let rendered = format!("{options:?}");
        assert!(!rendered.contains(secret));
        assert!(rendered.contains("<redacted>"));
    }

    #[test]
    fn create_options_debug_redacts_password() {
        let secret = "create-password-that-must-not-appear";
        let options = CreateOptions {
            password: Some(secret.to_owned()),
            ..CreateOptions::default()
        };

        let rendered = format!("{options:?}");
        assert!(!rendered.contains(secret));
        assert!(rendered.contains("<redacted>"));
    }

    #[test]
    fn volume_size_presets_round_trip_through_ui_indices() {
        let expected = [
            None,
            Some(10 * 1024 * 1024),
            Some(50 * 1024 * 1024),
            Some(100 * 1024 * 1024),
            Some(300 * 1024 * 1024),
            Some(650 * 1024 * 1024),
            Some(1024 * 1024 * 1024),
            Some(4 * 1024 * 1024 * 1024),
            Some(23 * 1024 * 1024 * 1024),
            Some(99_213_744_538),
        ];

        for (index, expected_bytes) in expected.into_iter().enumerate() {
            let preset = VolumeSizePreset::from_ui_index(index as i32);
            assert_eq!(preset.bytes(), expected_bytes);
            assert_eq!(preset.ui_index(), index as i32);
        }
    }

    #[test]
    fn parses_custom_volume_sizes_with_binary_units() {
        assert_eq!(parse_volume_size("30MB"), Some(30 * 1024 * 1024));
        assert_eq!(parse_volume_size("1GB"), Some(1024 * 1024 * 1024));
        assert_eq!(parse_volume_size("1.5GiB"), Some(1_610_612_736));
        assert_eq!(parse_volume_size("500KB"), Some(500 * 1024));
        assert_eq!(parse_volume_size("30 mb"), Some(30 * 1024 * 1024));
        assert_eq!(
            parse_volume_size("  2T "),
            Some(2 * 1024 * 1024 * 1024 * 1024)
        );
        assert_eq!(parse_volume_size("1048576"), Some(1048576));

        assert_eq!(parse_volume_size(""), None);
        assert_eq!(parse_volume_size("0"), None);
        // A bare number is bytes, so this falls below the 1 KiB minimum.
        assert_eq!(parse_volume_size("30"), None);
        assert_eq!(parse_volume_size("-5MB"), None);
        assert_eq!(parse_volume_size("30XB"), None);
        assert_eq!(parse_volume_size("1PB"), None);
    }

    #[test]
    fn custom_volume_ui_index_follows_the_preset_count() {
        assert_eq!(VOLUME_CUSTOM_UI_INDEX, VolumeSizePreset::ALL.len() as i32);
        assert_eq!(
            VolumeSizePreset::from_ui_index(VOLUME_CUSTOM_UI_INDEX),
            VolumeSizePreset::None
        );
    }
}
