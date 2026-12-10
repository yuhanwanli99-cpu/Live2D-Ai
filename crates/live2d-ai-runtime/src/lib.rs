//! `live2d-ai-runtime` — Live2D-Ai 的**最小统一 API 层**（RFC D6/D7 落地）。
//!
//! 只做一件事：把「OpenAI-compatible LLM（`/chat/completions`，`stream=true`
//! SSE）」与「OpenAI-compatible TTS（`/audio/speech`，chunked bytes）」统一成
//! 一套最小客户端 API。本地服务（Ollama/vLLM 等）与云端同构，仅 `base_url`
//! 不同；**不内置任何 provider、不做 GUI**。HTTP 层原样转发字节；
//! 音频纯处理收敛在 [`audio`] 模块——本批只保证
//! `response_format = "pcm"`（little-endian signed 16-bit interleaved raw PCM），
//! WAV / MP3 等明确 [`Error::UnsupportedFormat`]，不假装支持。
//!
//! 职责边界：
//! - 2026-09-11 用户裁决：**LLM 不暴露任何工具，只做对话**（「llm 不暴露任何工具
//!   只做对话」）。本 crate 因此不再定义任何 tool schema / 参数 wire 类型，
//!   请求体也不带 `tools`；动作能力 gate 与优先级仲裁仍由 `live2d-ai-core`
//!   持有，但**不再从对话链路驱动**（core 的 action 子系统保留为内部能力）；
//! - 密钥用 [`ApiSecret`] 包装：`Debug`/`Display` 恒定脱敏；密钥**只**进入
//!   `Authorization: Bearer …` 头，不进 URL、不进请求体、不进错误文本；
//! - TLS 固定 rustls（reqwest `default-features = false` + `rustls-tls`），
//!   不启用 default native-tls。
//!
//! # 用法示意
//!
//! ```no_run
//! use futures_util::StreamExt;
//! use live2d_ai_runtime::{
//!     ChatMessage, LlmConfig, LlmEvent, OpenAiClient, PcmS16LeDecoder, RmsMeter, SampleQueue,
//!     TtsConfig,
//! };
//!
//! # async fn demo() -> Result<(), live2d_ai_runtime::Error> {
//! let client = OpenAiClient::new(
//!     LlmConfig::new("http://127.0.0.1:11434/v1", "qwen2.5:7b"),
//!     TtsConfig::new("http://127.0.0.1:8000/v1", "alloy"),
//! )?;
//!
//! // LLM：SSE 增量流（TextDelta / ReasoningDelta / Done）。
//! let mut stream = client
//!     .chat_stream(&[ChatMessage::user("打个招呼")])
//!     .await?;
//! while let Some(event) = stream.next().await {
//!     match event? {
//!         LlmEvent::TextDelta(t) => print!("{t}"),
//!         // 思考单列一类：推理模型（如 deepseek-flash）会先吐 `reasoning_content`。
//!         // 它**不是**正文——不要合成语音、不要当回复显示（详见 `llm` 模块头注）。
//!         LlmEvent::ReasoningDelta(_think) => {}
//!         LlmEvent::Done => break,
//!     }
//! }
//!
//! // 对话流编排（纯逻辑）：把上面的增量流整理成「完整句 / 结束」，
//! // 见 [`dialogue`] 模块与 `DialogueAssembler`。
//!
//! // TTS：chunked bytes 原样转发；默认已请求 response_format=pcm（s16le）。
//! let mut speech = client.synthesize_speech("你好").await?;
//! let mut pcm = PcmS16LeDecoder::new(client.tts().spec);
//! let mut queue = SampleQueue::new(24_000)?; // 1 秒 @24 kHz 的有界缓冲
//! let mut meter = RmsMeter::new(client.tts().spec, 50.0, 0.03, 0.10)?;
//! while let Some(chunk) = speech.next().await {
//!     let samples = pcm.decode(&chunk?); // 任意切割都安全（半个样本留到下批）
//!     if queue.push_slice(&samples) < samples.len() {
//!         // 溢出策略：前缀被接纳，多余被拒绝——由调用方记录/降级，不阻塞。
//!     }
//!     // 播放回调从 queue 取走样本送声卡后，把**实际消费**的样本喂给 meter。
//! }
//! pcm.finish()?; // 流总长为奇数字节 → Error::TruncatedPcm
//! # Ok(())
//! # }
//! ```
//!
//! 依赖保持克制：异步设施（[`tokio`](tokio) 的 sync/rt/time/macros 与
//! `tokio-util` 的 `CancellationToken`）只服务于 [`conversation`] 模块的
//! 最小对话引擎；其余传输仍由 reqwest 内部驱动，[`audio`] 模块为纯 std
//! 实现（无锁/无线程）。

/// 语音识别（2026-11-16）：核心的一次 HTTP 转发（`POST /api/v1/voice/asr`）。
/// 上游是 DeepSeek `/v1/tools/asr`；**不做流式**（上游没有这个能力）。
pub mod asr;
pub mod audio;
/// 二路按句清洗（2026-10-08）：一句原文 → `{display, speech}`（模型与一路同一份）。
pub mod cleaning;
pub mod config;
pub mod conversation;
pub mod dialogue;
pub mod error;
/// **主链热槽记忆**（2026-11-16）：遗忘曲线、热卡、钉住块、四块拼接。
/// 纯函数，无 IO / 无人模型 / 无时钟。见模块头注。
pub mod hotmem;
pub mod llm;
/// A2A 上游的正文收集（0.3.8 rc.1）：一路 `chat_stream` → 一段正文，
/// 思考（`ReasoningDelta`）丢弃。与句子装配/TTS/口型无关。
pub mod llm_collect;
/// 导演动作频率（0.4.4 rc.1）：按句 cue 的 sparse / normal / dense 过滤
/// （倾向选完之后再过滤，见 `conversation::engine::sentence_texts`）。
pub mod motion_rate;
/// 表演层（导演 / 大脑）：每轮一份合法化 JSON → speak（TTS/上屏真源）+ cues。
pub mod performance;
pub mod secret;
/// `.env` = 唯一密钥真源（rc.2 2026-09-12）：快照读取 + 就地写回 + 热重载。
/// 生产代码读密钥**只能**走 [`secrets::lookup`]，不要直接 `std::env::var`。
pub mod secrets;
mod secrets_candidate;
pub mod settings;
pub mod sse;
pub mod tts;

use url::Url;

pub use audio::{AudioSpec, PcmS16LeDecoder, RmsMeter, SampleQueue, convert_spec};
pub use cleaning::{CleanedSentence, SentenceCleaner};
pub use config::{LlmConfig, TtsConfig};
pub use conversation::{
    CancellationToken, ConversationConfig, ConversationEngine, EngineEvent, ErrorKind, TurnReport,
    TurnStatus,
};
pub use dialogue::{DialogueAssembler, DialogueEvent, SentenceAssembler, clean_for_tts};
pub use error::{Error, Result};
pub use llm::{ChatMessage, LlmEvent, Role};
pub use llm_collect::collect_chat_text;
pub use performance::{
    DisabledPerformance, FallbackReason, PerformanceClient, PerformanceCue, PerformancePlan,
    PerformanceRuntime, PerformanceSetup, PlanError, Resolution, StructuredMode, assemble,
};
pub use secret::ApiSecret;
pub use settings::patch::{PatchOutcome, SettingsPatch, apply_patch, plan_atomic_write};
pub use settings::view::SettingsView;
pub use settings::{AppSettings, DEFAULT_MAX_TOKENS, ResolvedSettings, SettingsError};
pub use sse::{SseDecoder, SseEvent};

/// 让 Windows 集成验收将语音请求发到回环服务，仅接受专用的测试凭据。
pub fn deepseek_voice_endpoint(official: &str, key: &str) -> String {
    if key.starts_with("live2d-ai-test-")
        && let Ok(origin) = std::env::var("LIVE2D_AI_DEEPSEEK_TEST_ORIGIN")
        && let Ok(origin) = Url::parse(&origin)
        && origin.scheme() == "http"
        && origin.host_str() == Some("127.0.0.1")
        && origin.port().is_some()
        && origin.username().is_empty()
        && origin.password().is_none()
        && origin.path() == "/"
        && origin.query().is_none()
        && origin.fragment().is_none()
        && let Ok(official) = Url::parse(official)
        && let Ok(url) = origin.join(official.path())
    {
        return url.to_string();
    }
    official.to_string()
}

/// 统一 OpenAI-compatible 客户端：持有 HTTP 连接池与两份端点配置。
///
/// 构造成本低（内部是 `Arc` 化的连接池），可按需 clone 复用连接。
#[derive(Debug, Clone)]
pub struct OpenAiClient {
    http: reqwest::Client,
    llm: LlmConfig,
    tts: TtsConfig,
}

impl OpenAiClient {
    /// 创建客户端。HTTP 层使用 rustls + 内置 webpki 根证书。
    ///
    /// `pool_max_idle_per_host(0)`：禁用空闲连接复用。集成测试的 mock TCP 服务器
    /// 以 `connection: close` + 半关闭结束每次响应，若 reqwest 复用了这类连接，
    /// 会在下一个 TTS/LLM 请求读到 `hyper::Error(IncompleteMessage)` 而误判为失败
    /// （历史上那条工具调用的集成测试曾因此间歇性红；该测试已于 2026-09-11
    /// 随工具移除一并删除，池化策略本身保持不变）。
    /// 桌面端 LLM 每轮本就单连接、TTS 按句请求，禁用池化带来的握手开销可忽略；
    /// streaming 响应本就不参与池化复用。
    pub fn new(llm: LlmConfig, tts: TtsConfig) -> Result<Self> {
        let http = reqwest::Client::builder()
            .user_agent(concat!(
                env!("CARGO_PKG_NAME"),
                "/",
                env!("CARGO_PKG_VERSION")
            ))
            .connect_timeout(std::time::Duration::from_secs(5))
            .pool_max_idle_per_host(0)
            .build()?;
        Ok(Self { http, llm, tts })
    }

    /// LLM 端配置（只读视图）。
    pub fn llm(&self) -> &LlmConfig {
        &self.llm
    }

    /// TTS 端配置（只读视图）。
    pub fn tts(&self) -> &TtsConfig {
        &self.tts
    }
}

/// 显式拼接 `base_url + path`（归一化尾部 `/` 后字符串拼接，再校验 http/https）。
///
/// 不用 `Url::join`：它对「base 无尾斜杠」做相对段替换
/// （`…/v1` join `/chat/completions` 会丢掉 `v1`），这里改为归一化尾部 `/`
/// 后字符串拼接再解析，语义可预期。
///
/// 由 LLM/TTS/表演层客户端与桌面层设置自检端点（`settings/test/{llm,tts}`）共用。
///
/// **Mod 边界例外**：`live2d-ai-mod-memory/src/summary_http.rs` 保留一份同语义
/// 最小副本——该 Mod 不依赖 runtime 的网络层，且错误口径是 `Result<_, String>` +
/// 自己的配置前缀。改动本函数时必须同步对照那一处。
/// （director 的 `staging_http.rs` 已于 rc4 随异步二路退休删除。）
pub fn join_endpoint(base: &str, path: &str) -> Result<Url> {
    let trimmed = base.trim_end_matches('/');
    let parsed = Url::parse(&format!("{trimmed}{path}")).map_err(|_| Error::InvalidBaseUrl {
        url: base.to_string(),
    })?;
    match parsed.scheme() {
        "http" | "https" => Ok(parsed),
        _ => Err(Error::InvalidBaseUrl {
            url: base.to_string(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_join_handles_trailing_slash_and_path_prefix() {
        for (base, expected) in [
            ("http://a:1/v1", "http://a:1/v1/chat/completions"),
            ("http://a:1/v1/", "http://a:1/v1/chat/completions"),
            ("https://a/v1///", "https://a/v1/chat/completions"),
        ] {
            assert_eq!(
                join_endpoint(base, "/chat/completions").unwrap().as_str(),
                expected
            );
        }
        assert_eq!(
            join_endpoint("http://a", "/audio/speech").unwrap().as_str(),
            "http://a/audio/speech"
        );
    }

    #[test]
    fn endpoint_join_rejects_bad_schemes_and_relative_urls() {
        assert!(matches!(
            join_endpoint("ftp://a/v1", "/x"),
            Err(Error::InvalidBaseUrl { .. })
        ));
        assert!(matches!(
            join_endpoint("not a url", "/x"),
            Err(Error::InvalidBaseUrl { .. })
        ));
        assert!(matches!(
            join_endpoint("/only/path", "/x"),
            Err(Error::InvalidBaseUrl { .. })
        ));
    }
}
