#[cfg(windows)]
fn main() {
    std::process::exit(lookpa_tray::app::main());
}

#[cfg(not(windows))]
fn main() {
    eprintln!("lookpa-tray runs on Windows only");
    std::process::exit(2);
}
