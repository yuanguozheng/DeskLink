//! arm64 Objective-C ABI. Each message has a fixed (non-variadic) signature.
use std::ffi::{c_char, CStr, CString};
pub type Id = usize;
#[repr(C)]
#[derive(Default, Copy, Clone)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}
#[repr(C)]
#[derive(Default, Copy, Clone)]
pub struct Size {
    pub w: f64,
    pub h: f64,
}
#[repr(C)]
#[derive(Default, Copy, Clone)]
pub struct Rect {
    pub origin: Point,
    pub size: Size,
}
pub fn rect(w: f64, h: f64) -> Rect {
    Rect {
        origin: Point::default(),
        size: Size { w, h },
    }
}
#[link(name = "objc")]
extern "C" {
    pub fn objc_msgSend();
    fn objc_getClass(n: *const c_char) -> Id;
    fn sel_registerName(n: *const c_char) -> Id;
    pub fn sel_getName(s: Id) -> *const c_char;
    pub fn objc_allocateClassPair(base: Id, name: *const c_char, n: usize) -> Id;
    pub fn objc_registerClassPair(c: Id);
    pub fn class_addMethod(c: Id, s: Id, imp: *const (), types: *const c_char) -> bool;
}
#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    pub fn CFRelease(v: Id);
    pub fn CFRetain(v: Id) -> Id;
    pub static kCFBooleanTrue: Id;
}
pub fn class(s: &str) -> Id {
    unsafe { objc_getClass(CString::new(s).unwrap().as_ptr()) }
}
pub fn sel(s: &str) -> Id {
    unsafe { sel_registerName(CString::new(s).unwrap().as_ptr()) }
}
macro_rules! argty {
    ($a:expr) => {
        _
    };
}
macro_rules! invoke {($ret:ty,$o:expr,$s:expr $(,$a:expr)*)=>{{
 let func=unsafe{std::mem::transmute::<*const (),unsafe extern "C" fn(Id,Id,$(argty!($a)),*)->$ret>(objc_msgSend as *const ())};
 unsafe{func($o,sel($s),$($a),*)}
}}}
macro_rules! get {($($x:tt)*)=>{invoke!(Id,$($x)*)}}
macro_rules! say {($($x:tt)*)=>{invoke!((),$($x)*)}}
macro_rules! yes {($($x:tt)*)=>{invoke!(bool,$($x)*)}}
pub fn new(c: &str) -> Id {
    get!(class(c), "new")
}
pub fn alloc(c: &str) -> Id {
    get!(class(c), "alloc")
}
pub fn ns(s: &str) -> Id {
    get!(
        get!(
            alloc("NSString"),
            "initWithBytes:length:encoding:",
            s.as_ptr(),
            s.len(),
            4usize
        ),
        "autorelease"
    )
}
pub fn text(s: Id) -> String {
    let p = invoke!(*const c_char, s, "UTF8String");
    if p.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
    }
}
pub fn set(d: Id, k: Id, v: Id) {
    say!(d, "setObject:forKey:", v, k)
}
pub struct Pool(Id);
impl Pool {
    pub fn new() -> Self {
        Pool(new("NSAutoreleasePool"))
    }
}
impl Drop for Pool {
    fn drop(&mut self) {
        say!(self.0, "drain")
    }
}
#[derive(Default)]
pub struct Owned(pub Id);
impl Drop for Owned {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe { CFRelease(self.0) }
        }
    }
}
