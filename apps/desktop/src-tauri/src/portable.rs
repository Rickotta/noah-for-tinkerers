use std::{
    fs::{self, File, Metadata, OpenOptions},
    path::{Path, PathBuf},
};

use anyhow::{bail, ensure, Context, Result};
use serde::Serialize;

pub const MARKER: &str = "noah-portable.marker";
const FORMAT: &str = "noah-portable-v1";

pub struct Portable {
    root: PathBuf,
    id: String,
    case_dir: PathBuf,
    // OS-backed lock releases on exit or a crash. Never rely on a stale PID file.
    _lock: File,
}

#[derive(Serialize)]
pub struct CaseEntry {
    id: String,
    created: Option<String>,
    active: bool,
}

pub fn is_reparse(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    metadata.file_type().is_symlink()
}

pub fn plain_file(path: &Path) -> Result<Metadata> {
    let metadata = fs::symlink_metadata(path)?;
    ensure!(
        !is_reparse(&metadata) && metadata.is_file(),
        "Expected an ordinary file"
    );
    Ok(metadata)
}

fn plain_dir(path: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    ensure!(
        !is_reparse(&metadata) && metadata.is_dir(),
        "Expected an ordinary directory"
    );
    Ok(())
}

pub fn ensure_dir(path: &Path) -> Result<()> {
    match fs::create_dir(path) {
        Ok(()) => (),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => (),
        Err(error) => return Err(error.into()),
    }
    plain_dir(path)
}

fn canonical_id(id: &str) -> Result<&str> {
    let parsed = uuid::Uuid::parse_str(id).context("Invalid intervention ID")?;
    ensure!(parsed.to_string() == id, "Invalid intervention ID");
    Ok(id)
}

impl Portable {
    #[cfg(windows)]
    pub fn from_launch() -> Result<Option<Self>> {
        let exe = std::env::current_exe()?;
        let root = exe.parent().context("No launch directory")?;
        let mut args = std::env::args_os().skip(1);
        let mode = args.next();
        let switching = mode.as_deref() == Some(std::ffi::OsStr::new("--noah-new-case"));
        let id = if mode.as_deref() == Some(std::ffi::OsStr::new("--noah-case")) {
            Some(
                args.next()
                    .context("Missing case ID")?
                    .into_string()
                    .map_err(|_| anyhow::anyhow!("Invalid intervention ID"))?,
            )
        } else {
            None
        };
        let marker = root.join(MARKER);
        match fs::symlink_metadata(&marker) {
            Ok(_) => (),
            Err(error)
                if error.kind() == std::io::ErrorKind::NotFound
                    && id.is_none()
                    && !switching
                    && exe.file_stem() != Some(std::ffi::OsStr::new("Avvia-Noah")) =>
            {
                return Ok(None)
            }
            Err(error) => return Err(error).context("Portable layout marker missing"),
        }
        let portable = Self::open(root, id.as_deref(), switching)?;
        portable.configure_webview()?;
        Ok(Some(portable))
    }

    #[cfg(not(windows))]
    pub fn from_launch() -> Result<Option<Self>> {
        Ok(None)
    }

    pub fn open(root: &Path, id: Option<&str>, switching: bool) -> Result<Self> {
        plain_dir(root)?;
        let marker = root.join(MARKER);
        ensure!(
            plain_file(&marker)?.len() <= 64 && fs::read_to_string(marker)?.trim() == FORMAT,
            "Unsupported portable layout"
        );
        let config = root.join("Config");
        let sessions = root.join("Sessions");
        for directory in [&config, &sessions, &root.join("Tools")] {
            ensure_dir(directory)?;
        }
        let lock_path = config.join("noah.lock");
        if lock_path.symlink_metadata().is_ok() {
            plain_file(&lock_path)?;
        }
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock_path)?;
        // An explicitly reopened intervention can start while the previous
        // process is releasing WebView2 and SQLite.
        let max_attempts = if id.is_some() || switching { 30 } else { 1 };
        for attempt in 0..max_attempts {
            match lock.try_lock() {
                Ok(()) => break,
                Err(std::fs::TryLockError::WouldBlock) if attempt + 1 < max_attempts => {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                Err(error) => bail!("Portable storage is busy or cannot be locked: {error}"),
            }
        }
        let reopening = id.is_some();
        let id = match id {
            Some(id) => canonical_id(id)?.to_owned(),
            None => uuid::Uuid::new_v4().to_string(),
        };
        let case_dir = sessions.join(&id);
        // Reopening never silently creates a missing intervention.
        if case_dir.exists() {
            plain_dir(&case_dir)?;
        } else {
            ensure!(!reopening, "Intervention not found");
            fs::create_dir(&case_dir)?;
        }
        for directory in ["Reports", "WebView", "knowledge"] {
            ensure_dir(&case_dir.join(directory))?;
        }
        for filename in [
            "journal.db",
            "journal.db-journal",
            "journal.db-wal",
            "journal.db-shm",
        ] {
            let path = case_dir.join(filename);
            if path.symlink_metadata().is_ok() {
                plain_file(&path)?;
            }
        }
        Ok(Self {
            root: root.into(),
            id,
            case_dir,
            _lock: lock,
        })
    }

    #[cfg(windows)]
    fn configure_webview(&self) -> Result<()> {
        // Runtime variables are assigned before Tauri/Wry creates any windows.
        let runtime = self.root.join("Runtime").join("WebView2");
        plain_dir(&self.root.join("Runtime")).context("Missing portable Runtime directory")?;
        plain_dir(&runtime).context("Missing WebView2 Fixed Version runtime")?;
        plain_file(&runtime.join("msedgewebview2.exe"))
            .context("Incomplete WebView2 Fixed Version runtime")?;
        prepare_windows10_runtime(&runtime)?;
        std::env::set_var("WEBVIEW2_BROWSER_EXECUTABLE_FOLDER", runtime);
        std::env::set_var("WEBVIEW2_USER_DATA_FOLDER", self.case_dir.join("WebView"));
        std::env::remove_var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS");
        Ok(())
    }

    pub fn root(&self) -> &Path {
        &self.root
    }
    pub fn directory(&self) -> &Path {
        &self.case_dir
    }
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn cases(&self) -> Result<Vec<CaseEntry>> {
        let sessions = self.root.join("Sessions");
        plain_dir(&sessions)?;
        let mut cases = Vec::new();
        for entry in fs::read_dir(sessions)? {
            let entry = entry?;
            let Some(id) = entry
                .file_name()
                .to_str()
                .and_then(|id| canonical_id(id).ok())
                .map(str::to_owned)
            else {
                continue;
            };
            if plain_dir(&entry.path()).is_ok() {
                let created = entry.metadata()?.created().ok().map(|time| {
                    let date: chrono::DateTime<chrono::Utc> = time.into();
                    date.to_rfc3339()
                });
                cases.push(CaseEntry {
                    active: id == self.id,
                    id,
                    created,
                });
            }
        }
        cases.sort_by(|a, b| b.created.cmp(&a.created).then_with(|| a.id.cmp(&b.id)));
        Ok(cases)
    }

    pub fn case_path(&self, id: &str) -> Result<PathBuf> {
        let sessions = self.root.join("Sessions");
        plain_dir(&sessions)?;
        let path = sessions.join(canonical_id(id)?);
        plain_dir(&path)?;
        Ok(path)
    }

    pub fn delete_case(&self, id: &str) -> Result<()> {
        ensure!(
            id != self.id,
            "Close the active intervention before deleting it"
        );
        // remove_dir_all does not follow symbolic links or directory junctions.
        // case_path also checks the case root and its parent.
        fs::remove_dir_all(self.case_path(id)?)?;
        Ok(())
    }
}

#[cfg(windows)]
fn prepare_windows10_runtime(runtime: &Path) -> Result<()> {
    use std::os::windows::{ffi::OsStringExt, process::CommandExt};
    use windows_sys::Win32::System::SystemInformation::{GetSystemDirectoryW, OSVERSIONINFOW};

    #[link(name = "ntdll")]
    extern "system" {
        fn RtlGetVersion(info: *mut OSVERSIONINFOW) -> i32;
    }
    let mut version: OSVERSIONINFOW = unsafe { std::mem::zeroed() };
    version.dwOSVersionInfoSize = std::mem::size_of::<OSVERSIONINFOW>() as u32;
    // RtlGetVersion avoids relying on the application compatibility manifest.
    ensure!(
        unsafe { RtlGetVersion(&mut version) } == 0,
        "Could not read Windows version"
    );
    if version.dwBuildNumber >= 22000 {
        return Ok(());
    }
    let mut buffer = [0u16; 32768];
    let length = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    ensure!(
        length > 0 && length < buffer.len(),
        "Could not locate Windows system directory"
    );
    let program =
        PathBuf::from(std::ffi::OsString::from_wide(&buffer[..length])).join("icacls.exe");
    // Required by Microsoft for the v120+ fixed renderer on unpackaged Win10.
    // Grant read and execute on the bundled runtime only. Never invoke a shell.
    let status = std::process::Command::new(program)
        .arg(runtime)
        .args([
            "/grant",
            "*S-1-15-2-2:(OI)(CI)(RX)",
            "*S-1-15-2-1:(OI)(CI)(RX)",
        ])
        .creation_flags(0x08000000)
        .env_clear()
        .status()?;
    ensure!(status.success(), "Windows 10 Fixed Version requires a writable NTFS runtime directory with application-package read access");
    Ok(())
}

#[cfg(windows)]
pub fn show_launch_error(error: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};
    let text: Vec<u16> = error.encode_utf16().chain([0]).collect();
    let title: Vec<u16> = "Noah Portable".encode_utf16().chain([0]).collect();
    // Both strings are owned NUL-terminated buffers for the duration of the call.
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            title.as_ptr(),
            MB_OK | MB_ICONERROR,
        );
    }
}

#[cfg(not(windows))]
pub fn show_launch_error(error: &str) {
    eprintln!("{error}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interventions_are_isolated_and_lock_lifetime_is_process_owned() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(MARKER), FORMAT).unwrap();
        let first = Portable::open(dir.path(), None, false).unwrap();
        let id = first.id().to_owned();
        fs::write(first.directory().join("Reports/first.json"), "{}").unwrap();
        assert!(Portable::open(dir.path(), None, false).is_err());
        assert!(first.case_path("../Config").is_err());
        assert!(first.delete_case(&id).is_err());
        drop(first);
        let second = Portable::open(dir.path(), None, false).unwrap();
        assert_ne!(second.id(), id);
        assert!(!second.directory().join("Reports/first.json").exists());
        assert_eq!(second.cases().unwrap().len(), 2);
        second.delete_case(&id).unwrap();
        assert_eq!(second.cases().unwrap().len(), 1);
    }
}
