fn main() {
    // The .exe's own icon (Explorer, pinned taskbar) and version info, from Cargo.toml.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=assets/icon.ico");
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/icon.ico").set("ProductName", "Radio Voice Changer").set("FileDescription", "Radio Voice Changer");
        res.compile().expect("embedding the Windows icon");
    }
}
