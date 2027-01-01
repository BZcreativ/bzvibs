// A window of its own, not a console with a window beside it.
#![windows_subsystem = "windows"]

mod probe;

/// Without a console, an error that keeps the window from opening has
/// nowhere else to show.
#[cfg(windows)]
fn show_error(line: &str) {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn MessageBoxW(owner: isize, text: *const u16, title: *const u16, kind: u32) -> i32;
    }
    const ICON_ERROR: u32 = 0x10;
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (text, title) = (wide(line), wide("bzvibs"));
    unsafe { MessageBoxW(0, text.as_ptr(), title.as_ptr(), ICON_ERROR) };
}

/// Write to the terminal this was started from, if there is one: the probes
/// and the log lines still belong there.
#[cfg(windows)]
fn join_parent_console() {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn AttachConsole(process: u32) -> i32;
    }
    const PARENT: u32 = u32::MAX;
    unsafe { AttachConsole(PARENT) };
}

fn main() {
    #[cfg(windows)]
    join_parent_console();

    // A console-launched, manifest-less process is told the display is 96
    // DPI on this 168-DPI multi-monitor machine, so the window surface and
    // the layout disagree by the real scale factor and the UI clips. Claim
    // DPI awareness before the window system initializes.
    #[cfg(windows)]
    unsafe {
        #[link(name = "user32")]
        unsafe extern "system" {
            fn SetProcessDPIAware() -> i32;
        }
        SetProcessDPIAware();
    }

    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("probe") => probe::run(&args[1..]),
        _ => {
            if let Err(e) = rt_ui::run() {
                eprintln!("ui error: {e}");
                #[cfg(windows)]
                show_error(&format!("bzvibs could not open its window.\n\n{e}"));
                std::process::exit(1);
            }
        }
    }
}
