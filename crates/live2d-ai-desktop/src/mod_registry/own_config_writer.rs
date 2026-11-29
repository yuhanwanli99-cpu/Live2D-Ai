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
//! - patch 进**有界**队列（满 / 关闭 / 单在飞被拒 → `submit` 返回 `None`，不阻塞 UI 线程）；
//! - 唯一的后台 writer 线程消费队列：锁 registry →
//!   [`ModRegistry::reload_config`]（内含 `merge_mod_config` 按键合并 +
//!   原子写盘，保留其它 Mod / enabled / 未知键）→ 更新 per-Mod 状态
//!   （`confirmed_version` / `last_error`）；
//! - Mod 经 `status()` 区分「实时显示」与「最终确认」，失败可回退最近确认值。
//!
//! # 生命周期（M1R3：Weak，无持有环）
//!
//! 生产持有关系（必须无环）：
//!
//! ```text
//! ModRegistry ──强──▶ HostChannels ──强──▶ Arc<OwnConfigWriter>
//! writer 线程 ──弱──▶ ModRegistry（每笔 patch 短暂 upgrade）
//! ```
//!
//! 旧实现 writer 线程持 `Arc<ModRegistry>`、registry（经 HostChannels）
//! 持 writer——环。宿主拆除 registry 时环让双方都活着，writer 线程的
//! 入队端永不关闭、线程永不退出。现在 writer 只持 [`Weak`]：registry
//! drop → HostChannels → writer Arc → 0 → for_mod 闭包里的 tx 全部
//! 关闭 → 队列通道关闭 → writer 线程退出。全局安装点同样只持
//! [`Weak`]（生产里 writer 由 registry 强持有存活，全局槽仅是入口）。

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, SyncSender, sync_channel};
use std::sync::{Arc, Mutex, Weak};

use live2d_ai_mod_system::{ModOwnConfig, OwnConfigLedger, OwnConfigSettlement, OwnConfigStatus};

use super::ModRegistry;

/// 提交队列容量（有界；「满」说明 UI 写入过快或 writer 卡死，宁可拒绝新
/// patch 也不无限积压）。M1R3 单在飞后，容量实际由「在册 Mod 数」决定
///（每个 Mod 至多一笔在飞）。
const QUEUE_CAPACITY: usize = 64;

/// 一份入队请求：`(mod_id, 提交序号, 字段 patch)`。
///
/// S6（2026-11-29）起 mod id 是 `String` 而不是 `&'static str`：协议 2 的
/// Mod id 来自扫描到的清单（运行期才知道），不能要求它被泄漏成 'static。
/// 既有 `for_mod(&'static str)` 入口不变，内部统一转成 `String` 键。
type PatchMsg = (String, u64, serde_json::Value);

/// registry 句柄经握手通道的传输形态：**Weak**（M1R3）——writer 线程不得
/// 强持 registry，否则 registry ⇄ writer 成环，宿主拆除后线程永不退出。
type RegistryHandle = Weak<Mutex<ModRegistry>>;

/// 终态保留窗：每个 Mod 保留最近 K 笔已落定提交的终态（M1R4 迟读判定）。
const SETTLEMENT_RETENTION: usize = 16;

/// per-Mod 写回状态。
#[derive(Default)]
struct ModWriteState {
    pending: u32,
    /// M1R2：**提交序号分配器**（入队时在锁内自增；从 1 起，0 = 从未提交）。
    next_seq: u64,
    confirmed_version: u64,
    last_error: Option<String>,
    /// M1R4：最近 K 笔已落定提交的终态（旧 → 新），迟读判定依据。
    settlements: std::collections::VecDeque<OwnConfigSettlement>,
    /// M1R4：已落定（成功或失败）的最高提交序号。
    settled_upto: u64,
}

/// 宿主侧 Own Config Writer 服务（单写者；经 [`super::HostChannels`] 注入）。
pub struct OwnConfigWriter {
    tx: SyncSender<PatchMsg>,
    registry_tx: Sender<RegistryHandle>,
    shared: Arc<Mutex<BTreeMap<String, ModWriteState>>>,
    /// M1R2：writer 线程退出标志——宿主拆除（所有入队端 + registry 全部
    /// drop）后线程必须真的退出，本标志让生命周期闭合**可测**。
    exited: Arc<AtomicBool>,
}

impl OwnConfigWriter {
    /// 起后台 writer 线程并返回服务句柄。
    ///
    /// registry 句柄稍后经 [`Self::attach`] 注入（**Weak**，见模块头注的
    /// 无环持有关系）：HostChannels（含本服务）必须先于 ModRegistry 构造，
    /// 而 registry 句柄要到装配后才存在。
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
    /// 内部降级为 [`Weak`]（模块头注的无环关系）。**调用方必须保留自己的
    /// registry 强引用**（生产：`ServerContext::mod_registry` 长期持有；
    /// 调用点用 `Arc::clone` 传入）——把最后一个强引用 move 进来会让
    /// registry 立刻析构、writer 每笔落盘都报「宿主已回收」。
    /// 重复 attach 的第二条消息会留在握手 channel 里无人消费（无害）；
    /// 本服务的唯一装配点在 `cli_entry`，不存在第二次。
    pub fn attach(&self, registry: Arc<Mutex<ModRegistry>>) {
        if self.has_exited() {
            tracing::warn!(target: "mod", "own_config attach 失败：writer 线程已退出");
            return;
        }
        if self.registry_tx.send(Arc::downgrade(&registry)).is_err() {
            tracing::warn!(target: "mod", "own_config attach 失败：writer 线程已退出");
        }
    }

    /// 动态 id 的提交入口（协议 2 运行时用；id 来自 manifest，不是编译期常量）。
    ///
    /// 语义与 `for_mod(...).submit(patch)` **完全一致**：同一条队列、同一份
    /// per-id 状态、同一个单在飞合同、同一套序号。区别只有 id 生命周期——
    /// 本模块不要求 'static，因为协议 2 的 Mod 是扫描出来的。
    pub fn submit_runtime(&self, mod_id: &str, patch: serde_json::Value) -> Option<u64> {
        submit_via(&self.tx, &self.shared, mod_id, patch)
    }

    /// 动态 id 的写回状态（同 `for_mod(...).status()`）。
    pub fn status_runtime(&self, mod_id: &str) -> OwnConfigStatus {
        status_via(&self.shared, mod_id)
    }

    /// 动态 id 的逐笔终态账本（同 `for_mod(...).ledger()`）。
    pub fn ledger_runtime(&self, mod_id: &str) -> OwnConfigLedger {
        ledger_via(&self.shared, mod_id)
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
        let ledger_shared = Arc::clone(&self.shared);
        // M1R4R：`status()` 保持 M1R3 的三字段布局；逐笔终态走**追加式**
        // `ledger()`（不新增 pub 字段 → 不构成破改、不升 MOD_API_VERSION）。
        ModOwnConfig::new_with_ledger(
            mod_id,
            move |id, patch| submit_via(&tx, &shared, id, patch),
            move |id| status_via(&status_shared, id),
            move |id| ledger_via(&ledger_shared, id),
        )
    }
}

/// [`OwnConfigWriter::for_mod`] 的提交内核（自由函数：闭包不持 writer Arc）。
///
/// **M1R3 单在飞**：`pending > 0`（该 Mod 已有一笔未决）时直接拒绝
///（`None`，不分配序号）。逐笔判定一律走 `OwnConfigLedger::outcome(seq)`
///（M1R4R 追加式 API）；`confirmed_version` 只表示「最近一次成功」。
fn submit_via(
    tx: &SyncSender<PatchMsg>,
    shared: &Arc<Mutex<BTreeMap<String, ModWriteState>>>,
    mod_id: &str,
    patch: serde_json::Value,
) -> Option<u64> {
    let mut shared = shared.lock().unwrap_or_else(|e| e.into_inner());
    let st = shared.entry(mod_id.to_string()).or_default();
    if st.pending > 0 {
        tracing::warn!(target: "mod", mod_id, pending = st.pending,
            "own_config 单在飞：上一笔尚未落定，本次提交被拒（UI 应合并或等待）");
        return None;
    }
    let seq = st.next_seq.wrapping_add(1);
    if tx.try_send((mod_id.to_string(), seq, patch)).is_err() {
        // 队列满/关闭：**不消耗序号**——被拒的提交没有进入任何队列；
        // 序号只在真正入队时分配（`submit` 返回的 None 即「未受理」）。
        tracing::warn!(target: "mod", mod_id, "own_config 队列满或已关闭：patch 被拒绝");
        return None;
    }
    st.next_seq = seq;
    st.pending = 1;
    Some(seq)
}

/// [`OwnConfigWriter::for_mod`] 的状态内核（自由函数：闭包不持 writer Arc）。
fn status_via(
    shared: &Arc<Mutex<BTreeMap<String, ModWriteState>>>,
    mod_id: &str,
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

/// [`OwnConfigWriter::for_mod`] 的逐笔终态账本内核（M1R4R；与 `status_via`
/// 同源、同一次锁内读，二者不会互相矛盾）。
fn ledger_via(
    shared: &Arc<Mutex<BTreeMap<String, ModWriteState>>>,
    mod_id: &str,
) -> OwnConfigLedger {
    let shared = shared.lock().unwrap_or_else(|e| e.into_inner());
    shared
        .get(mod_id)
        .map(|st| OwnConfigLedger {
            pending: st.pending,
            settled_upto: st.settled_upto,
            recent: st.settlements.iter().cloned().collect(),
        })
        .unwrap_or_default()
}

/// writer 线程主循环：先等 registry（握手 channel 关闭 = 宿主没 attach 就
/// 拆除，安静退出），再按序消费 patch 队列。
///
/// registry 是 **Weak**（M1R3）：宿主拆除 registry 后 upgrade 失败——此时
/// 在册的入队端（registry 里的 for_mod 闭包）已死，队列通道即将关闭，本笔
/// 记为失败后循环自然终止。
fn writer_loop(
    registry_rx: Receiver<RegistryHandle>,
    rx: Receiver<PatchMsg>,
    shared: Arc<Mutex<BTreeMap<String, ModWriteState>>>,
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
        let result = match registry.upgrade() {
            Some(reg) => match reg.lock() {
                Ok(mut guard) => apply_patch_by_registration(&mut guard, &mod_id, patch),
                Err(poisoned) => {
                    apply_patch_by_registration(&mut poisoned.into_inner(), &mod_id, patch)
                }
            },
            None => Err("宿主 registry 已回收，无法落盘".to_string()),
        };
        let mut shared = shared.lock().unwrap_or_else(|e| e.into_inner());
        let st = shared.entry(mod_id.clone()).or_default();
        st.pending = st.pending.saturating_sub(1);
        // M1R4：每笔落定都进**终态保留窗**（旧 → 新，超窗丢最旧）——
        // 跨提交迟读的可判定依据：单在飞下「#1 失败 → #2 成功」会把
        // confirmed_version 推到 2，仅凭 confirmed/last_error 无法回答
        // 「seq 1 成功了吗」；保留窗让消费方按 seq 查到自己的终态。
        st.settled_upto = seq;
        st.settlements.push_back(OwnConfigSettlement {
            seq,
            error: result.as_ref().err().cloned(),
        });
        while st.settlements.len() > SETTLEMENT_RETENTION {
            st.settlements.pop_front();
        }
        match result {
            Ok(()) => {
                // `confirmed_version` = **最近一次成功**的提交序号（不是成功
                // 次数，也不是逐笔判定依据；逐笔看账本）。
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
    mod_id: &str,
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
/// M1R3：槽里持 **Weak**——生产里 writer 由 registry（经 HostChannels）
/// 强持有存活，全局槽只是「desk_pet 菜单路径」的入口，不得反向把 writer
/// 钉死（强持会让 writer 线程活到进程退出，破坏拆除语义）。registry 拆除
/// 后 upgrade 失败 → [`GlobalSubmit::NotInstalled`]（此时整个宿主都在拆，
/// 直写回退不会与后台 writer 并发）。
static GLOBAL_WRITER: Mutex<Option<Weak<OwnConfigWriter>>> = Mutex::new(None);

/// 安装全局单写者（生产装配一次；重复安装替换旧实例并告警）。
pub(crate) fn install_global(writer: Arc<OwnConfigWriter>) {
    let mut guard = GLOBAL_WRITER.lock().unwrap_or_else(|e| e.into_inner());
    if guard.is_some() {
        tracing::warn!(target: "mod", "OwnConfigWriter 全局实例被重复安装（替换旧实例）");
    }
    *guard = Some(Arc::downgrade(&writer));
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
///
/// **S6（2026-11-25）起只有测试用**：它原本唯一的两个生产调用方是
/// `desk_pet/manifest.rs` 的 `save_config` / `save_skin`（宿主为桌宠保存
/// 配置）。桌宠搬进 Mod 后走通用能力 `ModOwnConfig`，这里就没人调了。
/// 语义仍有价值（单写者的回归覆盖），故保留定义、门禁到测试。
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GlobalSubmit {
    /// 全局 writer 未安装（单测 / 非 web 上下文 / 宿主已拆除）：调用方可
    /// 自选回退。
    NotInstalled,
    /// 已入队（不等于已落盘，结果经 `status()` 异步观测）。
    Queued,
    /// 队列满或 writer 已关闭（含单在飞拒绝）：**禁止回退直写**，必须按
    /// 错误上报。
    Rejected,
}

/// 经全局单写者提交一份字段 patch（三分态见 [`GlobalSubmit`]）。
///
/// **S6 起只有测试用**（见 [`GlobalSubmit`] 的说明）。
#[cfg(test)]
pub(crate) fn submit_global(mod_id: &'static str, patch: serde_json::Value) -> GlobalSubmit {
    let writer = GLOBAL_WRITER
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(Weak::upgrade);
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
#[path = "own_config_writer_tests_late_read.rs"]
mod late_read_tests;
#[cfg(test)]
#[path = "own_config_writer_tests_lifecycle.rs"]
mod lifecycle_tests;
#[cfg(test)]
#[path = "own_config_writer_tests.rs"]
mod tests;
