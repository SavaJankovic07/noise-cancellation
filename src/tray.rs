//! Tray helpers shared by both apps.
use tray_icon::Icon;

/// A filled circle; the colour shows the state.
pub fn dot(rgb: [u8; 3]) -> Icon {
    const N: u32 = 32;
    let rgba = (0..N * N)
        .flat_map(|i| {
            let (x, y) = ((i % N) as f32 - 15.5, (i / N) as f32 - 15.5);
            [rgb[0], rgb[1], rgb[2], if x * x + y * y <= 196.0 { 255 } else { 0 }]
        })
        .collect();
    Icon::from_rgba(rgba, N, N).unwrap()
}

/// Win32 tray icons only work while someone pumps this thread's messages.
#[cfg(windows)]
pub fn pump_messages() {
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    // SAFETY: plain Win32 message loop on this thread; MSG is POD.
    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
