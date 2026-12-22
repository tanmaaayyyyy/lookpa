#[cfg(windows)]
fn main() {
    std::process::exit(freefall_tray::app::main());
}

#[cfg(not(windows))]
fn main() {
    eprintln!("freefall-tray runs on Windows only");
    std::process::exit(2);
}
