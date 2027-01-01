//! Puts the logo and the version details into the Windows executable, where
//! Explorer, the taskbar and the task manager read them.

fn main() {
    println!("cargo:rerun-if-changed=../../assets/bzvibs.ico");
    #[cfg(windows)]
    winresource::WindowsResource::new()
        .set_icon("../../assets/bzvibs.ico")
        .set("ProductName", "bzvibs")
        .set("FileDescription", "bzvibs")
        .compile()
        .expect("the executable's icon");
}
