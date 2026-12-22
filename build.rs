// Embed assets/icon.ico as the exe icon (File Explorer, taskbar pin, Start menu).
fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/icon.ico");
        res.compile().expect("embedding the exe icon failed (needs the Windows SDK's rc.exe)");
    }
}
