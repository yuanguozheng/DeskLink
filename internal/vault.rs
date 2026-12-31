// 仅在设备授权、连接、管理时访问。系统密钥不可用时不生成明文替代文件。
use super::*;
const MAGIC: &[u8] = b"DLVAULT1";

#[cfg(any(not(windows), test))]
pub(crate) static MASTER: std::sync::OnceLock<Key> = std::sync::OnceLock::new();

#[cfg(any(not(windows), test))]
fn crypt(data: &[u8], seal: bool) -> Result<Vec<u8>> {
    use aes_gcm::{
        aead::{Aead, Payload},
        Aes256Gcm, KeyInit, Nonce,
    };
    if MASTER.get().is_none() {
        #[cfg(test)]
        let _ = MASTER.set(random()?);
        #[cfg(all(not(test), any(target_os = "linux", target_os = "macos")))]
        let _ = MASTER.set(system_key(seal)?);
    }
    let key = MASTER.get().context("无法使用系统密钥库")?;
    let cipher = Aes256Gcm::new(key.into());
    if seal {
        let nonce = random::<12>()?;
        let body = cipher
            .encrypt(
                Nonce::from_slice(&nonce),
                Payload {
                    msg: data,
                    aad: MAGIC,
                },
            )
            .map_err(|_| anyhow::anyhow!("授权加密失败"))?;
        Ok([&nonce[..], &body].concat())
    } else {
        ensure!(data.len() >= 28, "设备数据不完整");
        cipher
            .decrypt(
                Nonce::from_slice(&data[..12]),
                Payload {
                    msg: &data[12..],
                    aad: MAGIC,
                },
            )
            .map_err(|_| anyhow::anyhow!("设备数据验证失败，请核对系统密钥库"))
    }
}
pub(super) fn encode(d: &Devices) -> Result<Vec<u8>> {
    Ok([MAGIC, &crypt(&serde_json::to_vec(d)?, true)?].concat())
}
pub(super) fn decode(data: &[u8]) -> Result<Devices> {
    let encrypted = data.strip_prefix(MAGIC).context("无效设备库")?;
    Ok(serde_json::from_slice(&crypt(encrypted, false)?)?)
}

#[cfg(all(windows, not(test)))]
fn crypt(data: &[u8], seal: bool) -> Result<Vec<u8>> {
    // 服务注册设备后仍需保持机器作用域，避免后续管理员无法管理授权快照。
    protect(data, seal, crate::service::active())
}
#[cfg(all(windows, not(test)))]
pub(super) fn protect(data: &[u8], seal: bool, machine: bool) -> Result<Vec<u8>> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::{Foundation::LocalFree, Security::Cryptography::*};
    let src = CRYPT_INTEGER_BLOB {
        cbData: data.len().try_into()?,
        pbData: data.as_ptr().cast_mut(),
    };
    let mut out = CRYPT_INTEGER_BLOB::default();
    unsafe {
        let ok = if seal {
            CryptProtectData(
                &src,
                null(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN
                    | if machine {
                        CRYPTPROTECT_LOCAL_MACHINE
                    } else {
                        0
                    },
                &mut out,
            )
        } else {
            CryptUnprotectData(
                &src,
                null_mut(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error()).context("Windows DPAPI 不可用");
        }
        let buf = std::slice::from_raw_parts_mut(out.pbData, out.cbData as usize);
        let copy = buf.to_vec();
        buf.fill(0);
        LocalFree(out.pbData.cast());
        Ok(copy)
    }
}

#[cfg(all(target_os = "macos", not(test)))]
fn system_key(create: bool) -> Result<Key> {
    use std::{
        ffi::c_void,
        ptr::{null, null_mut},
    };
    type Ptr = *mut c_void;
    #[link(name = "Security", kind = "framework")]
    extern "C" {
        fn SecKeychainFindGenericPassword(
            chain: Ptr,
            sl: u32,
            service: *const u8,
            al: u32,
            account: *const u8,
            len: *mut u32,
            out: *mut Ptr,
            item: *mut Ptr,
        ) -> i32;
        fn SecKeychainAddGenericPassword(
            chain: Ptr,
            sl: u32,
            service: *const u8,
            al: u32,
            account: *const u8,
            len: u32,
            data: *const u8,
            item: *mut Ptr,
        ) -> i32;
        fn SecKeychainItemFreeContent(attr: *const c_void, data: Ptr) -> i32;
    }
    let service = b"org.desklink.vault.v1";
    let user = b"DeskLink";
    let (mut n, mut p) = (0, null_mut());
    unsafe {
        let status = SecKeychainFindGenericPassword(
            null_mut(),
            service.len() as _,
            service.as_ptr(),
            user.len() as _,
            user.as_ptr(),
            &mut n,
            &mut p,
            null_mut(),
        );
        if status == 0 {
            let mut k = [0; 32];
            if n == 32 && !p.is_null() {
                std::ptr::copy_nonoverlapping(p.cast(), k.as_mut_ptr(), 32);
            }
            SecKeychainItemFreeContent(null(), p);
            ensure!(n == 32 && !p.is_null(), "钥匙串数据无效");
            return Ok(k);
        }
        ensure!(create && status == -25300, "无法读取登录钥匙串 ({status})");
        let key = random()?;
        let status = SecKeychainAddGenericPassword(
            null_mut(),
            service.len() as _,
            service.as_ptr(),
            user.len() as _,
            user.as_ptr(),
            32,
            key.as_ptr(),
            null_mut(),
        );
        ensure!(status == 0, "无法保存至钥匙串 ({status})");
        Ok(key)
    }
}

#[cfg(all(target_os = "linux", not(test)))]
fn system_key(create: bool) -> Result<Key> {
    use std::{
        ffi::{c_char, c_void, CStr, CString},
        ptr::null_mut,
    };
    type Ptr = *mut c_void;
    #[link(name = "libsecret-1.so.0", kind = "dylib", modifiers = "+verbatim")]
    extern "C" {
        fn secret_schema_new(name: *const c_char, flags: i32, ...) -> Ptr;
        fn secret_schema_unref(schema: Ptr);
        fn secret_password_lookup_sync(
            schema: Ptr,
            cancel: Ptr,
            error: *mut Ptr,
            ...
        ) -> *mut c_char;
        fn secret_password_store_sync(
            schema: Ptr,
            collection: *const c_char,
            label: *const c_char,
            password: *const c_char,
            cancel: Ptr,
            error: *mut Ptr,
            ...
        ) -> i32;
        fn secret_password_free(p: *mut c_char);
    }
    #[link(name = "libglib-2.0.so.0", kind = "dylib", modifiers = "+verbatim")]
    extern "C" {
        fn g_error_free(err: Ptr);
    }
    struct Schema(Ptr);
    impl Drop for Schema {
        fn drop(&mut self) {
            unsafe { secret_schema_unref(self.0) }
        }
    }
    let field = c"account".as_ptr();
    let user = c"DeskLink".as_ptr();
    let end = std::ptr::null::<c_char>();
    unsafe {
        let s = Schema(secret_schema_new(
            c"org.desklink.Vault".as_ptr(),
            0,
            field,
            0i32,
            end,
        ));
        let mut err = null_mut();
        let p = secret_password_lookup_sync(s.0, null_mut(), &mut err, field, user, end);
        if !err.is_null() {
            g_error_free(err);
            anyhow::bail!("请在图形用户会话解锁 Secret Service 密钥环")
        }
        if !p.is_null() {
            let data = CStr::from_ptr(p).to_bytes().to_owned();
            secret_password_free(p);
            ensure!(data.len() == 64, "密钥环数据无效");
            let mut k = [0; 32];
            for (out, two) in k.iter_mut().zip(data.chunks_exact(2)) {
                *out = u8::from_str_radix(std::str::from_utf8(two)?, 16)?;
            }
            return Ok(k);
        }
        ensure!(create, "未找到原设备的 Secret Service 密钥");
        let key = random::<32>()?;
        let text = CString::new(key.iter().map(|v| format!("{v:02x}")).collect::<String>())?;
        let ok = secret_password_store_sync(
            s.0,
            end,
            c"DeskLink".as_ptr(),
            text.as_ptr(),
            null_mut(),
            &mut err,
            field,
            user,
            end,
        );
        if !err.is_null() {
            g_error_free(err);
        }
        ensure!(ok != 0, "写入 Secret Service 失败，请解锁默认密钥环");
        Ok(key)
    }
}
