//! The AppContainer receives one checked image and a fixed set of staged files.
//! Keep the executable, configuration and working directory read-only to its SID.
use std::{
    ffi::{c_void, OsStr},
    fs::{self, File},
    io::{self, Write},
    mem::{size_of, size_of_val},
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use anyhow::{bail, ensure, Context, Result};
use windows_sys::Win32::{
    Foundation::{LocalFree, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT},
    Security::{
        Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            SDDL_REVISION_1,
        },
        EqualSid, FreeSid, GetTokenInformation,
        Isolation::{CreateAppContainerProfile, DeleteAppContainerProfile},
        TokenAppContainerSid, TokenCapabilities, PSID, SECURITY_ATTRIBUTES, SECURITY_CAPABILITIES,
        TOKEN_APPCONTAINER_INFORMATION, TOKEN_QUERY,
    },
    Storage::FileSystem::{
        CreateDirectoryW, CreateFileW, GetDriveTypeW, GetVolumeInformationByHandleW,
        GetVolumePathNameW, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_WRITE,
    },
    System::{
        JobObjects::{
            CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
            TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JOB_OBJECT_LIMIT_ACTIVE_PROCESS, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOB_OBJECT_LIMIT_PROCESS_MEMORY,
        },
        SystemInformation::GetSystemWindowsDirectoryW,
        Threading::{
            CreateProcessW, DeleteProcThreadAttributeList, GetExitCodeProcess,
            InitializeProcThreadAttributeList, OpenProcessToken, ResumeThread,
            UpdateProcThreadAttribute, WaitForSingleObject, CREATE_NO_WINDOW, CREATE_SUSPENDED,
            CREATE_UNICODE_ENVIRONMENT, EXTENDED_STARTUPINFO_PRESENT, PROCESS_INFORMATION,
            PROC_THREAD_ATTRIBUTE_ALL_APPLICATION_PACKAGES_POLICY,
            PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY, PROC_THREAD_ATTRIBUTE_JOB_LIST,
            PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, STARTF_USESHOWWINDOW, STARTUPINFOEXW,
        },
        WindowsProgramming::{
            PROCESS_CREATION_ALL_APPLICATION_PACKAGES_OPT_OUT,
            PROCESS_CREATION_CHILD_PROCESS_RESTRICTED,
        },
    },
};

const MAX_REPORT: u64 = super::MAX_REPORT;
const DRIVE_FIXED: u32 = 3;
const IMAGE: &str = "cpuz_x64.exe";
const REPORT: &str = "report.txt";

fn wide(value: impl AsRef<OsStr>) -> Vec<u16> {
    value.as_ref().encode_wide().chain([0]).collect()
}

fn check(ok: i32, context: &'static str) -> Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error()).context(context)
    } else {
        Ok(())
    }
}

fn handle(raw: HANDLE, context: &'static str) -> Result<OwnedHandle> {
    if raw.is_null() || raw == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error()).context(context);
    }
    // Win32 ownership is transferred by successful creation calls.
    Ok(unsafe { OwnedHandle::from_raw_handle(raw) })
}

struct Profile {
    name: Vec<u16>,
    sid: PSID,
}

impl Profile {
    fn new(id: &str) -> Result<Self> {
        let name = wide(format!("Noah.Portable.{id}"));
        let label = wide("Noah Portable diagnostics");
        let mut sid = null_mut();
        let status = unsafe {
            CreateAppContainerProfile(
                name.as_ptr(),
                label.as_ptr(),
                label.as_ptr(),
                null(),
                0,
                &mut sid,
            )
        };
        ensure!(
            status >= 0 && !sid.is_null(),
            "AppContainer profile unavailable ({status:#x})"
        );
        Ok(Self { name, sid })
    }

    fn sid_string(&self) -> Result<String> {
        let mut text = null_mut();
        check(
            unsafe { ConvertSidToStringSidW(self.sid, &mut text) },
            "AppContainer SID conversion failed",
        )?;
        // SIDs use ASCII, and ConvertSidToStringSidW returns a NUL-terminated allocation.
        let result = unsafe {
            let len = (0..256).find(|index| *text.add(*index) == 0);
            let result =
                len.map(|len| String::from_utf16_lossy(std::slice::from_raw_parts(text, len)));
            LocalFree(text.cast());
            result
        };
        result.context("Invalid AppContainer SID")
    }
}

impl Drop for Profile {
    fn drop(&mut self) {
        unsafe {
            FreeSid(self.sid);
            DeleteAppContainerProfile(self.name.as_ptr());
        }
    }
}

struct Descriptor(SECURITY_ATTRIBUTES);

impl Descriptor {
    fn new(acl: &str) -> Result<Self> {
        let mut security_descriptor = null_mut();
        check(
            unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    wide(acl).as_ptr(),
                    SDDL_REVISION_1,
                    &mut security_descriptor,
                    null_mut(),
                )
            },
            "Invalid staging permissions",
        )?;
        Ok(Self(SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: security_descriptor,
            bInheritHandle: 0,
        }))
    }
}

impl Drop for Descriptor {
    fn drop(&mut self) {
        unsafe {
            LocalFree(self.0.lpSecurityDescriptor);
        }
    }
}

struct AttributeList(Vec<usize>);

impl AttributeList {
    fn new() -> Result<Self> {
        let mut size = 0;
        unsafe {
            InitializeProcThreadAttributeList(null_mut(), 4, 0, &mut size);
        }
        ensure!(size > 0, "Windows process attributes unavailable");
        let mut buffer = vec![0usize; size.div_ceil(size_of::<usize>())];
        check(
            unsafe {
                InitializeProcThreadAttributeList(buffer.as_mut_ptr().cast(), 4, 0, &mut size)
            },
            "Windows process attributes unavailable",
        )?;
        Ok(Self(buffer))
    }

    fn add<T>(&mut self, attribute: u32, value: &T) -> Result<()> {
        check(
            unsafe {
                UpdateProcThreadAttribute(
                    self.0.as_mut_ptr().cast(),
                    0,
                    attribute as usize,
                    (value as *const T).cast(),
                    size_of_val(value),
                    null_mut(),
                    null_mut(),
                )
            },
            "Required Windows process isolation unavailable",
        )
    }
}

impl Drop for AttributeList {
    fn drop(&mut self) {
        unsafe {
            DeleteProcThreadAttributeList(self.0.as_mut_ptr().cast());
        }
    }
}

struct Workspace(PathBuf);

impl Drop for Workspace {
    fn drop(&mut self) {
        // The container never had directory write/delete rights. Remove only
        // the deterministic files we created, then the now-empty directory.
        for name in [
            IMAGE,
            REPORT,
            "cpuz.ini",
            "fixture.txt",
            "all-packages.txt",
            "restricted-packages.txt",
        ] {
            let _ = fs::remove_file(self.0.join(name));
        }
        let _ = fs::remove_dir(&self.0);
    }
}

fn local_ntfs(path: &Path) -> Result<Vec<File>> {
    let directories = super::lock_directories(path)?;
    let handle = directories
        .last()
        .context("No locked temporary directory")?;
    let mut root = [0u16; 512];
    let mut fs_type = [0u16; 32];
    check(
        unsafe { GetVolumePathNameW(wide(path).as_ptr(), root.as_mut_ptr(), root.len() as u32) },
        "Cannot identify the temporary volume",
    )?;
    check(
        unsafe {
            GetVolumeInformationByHandleW(
                handle.as_raw_handle(),
                null_mut(),
                0,
                null_mut(),
                null_mut(),
                null_mut(),
                fs_type.as_mut_ptr(),
                fs_type.len() as u32,
            )
        },
        "Cannot check temporary volume permissions",
    )?;
    ensure!(
        unsafe { GetDriveTypeW(root.as_ptr()) } == DRIVE_FIXED
            && fs_type.starts_with(&[78, 84, 70, 83, 0]),
        "A fixed local NTFS temporary directory is required"
    );
    Ok(directories)
}

pub(super) fn run(image: &[u8], config: &[u8], cancelled: &AtomicBool) -> Result<Vec<u8>> {
    run_profile(
        image,
        Some(("cpuz.ini", config)),
        "-txt=report",
        cancelled,
        Duration::from_secs(30),
    )
}

fn run_profile(
    image: &[u8],
    config: Option<(&str, &[u8])>,
    args: &str,
    cancelled: &AtomicBool,
    timeout: Duration,
) -> Result<Vec<u8>> {
    ensure!(!cancelled.load(Ordering::Acquire), "Diagnostic cancelled");
    let temp = std::env::temp_dir();
    let _parent = local_ntfs(&temp)?;
    let id = uuid::Uuid::new_v4().simple().to_string();
    let profile = Profile::new(&id)?;
    let sid = profile.sid_string()?;
    // Protected DACL: owner and SYSTEM control the stage. Its own container
    // SID can only list/read/execute here. No customer paths are mapped.
    let acl = format!("D:P(A;OICI;FA;;;OW)(A;OICI;FA;;;SY)(A;OICI;GRGX;;;{sid})");
    let directory = temp.join(format!("NoahDiagnostic-{id}"));
    let permissions = Descriptor::new(&acl)?;
    check(
        unsafe { CreateDirectoryW(wide(&directory).as_ptr(), &permissions.0) },
        "Failed to create private diagnostic folder",
    )?;
    let workspace = Workspace(directory);
    let executable = workspace.0.join(IMAGE);
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&executable)?
        .write_all(image)?;
    if let Some((name, data)) = config {
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(workspace.0.join(name))?
            .write_all(data)?;
    }
    #[cfg(test)]
    if config.is_some_and(|(name, _)| name == "fixture.txt") {
        for (name, group) in [
            ("all-packages.txt", "S-1-15-2-1"),
            ("restricted-packages.txt", "S-1-15-2-2"),
        ] {
            let descriptor = Descriptor::new(&format!(
                "D:P(A;;FA;;;OW)(A;;FA;;;SY)(A;;GR;;;WD)(A;;GR;;;{group})"
            ))?;
            drop(handle(
                unsafe {
                    CreateFileW(
                        wide(workspace.0.join(name)).as_ptr(),
                        FILE_GENERIC_WRITE,
                        0,
                        &descriptor.0,
                        CREATE_NEW,
                        FILE_ATTRIBUTE_NORMAL,
                        null_mut(),
                    )
                },
                "Cannot create AppContainer group fixture",
            )?);
        }
    }
    let report = workspace.0.join(REPORT);
    // Only this precreated file has a writable ACL and low integrity label.
    // GRGW intentionally omits DELETE, WRITE_DAC and WRITE_OWNER.
    let output_security = Descriptor::new(&format!(
        "D:P(A;;FA;;;OW)(A;;FA;;;SY)(A;;GRGW;;;{sid})S:(ML;;NW;;;LW)"
    ))?;
    drop(handle(
        unsafe {
            CreateFileW(
                wide(&report).as_ptr(),
                FILE_GENERIC_WRITE,
                0,
                &output_security.0,
                CREATE_NEW,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            )
        },
        "Cannot create restricted report file",
    )?);
    run_process(
        &profile,
        &workspace.0,
        &executable,
        args,
        cancelled,
        timeout,
    )?;
    super::read_bounded(&report, MAX_REPORT)
}

fn environment(directory: &Path) -> Result<Vec<u16>> {
    let mut windows = [0u16; 260];
    let n =
        unsafe { GetSystemWindowsDirectoryW(windows.as_mut_ptr(), windows.len() as u32) } as usize;
    ensure!(n > 0 && n < windows.len(), "System directory unavailable");
    let staged_home: Vec<u16> = directory.as_os_str().encode_wide().collect();
    ensure!(
        n > 3 && windows[1] == u16::from(b':') && staged_home.get(1) == Some(&u16::from(b':')),
        "A drive-letter Windows profile is required"
    );
    let profile_directory = |name| -> Result<Vec<u16>> {
        let path = PathBuf::from(std::env::var_os(name).context("Missing Windows profile path")?);
        ensure!(path.is_absolute(), "Invalid Windows profile path");
        Ok(path.as_os_str().encode_wide().collect())
    };
    let profile = profile_directory("USERPROFILE")?;
    let local = profile_directory("LOCALAPPDATA")?;
    let roaming = profile_directory("APPDATA")?;
    let mut system_path = windows[..n].to_vec();
    system_path.extend(r"\System32".encode_utf16());
    let mut entries = Vec::new();
    // AppContainer process creation requires profile variables even with an
    // explicit block. Windows uses the three profile locations to initialize
    // per-package directories. TEMP and TMP remain in the private stage.
    // No parent variables or handles are inherited.
    for (name, value) in [
        ("APPDATA=", roaming.as_slice()),
        ("HOMEDRIVE=", &staged_home[..2]),
        ("HOMEPATH=", &staged_home[2..]),
        ("LOCALAPPDATA=", local.as_slice()),
        ("PATH=", system_path.as_slice()),
        ("SystemDrive=", &windows[..2]),
        ("SystemRoot=", &windows[..n]),
        ("TEMP=", staged_home.as_slice()),
        ("TMP=", staged_home.as_slice()),
        ("USERPROFILE=", profile.as_slice()),
        ("WINDIR=", &windows[..n]),
    ] {
        entries.extend(name.encode_utf16().chain(value.iter().copied()).chain([0]));
    }
    entries.push(0);
    Ok(entries)
}

fn verify_token(process: HANDLE, expected_sid: PSID) -> Result<()> {
    let mut raw = null_mut();
    check(
        unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut raw) },
        "Cannot inspect diagnostic process token",
    )?;
    let token = handle(raw, "Cannot retain diagnostic process token")?;
    let mut package = [0usize; 16];
    let mut length = 0;
    check(
        unsafe {
            GetTokenInformation(
                token.as_raw_handle(),
                TokenAppContainerSid,
                package.as_mut_ptr().cast(),
                size_of_val(&package) as u32,
                &mut length,
            )
        },
        "Cannot verify the diagnostic AppContainer SID",
    )?;
    let package = unsafe { &*package.as_ptr().cast::<TOKEN_APPCONTAINER_INFORMATION>() };
    ensure!(
        !package.TokenAppContainer.is_null()
            && unsafe { EqualSid(package.TokenAppContainer, expected_sid) } != 0,
        "The diagnostic token has the wrong package identity"
    );
    let mut length = 0;
    unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenCapabilities,
            null_mut(),
            0,
            &mut length,
        );
    }
    ensure!(
        (4..=4096).contains(&length),
        "Cannot determine diagnostic token capabilities"
    );
    let mut capabilities = vec![0usize; (length as usize).div_ceil(size_of::<usize>())];
    check(
        unsafe {
            GetTokenInformation(
                token.as_raw_handle(),
                TokenCapabilities,
                capabilities.as_mut_ptr().cast(),
                length,
                &mut length,
            )
        },
        "Cannot verify diagnostic token capabilities",
    )?;
    ensure!(
        capabilities[0] as u32 == 0,
        "The diagnostic token has capabilities"
    );
    Ok(())
}

fn run_process(
    profile: &Profile,
    directory: &Path,
    image: &Path,
    args: &str,
    cancelled: &AtomicBool,
    timeout: Duration,
) -> Result<()> {
    let job = handle(
        unsafe { CreateJobObjectW(null(), null()) },
        "Cannot create diagnostic job",
    )?;
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
        | JOB_OBJECT_LIMIT_ACTIVE_PROCESS
        | JOB_OBJECT_LIMIT_PROCESS_MEMORY;
    limits.BasicLimitInformation.ActiveProcessLimit = 1;
    limits.ProcessMemoryLimit = 256 * 1024 * 1024;
    check(
        unsafe {
            SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                size_of_val(&limits) as u32,
            )
        },
        "Cannot limit diagnostic process lifetime",
    )?;
    let capabilities = SECURITY_CAPABILITIES {
        AppContainerSid: profile.sid,
        ..Default::default()
    };
    let lpac = PROCESS_CREATION_ALL_APPLICATION_PACKAGES_OPT_OUT;
    let no_children = PROCESS_CREATION_CHILD_PROCESS_RESTRICTED;
    let job_list = [job.as_raw_handle()];
    let mut attributes = AttributeList::new()?;
    attributes.add(PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, &capabilities)?;
    attributes.add(PROC_THREAD_ATTRIBUTE_ALL_APPLICATION_PACKAGES_POLICY, &lpac)?;
    attributes.add(PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY, &no_children)?;
    attributes.add(PROC_THREAD_ATTRIBUTE_JOB_LIST, &job_list)?;
    let mut startup = STARTUPINFOEXW::default();
    startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    startup.StartupInfo.dwFlags = STARTF_USESHOWWINDOW;
    startup.lpAttributeList = attributes.0.as_mut_ptr().cast();
    let mut proc = PROCESS_INFORMATION::default();
    let mut command = wide(format!("{IMAGE} {args}"));
    let env = environment(directory)?;
    check(
        unsafe {
            CreateProcessW(
                wide(image).as_ptr(),
                command.as_mut_ptr(),
                null(),
                null(),
                0,
                EXTENDED_STARTUPINFO_PRESENT
                    | CREATE_SUSPENDED
                    | CREATE_NO_WINDOW
                    | CREATE_UNICODE_ENVIRONMENT,
                env.as_ptr().cast::<c_void>(),
                wide(directory).as_ptr(),
                &startup.StartupInfo,
                &mut proc,
            )
        },
        "Could not start the confined diagnostic",
    )?;
    let process = handle(proc.hProcess, "Missing diagnostic process handle")?;
    let thread = handle(proc.hThread, "Missing diagnostic thread handle")?;
    let result = (|| {
        verify_token(process.as_raw_handle(), profile.sid)?;
        ensure!(!cancelled.load(Ordering::Acquire), "Diagnostic cancelled");
        ensure!(
            unsafe { ResumeThread(thread.as_raw_handle()) } == 1,
            "Could not resume diagnostic process"
        );
        let deadline = Instant::now() + timeout;
        loop {
            ensure!(!cancelled.load(Ordering::Acquire), "Diagnostic cancelled");
            ensure!(Instant::now() < deadline, "Diagnostic timed out");
            match unsafe { WaitForSingleObject(process.as_raw_handle(), 100) } {
                WAIT_OBJECT_0 => break,
                WAIT_TIMEOUT => continue,
                _ => bail!("Could not wait for diagnostic process"),
            }
        }
        let mut code = 0;
        check(
            unsafe { GetExitCodeProcess(process.as_raw_handle(), &mut code) },
            "Could not read diagnostic exit code",
        )?;
        ensure!(code == 0, "Diagnostic exited unsuccessfully ({code:#x})");
        Ok(())
    })();
    if result.is_err() {
        unsafe {
            TerminateJobObject(job.as_raw_handle(), 1);
            WaitForSingleObject(process.as_raw_handle(), 5000);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires the Windows lab probe built by scripts/test-portable-runner.ps1"]
    fn blocks_host_files_children_network_and_inherited_credentials() {
        let probe = std::env::var_os("NOAH_PORTABLE_PROBE")
            .expect("The test script must supply its own probe");
        let image = super::super::read_bounded(Path::new(&probe), 2 * 1024 * 1024).unwrap();
        let private = tempfile::tempdir().unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let local = listener.local_addr().unwrap();
        // Prove the loopback target accepts connections outside the container.
        std::net::TcpStream::connect(local).unwrap();
        drop(listener.accept().unwrap());
        assert!(std::env::var_os("NOAH_TEST_SECRET").is_some());
        let mut fixture = wide(local.port().to_string());
        let mut paths = Vec::new();
        for name in [
            "foto.jpg",
            "video.mp4",
            "documento.pdf",
            "dati.zip",
            "posta.eml",
        ] {
            let path = private.path().join(name);
            fs::write(&path, b"PRIVATE_SYNTHETIC_NOAH_TEST").unwrap();
            fixture.extend(wide(&path));
            paths.push(path);
        }
        fixture.push(0);
        let fixture: Vec<_> = fixture.into_iter().flat_map(u16::to_le_bytes).collect();
        let cancelled = AtomicBool::new(false);
        let report = run_profile(
            &image,
            Some(("fixture.txt", &fixture)),
            "",
            &cancelled,
            Duration::from_secs(8),
        )
        .expect("the real confined probe must write its report");
        assert!(std::str::from_utf8(&report)
            .unwrap()
            .contains("Number of threads: 8"));
        for path in paths {
            assert_eq!(fs::read(path).unwrap(), b"PRIVATE_SYNTHETIC_NOAH_TEST");
        }
        let failure = run_profile(
            &image,
            None,
            "-wait",
            &cancelled,
            Duration::from_millis(300),
        )
        .unwrap_err();
        assert_eq!(failure.to_string(), "Diagnostic timed out");
        let cancelled = AtomicBool::new(true);
        let failure =
            run_profile(&image, None, "-wait", &cancelled, Duration::from_secs(30)).unwrap_err();
        assert_eq!(failure.to_string(), "Diagnostic cancelled");
    }
}
