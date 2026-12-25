//! The icon and the name Windows shows for the program (Task Manager, taskbar).

const ICON: &str = "packaging/lookpa.ico";

fn main() {
    println!("cargo:rerun-if-changed={ICON}");
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var_os("CARGO_CFG_WINDOWS").is_none() {
        return;
    }
    winresource::WindowsResource::new()
        .set_icon(ICON)
        .set("ProductName", "LookPa")
        .set("FileDescription", "LookPa voice client")
        .compile()
        .expect("put the icon into the program");
}
