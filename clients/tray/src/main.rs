// The Start menu opens this program: no console window with it.
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
fn main() {
    std::process::exit(lookpa_tray::app::main());
}

#[cfg(not(windows))]
fn main() {
    eprintln!("lookpa-tray runs on Windows only");
    std::process::exit(2);
}
