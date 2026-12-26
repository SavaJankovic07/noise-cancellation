//! One instance at a time. On Unix the lock is a datagram socket in $XDG_RUNTIME_DIR that also
//! carries commands from `app --<cmd>` (e.g. a desktop shortcut binding) to the running instance.
//! On Windows it's a named mutex: two instances would both write to the single VB-CABLE.

pub struct Instance {
    #[cfg(unix)]
    sock: Option<std::os::unix::net::UnixDatagram>,
    #[cfg(unix)]
    cmds: &'static [&'static str],
}

/// Exits if this process is a `--<cmd>` client or a second instance. Started without arguments,
/// a second instance sends "show" to the first.
#[cfg(unix)]
pub fn claim(app: &str, cmds: &'static [&'static str]) -> Instance {
    use std::os::unix::net::UnixDatagram;
    let send = std::env::args().find_map(|a| cmds.iter().find(|c| a.strip_prefix("--") == Some(c)).copied());
    // No /tmp fallback: other users could hijack it.
    let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR") else {
        if let Some(cmd) = send {
            eprintln!("--{cmd} needs XDG_RUNTIME_DIR");
            std::process::exit(1);
        }
        return Instance { sock: None, cmds };
    };
    let path = std::path::Path::new(&dir).join(format!("{app}.sock"));
    let msg = send.unwrap_or(if std::env::args().len() > 1 { "ping" } else { "show" });
    if UnixDatagram::unbound().and_then(|c| c.send_to(msg.as_bytes(), &path)).is_ok() {
        if send.is_none() {
            eprintln!("{app} is already running");
        }
        std::process::exit(0);
    }
    if send.is_some() {
        eprintln!("{app} is not running");
        std::process::exit(1);
    }
    let _ = std::fs::remove_file(&path); // stale socket from a crash
    let sock = UnixDatagram::bind(&path).and_then(|s| s.set_nonblocking(true).map(|_| s));
    Instance { sock: sock.map_err(|e| eprintln!("IPC disabled: {e}")).ok(), cmds }
}

#[cfg(windows)]
pub fn claim(app: &str, _cmds: &'static [&'static str]) -> Instance {
    use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
    use windows_sys::Win32::System::Threading::CreateMutexW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONWARNING, MessageBoxW};
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    // SAFETY: plain Win32 calls with NUL-terminated strings; the handle is kept until exit.
    unsafe {
        CreateMutexW(std::ptr::null(), 0, wide("Local\\noise-cancellation-vbcable").as_ptr());
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let text = format!("{app} is already running: click its icon in the tray.");
            MessageBoxW(std::ptr::null_mut(), wide(&text).as_ptr(), wide("Already running").as_ptr(), MB_ICONWARNING);
            std::process::exit(0);
        }
    }
    Instance {}
}

impl Instance {
    /// The next `app --<cmd>` received, if any (Unix only).
    pub fn received(&self) -> Option<&'static str> {
        #[cfg(unix)]
        if let Some(sock) = &self.sock {
            let mut buf = [0u8; 32];
            let n = sock.recv(&mut buf).ok()?;
            return self.cmds.iter().find(|c| c.as_bytes() == &buf[..n]).copied();
        }
        None
    }
}
