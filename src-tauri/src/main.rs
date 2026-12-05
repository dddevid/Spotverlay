#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
fn main() {
    #[cfg(target_os = "linux")]
    {
        // On Wayland, xdg_shell does not support client-side window positioning
        // or always-on-top, and NVIDIA + Wayland EGL can crash WebKitGTK.
        // Prefer XWayland when DISPLAY is available unless overridden.
        if std::env::var_os("GDK_BACKEND").is_none() && std::env::var_os("DISPLAY").is_some() {
            std::env::set_var("GDK_BACKEND", "x11");
        }
        if std::env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_none() {
            std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
        }
    }
    spotverlay_lib::run();
}
