#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(any(windows, test))]
mod comments;
#[cfg(windows)]
mod player;
#[cfg(any(windows, test))]
mod timeline;

#[cfg(windows)]
fn main() {
    use windows::{
        Win32::UI::WindowsAndMessaging::*,
        core::{HSTRING, w},
    };
    if let Err(error) = player::run() {
        let message = HSTRING::from(format!(
            "プレーヤーを起動または描画できませんでした。\nWindows のメディア機能と表示環境をご確認ください。\n\nエラー 0x{:08X}",
            error.code().0,
        ));
        unsafe {
            MessageBoxW(None, &message, w!("Niconeon"), MB_ICONERROR | MB_OK);
        }
        std::process::exit(1);
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("niconeon-rs は Windows 11 x64 用です。");
    std::process::exit(1);
}
