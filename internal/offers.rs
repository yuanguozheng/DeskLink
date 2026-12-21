//! The remote peer gets opaque, single-use indices, never host paths.
use crate::{
    files::{transferable, valid},
    wire::{random, Cmd},
};
use anyhow::{ensure, Context, Result};
use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{atomic::AtomicBool, Arc, Mutex},
    time::{Duration, Instant},
};
#[derive(Clone, Default)]
pub struct Offers {
    items: Arc<Mutex<VecDeque<Offer>>>,
    pub enabled: Arc<AtomicBool>,
}
struct Offer {
    id: u64,
    at: Instant,
    files: Vec<Option<PathBuf>>,
}
impl Offers {
    pub fn insert(&self, paths: Vec<PathBuf>) -> Result<u64> {
        anyhow::ensure!((1..=256).contains(&paths.len()), "拖放数量无效");
        let id = u64::from_be_bytes(random()?);
        let mut list = self.items.lock().unwrap();
        if list.len() >= 8 {
            list.pop_front();
        }
        list.push_back(Offer {
            id,
            at: Instant::now(),
            files: paths.into_iter().map(Some).collect(),
        });
        Ok(id)
    }
    // 客户端只提交随机批次号和序号，不能指定主机路径。
    pub fn take(&self, id: u64, index: usize) -> Result<PathBuf> {
        let mut list = self.items.lock().unwrap();
        let offer = list
            .iter_mut()
            .find(|v| v.id == id && v.at.elapsed() < Duration::from_secs(300))
            .ok_or_else(|| anyhow::anyhow!("拖拽已过期"))?;
        let path = offer
            .files
            .get_mut(index)
            .and_then(Option::take)
            .ok_or_else(|| anyhow::anyhow!("无效的拖拽条目"))?;
        offer.at = Instant::now();
        Ok(path)
    }
}

impl Offers {
    pub fn offer(&self, paths: Vec<PathBuf>) -> Result<Cmd> {
        ensure!((1..=256).contains(&paths.len()), "一次最多拖放 256 项");
        let mut names = Vec::with_capacity(paths.len());
        for p in &paths {
            let n = p
                .file_name()
                .and_then(|n| n.to_str())
                .context("无法读取文件名")?;
            ensure!(p.is_absolute() && valid(n), "无效的拖放项目");
            let mut name = n.to_owned();
            if transferable(p)? {
                name.push('/');
            }
            names.push(name);
        }
        Ok(Cmd::Drag(self.insert(paths)?, names))
    }
}
