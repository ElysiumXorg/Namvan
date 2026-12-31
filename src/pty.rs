//! PTY allocation and session spawn for Linux and macOS.

use crate::sys::{self, cvt};
use std::ffi::CString;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::io::RawFd;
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

pub fn open_pty(size: WinSize) -> io::Result<(RawFd, RawFd)> {
    let master = cvt(unsafe { libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY) })?;
    sys::set_cloexec(master)?;
    cvt(unsafe { libc::grantpt(master) })?;
    cvt(unsafe { libc::unlockpt(master) })?;
    let name = ptsname(master)?;
    let cname =
        CString::new(name).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "pty name"))?;
    let slave = cvt(unsafe { libc::open(cname.as_ptr(), libc::O_RDWR | libc::O_NOCTTY) })?;
    sys::set_cloexec(slave)?;
    set_winsize(master, size)?;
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
    let (master, slave) = open_pty(spec.size)?;
    sys::set_nonblocking(master)?;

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

    let pid = unsafe { libc::fork() };
    if pid < 0 {
        let err = sys::last_os_error();
        sys::close_fd(master);
        sys::close_fd(slave);
        return Err(err);
    }
    if pid == 0 {
        child_exec(
            master,
            slave,
            program.as_ptr(),
            &argv,
            envp.as_ptr(),
            cwd_c.as_ref(),
        );
    }

    sys::close_fd(slave);
    Ok(Spawned { master, pid })
}

fn child_exec(
    master: RawFd,
    slave: RawFd,
    program: *const libc::c_char,
    argv: &[*const libc::c_char],
    envp: *const *const libc::c_char,
    cwd: Option<&CString>,
) -> ! {
    unsafe {
        libc::close(master);
        if libc::setsid() < 0 {
            libc::_exit(127);
        }
        if libc::ioctl(slave, libc::TIOCSCTTY as _, 0) < 0 {
            libc::_exit(127);
        }
        if libc::dup2(slave, 0) < 0 || libc::dup2(slave, 1) < 0 || libc::dup2(slave, 2) < 0 {
            libc::_exit(127);
        }
        if slave > 2 {
            libc::close(slave);
        }
        close_from(3);
        if let Some(dir) = cwd {
            if libc::chdir(dir.as_ptr()) < 0 {
                libc::_exit(127);
            }
        }
        libc::execve(program, argv.as_ptr(), envp);
        libc::_exit(127);
    }
}

fn close_from(start: i32) {
    let max = unsafe { libc::sysconf(libc::_SC_OPEN_MAX) };
    let limit = if max < 0 {
        1024
    } else {
        (max as i32).min(4096)
    };
    for fd in start..limit {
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
