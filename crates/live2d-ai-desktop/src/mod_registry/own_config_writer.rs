//! Own Config Writer 宿主服务（desk-pet 拆分 M1，2026-11-21）。
//!
//! # 它解决什么
//!
//! 原生桌宠的右键菜单 / 换肤界面要持久化 `mods.desk-pet.config` 的字段
//!（topmost / skin / …）。此前 `desk_pet/manifest.rs` 在 **UI 线程**直接读改写
//! 整份 `mods.json`——与 `ModRegistry::persist_manifest` 形成双写者：互相
//! 回滚对方的修改、丢未知键，且 UI 线程同步等 registry 锁。
//!
//! 本模块把这条路径收编为**宿主侧单写者**：
//!
//! - Mod 经 `ModServices.own_config`（mod-system 能力）提交**字段 patch**；
//! - patch 进**有界**队列（满 / 关闭 → `submit` 返回 `false`，不阻塞 UI 线程）；
//! - 唯一的后台 writer 线程消费队列：锁 registry →
//!   [`ModRegistry::reload_config`]（内含 `merge_mod_config` 按键合并 +
//!   原子写盘，保留其它 Mod / enabled / 未知键）→ 更新 per-Mod 状态
//!   （`confirmed_version` / `last_error`）；
//! - Mod 经 `status()` 区分「实时显示」与「最终确认」，失败可回退最近确认值。
//!
//! # 生命周期
//!
//! [`OwnConfigWriter::spawn`] 起线程：它先在一条**握手 channel** 上等宿主
//! [`OwnConfigWriter::attach`] 送来的 registry 句柄（HostChannels 必须先于
//! ModRegistry 构造，时序只能倒过来）；宿主句柄全部 drop（没 attach 就拆除）
//! 时握手通道关闭，writer 线程安静退出。拿到 registry 后按序消费 patch 队列；
//! 队列通道关闭（服务句柄全部 drop）时退出。
//!
//! 不实现显式 shutdown：进程退出时 registry 随之消亡；队列上限 64 条保证
//! 不积压无界内存。

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, SyncSender, sync_channel};
use std::sync::{Arc, Mutex};

use live2d_ai_mod_system::{ModOwnConfig, OwnConfigStatus};

use super::ModRegistry;

/// 提交队列容量（有界；「满」说明 UI 写入过快或 writer 卡死，宁可拒绝新
/// patch 也不无限积压）。
const QUEUE_CAPACITY: usize = 64;

/// 一份入队请求：`(mod_id, 提交序号, 字段 patch)`。
type PatchMsg = (&'static str, u64, serde_json::Value);

/// per-Mod 写回状态。
#[derive(Default)]
struct ModWriteState {
    pending: u32,
    /// M1R2：**提交序号分配器**（入队时在锁内自增；从 1 起，0 = 从未提交）。
    next_seq: u64,
    confirmed_version: u64,
    last_error: Option<String>,
}

/// 宿主侧 Own Config Writer 服务（单写者；经 [`super::HostChannels`] 注入）。
pub struct OwnConfigWriter {
    tx: SyncSender<PatchMsg>,
    registry_tx: Sender<Arc<Mutex<ModRegistry>>>,
    shared: Arc<Mutex<BTreeMap<&'static str, ModWriteState>>>,
    /// M1R2：writer 线程退出标志——宿主拆除（所有入队端 + registry 全部
    /// drop）后线程必须真的退出，本标志让生命周期闭合**可测**。
    exited: Arc<AtomicBool>,
}

impl OwnConfigWriter {
    /// 起后台 writer 线程并返回服务句柄。
    ///
    /// registry 句柄稍后经 [`Self::attach`] 注入：HostChannels（含本服务）
    /// 必须先于 ModRegistry 构造，而 registry 句柄要到装配后才存在。
    pub fn spawn() -> Arc<Self> {
        let (tx, rx) = sync_channel(QUEUE_CAPACITY);
        let (registry_tx, registry_rx) = std::sync::mpsc::channel();
        let shared = Arc::new(Mutex::new(BTreeMap::new()));
        let exited = Arc::new(AtomicBool::new(false));
        let shared_for_thread = Arc::clone(&shared);
        let exited_for_thread = Arc::clone(&exited);
        std::thread::Builder::new()
            .name("mod-own-config-writer".to_string())
            .spawn(move || {
                writer_loop(registry_rx, rx, shared_for_thread);
                exited_for_thread.store(true, Ordering::Release);
            })
            .expect("spawn mod-own-config-writer");
        Arc::new(Self {
            tx,
            registry_tx,
            shared,
            exited,
        })
    }

    /// writer 线程是否已退出（见 [`Self::spawn`] 的生命周期说明）。
    pub fn has_exited(&self) -> bool {
        self.exited.load(Ordering::Acquire)
    }

    /// 退出标志的独立句柄——**不持任何入队端**：宿主拆除（drop 本服务的
    /// 所有 Arc）后仍可观测线程是否真的退出（生命周期闭合的测试口径）。
    #[cfg(test)]
    pub fn exit_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.exited)
    }

    /// 绑定 ModRegistry（ModRegistry 装配完成后调用一次）。
    ///
    /// 重复 attach 的第二条消息会留在握手 channel 里无人消费（无害）；本服务
    /// 的唯一装配点在 `cli_entry`，不存在第二次。
    pub fn attach(&self, registry: Arc<Mutex<ModRegistry>>) {
        if self.has_exited() {
            tracing::warn!(target: "mod", "own_config attach 失败：writer 线程已退出");
            return;
        }
        if self.registry_tx.send(registry).is_err() {
            tracing::warn!(target: "mod", "own_config attach 失败：writer 线程已退出");
        }
    }

    /// Mod 侧能力句柄（绑定 `mod_id`；`make_services` 用）。
    ///
    /// **M1R：不捕获 `Arc<Self>`**——能力闭包只拿 `tx` / `shared` 的 clone，
    /// 避免「writer Arc → ModOwnConfig 闭包 → writer Arc」的生命周期环
    ///（宿主拆除后环会让 writer 线程的入队端永远活着）。
    pub fn for_mod(self: &Arc<Self>, mod_id: &'static str) -> ModOwnConfig {
        let tx = self.tx.clone();
        let shared = Arc::clone(&self.shared);
        let status_shared = Arc::clone(&self.shared);
        ModOwnConfig::new(
            mod_id,
            move |id, patch| submit_via(&tx, &shared, id, patch),
            move |id| status_via(&status_shared, id),
        )
    }
}

/// [`OwnConfigWriter::for_mod`] 的提交内核（自由函数：闭包不持 writer Arc）。
///
/// M1R2：入队时在**同一把锁内**分配 per-Mod 提交序号（`next_seq` 自增），
/// 与队列 FIFO 顺序一致——返回值从 `bool` 升级为**分配到的序号**
///（`None` = 被拒，未分配序号）。`confirmed_version` 因此是**提交序号**
/// 而非成功次数：Mod 用相等判定（`confirmed == 我拿到的 seq`）确认落盘，
/// 跳号 = 有失败提交。
fn submit_via(
    tx: &SyncSender<PatchMsg>,
    shared: &Arc<Mutex<BTreeMap<&'static str, ModWriteState>>>,
    mod_id: &'static str,
    patch: serde_json::Value,
) -> Option<u64> {
    let mut shared = shared.lock().unwrap_or_else(|e| e.into_inner());
    let st = shared.entry(mod_id).or_default();
    let seq = st.next_seq.wrapping_add(1);
    if tx.try_send((mod_id, seq, patch)).is_err() {
        // 队列满/关闭：**不消耗序号**——被拒的提交没有进入任何队列，
        // 若消耗序号会让后续成功提交「凭空跳号」，误导成有失败落盘。
        tracing::warn!(target: "mod", mod_id, "own_config 队列满或已关闭：patch 被拒绝");
        return None;
    }
    st.next_seq = seq;
    st.pending += 1;
    Some(seq)
}

/// [`OwnConfigWriter::for_mod`] 的状态内核（自由函数：闭包不持 writer Arc）。
fn status_via(
    shared: &Arc<Mutex<BTreeMap<&'static str, ModWriteState>>>,
    mod_id: &'static str,
) -> OwnConfigStatus {
    let shared = shared.lock().unwrap_or_else(|e| e.into_inner());
    shared
        .get(mod_id)
        .map(|st| OwnConfigStatus {
            pending: st.pending,
            confirmed_version: st.confirmed_version,
            last_error: st.last_error.clone(),
        })
        .unwrap_or_default()
}

/// writer 线程主循环：先等 registry（握手 channel 关闭 = 宿主没 attach 就
/// 拆除，安静退出），再按序消费 patch 队列。
fn writer_loop(
    registry_rx: Receiver<Arc<Mutex<ModRegistry>>>,
    rx: Receiver<PatchMsg>,
    shared: Arc<Mutex<BTreeMap<&'static str, ModWriteState>>>,
) {
    let registry = match registry_rx.recv() {
        Ok(r) => r,
        Err(_) => return,
    };
    while let Ok((mod_id, seq, patch)) = rx.recv() {
        // registry 锁只在**本线程**拿（UI 线程只入队）；中毒也继续用
        //（`reload_config` 只做内存合并 + 写盘，无不变量可破坏）。
        //
        // M1R：**两条路径**——
        // - id 在注册表：`reload_config`（entries 合并 + 原子写盘 + 内存提交）；
        // - id 不在注册表（desk-pet 在裸核心不在工厂表）：`apply_raw_config_patch`
        //   （直接合并进 mods.json 的 `mods.<id>.config`，同一条原子写盘路径）。
        //   两者的 mods.json 写入都在 registry 锁内 → 与 HTTP 路径互斥，
        //   宿主单写者纪律不被旁路。
        let result = match registry.lock() {
            Ok(mut guard) => apply_patch_by_registration(&mut guard, mod_id, patch),
            Err(poisoned) => apply_patch_by_registration(&mut poisoned.into_inner(), mod_id, patch),
        };
        let mut shared = shared.lock().unwrap_or_else(|e| e.into_inner());
        let st = shared.entry(mod_id).or_default();
        st.pending = st.pending.saturating_sub(1);
        match result {
            Ok(()) => {
                // M1R2：确认的是**本次提交的序号**（见 `submit_via`），
                // 不是成功次数——跳号即失败痕迹。
                st.confirmed_version = seq;
                st.last_error = None;
            }
            Err(err) => {
                tracing::warn!(target: "mod", mod_id, error = %err, "own_config 持久化失败");
                st.last_error = Some(err);
            }
        }
    }
}

/// 按「id 是否在注册表」分流到对应的写盘内核。
fn apply_patch_by_registration(
    registry: &mut ModRegistry,
    mod_id: &'static str,
    patch: serde_json::Value,
) -> Result<(), String> {
    if registry.contains(mod_id) {
        registry
            .reload_config(mod_id, patch)
            .map_err(|e| e.to_string())
    } else {
        registry
            .apply_raw_config_patch(mod_id, &patch)
            .map_err(|e| e.to_string())
    }
}

/// 进程级全局安装点（M1R）：`cli_entry` 装配 OwnConfigWriter 后安装；
/// 旧 `desk_pet/manifest.rs` 的保存路径经 [`submit_global`] 走同一条
/// 单写者，不再直写 mods.json。
///
/// M1R2：从 `OnceLock` 改为**可替换 / 可卸载**的 `Mutex<Option<…>>`——
/// OnceLock 永久持强引用会掐死生命周期闭环（入队端永不 drop → writer
/// 线程永不退出）。生产进程同生共死无需卸载；测试用它证明拆除路径闭合。
static GLOBAL_WRITER: Mutex<Option<Arc<OwnConfigWriter>>> = Mutex::new(None);

/// 安装全局单写者（生产装配一次；重复安装替换旧实例并告警）。
pub(crate) fn install_global(writer: Arc<OwnConfigWriter>) {
    let mut guard = GLOBAL_WRITER.lock().unwrap_or_else(|e| e.into_inner());
    if guard.is_some() {
        tracing::warn!(target: "mod", "OwnConfigWriter 全局实例被重复安装（替换旧实例）");
    }
    *guard = Some(writer);
}

/// 卸载全局单写者（测试拆除路径专用；生产不调用）。
#[cfg(test)]
pub(crate) fn uninstall_global() {
    *GLOBAL_WRITER.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// [`submit_global`] 的三分态结果。
///
/// 区分「writer 未安装」与「队列满/关闭」是 M1R2 的关键语义修复：前者是
/// 单测 / 非 web 上下文的合法状态（调用方可回退直写）；后者是**必须报错
/// 的故障**——回退到非原子直写等于重新引入双写者（UI 线程读改写整份
/// mods.json，与后台 writer 互相回滚）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GlobalSubmit {
    /// 全局 writer 未安装（单测 / 非 web 上下文）：调用方可自选回退。
    NotInstalled,
    /// 已入队（不等于已落盘，结果经 `status()` 异步观测）。
    Queued,
    /// 队列满或 writer 已关闭：**禁止回退直写**，必须按错误上报。
    Rejected,
}

/// 经全局单写者提交一份字段 patch（三分态见 [`GlobalSubmit`]）。
pub(crate) fn submit_global(mod_id: &'static str, patch: serde_json::Value) -> GlobalSubmit {
    let writer = GLOBAL_WRITER
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let Some(writer) = writer else {
        return GlobalSubmit::NotInstalled;
    };
    let tx = writer.tx.clone();
    let shared = Arc::clone(&writer.shared);
    if submit_via(&tx, &shared, mod_id, patch).is_some() {
        GlobalSubmit::Queued
    } else {
        GlobalSubmit::Rejected
    }
}

#[cfg(test)]
#[path = "own_config_writer_tests.rs"]
mod tests;
