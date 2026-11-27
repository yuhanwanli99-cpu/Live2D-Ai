//! 动作预设纯逻辑（从 l2d-wasm-demo 抽出，2026-11-27 M2）。
//!
//! 抽出理由：桌面渲染（live2d-ai-desktop 的 /ws/render）也要把
//! action_cue 落到同一套 preset 状态机；把它留在 wasm demo 里就只能复制一份。
//! 本 crate 不依赖 l2d / wgpu，原生 cargo test 可直接回归。
pub mod preset;
