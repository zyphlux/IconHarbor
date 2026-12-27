#![cfg_attr(not(test), windows_subsystem = "windows")]

mod app;
mod child;
mod display;
mod engine;
mod i18n;
mod profiles;
mod release;
mod shell;
mod startup;
mod update;
mod util;

fn main() {
    unsafe {
        let _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(
            windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        );
    }
    let _ = std::fs::create_dir_all(util::root());
    let args: Vec<String> = std::env::args().skip(1).collect();
    if !args.is_empty() {
        std::process::exit(engine::run(&args));
    }
    app::run();
}
