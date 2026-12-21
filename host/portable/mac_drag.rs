use super::*;
use std::ffi::{c_char, CStr, OsStr};
use std::os::unix::ffi::OsStrExt;
extern "C" {
    fn dl_finder_directory(x: u16, y: u16) -> *mut c_char;
    fn dl_drag_generation() -> i64;
    fn dl_drag_items(generation: i64) -> *mut c_char;
}
unsafe fn copied(ptr: *mut c_char) -> Option<Vec<u8>> {
    if ptr.is_null() {
        return None;
    }
    let bytes = CStr::from_ptr(ptr).to_bytes().to_vec();
    libc::free(ptr.cast());
    Some(bytes)
}
pub fn destination([x, y]: [u16; 2]) -> Result<PathBuf> {
    let path = unsafe { copied(dl_finder_directory(x, y)) }.context("未识别 Finder 目录")?;
    let dir = PathBuf::from(OsStr::from_bytes(&path));
    ensure!(dir.is_absolute() && dir.is_dir(), "无效的 Finder 目录");
    Ok(dir)
}
#[derive(Default)]
pub struct Source {
    generation: Option<i64>,
    last: Option<Instant>,
}
impl Source {
    pub fn press(&mut self, down: bool) {
        self.generation = down.then(|| unsafe { dl_drag_generation() });
        self.last = None;
    }
    pub fn poll(&mut self, xy: [u16; 2]) -> Option<Vec<PathBuf>> {
        let generation = self.generation?;
        if xy.iter().all(|v| (1024..=64511).contains(v))
            || self
                .last
                .is_some_and(|t| t.elapsed() < Duration::from_millis(35))
        {
            return None;
        }
        self.last = Some(Instant::now());
        let data = unsafe { copied(dl_drag_items(generation)) }?;
        serde_json::from_slice(&data).ok()
    }
}
