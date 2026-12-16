#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(any(windows, test))]
mod comments;
#[cfg(not(windows))]
fn main() {
    eprintln!("niconeon-rs は Windows 11 x64 用です。");
    std::process::exit(1);
}

#[cfg(windows)]
fn main() {}
