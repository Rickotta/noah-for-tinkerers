use std::{
    ffi::OsStr,
    fs::{self, OpenOptions},
    io::Write,
    os::windows::{
        io::{AsRawHandle, OwnedHandle},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use windows_sys::Win32::{
    Foundation::{FILETIME, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::Com::{
        CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
    },
    System::Threading::{
        GetCurrentProcess, GetExitCodeProcess, GetProcessTimes, OpenProcess, WaitForSingleObject,
        CREATE_NO_WINDOW, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    },
    UI::Shell::{
        ShellExecuteExW, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS,
        SHELLEXECUTEINFOW,
    },
};

use super::{
    lock_directories, open_plain, read_bounded,
    runner_tool::{run_verified, Plan},
    windows_runner::{self, check, handle, quote, wide, Outcome},
};

const REQUEST: &str = ".uac-request.json";
const RESULT: &str = ".uac-result.json";
const CANCEL: &str = ".uac-cancel";
const REQUEST_LIMIT: u64 = 128 * 1024;
const PROMPT: &str = "--noah-diagnostic-uac-prompt";
const WORKER: &str = "--noah-diagnostic-uac-worker";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    tools: PathBuf,
    parent_pid: u32,
    parent_created: u64,
    plan: Plan,
}

fn write_new(path: &Path, contents: &[u8]) -> Result<()> {
    let mut file = OpenOptions::new().create_new(true).write(true).open(path)?;
    file.write_all(contents)?;
    Ok(())
}

fn process_time(process: HANDLE) -> Result<u64> {
    let mut created = FILETIME::default();
    let mut exit = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    check(unsafe { GetProcessTimes(process, &mut created, &mut exit, &mut kernel, &mut user) })?;
    Ok((u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
}

fn owner(request: &Request) -> Result<OwnedHandle> {
    let process = handle(unsafe {
        OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
            0,
            request.parent_pid,
        )
    })?;
    ensure!(
        process_time(process.as_raw_handle())? == request.parent_created,
        "Parent identity changed"
    );
    Ok(process)
}

fn load(path: &Path, digest: &str) -> Result<Request> {
    ensure!(
        path.is_absolute() && path.file_name() == Some(OsStr::new(REQUEST)),
        "Invalid elevation request"
    );
    let bytes = read_bounded(path, REQUEST_LIMIT)?;
    ensure!(
        format!("{:x}", Sha256::digest(&bytes)) == digest,
        "Elevation request changed"
    );
    let request: Request = serde_json::from_slice(&bytes)?;
    ensure!(
        request.tools.is_absolute()
            && request.tools.file_name() == Some(OsStr::new("Tools"))
            && request.plan.requires_elevation(),
        "Invalid elevated diagnostic"
    );
    Ok(request)
}

fn persist(capture: &Path, result: &Outcome) -> Result<()> {
    write_new(&capture.join(RESULT), &serde_json::to_vec(result)?)
}

fn still_running(process: &OwnedHandle) -> bool {
    unsafe { WaitForSingleObject(process.as_raw_handle(), 0) == WAIT_TIMEOUT }
}

pub(super) fn launch(
    tools: &Path,
    plan: &Plan,
    capture: &Path,
    cancelled: &AtomicBool,
) -> Result<Outcome> {
    let path = capture.join(REQUEST);
    let bytes = serde_json::to_vec(&Request {
        tools: tools.to_owned(),
        parent_pid: std::process::id(),
        parent_created: process_time(unsafe { GetCurrentProcess() })?,
        plan: plan.clone(),
    })?;
    write_new(&path, &bytes)?;
    // ShellExecute does not take an environment block. Invoke it from this
    // narrowly scoped, credentials-free copy of Noah, never from the GUI.
    let self_path = std::env::current_exe()?;
    let _self_dirs = lock_directories(
        self_path
            .parent()
            .context("Missing Noah executable folder")?,
    )?;
    let _self_image = open_plain(&self_path)?;
    let mut launcher = Command::new(&self_path)
        .arg(PROMPT)
        .arg(&path)
        .arg(format!("{:x}", Sha256::digest(&bytes)))
        .env_clear()
        .env(
            "SystemRoot",
            std::env::var_os("SystemRoot").context("Missing Windows system root")?,
        )
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()?;
    let mut signalled = false;
    loop {
        if !signalled && cancelled.load(Ordering::Acquire) {
            signalled = true;
            let _ = write_new(&capture.join(CANCEL), b"cancel");
        }
        if launcher.try_wait()?.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let outcome = read_bounded(&capture.join(RESULT), 4096)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok());
    for name in [REQUEST, RESULT, CANCEL] {
        let _ = fs::remove_file(capture.join(name));
    }
    Ok(outcome.unwrap_or_else(|| {
        Outcome::not_launched(if signalled {
            "cancelled"
        } else {
            "elevation_failed"
        })
    }))
}

fn prompt(path: &Path, digest: &str) -> Result<i32> {
    let request = load(path, digest)?;
    let parent = owner(&request)?;
    let capture = path.parent().context("Missing diagnostic capture")?;
    let _capture = lock_directories(capture)?;
    if !still_running(&parent) || capture.join(CANCEL).exists() {
        persist(capture, &Outcome::not_launched("cancelled"))?;
        return Ok(0);
    }
    let mut args = Vec::new();
    quote(OsStr::new(WORKER), &mut args);
    args.push(b' ' as u16);
    quote(path.as_os_str(), &mut args);
    args.push(b' ' as u16);
    quote(OsStr::new(digest), &mut args);
    args.push(0);
    let self_path = std::env::current_exe()?;
    let _self_dirs = lock_directories(
        self_path
            .parent()
            .context("Missing Noah executable folder")?,
    )?;
    let _self_image = open_plain(&self_path)?;
    let image = wide(&self_path);
    let verb = wide("runas");
    let mut options = SHELLEXECUTEINFOW::default();
    options.cbSize = std::mem::size_of_val(&options) as u32;
    options.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI;
    options.lpVerb = verb.as_ptr();
    options.lpFile = image.as_ptr();
    options.lpParameters = args.as_ptr();
    let com = unsafe {
        CoInitializeEx(
            std::ptr::null(),
            (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
        )
    };
    ensure!(com >= 0, "Cannot initialize Windows elevation");
    let started = check(unsafe { ShellExecuteExW(&mut options) });
    unsafe {
        CoUninitialize();
    }
    if let Err(error) = started {
        let status = if error.raw_os_error() == Some(1223) {
            "elevation_denied"
        } else {
            "elevation_failed"
        };
        persist(capture, &Outcome::not_launched(status))?;
        return Ok(0);
    }
    let child = handle(options.hProcess)?;
    loop {
        if !still_running(&parent) {
            let _ = write_new(&capture.join(CANCEL), b"cancel");
        }
        match unsafe { WaitForSingleObject(child.as_raw_handle(), 100) } {
            WAIT_OBJECT_0 => {
                let mut code = 0;
                check(unsafe { GetExitCodeProcess(child.as_raw_handle(), &mut code) })?;
                return Ok(if code == 0 { 0 } else { 10 });
            }
            WAIT_TIMEOUT => continue,
            _ => anyhow::bail!("Cannot wait for the elevated diagnostic"),
        }
    }
}

fn worker(path: &Path, digest: &str) -> Result<()> {
    ensure!(
        windows_runner::elevated()?,
        "The diagnostic worker must have an elevated token"
    );
    let request = load(path, digest)?;
    let parent = owner(&request)?;
    let capture = path.parent().context("Missing diagnostic capture")?;
    let _capture = lock_directories(capture)?;
    let outcome = run_verified(&request.tools, &request.plan, capture, || {
        !still_running(&parent) || capture.join(CANCEL).exists()
    })
    .unwrap_or_else(|_| Outcome::not_launched("launch_failed"));
    persist(capture, &outcome)
}

pub(crate) fn entry() -> Option<i32> {
    let mut args = std::env::args_os().skip(1);
    let mode = args.next()?;
    if mode != PROMPT && mode != WORKER {
        return None;
    }
    let result = (|| {
        let path = PathBuf::from(args.next().context("Missing request path")?);
        let digest = args
            .next()
            .and_then(|value| value.into_string().ok())
            .context("Missing request digest")?;
        ensure!(args.next().is_none(), "Unexpected elevation arguments");
        if mode == PROMPT {
            prompt(&path, &digest)
        } else {
            worker(&path, &digest).map(|()| 0)
        }
    })();
    Some(result.unwrap_or(1))
}
