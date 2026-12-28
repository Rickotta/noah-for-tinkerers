use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs::{self, File},
    io::{BufReader, Read},
    path::{Path, PathBuf},
    sync::Mutex,
    time::SystemTime,
};

use anyhow::{bail, ensure, Context, Result};
use async_trait::async_trait;
use noah_tools::{SafetyTier, Tool, ToolResult};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::portable::{is_reparse, plain_file, Portable};

#[cfg(windows)]
mod windows_runner;
#[cfg(windows)]
pub(crate) mod runner_tool;

#[cfg(any(windows, test))]
mod report_analysis;
#[cfg(windows)]
mod elevation;
#[cfg(windows)]
mod profiles;
#[cfg(any(windows, test))]
pub(crate) mod jobs;
#[cfg(windows)]
pub(crate) use elevation::entry as diagnostic_worker_entry;

const MAX_FILES: usize = 256;
const MAX_BINARY: u64 = 512 * 1024 * 1024;
const MAX_REPORT: u64 = 256 * 1024;
const MAX_MANIFEST: u64 = 16 * 1024;

#[derive(Clone, Copy, Serialize)]
pub struct Adapter {
    id: &'static str,
    name: &'static str,
    executable: &'static str,
    report: &'static str,
    dependency: &'static str,
}

const ADAPTERS: [Adapter; 6] = [
    Adapter {
        id: "smartmontools",
        name: "Smartmontools",
        executable: "smartctl.exe",
        report: "smartmontools.json",
        dependency: "storage controller; raw device access may require elevation",
    },
    Adapter {
        id: "librehardwaremonitor",
        name: "LibreHardwareMonitor",
        executable: "librehardwaremonitor.exe",
        report: "librehardwaremonitor.csv",
        dependency: ".NET and hardware-dependent sensor drivers",
    },
    Adapter {
        id: "sysinternals",
        name: "Sysinternals PsInfo",
        executable: "psinfo64.exe",
        report: "sysinternals.txt",
        dependency: "Microsoft licensing; local host only",
    },
    Adapter {
        id: "crystaldiskinfo",
        name: "CrystalDiskInfo",
        executable: "diskinfo64.exe",
        report: "crystaldiskinfo.txt",
        dependency: "storage controller; some devices require elevation",
    },
    Adapter {
        id: "cpu-z",
        name: "CPU-Z",
        executable: "cpuz_x64.exe",
        report: "cpu-z.txt",
        dependency: "CPUID licensing; hardware access may require its driver",
    },
    Adapter {
        id: "diskspd",
        name: "DiskSpd",
        executable: "diskspd.exe",
        report: "diskspd.csv",
        dependency: "dedicated test file and operator approval for any benchmark",
    },
];

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    schema: u32,
    id: String,
    name: String,
    version: String,
    sha256: String,
    executable: String,
}

#[derive(Clone, Serialize)]
pub struct Item {
    path: String,
    name: String,
    adapter: Option<&'static str>,
    version: Option<String>,
    sha256: Option<String>,
    status: &'static str,
    dependency: Option<&'static str>,
}

#[derive(Clone, Copy, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct ZipLimits {
    compressed_mib: u64,
    expanded_mib: u64,
}

impl Default for ZipLimits {
    fn default() -> Self { Self { compressed_mib: 64, expanded_mib: 512 } }
}

impl ZipLimits {
    fn load(config: &Path) -> Result<Self> {
        let path = config.join("zip-limits.json");
        match path.symlink_metadata() {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error.into()),
            Ok(_) => {
                let limits: Self = serde_json::from_slice(&read_bounded(&path, 4096)?)?;
                ensure!((1..=256).contains(&limits.compressed_mib)
                    && (1..=2048).contains(&limits.expanded_mib), "Invalid ZIP size limits");
                Ok(limits)
            }
        }
    }

    fn compressed(self) -> u64 { self.compressed_mib * 1024 * 1024 }
    fn expanded(self) -> u64 { self.expanded_mib * 1024 * 1024 }
}

#[derive(Clone)]
struct CachedDigest {
    modified: SystemTime,
    length: u64,
    sha256: String,
    archive_ok: bool,
    limits: Option<ZipLimits>,
}

pub struct Catalog {
    root: PathBuf,
    cache: Mutex<HashMap<PathBuf, CachedDigest>>,
    names: Mutex<HashSet<String>>,
}

impl Catalog {
    pub fn new(portable: &Portable) -> Self {
        Self::at_root(portable.root())
    }

    pub(crate) fn at_root(root: &Path) -> Self {
        Self {
            root: root.to_owned(),
            cache: Mutex::new(HashMap::new()),
            names: Mutex::new(HashSet::new()),
        }
    }

    pub fn adapters(&self) -> &'static [Adapter] {
        &ADAPTERS
    }

    pub fn discover_names(&self) -> Result<()> {
        let directory = self.root.join("Tools");
        let _paths = lock_directories(&directory)?;
        let mut files = Vec::new();
        collect(&directory, 0, &mut files, &mut 0)?;
        self.remember_names(&files)
    }

    fn remember_names(&self, files: &[PathBuf]) -> Result<()> {
        let mut names = self
            .names
            .lock()
            .map_err(|_| anyhow::anyhow!("Catalog is unavailable"))?;
        names.clear();
        for path in files.iter().filter(|p| {
            p.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
        }) {
            if let Some(name) = path.file_name().and_then(|name| name.to_str()) {
                names.insert(name.to_lowercase());
                if let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) {
                    names.insert(stem.to_lowercase());
                }
            }
        }
        Ok(())
    }

    fn detected(&self, name: &str) -> bool {
        self.names
            .lock()
            .is_ok_and(|names| names.contains(&name.to_lowercase()))
    }

    pub fn import_archive(&self, relative: &str, expected: &str) -> Result<()> {
        let source_root = self.root.join("Tools");
        ensure!(
            archive_path(relative) && relative.to_ascii_lowercase().ends_with(".zip"),
            "Invalid ZIP path"
        );
        ensure!(
            expected.len() == 64 && expected.bytes().all(|b| b.is_ascii_hexdigit()),
            "Invalid SHA-256"
        );
        let _paths = lock_directories(&source_root)?;
        let mut file = open_plain(&source_root.join(relative))?;
        let size = file.metadata()?.len();
        let limits = ZipLimits::load(&self.root.join("Config"))?;
        ensure!(size <= limits.compressed(), "Archive exceeds its size limit");
        let mut digest = Sha256::new();
        ensure!(
            std::io::copy(&mut (&mut file).take(size + 1), &mut digest)? == size,
            "Archive changed"
        );
        ensure!(
            format!("{:x}", digest.finalize()).eq_ignore_ascii_case(expected),
            "Archive changed before import"
        );
        // Validate and extract from the same handle. The Windows share mode
        // does not permit writes while this operation is in progress.
        let mut archive = safe_zip(file, limits)?;
        let destination_root = source_root.join("Imported");
        crate::portable::ensure_dir(&destination_root)?;
        let _destination_paths = lock_directories(&destination_root)?;
        let id = uuid::Uuid::new_v4().simple().to_string();
        let pending = destination_root.join(format!(".pending-{id}"));
        let target = destination_root.join(format!("pack-{id}"));
        fs::create_dir(&pending)?;
        let result = (|| {
            extract_verified(&mut archive, &pending)?;
            fs::rename(&pending, target)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_dir_all(&pending);
        }
        result
    }

    pub fn refresh(&self) -> Result<Vec<Item>> {
        let directory = self.root.join("Tools");
        let _paths = lock_directories(&directory)?;
        let mut files = Vec::new();
        collect(&directory, 0, &mut files, &mut 0)?;
        files.sort();
        self.remember_names(&files)?;
        let mut cache = self
            .cache
            .lock()
            .map_err(|_| anyhow::anyhow!("Catalog is unavailable"))?;
        cache.retain(|path, _| files.binary_search(path).is_ok());
        let manifests = self.manifests();
        let mut catalog = Vec::new();
        let mut hash_budget = 1024 * 1024 * 1024;
        let zip_limits = ZipLimits::load(&self.root.join("Config"));
        for path in files {
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            let relative = path
                .strip_prefix(&directory)?
                .to_string_lossy()
                .replace('\\', "/");
            let extension = path
                .extension()
                .and_then(|ext| ext.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase();
            let adapter = ADAPTERS.iter().find(|adapter| {
                name.eq_ignore_ascii_case(adapter.executable)
                    || (adapter.id == "sysinternals" && name.eq_ignore_ascii_case("psinfo.exe"))
                    || (adapter.id == "cpu-z" && name.eq_ignore_ascii_case("cpuz.exe"))
            });
            let declared = manifests
                .iter()
                .find(|manifest| manifest.executable == relative);
            let mut item = Item {
                path: relative.clone(),
                name: name.into(),
                adapter: adapter.map(|adapter| adapter.id),
                version: None,
                sha256: None,
                status: "documentation",
                dependency: adapter.map(|adapter| adapter.dependency),
            };
            if extension == "exe" || extension == "zip" {
                item.status = "unverified";
                let limits = if extension == "zip" {
                    let Ok(limits) = &zip_limits else {
                        item.status = "rejected";
                        catalog.push(item);
                        continue;
                    };
                    Some(*limits)
                } else { None };
                let max_size = limits.map_or(MAX_BINARY, ZipLimits::compressed);
                if let Ok(metadata) = plain_file(&path) {
                    if metadata.len() > max_size {
                        item.status = "rejected";
                    } else if let Ok(modified) = metadata.modified() {
                        let same = cache.get(&path).is_some_and(|known| {
                            known.modified == modified && known.length == metadata.len() && known.limits == limits
                        });
                        if !same {
                            cache.remove(&path);
                            ensure!(
                                metadata.len() <= hash_budget,
                                "Catalog changed files exceed the scan size budget"
                            );
                            hash_budget -= metadata.len();
                            if let Ok((digest, archive_ok)) =
                                inspect(&path, metadata.len(), limits)
                            {
                                cache.insert(
                                    path.clone(),
                                    CachedDigest {
                                        modified,
                                        length: metadata.len(),
                                        sha256: digest,
                                        archive_ok,
                                        limits,
                                    },
                                );
                            }
                        }
                        if let Some(known) = cache.get(&path) {
                            item.sha256 = Some(known.sha256.clone());
                            if extension == "zip" {
                                item.status = if known.archive_ok {
                                    "archive_only"
                                } else {
                                    "rejected"
                                };
                            } else if let Some(manifest) = declared {
                                // Re-hash a declared item even when its size and timestamp
                                // match the cache. Neither value establishes identity.
                                let digest = inspect(&path, metadata.len(), None)
                                    .ok()
                                    .map(|value| value.0);
                                if digest
                                    .as_deref()
                                    .is_some_and(|hash| hash.eq_ignore_ascii_case(&manifest.sha256))
                                {
                                    item.status = "identity_matched";
                                    item.name = manifest.name.clone();
                                    item.version = Some(manifest.version.clone());
                                } else {
                                    item.status = "identity_changed";
                                }
                                item.sha256 = digest;
                            } else if adapter.is_some() {
                                item.status = "recognised";
                            }
                        }
                    }
                }
            }
            catalog.push(item);
        }
        Ok(catalog)
    }

    pub fn preview_document(&self, relative: &str) -> Result<String> {
        ensure!(archive_path(relative), "Invalid documentation path");
        let path = self.root.join("Tools").join(relative);
        let extension = path
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or_default();
        ensure!(
            ["txt", "md"]
                .iter()
                .any(|kind| extension.eq_ignore_ascii_case(kind)),
            "Only local text documentation can be previewed"
        );
        let bytes = read_bounded(&path, 32 * 1024)?;
        Ok(String::from_utf8(bytes)?)
    }

    pub fn approve_identity(&self, relative: &str, expected: &str, version: &str) -> Result<()> {
        use std::io::Write;
        ensure!(
            archive_path(relative) && relative.to_ascii_lowercase().ends_with(".exe"),
            "Invalid catalog path"
        );
        ensure!(
            expected.len() == 64 && expected.bytes().all(|b| b.is_ascii_hexdigit()),
            "Invalid SHA-256"
        );
        let directory = self.root.join("Tools");
        let meta = fs::symlink_metadata(&directory)?;
        ensure!(meta.is_dir() && !is_reparse(&meta), "Unsafe Tools folder");
        let mut path = directory.clone();
        let segments: Vec<_> = relative.split('/').collect();
        for part in &segments[..segments.len() - 1] {
            path.push(part);
            let meta = fs::symlink_metadata(&path)?;
            ensure!(meta.is_dir() && !is_reparse(&meta), "Unsafe folder");
        }
        let name = *segments.last().context("Missing program name")?;
        path.push(name);
        let size = plain_file(&path)?.len();
        ensure!(size <= MAX_BINARY, "Program exceeds the size limit");
        let (actual, _) = inspect(&path, size, None)?;
        ensure!(
            actual.eq_ignore_ascii_case(expected),
            "Program changed before approval"
        );
        ensure!(
            name.len() <= 100 && version.len() <= 40,
            "Invalid identity metadata"
        );
        let path_hash = format!("{:x}", Sha256::digest(relative.as_bytes()));
        let config = self.root.join("Config");
        crate::portable::ensure_dir(&config)?;
        let _paths = lock_directories(&config)?;
        let destination = config.join(format!("{path_hash}.tool.json"));
        if destination.symlink_metadata().is_ok() {
            plain_file(&destination)?;
        }
        let manifest = Manifest {
            schema: 1,
            id: path_hash[..32].to_owned(),
            name: name.into(),
            version: if version.trim().is_empty() {
                "unverified".into()
            } else {
                version.trim().into()
            },
            sha256: actual,
            executable: relative.into(),
        };
        let temp = config.join(format!("{}.tmp", uuid::Uuid::new_v4()));
        let mut file = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&temp)?;
        let written = (|| -> Result<()> {
            file.write_all(&serde_json::to_vec_pretty(&manifest)?)?;
            file.sync_all()?;
            drop(file);
            fs::rename(&temp, destination)?;
            Ok(())
        })();
        if written.is_err() {
            let _ = fs::remove_file(temp);
        }
        written
    }

    fn manifests(&self) -> Vec<Manifest> {
        let config = self.root.join("Config");
        let Ok(metadata) = fs::symlink_metadata(&config) else {
            return Vec::new();
        };
        if !metadata.is_dir() || is_reparse(&metadata) {
            return Vec::new();
        }
        let Ok(entries) = fs::read_dir(config) else {
            return Vec::new();
        };
        entries
            .flatten()
            .take(MAX_FILES)
            .filter_map(|entry| {
                let path = entry.path();
                if !path.file_name()?.to_str()?.ends_with(".tool.json") {
                    return None;
                }
                let bytes = read_bounded(&path, MAX_MANIFEST).ok()?;
                let config: Manifest = serde_json::from_slice(&bytes).ok()?;
                (config.schema == 1
                    && identifier(&config.id)
                    && !config.name.trim().is_empty()
                    && config.name.len() <= 100
                    && !config.version.is_empty()
                    && config.version.len() <= 40
                    && config.sha256.len() == 64
                    && config.sha256.bytes().all(|b| b.is_ascii_hexdigit())
                    && archive_path(&config.executable)
                    && config.executable.to_ascii_lowercase().ends_with(".exe"))
                .then_some(config)
            })
            .collect()
    }
}

fn identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 48
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn collect(root: &Path, depth: usize, files: &mut Vec<PathBuf>, visited: &mut usize) -> Result<()> {
    for entry in fs::read_dir(root)? {
        *visited += 1;
        ensure!(*visited <= 2048, "Catalog exceeds 2048 directory entries");
        let entry = entry?;
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path)?;
        if is_reparse(&metadata) {
            continue;
        }
        if metadata.is_dir()
            && depth < 4
            && !entry.file_name().to_string_lossy().starts_with(".pending-")
        {
            collect(&path, depth + 1, files, visited)?;
        } else if metadata.is_file()
            && path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| {
                    ["exe", "zip", "md", "txt", "pdf"]
                        .iter()
                        .any(|allowed| ext.eq_ignore_ascii_case(allowed))
                })
        {
            files.push(path);
            ensure!(
                files.len() <= MAX_FILES,
                "Catalog exceeds 256 supported files"
            );
        }
    }
    Ok(())
}

// Reserve every directory component while opening the leaf on Windows. The
// path and the opened object are validated before any file bytes are read.
fn lock_directories(directory: &Path) -> Result<Vec<File>> {
    #[cfg(windows)]
    let mut handles = Vec::new();
    #[cfg(not(windows))]
    let handles = Vec::new();
    let mut ancestors: Vec<_> = directory
        .ancestors()
        .filter(|p| !p.as_os_str().is_empty())
        .collect();
    ancestors.reverse();
    for ancestor in ancestors {
        #[cfg(windows)]
        if ancestor.parent().is_none() {
            // A bare drive prefix is not a directory handle.
            continue;
        }
        let metadata = fs::symlink_metadata(ancestor)?;
        ensure!(
            metadata.is_dir() && !is_reparse(&metadata),
            "Unsafe directory path"
        );
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
                FILE_SHARE_READ, FILE_SHARE_WRITE,
            };
            let handle = fs::OpenOptions::new()
                .access_mode(FILE_READ_ATTRIBUTES)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(ancestor)?;
            let info = handle.metadata()?;
            ensure!(
                info.is_dir() && !is_reparse(&info),
                "Unsafe directory handle"
            );
            handles.push(handle);
        }
    }
    Ok(handles)
}

fn open_plain(path: &Path) -> Result<File> {
    let _paths = lock_directories(path.parent().context("Missing parent directory")?)?;
    plain_file(path)?;
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
        };
        options
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    ensure!(
        !is_reparse(&metadata) && metadata.is_file(),
        "Unsafe file handle"
    );
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
        };
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        ensure!(
            unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } != 0
                && info.nNumberOfLinks == 1,
            "Hard-linked files are not allowed"
        );
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(metadata.nlink() == 1, "Hard-linked files are not allowed");
    }
    Ok(file)
}

fn inspect(path: &Path, length: u64, limits: Option<ZipLimits>) -> Result<(String, bool)> {
    let mut file = open_plain(path)?;
    let mut digest = Sha256::new();
    let mut remaining = (&mut file).take(length + 1);
    let read = std::io::copy(&mut remaining, &mut digest)?;
    ensure!(length == read, "File size changed during inspection");
    let archive_ok = if let Some(limits) = limits {
        use std::io::Seek;
        file.rewind()?;
        safe_zip(file, limits).is_ok()
    } else {
        true
    };
    Ok((format!("{:x}", digest.finalize()), archive_ok))
}

fn archive_path(name: &str) -> bool {
    let segments = name.trim_end_matches('/').split('/');
    !name.is_empty()
        && name.len() <= 260
        && !name.starts_with('/')
        && !name.contains(['\\', ':', '\0'])
        && segments.into_iter().all(|part| {
            let stem = part
                .split('.')
                .next()
                .unwrap_or_default()
                .trim_end_matches(' ')
                .to_ascii_uppercase();
            let device_port = stem
                .strip_prefix("COM")
                .or_else(|| stem.strip_prefix("LPT"))
                .is_some_and(|suffix| {
                    matches!(
                        suffix,
                        "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                    )
                });
            !part.is_empty()
                && part != "."
                && part != ".."
                && !part.ends_with(['.', ' '])
                && !part
                    .chars()
                    .any(|c| c.is_control() || "<>\"|?*".contains(c))
                && !matches!(
                    stem.as_str(),
                    "CON" | "NUL" | "PRN" | "AUX" | "CONIN$" | "CONOUT$" | "CLOCK$"
                )
                && !device_port
        })
}

fn safe_zip(mut file: File, limits: ZipLimits) -> Result<zip::ZipArchive<BufReader<File>>> {
    // Limit central-directory metadata work before the ZIP library allocates
    // individual entries. ZIP64 and split archives are outside this catalog.
    use std::io::{Seek, SeekFrom};
    let length = file.metadata()?.len();
    ensure!(length <= limits.compressed(), "Archive exceeds its size limit");
    let tail_size = length.min(65_557);
    file.seek(SeekFrom::Start(length - tail_size))?;
    let mut tail = vec![0; tail_size as usize];
    file.read_exact(&mut tail)?;
    let end = tail
        .windows(22)
        .enumerate()
        .rev()
        .find_map(|(index, record)| {
            (record.starts_with(b"PK\x05\x06")
                && u16::from_le_bytes([record[20], record[21]]) as usize == tail.len() - index - 22)
                .then_some(record)
        })
        .context("Invalid ZIP footer")?;
    let u16_at = |index| u16::from_le_bytes([end[index], end[index + 1]]);
    let central_size = u32::from_le_bytes([end[12], end[13], end[14], end[15]]);
    ensure!(
        u16_at(4) == 0
            && u16_at(6) == 0
            && u16_at(8) == u16_at(10)
            && u16_at(10) <= 512
            && central_size <= 2 * 1024 * 1024,
        "Unsupported ZIP layout"
    );
    // Validate all entries before permitting any output writes.
    let mut archive = zip::ZipArchive::new(BufReader::new(file))?;
    ensure!(archive.len() <= 512, "Too many archive entries");
    let mut names = HashSet::new();
    let mut total = 0u64;
    for index in 0..archive.len() {
        let file = archive.by_index_raw(index)?;
        let name = std::str::from_utf8(file.name_raw())?;
        ensure!(
            archive_path(name)
                && names.insert(name.trim_end_matches('/').to_lowercase())
                && !file.is_symlink()
                && !file.encrypted(),
            "Unsafe archive entry"
        );
        let ext = Path::new(name)
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        ensure!(
            !matches!(
                ext.as_str(),
                "lnk" | "url" | "bat" | "cmd" | "ps1" | "vbs" | "js" | "msi" | "sys" | "zip" | "7z"
            ),
            "Unsupported archive content"
        );
        total = total
            .checked_add(file.size())
            .context("Archive expansion overflow")?;
        ensure!(
            total <= limits.expanded() && file.size() <= 200 * file.compressed_size().max(1),
            "Archive expansion limit exceeded"
        );
    }
    Ok(archive)
}

fn extract_verified(
    archive: &mut zip::ZipArchive<BufReader<File>>,
    destination: &Path,
) -> Result<()> {
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index)?;
        let name = std::str::from_utf8(entry.name_raw())?;
        let path = destination.join(name);
        let directory = if entry.is_dir() {
            path.as_path()
        } else {
            path.parent().context("Missing archive parent")?
        };
        let mut current = destination.to_owned();
        for part in directory.strip_prefix(destination)?.components() {
            current.push(part);
            crate::portable::ensure_dir(&current)?;
        }
        let _paths = lock_directories(directory)?;
        if entry.is_dir() {
            continue;
        }
        let extension = path
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        ensure!(
            matches!(
                extension.as_str(),
                "exe"
                    | "dll"
                    | "txt"
                    | "md"
                    | "ini"
                    | "cfg"
                    | "json"
                    | "xml"
                    | "pdf"
                    | "dat"
                    | "manifest"
                    | "license"
            ) || name.rsplit('/').next().is_some_and(|leaf| [
                "LICENSE", "COPYING", "NOTICE", "README"
            ]
            .iter()
            .any(|label| leaf.eq_ignore_ascii_case(label))),
            "Unsupported file in the import"
        );
        let mut output = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(path)?;
        let size = entry.size();
        ensure!(
            std::io::copy(&mut (&mut entry).take(size + 1), &mut output)? == size,
            "Archive entry exceeded its declared size"
        );
        output.sync_all()?;
    }
    Ok(())
}

fn read_bounded(path: &Path, limit: u64) -> Result<Vec<u8>> {
    ensure!(
        plain_file(path)?.len() <= limit,
        "File exceeds the size limit"
    );
    let mut bytes = Vec::new();
    open_plain(path)?.take(limit + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= limit, "File exceeds the size limit");
    Ok(bytes)
}

fn report_metrics(adapter: &Adapter, bytes: &[u8]) -> Result<Value> {
    let mut values = BTreeMap::<&'static str, Value>::new();
    if adapter.id == "smartmontools" {
        let data: Value = serde_json::from_slice(bytes)?;
        for (key, pointer, max) in [
            ("temperature_c", "/temperature/current", 150),
            ("power_on_hours", "/power_on_time/hours", 2_000_000),
            (
                "nvme_percentage_used",
                "/nvme_smart_health_information_log/percentage_used",
                255,
            ),
            (
                "nvme_media_errors",
                "/nvme_smart_health_information_log/media_errors",
                u32::MAX as u64,
            ),
            (
                "nvme_critical_warning",
                "/nvme_smart_health_information_log/critical_warning",
                255,
            ),
        ] {
            if let Some(value) = data
                .pointer(pointer)
                .and_then(Value::as_u64)
                .filter(|n| *n <= max)
            {
                values.insert(key, json!(value));
            }
        }
        if let Some(health) = data
            .pointer("/smart_status/passed")
            .and_then(Value::as_bool)
        {
            values.insert("smart_passed", json!(health));
        }
    } else {
        let body = std::str::from_utf8(bytes)?;
        let fields: &[(&str, &str, f64)] = match adapter.id {
            "librehardwaremonitor" => &[
                ("cpu_temperature_c", "cpu_temperature_c", 150.0),
                ("gpu_temperature_c", "gpu_temperature_c", 150.0),
                ("cpu_frequency_mhz", "cpu_frequency_mhz", 20_000.0),
                ("cpu_voltage_v", "cpu_voltage_v", 10.0),
            ],
            "sysinternals" => &[
                ("system_memory_mb", "system_memory_mb", 100_000_000.0),
                ("uptime_hours", "uptime_hours", 2_000_000.0),
            ],
            "crystaldiskinfo" => &[
                ("temperature", "temperature_c", 150.0),
                ("power on hours", "power_on_hours", 2_000_000.0),
            ],
            "cpu-z" => &[
                ("number of cores", "cores", 4096.0),
                ("number of threads", "threads", 4096.0),
            ],
            "diskspd" => &[
                ("read_mib_per_second", "read_mib_per_second", 10_000_000.0),
                ("write_mib_per_second", "write_mib_per_second", 10_000_000.0),
                ("mean_latency_ms", "mean_latency_ms", 100_000.0),
            ],
            _ => bail!("Unsupported report"),
        };
        for line in body.lines().take(4000) {
            let Some((name, value)) = line.split_once([',', ':', '\t']) else {
                continue;
            };
            let Some((_, key, max)) = fields
                .iter()
                .find(|(match_name, _, _)| name.trim().eq_ignore_ascii_case(match_name))
            else {
                continue;
            };
            let candidate = value.split_whitespace().next().unwrap_or_default();
            if let Ok(number) = candidate.parse::<f64>() {
                if (0.0..=*max).contains(&number) {
                    values.insert(*key, json!(number));
                }
            }
        }
    }
    ensure!(
        !values.is_empty(),
        "No recognised numeric health metrics in this report"
    );
    Ok(json!(values))
}

pub fn register(
    router: &mut crate::agent::tool_router::ToolRouter,
    portable: &Portable,
    catalog: std::sync::Arc<Catalog>,
) {
    router.register(Box::new(PortableHealth));
    #[cfg(windows)]
    crate::platform::windows::register_spooler_tools(router);
    router.register(Box::new(ExternalReports {
        directory: portable.directory().join("Reports"),
        catalog,
    }));
}

pub struct PortableHealth;
#[async_trait]
impl Tool for PortableHealth {
    fn name(&self) -> &str {
        "portable_health"
    }
    fn description(&self) -> &str {
        "Read CPU and process counts, memory pressure and system volume free space. Returns only numeric metrics."
    }
    fn input_schema(&self) -> Value {
        json!({"type":"object","properties":{},"additionalProperties":false})
    }
    fn safety_tier(&self) -> SafetyTier {
        SafetyTier::ReadOnly
    }
    async fn execute(&self, input: &Value) -> Result<ToolResult> {
        ensure!(
            input.as_object().is_some_and(|fields| fields.is_empty()),
            "Expected empty arguments"
        );
        let result = native_health()?;
        Ok(ToolResult::read_only(result.to_string(), result))
    }
}

#[cfg(windows)]
fn native_health() -> Result<Value> {
    use windows_sys::Win32::{
        Storage::FileSystem::GetDiskFreeSpaceExW,
        System::SystemInformation::{
            GetSystemWindowsDirectoryW, GlobalMemoryStatusEx, MEMORYSTATUSEX,
        },
    };
    let mut memory = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    let mut windows_path = [0u16; 32768];
    let mut free = 0u64;
    let mut total = 0u64;
    let mut result = json!({"logical_cpu_count": std::thread::available_parallelism().ok().map(|value| value.get())});
    // Out-buffers are sized for the called APIs. No arguments come from the model.
    unsafe {
        if GlobalMemoryStatusEx(&mut memory) != 0 {
            result["memory_load_pct"] = json!(memory.dwMemoryLoad);
            result["memory_total_mib"] = json!(memory.ullTotalPhys / (1024 * 1024));
            result["memory_available_mib"] = json!(memory.ullAvailPhys / (1024 * 1024));
        }
        let len = GetSystemWindowsDirectoryW(windows_path.as_mut_ptr(), windows_path.len() as u32);
        if len > 0
            && (len as usize) < windows_path.len()
            && GetDiskFreeSpaceExW(
                windows_path.as_ptr(),
                std::ptr::null_mut(),
                &mut total,
                &mut free,
            ) != 0
        {
            result["system_volume_total_mib"] = json!(total / (1024 * 1024));
            result["system_volume_free_mib"] = json!(free / (1024 * 1024));
        }
    }
    if let Some(count) = process_count() {
        result["process_count"] = json!(count);
    }
    Ok(result)
}

#[cfg(windows)]
fn process_count() -> Option<u32> {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, INVALID_HANDLE_VALUE},
        System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
            TH32CS_SNAPPROCESS,
        },
    };
    // Report only a count. Never copy or serialize the executable field.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return None;
    }
    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let count = unsafe {
        let count = if Process32FirstW(snapshot, &mut entry) != 0 {
            let mut count = 1u32;
            while Process32NextW(snapshot, &mut entry) != 0 {
                count += 1;
            }
            Some(count)
        } else {
            None
        };
        CloseHandle(snapshot);
        count
    };
    count
}

#[cfg(not(windows))]
fn native_health() -> Result<Value> {
    bail!("Portable hardware diagnostics require Windows")
}

struct ExternalReports {
    directory: PathBuf,
    catalog: std::sync::Arc<Catalog>,
}
#[async_trait]
impl Tool for ExternalReports {
    fn name(&self) -> &str {
        "external_tool_results"
    }
    fn description(&self) -> &str {
        "Look up a local diagnostic program and read permitted metrics from an existing report. This lookup never starts a program."
    }
    fn input_schema(&self) -> Value {
        json!({"type":"object","properties":{"name":{"type":"string","maxLength":80}},"required":["name"],"additionalProperties":false})
    }
    fn safety_tier(&self) -> SafetyTier {
        SafetyTier::ReadOnly
    }
    async fn execute(&self, input: &Value) -> Result<ToolResult> {
        let name = input["name"]
            .as_str()
            .filter(|name| !name.is_empty() && name.chars().count() <= 80)
            .context("A diagnostic program name is required")?;
        ensure!(
            input.as_object().is_some_and(|fields| fields.len() == 1),
            "Unexpected arguments"
        );
        let Some(adapter) = ADAPTERS.iter().find(|adapter| {
            name.eq_ignore_ascii_case(adapter.id)
                || name.eq_ignore_ascii_case(adapter.name)
                || name.eq_ignore_ascii_case(adapter.executable)
        }) else {
            let status = if self.catalog.detected(name) {
                "detected_manual_only"
            } else {
                "unsupported_program"
            };
            let status = json!({"status":status,"automatic_execution":false});
            return Ok(ToolResult::read_only(status.to_string(), status));
        };
        let report = self.directory.join(adapter.report);
        let metrics = fs::symlink_metadata(&self.directory)
            .ok()
            .filter(|m| m.is_dir() && !is_reparse(m))
            .and_then(|_| read_bounded(&report, MAX_REPORT).ok())
            .and_then(|bytes| report_metrics(adapter, &bytes).ok());
        // Never echo the user's query, any report text, paths or parse errors.
        let detected = self.catalog.detected(adapter.executable)
            || (adapter.id == "sysinternals" && self.catalog.detected("psinfo.exe"))
            || (adapter.id == "cpu-z" && self.catalog.detected("cpuz.exe"));
        let status = if let Some(metrics) = metrics {
            json!({"tool":adapter.id,"status":"manual_report","detected":detected,"metrics":metrics})
        } else {
            json!({"tool":adapter.id,"status":"report_unavailable","detected":detected,"expected_file":adapter.report,"automatic_execution":false})
        };
        Ok(ToolResult::read_only(status.to_string(), status))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn report_projection_never_returns_serials_paths_or_text() {
        let result = report_metrics(&ADAPTERS[0], br#"{"serial_number":"secret","temperature":{"current":38},"smart_status":{"passed":true},"device":{"name":"private path"}}"#).unwrap();
        assert_eq!(result, json!({"temperature_c":38,"smart_passed":true}));
        assert!(report_metrics(&ADAPTERS[1], b"cpu_temperature_c,NaN\nserial_number,007").is_err());
    }

    #[test]
    fn reviewed_hash_is_invalidated_only_for_the_replaced_file() {
        let root = tempfile::tempdir().unwrap();
        fs::write(
            root.path().join(crate::portable::MARKER),
            "noah-portable-v1",
        )
        .unwrap();
        let portable = Portable::open(root.path(), None, false).unwrap();
        let tools = root.path().join("Tools");
        let binary = tools.join("smartctl.exe");
        fs::write(&binary, b"one").unwrap();
        fs::write(tools.join("other.exe"), b"two").unwrap();
        let catalog = Catalog::new(&portable);
        let all = catalog.refresh().unwrap();
        let smartctl = all.iter().find(|item| item.path == "smartctl.exe").unwrap();
        let other = all.iter().find(|item| item.path == "other.exe").unwrap();
        catalog
            .approve_identity(&smartctl.path, smartctl.sha256.as_deref().unwrap(), "1")
            .unwrap();
        catalog
            .approve_identity(&other.path, other.sha256.as_deref().unwrap(), "2")
            .unwrap();
        assert!(catalog
            .refresh()
            .unwrap()
            .iter()
            .all(|item| item.status == "identity_matched"));
        let timestamp = fs::metadata(&binary).unwrap().modified().unwrap();
        fs::write(&binary, b"new").unwrap();
        fs::OpenOptions::new()
            .write(true)
            .open(&binary)
            .unwrap()
            .set_modified(timestamp)
            .unwrap();
        let all = catalog.refresh().unwrap();
        assert_eq!(
            all.iter()
                .find(|item| item.path == "smartctl.exe")
                .unwrap()
                .status,
            "identity_changed"
        );
        assert_eq!(
            all.iter()
                .find(|item| item.path == "other.exe")
                .unwrap()
                .status,
            "identity_matched"
        );
    }

    pub(super) fn test_case() -> (tempfile::TempDir, Portable, std::sync::Arc<Catalog>) {
        let root = tempfile::tempdir().unwrap();
        fs::write(
            root.path().join(crate::portable::MARKER),
            "noah-portable-v1",
        )
        .unwrap();
        let portable = Portable::open(root.path(), None, false).unwrap();
        let catalog = std::sync::Arc::new(Catalog::new(&portable));
        (root, portable, catalog)
    }

    #[test]
    fn portable_router_never_registers_host_execution_or_customer_file_tools() {
        let (_, case, catalog) = test_case();
        let mut router = crate::agent::tool_router::ToolRouter::new();
        register(&mut router, &case, catalog);
        assert!(router.find_tool("portable_health").is_some());
        assert!(router.find_tool("external_tool_results").is_some());
        for name in [
            "shell_run",
            "win_read_file",
            "win_read_log",
            "write_secret",
            "web_fetch",
            "external_tool_run",
        ] {
            assert!(router.find_tool(name).is_none());
        }
    }

    #[tokio::test]
    async fn lookup_and_report_never_expose_names_or_linked_documents() {
        let (root, case, catalog) = test_case();
        let private = root.path().join("Customer synthetic personal document.txt");
        let fixture = br#"{"temperature":{"current":39},"path":"SYNTHETIC_PROTECTED"}"#;
        fs::write(&private, fixture).unwrap();
        fs::write(
            root.path().join("Tools/Unknown synthetic.exe"),
            b"untrusted",
        )
        .unwrap();
        catalog.discover_names().unwrap();
        let reports = case.directory().join("Reports");
        fs::hard_link(&private, reports.join("smartmontools.json")).unwrap();
        let tool = ExternalReports {
            directory: reports.clone(),
            catalog: catalog.clone(),
        };
        let report = tool
            .execute(&json!({"name":"Smartmontools"}))
            .await
            .unwrap();
        assert_eq!(report.data["status"], "report_unavailable");
        assert!(!report.output.contains("SYNTHETIC_PROTECTED"));
        let unknown = tool
            .execute(&json!({"name":"Unknown synthetic"}))
            .await
            .unwrap();
        assert_eq!(unknown.data["status"], "detected_manual_only");
        assert!(!unknown.output.contains("Unknown synthetic"));
        assert!(tool
            .execute(&json!({"name":"Smartmontools","path":private}))
            .await
            .is_err());
        assert_eq!(fs::read(&private).unwrap(), fixture);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_rejects_junction_and_alternate_stream_and_runs_only_native_metrics() {
        let (root, case, catalog) = test_case();
        // These are actual NTFS operations in the Windows runner, using
        // synthetic files and a disposable junction. Never touch user folders.
        let protected = tempfile::tempdir().unwrap();
        let private = protected.path().join("smartmontools.json");
        let fixture = br#"{"temperature":{"current":42},"secret":"SYNTHETIC_PRIVATE"}"#;
        fs::write(&private, fixture).unwrap();
        let reports = case.directory().join("Reports");
        fs::remove_dir(&reports).unwrap();
        let powershell = PathBuf::from(std::env::var_os("SystemRoot").unwrap())
            .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        let output = std::process::Command::new(powershell)
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "$ErrorActionPreference = 'Stop'; New-Item -ItemType Junction -Path $env:NOAH_TEST_LINK -Target $env:NOAH_TEST_TARGET | Out-Null",
            ])
            .env("NOAH_TEST_LINK", &reports)
            .env("NOAH_TEST_TARGET", protected.path())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "The Windows fixture must create a junction: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(is_reparse(&reports.symlink_metadata().unwrap()));
        let tool = ExternalReports {
            directory: reports.clone(),
            catalog: catalog.clone(),
        };
        assert_eq!(
            tool.execute(&json!({"name":"smartmontools"}))
                .await
                .unwrap()
                .data["status"],
            "report_unavailable"
        );
        assert!(open_plain(&reports.join("smartmontools.json")).is_err());
        let ordinary = root.path().join("Tools/readme.txt");
        fs::write(&ordinary, b"public synthetic documentation").unwrap();
        let stream = root.path().join("Tools/readme.txt:private");
        fs::write(&stream, b"SYNTHETIC_PROTECTED_STREAM").unwrap();
        assert_eq!(
            catalog.preview_document("readme.txt").unwrap(),
            "public synthetic documentation"
        );
        assert!(catalog.preview_document("readme.txt:private").is_err());
        assert_eq!(fs::read(stream).unwrap(), b"SYNTHETIC_PROTECTED_STREAM");
        assert!(!archive_path("tools/CONIN$.txt"));
        assert!(!archive_path("tools/COM¹.txt"));
        let metric = PortableHealth.execute(&json!({})).await.unwrap();
        assert!(metric.data["process_count"].as_u64().unwrap() > 0);
        assert!(PortableHealth
            .execute(&json!({"path":private}))
            .await
            .is_err());
        assert_eq!(fs::read(&private).unwrap(), fixture);
        fs::remove_dir(reports).unwrap();
        assert_eq!(fs::read(&private).unwrap(), fixture);
        assert!(root.path().join("Tools").exists());
    }

    #[test]
    fn agreed_deflated_zip_extracts_only_into_an_unapproved_catalog_folder() {
        let (root, _, catalog) = test_case();
        let tools = root.path().join("Tools");
        let file = File::create(tools.join("tool.zip")).unwrap();
        let mut writer = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        writer.start_file("vendor/smartctl.exe", options).unwrap();
        writer.write_all(b"synthetic executable").unwrap();
        writer.start_file("vendor/README.md", options).unwrap();
        writer
            .write_all(b"<script>Never render this as active markup.</script>")
            .unwrap();
        writer.finish().unwrap();
        let first = catalog.refresh().unwrap();
        let digest = first[0].sha256.as_deref().unwrap();
        assert_eq!(first[0].status, "archive_only");
        assert!(catalog.import_archive("tool.zip", &"0".repeat(64)).is_err());
        assert!(!tools.join("Imported").exists());
        catalog.import_archive("tool.zip", digest).unwrap();
        let catalog_items = catalog.refresh().unwrap();
        let program = catalog_items
            .iter()
            .find(|item| item.path.ends_with("/smartctl.exe"))
            .unwrap();
        assert_eq!(program.status, "recognised");
        let doc = catalog_items
            .iter()
            .find(|item| item.path.ends_with("/README.md"))
            .unwrap();
        assert!(catalog
            .preview_document(&doc.path)
            .unwrap()
            .contains("<script>"));
        assert!(catalog.preview_document("../protected.md").is_err());
    }

    #[test]
    fn zip_limits_apply_to_import_and_cached_catalog_on_change() {
        let (root, _, catalog) = test_case();
        let tools = root.path().join("Tools");
        let file = File::create(tools.join("large.zip")).unwrap();
        let mut writer = zip::ZipWriter::new(file);
        writer.start_file("fixture.txt", zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored)).unwrap();
        writer.write_all(&vec![b'a'; 2 * 1024 * 1024]).unwrap();
        writer.finish().unwrap();
        let entry = catalog.refresh().unwrap().remove(0);
        let digest = entry.sha256.unwrap();
        assert_eq!(entry.status, "archive_only");
        let config = root.path().join("Config/zip-limits.json");
        fs::write(&config, br#"{"compressed_mib":8,"expanded_mib":1}"#).unwrap();
        assert_eq!(catalog.refresh().unwrap()[0].status, "rejected");
        assert!(catalog.import_archive("large.zip", &digest).is_err());
        fs::write(&config, br#"{"compressed_mib":1,"expanded_mib":8}"#).unwrap();
        assert!(catalog.import_archive("large.zip", &digest).is_err());
        fs::write(&config, br#"{"compressed_mib":8,"expanded_mib":8}"#).unwrap();
        catalog.import_archive("large.zip", &digest).unwrap();
    }

    #[test]
    fn archive_limits_reject_escape_and_active_content_without_extracting() {
        for name in [
            "../secret",
            "C:/secret",
            "a\\..\\secret",
            "CON.txt",
            "a/../secret",
            "a.exe:payload",
        ] {
            assert!(!archive_path(name));
        }
        assert!(archive_path("Strumenti/Disco chiavè.exe"));
        let file = tempfile::tempfile().unwrap();
        let mut writer = zip::ZipWriter::new(file);
        writer
            .start_file("script.ps1", zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(b"sample").unwrap();
        let file = writer.finish().unwrap();
        assert!(safe_zip(file, ZipLimits::default()).is_err());
    }
}
