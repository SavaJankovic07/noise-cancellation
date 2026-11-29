//! One instance per app. On Unix the lock is a datagram socket in $XDG_RUNTIME_DIR that also
//! carries a command from `app --<cmd>` (e.g. a Wayland shortcut binding) to the running instance.
//! On Windows both apps share one named mutex: they'd both write to the single VB-CABLE.

pub struct Instance {
    #[cfg(unix)]
    sock: Option<std::os::unix::net::UnixDatagram>,
    #[cfg(unix)]
    cmd: &'static str,
}

/// Exits if this process is a `--<cmd>` client or a second instance.
#[cfg(unix)]
pub fn claim(app: &str, cmd: &'static str) -> Instance {
    use std::os::unix::net::UnixDatagram;
    let send = std::env::args().any(|a| a.strip_prefix("--") == Some(cmd));
    // No /tmp fallback: other users could hijack it.
    let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR") else {
        if send {
            eprintln!("--{cmd} needs XDG_RUNTIME_DIR");
            std::process::exit(1);
        }
        return Instance { sock: None, cmd };
    };
    let path = std::path::Path::new(&dir).join(format!("{app}.sock"));
    let msg = if send { cmd } else { "ping" };
    if UnixDatagram::unbound().and_then(|c| c.send_to(msg.as_bytes(), &path)).is_ok() {
        if !send {
            eprintln!("{app} is already running");
        }
        std::process::exit(0);
    }
    if send {
        eprintln!("{app} is not running");
        std::process::exit(1);
    }
    let _ = std::fs::remove_file(&path); // stale socket from a crash
    let sock = UnixDatagram::bind(&path).and_then(|s| s.set_nonblocking(true).map(|_| s));
    Instance { sock: sock.map_err(|e| eprintln!("IPC disabled: {e}")).ok(), cmd }
}

#[cfg(windows)]
pub fn claim(_app: &str, _cmd: &'static str) -> Instance {
    use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
    use windows_sys::Win32::System::Threading::CreateMutexW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONWARNING, MessageBoxW};
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    // SAFETY: plain Win32 calls with NUL-terminated strings; the handle is kept until exit.
    unsafe {
        CreateMutexW(std::ptr::null(), 0, wide("Local\\noise-cancellation-vbcable").as_ptr());
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let text = "noise-cancellation or radio-voice-changer is already running.\n\
                        Only one can use VB-CABLE at a time, so quit the other one first.";
            MessageBoxW(std::ptr::null_mut(), wide(text).as_ptr(), wide("Already running").as_ptr(), MB_ICONWARNING);
            std::process::exit(0);
        }
    }
    Instance {}
}

impl Instance {
    /// True once per `app --<cmd>` received since the last call (Unix only).
    pub fn cmd_received(&self) -> bool {
        #[cfg(unix)]
        if let Some(sock) = &self.sock {
            let mut buf = [0u8; 32];
            return matches!(sock.recv(&mut buf), Ok(n) if &buf[..n] == self.cmd.as_bytes());
        }
        false
    }
}
