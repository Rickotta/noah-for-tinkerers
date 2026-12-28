use std::{
    ffi::{c_void, OsStr, OsString},
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    mem::{size_of, size_of_val},
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::Path,
    ptr::{null, null_mut},
    time::{Duration, Instant},
};

use anyhow::{ensure, Context, Result};
use windows_sys::Win32::{
    Foundation::{
        SetHandleInformation, ERROR_BROKEN_PIPE, HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE,
    },
    Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY},
    System::{
        JobObjects::{
            CreateJobObjectW, JobObjectBasicAccountingInformation,
            JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject,
            TerminateJobObject, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        },
        Pipes::{CreatePipe, PeekNamedPipe},
        SystemInformation::GetSystemWindowsDirectoryW,
        Threading::{
            CreateProcessW, DeleteProcThreadAttributeList, GetCurrentProcess, GetExitCodeProcess,
            InitializeProcThreadAttributeList, OpenProcessToken, ResumeThread,
            UpdateProcThreadAttribute, CREATE_NO_WINDOW, CREATE_SUSPENDED,
            CREATE_UNICODE_ENVIRONMENT, EXTENDED_STARTUPINFO_PRESENT, PROCESS_INFORMATION,
            PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_JOB_LIST,
            STARTF_USESTDHANDLES, STARTUPINFOEXW,
        },
    },
};

pub(super) const CAPTURE_LIMIT: u64 = 256 * 1024;

pub(super) fn wide(value: impl AsRef<OsStr>) -> Vec<u16> {
    value.as_ref().encode_wide().chain([0]).collect()
}

pub(super) fn check(ok: i32) -> io::Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

pub(super) fn handle(raw: HANDLE) -> io::Result<OwnedHandle> {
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
pub(super) fn quote(argument: &OsStr, command: &mut Vec<u16>) {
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

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub(super) struct Outcome {
    pub status: String,
    pub launched: bool,
    pub exit_code: Option<u32>,
    pub output_truncated: bool,
}

impl Outcome {
    pub(super) fn not_launched(status: &str) -> Self {
        Self {
            status: status.into(),
            launched: false,
            exit_code: None,
            output_truncated: false,
        }
    }
}

struct Capture {
    reader: File,
    file: File,
    written: u64,
    truncated: bool,
}

impl Capture {
    fn new(path: &Path) -> Result<(Self, OwnedHandle)> {
        let mut reader = null_mut();
        let mut writer = null_mut();
        check(unsafe { CreatePipe(&mut reader, &mut writer, null(), 65536) })?;
        let reader = File::from(handle(reader)?);
        let writer = handle(writer)?;
        let file = OpenOptions::new().write(true).create_new(true).open(path)?;
        Ok((
            Self {
                reader,
                file,
                written: 0,
                truncated: false,
            },
            writer,
        ))
    }

    fn drain(&mut self) -> Result<bool> {
        let mut available = 0;
        if let Err(error) = check(unsafe {
            PeekNamedPipe(
                self.reader.as_raw_handle(),
                null_mut(),
                0,
                null_mut(),
                &mut available,
                null_mut(),
            )
        }) {
            if error.raw_os_error() == Some(ERROR_BROKEN_PIPE as i32) {
                return Ok(false);
            }
            return Err(error.into());
        }
        if available == 0 {
            return Ok(false);
        }
        let mut chunk = [0; 8192];
        let count = self
            .reader
            .read(&mut chunk[..8192.min(available as usize)])?;
        let keep = count.min((CAPTURE_LIMIT - self.written) as usize);
        self.file.write_all(&chunk[..keep])?;
        self.written += keep as u64;
        self.truncated |= keep < count;
        Ok(count != 0)
    }
}

fn active_processes(job: HANDLE) -> Result<u32> {
    let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
    check(unsafe {
        QueryInformationJobObject(
            job,
            JobObjectBasicAccountingInformation,
            (&mut info as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION).cast(),
            size_of_val(&info) as u32,
            null_mut(),
        )
    })?;
    Ok(info.ActiveProcesses)
}

pub(super) fn run(
    image: &Path,
    args: &[String],
    cwd: &Path,
    capture: &Path,
    gui: bool,
    timeout: Option<Duration>,
    cancelled: impl Fn() -> bool,
) -> Result<Outcome> {
    if cancelled() {
        return Ok(Outcome::not_launched("cancelled"));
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

    let (mut stdout, stdout_writer) = Capture::new(&capture.join("stdout.txt"))?;
    let (mut stderr, stderr_writer) = Capture::new(&capture.join("stderr.txt"))?;
    let stdin = File::open("NUL")?;
    let io = [
        stdin.as_raw_handle(),
        stdout_writer.as_raw_handle(),
        stderr_writer.as_raw_handle(),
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
    drop(stdout_writer);
    drop(stderr_writer);
    if let Err(error) = created {
        if error.raw_os_error() == Some(740) {
            return Ok(Outcome::not_launched("elevation_required"));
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
    let monitored = (|| -> Result<Outcome> {
        let started = Instant::now();
        let status = loop {
            if cancelled() {
                break "cancelled";
            }
            if timeout.is_some_and(|limit| started.elapsed() >= limit) {
                break "timed_out";
            }
            let progress = stdout.drain()? | stderr.drain()?;
            if active_processes(job.as_raw_handle())? == 0 {
                break "exited";
            }
            if !progress {
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        let mut code = None;
        if status == "exited" {
            let mut exit = 0;
            check(unsafe { GetExitCodeProcess(process_handle.as_raw_handle(), &mut exit) })?;
            code = Some(exit);
        } else {
            check(unsafe { TerminateJobObject(job.as_raw_handle(), 1) })?;
            let wait_started = Instant::now();
            while active_processes(job.as_raw_handle())? > 0
                && wait_started.elapsed() < Duration::from_secs(5)
            {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        for _ in 0..32 {
            if !(stdout.drain()? | stderr.drain()?) {
                break;
            }
        }
        Ok(Outcome {
            status: if code.is_some_and(|code| code != 0) {
                "nonzero_exit".into()
            } else {
                status.into()
            },
            launched: true,
            exit_code: code,
            output_truncated: stdout.truncated || stderr.truncated,
        })
    })();
    Ok(monitored.unwrap_or_else(|_| Outcome {
        status: "execution_error".into(),
        launched: true,
        exit_code: None,
        output_truncated: stdout.truncated || stderr.truncated,
    }))
}

pub(super) fn report_format(path: &Path) -> String {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map_or_else(|| "txt".into(), str::to_ascii_lowercase)
}

pub(super) fn copy_report(path: &Path, capture: &Path) -> Result<Vec<u8>> {
    let format = report_format(path);
    ensure!(
        matches!(
            format.as_str(),
            "txt" | "csv" | "json" | "xml" | "html" | "htm"
        ),
        "Unsupported report format"
    );
    let content = super::read_bounded(path, CAPTURE_LIMIT)?;
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(capture.join(format!("report.{format}")))?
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
                Some(Duration::from_secs(8)),
                || cancelled.load(Ordering::Acquire),
            )
            .unwrap();
            assert_eq!(result.status, "nonzero_exit");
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
        for command in ["launcher", "spam"] {
            let capture = scratch.path().join(command);
            fs::create_dir(&capture).unwrap();
            let result = run(
                &fixtures.join("probe.exe"),
                &[command.into()],
                &working,
                &capture,
                false,
                Some(Duration::from_secs(8)),
                || false,
            )
            .unwrap();
            assert_eq!(result.status, "exited");
            assert_eq!(result.exit_code, Some(0));
            let out = fs::read(capture.join("stdout.txt")).unwrap();
            if command == "launcher" {
                assert_eq!(out, b"delayed child");
                assert!(!result.output_truncated);
            } else {
                assert_eq!(out.len() as u64, CAPTURE_LIMIT);
                assert!(result.output_truncated);
            }
        }
        let capture = scratch.path().join("timeout");
        fs::create_dir(&capture).unwrap();
        let result = run(
            &fixtures.join("probe.exe"),
            &["tree".into()],
            &working,
            &capture,
            false,
            Some(Duration::from_millis(600)),
            || cancelled.load(Ordering::Acquire),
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
                    Some(Duration::from_secs(8)),
                    || cancelled.load(Ordering::Acquire)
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
                    Some(Duration::from_secs(8)),
                    || false
                )
                .unwrap()
                .status,
                "elevation_required"
            );
        }
    }

    use std::{
        fs,
        path::PathBuf,
        sync::atomic::{AtomicBool, Ordering},
    };
    use windows_sys::Win32::{Foundation::WAIT_OBJECT_0, System::Threading::WaitForSingleObject};
}
