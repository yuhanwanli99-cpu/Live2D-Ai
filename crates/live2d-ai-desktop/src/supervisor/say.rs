//! `say` 提交路径（M1R 拆出：supervisor.rs 的 ≤500 行棘轮）。
//!
//! 三个公开入口 + 一个共用提交点：
//! - [`SupervisorHandle::say`]：无会话参数，用活动会话；
//! - [`SupervisorHandle::say_scoped`] / [`say_scoped_with_history`]：显式会话
//!   （`POST /api/v1/chat`），并推进活动会话游标；
//! - [`SupervisorHandle::submit_say`]：**真实受理（M1R）**——空 / 纯空白直接
//!   拒绝（假受理会让 UI 显示空轮次，ASR 转写为空时尤其骗人；测试见
//!   `tests_loop::say_rejects_empty_and_whitespace_text`），拒绝**不推进**活动
//!   会话游标（失败的输入不该改变宿主状态）。

use live2d_ai_runtime::ChatMessage;

use super::SupervisorHandle;

impl SupervisorHandle {
    /// 提交聊天输入（容量 1：至多一条 pending Say）。满则返回 `false`，
    /// 由调用方提示「忙碌」，绝不阻塞 stdin。
    ///
    /// **会话归属**：用宿主记录的**当前活动会话**（由 `say_scoped` 或
    /// `set_active_session` 设置）。裸 HTTP / external-input / voice-input
    /// 走这条——它们的语义是「接在当前这段对话上」，正是活动会话。
    pub fn say(&self, text: impl Into<String>) -> bool {
        self.submit_say(text.into(), self.session_scopes.active(), Vec::new())
    }

    /// 提交聊天输入并**显式指定会话**（`POST /api/v1/chat` 的 `session_id`）。
    ///
    /// 同时把宿主的活动会话游标推到该 id（`None` 也显式推——「这次没带会话」
    /// 是一个事实，不该悄悄沿用上一个）。
    /// 生产 HTTP 入口已改用带 `history` 的 [Self::say_scoped_with_history]；
    /// 本方法是不带历史的语义入口（测试 / 将来其它只带会话的调用点）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn say_scoped(&self, text: impl Into<String>, session: Option<String>) -> bool {
        self.say_scoped_with_history(text, session, Vec::new())
    }

    /// 与 [Self::say_scoped] 相同，另带**客户端本地会话历史**（协议 `history`）。
    ///
    /// 为什么另开一个入口而不是改 [Self::say_scoped] 的签名：后者是几十个既有
    /// 调用点（stdin / 测试 / Mod 注入）的关键路径，`Vec::new()` 让它们逐字不变；
    /// `history` 只影响本轮请求体，容量 1 的 Say 通道与忙碌语义都没动。
    pub fn say_scoped_with_history(
        &self,
        text: impl Into<String>,
        session: Option<String>,
        history: Vec<ChatMessage>,
    ) -> bool {
        let text = text.into();
        if Self::is_blank(&text) {
            return false; // 先拒绝再动游标：失败输入不改变宿主活动会话
        }
        let normalized = session.and_then(|s| live2d_ai_mod_system::sanitize_session_id(&s));
        self.session_scopes.set_active(normalized.as_deref());
        self.submit_say(text, normalized, history)
    }

    /// 共用提交点：非空文本单次 `try_send`（容量 1，忙碌即 `false`，绝不阻塞）。
    fn submit_say(&self, text: String, session: Option<String>, history: Vec<ChatMessage>) -> bool {
        if Self::is_blank(&text) {
            return false;
        }
        self.say_tx
            .try_send(super::SayRequest {
                stop_generation: self.stop_generation.load(std::sync::atomic::Ordering::Acquire),
                text,
                session,
                history,
            })
            .is_ok()
    }

    fn is_blank(text: &str) -> bool {
        text.trim().is_empty()
    }
}
