// Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! PTY allocation and session spawn for Linux and macOS.

use crate::sys::{self, cvt};
use std::ffi::CString;
use std::io::{self, Read};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::io::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::path::Path;

#[derive(Clone, Copy, Debug)]
pub struct WinSize {
    pub rows: u16,
    pub cols: u16,
}

pub struct Spawned {
    pub master: RawFd,
    pub pid: libc::pid_t,
}

fn open_pty(size: WinSize) -> io::Result<(OwnedFd, OwnedFd)> {
    let master = cvt(unsafe { libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY) })?;
    let master = unsafe { OwnedFd::from_raw_fd(master) };
    sys::set_cloexec(master.as_raw_fd())?;
    cvt(unsafe { libc::grantpt(master.as_raw_fd()) })?;
    cvt(unsafe { libc::unlockpt(master.as_raw_fd()) })?;
    let name = ptsname(master.as_raw_fd())?;
    let cname =
        CString::new(name).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "pty name"))?;
    let slave = cvt(unsafe { libc::open(cname.as_ptr(), libc::O_RDWR | libc::O_NOCTTY) })?;
    let slave = unsafe { OwnedFd::from_raw_fd(slave) };
    sys::set_cloexec(slave.as_raw_fd())?;
    set_winsize(master.as_raw_fd(), size)?;
    Ok((master, slave))
}

fn ptsname(master: RawFd) -> io::Result<String> {
    #[cfg(target_os = "linux")]
    {
        let mut buf = [0u8; 128];
        let rc =
            unsafe { libc::ptsname_r(master, buf.as_mut_ptr() as *mut libc::c_char, buf.len()) };
        if rc != 0 {
            return Err(io::Error::from_raw_os_error(rc));
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf8(buf[..end].to_vec())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "pty name utf-8"))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let ptr = unsafe { libc::ptsname(master) };
        if ptr.is_null() {
            return Err(sys::last_os_error());
        }
        let cstr = unsafe { std::ffi::CStr::from_ptr(ptr) };
        Ok(cstr.to_string_lossy().into_owned())
    }
}

pub fn set_winsize(fd: RawFd, size: WinSize) -> io::Result<()> {
    let ws = libc::winsize {
        ws_row: size.rows,
        ws_col: size.cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    cvt(unsafe { libc::ioctl(fd, libc::TIOCSWINSZ, &ws) })?;
    Ok(())
}

pub fn get_winsize(fd: RawFd) -> io::Result<WinSize> {
    let mut ws = libc::winsize {
        ws_row: 0,
        ws_col: 0,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    cvt(unsafe { libc::ioctl(fd, libc::TIOCGWINSZ, &mut ws) })?;
    Ok(WinSize {
        rows: if ws.ws_row == 0 { 24 } else { ws.ws_row },
        cols: if ws.ws_col == 0 { 80 } else { ws.ws_col },
    })
}

pub struct SpawnSpec<'a> {
    pub cmd: &'a [String],
    pub cwd: Option<&'a Path>,
    pub env: &'a [(String, String)],
    pub size: WinSize,
}

pub fn spawn(spec: SpawnSpec<'_>) -> io::Result<Spawned> {
    if spec.cmd.is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "empty command"));
    }
    let env_store = build_env(spec.env)?;
    let program = resolve_program(&spec.cmd[0], &env_store)?;
    let argv_c: Vec<CString> = spec
        .cmd
        .iter()
        .map(|s| CString::new(s.as_str()))
        .collect::<Result<_, _>>()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "command contains NUL"))?;
    let mut argv: Vec<*const libc::c_char> = argv_c.iter().map(|s| s.as_ptr()).collect();
    argv.push(std::ptr::null());

    let cwd_c = match spec.cwd {
        Some(p) => Some(
            CString::new(p.as_os_str().as_bytes())
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "cwd contains NUL"))?,
        ),
        None => None,
    };

    // Build envp in the parent so the child only uses async-signal-safe calls
    // after fork besides chdir/exec.
    let mut envp: Vec<*const libc::c_char> = env_store.iter().map(|s| s.as_ptr()).collect();
    envp.push(std::ptr::null());

    let (master, slave) = open_pty(spec.size)?;
    sys::set_nonblocking(master.as_raw_fd())?;
    // EOF means exec succeeded. Report setup errors before the daemon replaces
    // a restored session, not as a successful launch followed by exit 127.
    let (mut reader, writer) = UnixStream::pair()?;
    let report = writer.as_raw_fd();
    sys::set_cloexec(report)?;
    let pid = cvt(unsafe { libc::fork() })?;
    if pid == 0 {
        child_exec(
            master.as_raw_fd(),
            slave.as_raw_fd(),
            program.as_ptr(),
            &argv,
            envp.as_ptr(),
            cwd_c.as_ref(),
            report,
        );
    }
    drop(writer);
    drop(slave);
    let mut failure = Vec::new();
    reader.read_to_end(&mut failure)?;
    if !failure.is_empty() {
        unsafe {
            libc::waitpid(pid, std::ptr::null_mut(), 0);
        }
        let errno = failure
            .try_into()
            .map(i32::from_ne_bytes)
            .unwrap_or(libc::EIO);
        return Err(io::Error::from_raw_os_error(errno));
    }
    Ok(Spawned {
        master: master.into_raw_fd(),
        pid,
    })
}

fn child_exec(
    master: RawFd,
    slave: RawFd,
    program: *const libc::c_char,
    argv: &[*const libc::c_char],
    envp: *const *const libc::c_char,
    cwd: Option<&CString>,
    report: RawFd,
) -> ! {
    unsafe {
        libc::close(master);
        if libc::setsid() < 0
            || libc::ioctl(slave, libc::TIOCSCTTY as _, 0) < 0
            || libc::dup2(slave, 0) < 0
            || libc::dup2(slave, 1) < 0
            || libc::dup2(slave, 2) < 0
        {
            child_failed(report);
        }
        close_from(3, report);
        if let Some(dir) = cwd {
            if libc::chdir(dir.as_ptr()) < 0 {
                child_failed(report);
            }
        }
        libc::execve(program, argv.as_ptr(), envp);
        child_failed(report);
    }
}

fn child_failed(report: RawFd) -> ! {
    let errno = sys::last_os_error()
        .raw_os_error()
        .unwrap_or(libc::EIO)
        .to_ne_bytes();
    unsafe {
        libc::write(report, errno.as_ptr().cast(), errno.len());
        libc::_exit(127);
    }
}

fn close_from(start: i32, keep: RawFd) {
    let max = unsafe { libc::sysconf(libc::_SC_OPEN_MAX) };
    let limit = if max < 0 {
        1024
    } else {
        (max as i32).min(4096)
    };
    for fd in start..limit {
        if fd == keep {
            continue;
        }
        unsafe {
            libc::close(fd);
        }
    }
}

fn resolve_program(prog: &str, env: &[CString]) -> io::Result<CString> {
    if prog.is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "empty command"));
    }
    if prog.contains('/') {
        return CString::new(prog)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "command contains NUL"));
    }
    let path = env
        .iter()
        .find_map(|e| {
            let s = e.to_str().ok()?;
            s.strip_prefix("PATH=")
        })
        .unwrap_or("/usr/bin:/bin");
    for dir in path.split(':') {
        let candidate = if dir.is_empty() {
            prog.to_string()
        } else {
            format!("{dir}/{prog}")
        };
        let p = Path::new(&candidate);
        if p.is_file() {
            return CString::new(candidate)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "command contains NUL"));
        }
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        format!("command not found: {prog}"),
    ))
}

fn build_env(extra: &[(String, String)]) -> io::Result<Vec<CString>> {
    let mut map: Vec<(String, String)> = std::env::vars().collect();
    for (k, v) in extra {
        if let Some(slot) = map.iter_mut().find(|(ek, _)| ek == k) {
            slot.1 = v.clone();
        } else {
            map.push((k.clone(), v.clone()));
        }
    }
    match map.iter_mut().find(|(k, _)| k == "TERM") {
        Some(slot) if slot.1.is_empty() || slot.1 == "dumb" => {
            slot.1 = "xterm-256color".into();
        }
        None => map.push(("TERM".into(), "xterm-256color".into())),
        Some(_) => {}
    }
    if !map.iter().any(|(k, _)| k == "COLORTERM") {
        map.push(("COLORTERM".into(), "truecolor".into()));
    }
    map.into_iter()
        .map(|(k, v)| {
            CString::new(format!("{k}={v}")).map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidInput, "environment contains NUL")
            })
        })
        .collect()
}

/// A foreground process group can survive a change of reader (including exec
/// with the same PID). Sample membership and executable paths, never arguments.
/// Only delayed input pays for this check, at enqueue and just before writing.
#[derive(PartialEq, Eq)]
pub struct ForegroundJob {
    group: i32,
    members: Vec<(i32, Vec<u8>)>,
}

pub fn foreground_job(master: RawFd) -> Option<ForegroundJob> {
    let group = unsafe { libc::tcgetpgrp(master) };
    if group <= 0 {
        return None;
    }
    let mut members = Vec::new();
    #[cfg(target_os = "linux")]
    for entry in std::fs::read_dir("/proc").ok()?.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|s| s.parse::<i32>().ok())
        else {
            continue;
        };
        if unsafe { libc::getpgid(pid) } == group {
            let exe = std::fs::read_link(entry.path().join("exe")).ok()?;
            members.push((pid, exe.as_os_str().as_bytes().to_vec()));
        }
    }
    #[cfg(target_os = "macos")]
    {
        let capacity = unsafe { libc::proc_listpgrppids(group, std::ptr::null_mut(), 0) };
        if capacity <= 0 {
            return None;
        }
        let mut pids = vec![0i32; capacity as usize + 1];
        let count = unsafe {
            libc::proc_listpgrppids(
                group,
                pids.as_mut_ptr().cast(),
                std::mem::size_of_val(&pids[..]) as i32,
            )
        };
        if count <= 0 || count as usize >= pids.len() {
            return None;
        }
        for &pid in &pids[..count as usize] {
            let mut path = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
            let n = unsafe { libc::proc_pidpath(pid, path.as_mut_ptr().cast(), path.len() as u32) };
            if n <= 0 {
                return None;
            }
            members.push((pid, path[..n as usize].to_vec()));
        }
    }
    members.sort_unstable_by_key(|(pid, _)| *pid);
    (!members.is_empty() && unsafe { libc::tcgetpgrp(master) } == group)
        .then_some(ForegroundJob { group, members })
}

/// Signal zero checks existence without sending a signal. A permission
/// error does not mean the job has exited.
pub fn group_exited(group: libc::pid_t) -> bool {
    unsafe { libc::kill(-group, 0) < 0 && sys::last_os_error().raw_os_error() == Some(libc::ESRCH) }
}

pub fn kill_group(pid: libc::pid_t, sig: libc::c_int) {
    unsafe {
        libc::kill(-pid, sig);
        libc::kill(pid, sig);
    }
}

pub fn exit_code_from_status(status: libc::c_int) -> i32 {
    if libc::WIFEXITED(status) {
        libc::WEXITSTATUS(status)
    } else if libc::WIFSIGNALED(status) {
        128 + libc::WTERMSIG(status)
    } else {
        1
    }
}
