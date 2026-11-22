//! Embeds the app icon and version info into the Windows executable (Explorer, taskbar, Alt-Tab).
//! A missing resource compiler only costs the icon: the build still succeeds and says so.

fn main() {
    println!("cargo:rerun-if-changed=assets/brand/icon.ico");
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let mut res = winresource::WindowsResource::new();
    res.set_icon("assets/brand/icon.ico");
    res.set("ProductName", "Datrix");
    res.set("FileDescription", "Datrix: a database client");
    if let Err(e) = res.compile() {
        println!("cargo:warning=could not embed the app icon ({e}); is windres / rc.exe on PATH?");
    }
}
