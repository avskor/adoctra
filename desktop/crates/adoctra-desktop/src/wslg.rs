//! WSLg can leave the Wayland decoration shadow at the old window size
//! after maximization. Let its X window manager handle the frame instead.

use std::env;
use std::os::unix::fs::FileTypeExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Command;

pub fn prefer_xwayland() {
    // Respect explicitly passed Wayland connections and remote X displays.
    if env::var_os("WAYLAND_SOCKET").is_some()
        || !matches!(env::var("DISPLAY").as_deref(), Ok(":0" | ":0.0"))
    {
        return;
    }
    let Some(display) = env::var_os("WAYLAND_DISPLAY") else {
        return;
    };
    let socket = Path::new(&env::var_os("XDG_RUNTIME_DIR").unwrap_or_default()).join(display);
    if !socket
        .canonicalize()
        .is_ok_and(|path| path == Path::new("/mnt/wslg/runtime-dir/wayland-0"))
        || !std::fs::metadata("/tmp/.X11-unix/X0").is_ok_and(|m| m.file_type().is_socket())
    {
        return;
    }

    // winit prefers Wayland when both displays are set. Re-exec once to
    // change only this process's environment without unsafe env mutation.
    let error = Command::new("/proc/self/exe")
        .args(env::args_os().skip(1))
        .env_remove("WAYLAND_DISPLAY")
        .exec();
    eprintln!("adoctra-desktop: could not switch to XWayland ({error}), using Wayland");
}
