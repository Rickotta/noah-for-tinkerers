use std::{
    ffi::{c_void, OsStr, OsString},
    fs::{File, OpenOptions},
    io::{self, Write},
    mem::{size_of, size_of_val},
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::Path,
    ptr::{null, null_mut},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use anyhow::{ensure, Context, Result};
use windows_sys::Win32::{
    Foundation::{
        SetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
        WAIT_TIMEOUT,
    },
    Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY},
    System::{
        JobObjects::{
            CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
            TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        },
        SystemInformation::GetSystemWindowsDirectoryW,
        Threading::{
            CreateProcessW, DeleteProcThreadAttributeList, GetCurrentProcess, GetExitCodeProcess,
            InitializeProcThreadAttributeList, OpenProcessToken, ResumeThread,
            UpdateProcThreadAttribute, WaitForSingleObject, CREATE_NO_WINDOW, CREATE_SUSPENDED,
            CREATE_UNICODE_ENVIRONMENT, EXTENDED_STARTUPINFO_PRESENT, PROCESS_INFORMATION,
            PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_JOB_LIST,
            STARTF_USESTDHANDLES, STARTUPINFOEXW,
        },
    },
};

pub(super) const CAPTURE_LIMIT: u64 = 256 * 1024;

fn wide(value: impl AsRef<OsStr>) -> Vec<u16> {
    value.as_ref().encode_wide().chain([0]).collect()
}

fn check(ok: i32) -> io::Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn handle(raw: HANDLE) -> io::Result<OwnedHandle> {
    if raw.is_null() || raw == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedHandle::from_raw_handle(raw) })
}

pub(super) fn elevated() -> Result<bool> {
    let mut raw = null_mut();
    check(unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw) })?;
    let token = handle(raw)?;
    let mut info = TOKEN_ELEVATION::default();
    let mut size = 0;
    check(unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenElevation,
            (&mut info as *mut TOKEN_ELEVATION).cast(),
            size_of_val(&info) as u32,
            &mut size,
        )
    })?;
    Ok(info.TokenIsElevated != 0)
}

struct Attributes(Vec<usize>);

impl Attributes {
    fn new() -> Result<Self> {
        let mut size = 0;
        unsafe {
            InitializeProcThreadAttributeList(null_mut(), 2, 0, &mut size);
        }
        ensure!(size > 0, "Process attribute list unavailable");
        let mut buffer = vec![0usize; size.div_ceil(size_of::<usize>())];
        check(unsafe {
            InitializeProcThreadAttributeList(buffer.as_mut_ptr().cast(), 2, 0, &mut size)
        })?;
        Ok(Self(buffer))
    }
    fn add<T>(&mut self, name: u32, value: &T) -> Result<()> {
        check(unsafe {
            UpdateProcThreadAttribute(
                self.0.as_mut_ptr().cast(),
                0,
                name as usize,
                (value as *const T).cast(),
                size_of_val(value),
                null_mut(),
                null_mut(),
            )
        })?;
        Ok(())
    }
}

impl Drop for Attributes {
    fn drop(&mut self) {
        unsafe {
            DeleteProcThreadAttributeList(self.0.as_mut_ptr().cast());
        }
    }
}

// Encode one argument for the standard Windows C runtime argv parser.
fn quote(argument: &OsStr, command: &mut Vec<u16>) {
    const SLASH: u16 = b'\\' as u16;
    const QUOTE: u16 = b'"' as u16;
    command.push(QUOTE);
    let mut slashes = 0;
    for unit in argument.encode_wide() {
        if unit == SLASH {
            slashes += 1;
            continue;
        }
        command.extend(std::iter::repeat_n(
            SLASH,
            slashes * if unit == QUOTE { 2 } else { 1 },
        ));
        slashes = 0;
        if unit == QUOTE {
            command.push(SLASH);
        }
        command.push(unit);
    }
    command.extend(std::iter::repeat_n(SLASH, 2 * slashes));
    command.push(QUOTE);
}

fn environment(capture: &Path) -> Result<Vec<u16>> {
    let mut system = [0u16; 260];
    let len =
        unsafe { GetSystemWindowsDirectoryW(system.as_mut_ptr(), system.len() as u32) } as usize;
    ensure!(
        len > 0 && len < system.len(),
        "Windows directory unavailable"
    );
    let windows = OsString::from_wide(&system[..len]);
    let path = Path::new(&windows).join("System32");
    // This block is constructed from scratch. No process or user environment
    // variables, including provider keys, are inherited.
    let mut env = Vec::new();
    for (name, value) in [
        ("Path=", path.as_os_str()),
        ("SystemRoot=", windows.as_os_str()),
        ("TEMP=", capture.as_os_str()),
        ("TMP=", capture.as_os_str()),
        ("WINDIR=", windows.as_os_str()),
    ] {
        env.extend(name.encode_utf16().chain(value.encode_wide()).chain([0]));
    }
    env.push(0);
    Ok(env)
}

#[derive(Debug)]
pub(super) struct Outcome {
    pub status: &'static str,
    pub exit_code: Option<u32>,
}

pub(super) fn run(
    image: &Path,
    args: &[String],
    cwd: &Path,
    capture: &Path,
    gui: bool,
    timeout: Duration,
    cancelled: &AtomicBool,
) -> Result<Outcome> {
    if cancelled.load(Ordering::Acquire) {
        return Ok(Outcome {
            status: "cancelled",
            exit_code: None,
        });
    }
    let job = handle(unsafe { CreateJobObjectW(null(), null()) })?;
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    check(unsafe {
        SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            size_of_val(&limits) as u32,
        )
    })?;

    let output = |name| {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(capture.join(name))
    };
    let stdout = output("stdout.txt")?;
    let stderr = output("stderr.txt")?;
    let stdin = File::open("NUL")?;
    let io = [
        stdin.as_raw_handle(),
        stdout.as_raw_handle(),
        stderr.as_raw_handle(),
    ];
    for h in io {
        check(unsafe { SetHandleInformation(h, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) })?;
    }

    let jobs = [job.as_raw_handle()];
    let mut attrs = Attributes::new()?;
    attrs.add(PROC_THREAD_ATTRIBUTE_JOB_LIST, &jobs)?;
    attrs.add(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, &io)?;
    let mut startup = STARTUPINFOEXW::default();
    startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    startup.StartupInfo.hStdInput = io[0];
    startup.StartupInfo.hStdOutput = io[1];
    startup.StartupInfo.hStdError = io[2];
    startup.lpAttributeList = attrs.0.as_mut_ptr().cast();

    let mut command = Vec::new();
    quote(image.as_os_str(), &mut command);
    for arg in args {
        command.push(b' ' as u16);
        quote(arg.as_ref(), &mut command);
    }
    command.push(0);
    ensure!(command.len() < 32767, "Diagnostic command line is too long");
    let env = environment(capture)?;
    let mut process = PROCESS_INFORMATION::default();
    let flags = EXTENDED_STARTUPINFO_PRESENT
        | CREATE_SUSPENDED
        | CREATE_UNICODE_ENVIRONMENT
        | if gui { 0 } else { CREATE_NO_WINDOW };
    let created = check(unsafe {
        CreateProcessW(
            wide(image).as_ptr(),
            command.as_mut_ptr(),
            null(),
            null(),
            1,
            flags,
            env.as_ptr().cast::<c_void>(),
            wide(cwd).as_ptr(),
            &startup.StartupInfo,
            &mut process,
        )
    });
    if let Err(error) = created {
        if error.raw_os_error() == Some(740) {
            return Ok(Outcome {
                status: "elevation_required",
                exit_code: None,
            });
        }
        return Err(error).context("Windows refused the diagnostic process");
    }
    let process_handle = handle(process.hProcess)?;
    let thread = handle(process.hThread)?;
    // The job and curated inherited handles are assigned atomically at creation.
    // The job remains alive through cleanup, including errors during resume.
    ensure!(
        unsafe { ResumeThread(thread.as_raw_handle()) } == 1,
        "Could not resume diagnostic"
    );
    let deadline = Instant::now() + timeout;
    let status = loop {
        if cancelled.load(Ordering::Acquire) {
            break "cancelled";
        }
        if Instant::now() >= deadline {
            break "timed_out";
        }
        if stdout.metadata()?.len() > CAPTURE_LIMIT || stderr.metadata()?.len() > CAPTURE_LIMIT {
            break "output_limit";
        }
        match unsafe { WaitForSingleObject(process_handle.as_raw_handle(), 50) } {
            WAIT_OBJECT_0 => break "completed",
            WAIT_TIMEOUT => continue,
            _ => return Err(io::Error::last_os_error()).context("Could not wait for diagnostic"),
        }
    };
    let mut code = 0;
    if status == "completed" {
        check(unsafe { GetExitCodeProcess(process_handle.as_raw_handle(), &mut code) })?;
    }
    // Stop any descendants even if the primary process exited successfully.
    check(unsafe { TerminateJobObject(job.as_raw_handle(), 1) })?;
    unsafe {
        WaitForSingleObject(process_handle.as_raw_handle(), 5000);
    }
    drop(job);
    for output in [stdout, stderr] {
        if output.metadata()?.len() > CAPTURE_LIMIT {
            output.set_len(CAPTURE_LIMIT)?;
        }
    }
    Ok(Outcome {
        status,
        exit_code: (status == "completed").then_some(code),
    })
}

pub(super) fn copy_report(path: &Path, capture: &Path) -> Result<Vec<u8>> {
    let content = super::read_bounded(path, CAPTURE_LIMIT)?;
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(capture.join("report.txt"))?
        .write_all(&content)?;
    Ok(content)
}

pub(super) struct Metadata {
    pub version: String,
    pub description: Option<String>,
}

pub(super) fn file_metadata(path: &Path) -> Option<Metadata> {
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW, VS_FIXEDFILEINFO,
    };
    let _locked = super::open_plain(path).ok()?;
    let path = wide(path);
    let len = unsafe { GetFileVersionInfoSizeW(path.as_ptr(), null_mut()) };
    if !(1..=1024 * 1024).contains(&len) {
        return None;
    }
    let mut buffer = vec![0u32; (len as usize).div_ceil(size_of::<u32>())];
    check(unsafe { GetFileVersionInfoW(path.as_ptr(), 0, len, buffer.as_mut_ptr().cast()) })
        .ok()?;
    let query = |key: &str| {
        let mut data = null_mut();
        let mut size = 0;
        check(unsafe {
            VerQueryValueW(
                buffer.as_ptr().cast(),
                wide(key).as_ptr(),
                &mut data,
                &mut size,
            )
        })
        .ok()?;
        (!data.is_null()).then_some((data, size as usize))
    };
    let (version, size) = query(r"")?;
    if size < size_of::<VS_FIXEDFILEINFO>() {
        return None;
    }
    let version = unsafe { version.cast::<VS_FIXEDFILEINFO>().read_unaligned() };
    let version = format!(
        "{}.{}.{}.{}",
        version.dwFileVersionMS >> 16,
        version.dwFileVersionMS & 65535,
        version.dwFileVersionLS >> 16,
        version.dwFileVersionLS & 65535
    );
    let mut description = None;
    if let Some((languages, bytes)) = query(r"\VarFileInfo\Translation") {
        for index in 0..(bytes / 4).min(16) {
            let item = unsafe { languages.cast::<u32>().add(index).read_unaligned() };
            let key = format!(
                r"\StringFileInfo\{:04x}{:04x}\FileDescription",
                item & 65535,
                item >> 16
            );
            if let Some((text, chars)) = query(&key) {
                let text =
                    unsafe { std::slice::from_raw_parts(text.cast::<u16>(), chars.min(240)) };
                let content = String::from_utf16_lossy(text)
                    .trim_matches(char::is_control)
                    .trim()
                    .to_owned();
                if !content.is_empty() && !content.chars().any(char::is_control) {
                    description = Some(content);
                    break;
                }
            }
        }
    }
    Some(Metadata {
        version,
        description,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires the native CLI and GUI fixtures built by test-portable-runner.ps1"]
    fn native_runner_launches_gui_and_cli_with_curated_environment_and_job() {
        let fixtures = PathBuf::from(std::env::var_os("NOAH_NATIVE_FIXTURES").unwrap());
        assert!(std::env::var_os("NOAH_TEST_SECRET").is_some());
        let scratch = tempfile::tempdir().unwrap();
        let working = scratch.path().join("diagnosi à");
        fs::create_dir(&working).unwrap();
        let cancelled = AtomicBool::new(false);
        for (name, gui) in [("probe.exe", false), ("gui.exe", true)] {
            let capture = scratch.path().join(name);
            fs::create_dir(&capture).unwrap();
            let result = run(
                &fixtures.join(name),
                &["arg with space".into(), "quote\"\\ท้าย".into()],
                &working,
                &capture,
                gui,
                Duration::from_secs(8),
                &cancelled,
            )
            .unwrap();
            assert_eq!(result.status, "completed");
            assert_eq!(result.exit_code, Some(7));
            assert_eq!(
                fs::read_to_string(capture.join("stdout.txt")).unwrap(),
                "stdout marker\n"
            );
            assert_eq!(
                fs::read_to_string(capture.join("stderr.txt")).unwrap(),
                "stderr marker\n"
            );
            assert_eq!(
                copy_report(&working.join("output.txt"), &capture).unwrap(),
                b"private report marker"
            );
        }
        let capture = scratch.path().join("timeout");
        fs::create_dir(&capture).unwrap();
        let result = run(
            &fixtures.join("probe.exe"),
            &["tree".into()],
            &working,
            &capture,
            false,
            Duration::from_millis(600),
            &cancelled,
        )
        .unwrap();
        assert_eq!(result.status, "timed_out");
        let pids = fs::read_to_string(capture.join("stdout.txt")).unwrap();
        assert!(
            !pids.is_empty(),
            "fixture must start a child before timing out"
        );
        for pid in pids.lines() {
            use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE};
            if let Ok(process) =
                handle(unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid.parse().unwrap()) })
            {
                assert_eq!(
                    unsafe { WaitForSingleObject(process.as_raw_handle(), 5000) },
                    WAIT_OBJECT_0
                );
            }
        }
        let capture = scratch.path().join("cancel");
        fs::create_dir(&capture).unwrap();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(600));
                cancelled.store(true, Ordering::Release);
            });
            assert_eq!(
                run(
                    &fixtures.join("probe.exe"),
                    &["sleep".into()],
                    &working,
                    &capture,
                    false,
                    Duration::from_secs(8),
                    &cancelled
                )
                .unwrap()
                .status,
                "cancelled"
            );
        });
        let capture = scratch.path().join("uac");
        fs::create_dir(&capture).unwrap();
        if !elevated().unwrap() {
            assert_eq!(
                run(
                    &fixtures.join("admin.exe"),
                    &[],
                    &working,
                    &capture,
                    true,
                    Duration::from_secs(8),
                    &AtomicBool::new(false)
                )
                .unwrap()
                .status,
                "elevation_required"
            );
        }
    }

    use std::{fs, path::PathBuf};
}
