#[cfg(any(windows, test))]
#[path = "../host/login/console.rs"]
mod console;
#[cfg(not(target_os = "android"))]
pub(crate) mod agent;
#[cfg(target_os = "android")]
#[path = "../client/android/bridge.rs"]
mod android;
mod direct;
#[cfg(target_os = "linux")]
#[path = "../host/server/drop_target.rs"]
pub mod drop_target;
pub mod files;
#[cfg(any(win_d3d11, target_os = "macos", test))]
mod lan;
pub mod link;
mod parity;
#[cfg(all(target_os = "linux", feature = "linux-gui"))]
#[path = "../client/linux/mod.rs"]
mod linux;
#[cfg(target_os = "macos")]
#[path = "../client/mac/mod.rs"]
pub mod mac;
#[cfg(any(target_os = "macos", test))]
#[path = "../client/mac/menu.rs"]
mod mac_menu;
#[cfg(all(test, not(target_os = "macos")))]
#[path = "../client/mac/refresh.rs"]
mod mac_refresh;
pub mod offers;
#[cfg(any(windows, target_os = "macos", test))]
#[cfg_attr(all(test, target_os = "linux"), allow(dead_code))]
#[path = "../host/portable/mod.rs"]
pub mod portable;
#[cfg(any(target_os = "macos", test))]
#[path = "../client/mac/resume.rs"]
mod resume;
#[cfg(windows)]
#[path = "../host/login/service.rs"]
mod service;
#[path = "../client/session.rs"]
pub mod session;
pub mod traffic;
pub mod video;
#[cfg(windows)]
#[path = "../client/windows/mod.rs"]
pub mod windows;
#[cfg(all(test, not(windows)))]
#[path = "../client/windows/pointer.rs"]
mod win_pointer;
#[cfg(all(test, not(win_d3d11)))]
#[path = "../client/windows/timing.rs"]
mod win_timing;
#[cfg(any(test, target_os = "macos"))]
#[path = "../host/portable/clicks.rs"]
mod clicks;
pub mod wire;
#[cfg(all(target_os = "macos", feature = "apple-static", not(test)))]
#[export_name = "main"]
pub extern "C" fn apple_main(_: i32, _: *const *const libc::c_char) -> i32 {
    session::entry()
}
