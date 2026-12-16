pub mod files;
#[cfg(target_os = "macos")]
#[path = "../client/mac/mod.rs"]
pub mod mac;
#[path = "../client/session.rs"]
pub mod session;
pub mod traffic;
pub mod video;
pub mod wire;
#[cfg(all(target_os = "macos", feature = "apple-static", not(test)))]
#[export_name = "main"]
pub extern "C" fn apple_main(_: i32, _: *const *const libc::c_char) -> i32 {
    session::entry()
}
