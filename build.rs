//! Gives the Windows program its icon and version details, shown in Explorer, the taskbar
//! and the installer's uninstall entry.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=packaging/icons/stickier-notes.ico");
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("packaging/icons/stickier-notes.ico")
            .set("ProductName", "Stickier Notes")
            .set("FileDescription", "Stickier Notes")
            .set("LegalCopyright", "MIT License");
        res.compile()
            .expect("could not add the icon to the Windows program");
    }
}
