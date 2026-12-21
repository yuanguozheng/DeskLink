//! 首次登录走 OPAQUE。完整 Noise 握手摘要作为上下文，绑定本次连接的双方设备密钥。
use super::*;
use opaque_ke::{
    argon2::Argon2, CipherSuite, ClientLogin, ClientLoginFinishParameters, CredentialResponse,
    Ristretto255, TripleDh,
};
use rand::rngs::OsRng;
use zeroize::Zeroizing;

struct Suite;
impl CipherSuite for Suite {
    type OprfCs = Ristretto255;
    type KeyExchange = TripleDh<Ristretto255, sha2::Sha512>;
    type Ksf = Argon2<'static>;
}

#[derive(Serialize, Deserialize, PartialEq, Clone)]
pub(super) struct Record {
    setup: Vec<u8>,
    registration: Vec<u8>,
}

fn send(s: &mut Session, bytes: &[u8]) -> Result<()> {
    s.w.write_all(&(bytes.len() as u16).to_be_bytes())?;
    s.w.write_all(bytes)?;
    Ok(())
}
fn receive(s: &mut Session) -> Result<Vec<u8>> {
    let mut size = [0; 2];
    s.r.read_exact(&mut size)?;
    let n = u16::from_be_bytes(size) as usize;
    ensure!((1..=2048).contains(&n), "密码验证消息无效");
    let mut buf = vec![0; n];
    s.r.read_exact(&mut buf)?;
    Ok(buf)
}

pub(super) fn login(s: &mut Session, password: String) -> Result<()> {
    let password = Zeroizing::new(password);
    ensure!(!password.is_empty(), "已取消连接");
    let start = ClientLogin::<Suite>::start(&mut OsRng, password.as_bytes())?;
    send(s, &start.message.serialize())?;
    let response = receive(s).context("密码验证中断，请重新连接")?;
    if response == [0] {
        anyhow::bail!("尝试过于频繁，请稍后再试")
    }
    let result = start
        .state
        .finish(
            &mut OsRng,
            password.as_bytes(),
            CredentialResponse::deserialize(&response)?,
            ClientLoginFinishParameters {
                context: Some(&s.binding),
                ..Default::default()
            },
        )
        .map_err(|_| anyhow::anyhow!("共享密码错误或主机验证失败"))?;
    send(s, &result.message.serialize())
}

#[cfg(not(target_os = "android"))]
pub(crate) mod host {
    use super::*;
    use opaque_ke::{
        ClientRegistration, CredentialFinalization, CredentialRequest, ServerLogin,
        ServerLoginParameters, ServerRegistration, ServerSetup,
    };
    use std::{net::IpAddr, time::Instant};
    const ACCOUNT: &[u8] = b"desklink/desktop";
    pub(crate) fn configure(password: String) -> Result<()> {
        let p = path()?;
        let record = register(password)?;
        let _guard = transaction(&p)?;
        let mut d = Devices::load(&p)?;
        d.password = Some(record);
        d.save(&p, false)?;
        access::audit("password-set", "local", "local");
        Ok(())
    }
    pub(in crate::direct) fn register(password: String) -> Result<Record> {
        let password = Zeroizing::new(password);
        ensure!(
            password.trim().chars().count() >= 12 && password.len() <= 256,
            "共享密码至少 12 个字符，最多 256 字节"
        );
        let setup = ServerSetup::<Suite>::new(&mut OsRng);
        let start = ClientRegistration::<Suite>::start(&mut OsRng, password.as_bytes())?;
        let response = ServerRegistration::start(&setup, start.message, ACCOUNT)?;
        let finish = start.state.finish(
            &mut OsRng,
            password.as_bytes(),
            response.message,
            Default::default(),
        )?;
        Ok(Record {
            setup: setup.serialize().to_vec(),
            registration: ServerRegistration::<Suite>::finish(finish.message)
                .serialize()
                .to_vec(),
        })
    }
    #[cfg(any(feature = "linux-gui", windows, target_os = "macos"))]
    pub(crate) fn prepare(ask: impl FnOnce(&str) -> Option<String>) -> Result<bool> {
        let p = path()?;
        let exists = {
            let _guard = transaction(&p)?;
            Devices::load(&p)?.password.is_some()
        };
        if exists {
            return Ok(true);
        }
        let Some(value) = ask("首次共享 · 设置 DeskLink 共享密码（至少 12 个字符）")
        else {
            return Ok(false);
        };
        configure(value)?;
        Ok(true)
    }
    // 在返回密码挑战前限速，错误密码的客户端可能直接断开。已信任设备不经过此路径。
    fn admit(ip: IpAddr) -> bool {
        static RECENT: Mutex<Vec<(Instant, IpAddr)>> = Mutex::new(Vec::new());
        let mut recent = RECENT.lock().unwrap();
        recent.retain(|(at, _)| at.elapsed() < Duration::from_secs(60));
        if recent.len() >= 48 || recent.iter().filter(|(_, other)| *other == ip).count() >= 8 {
            return false;
        }
        recent.push((Instant::now(), ip));
        true
    }
    pub(in crate::direct) fn verify(s: &mut Session, record: &Record) -> Result<()> {
        let request = receive(s)?;
        if !admit(s.r.tcp.peer_addr()?.ip().to_canonical()) {
            send(s, &[0])?;
            anyhow::bail!("密码尝试过于频繁")
        }
        let setup = ServerSetup::<Suite>::deserialize(&record.setup)?;
        let reg = ServerRegistration::<Suite>::deserialize(&record.registration)?;
        let binding = s.binding.clone();
        let params = || ServerLoginParameters {
            context: Some(&binding),
            ..Default::default()
        };
        let start = ServerLogin::start(
            &mut OsRng,
            &setup,
            Some(reg),
            CredentialRequest::deserialize(&request)?,
            ACCOUNT,
            params(),
        )?;
        send(s, &start.message.serialize())?;
        let finish = receive(s)?;
        start
            .state
            .finish(CredentialFinalization::deserialize(&finish)?, params())?;
        Ok(())
    }
}

#[cfg(all(test, not(target_os = "android")))]
#[test]
fn password_validation() {
    for invalid in ["", " short ", "            ", &"x".repeat(257)] {
        assert!(host::register(invalid.to_owned()).is_err());
    }
}
