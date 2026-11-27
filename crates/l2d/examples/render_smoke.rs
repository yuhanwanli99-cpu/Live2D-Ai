//! render_smoke — M2 桌面舞台 Step1：Windows 真机 headless wgpu 出帧烟测。
//!
//! 目的：回答「M2 桌面舞台（R1 宿主出帧 / R2 loopback 帧回退）的 GPU 前提是否成立」——
//! 真 Windows 上 headless wgpu 能否拿到可用 adapter、1280×720 / 1024×1024 每帧
//! update(FIXED_DT_60HZ)+render_frame 的耗时是否 ≤33ms。
//!
//! 用法（在仓库根执行；也可把默认模型拷到 exe 旁后直接跑）：
//!
//!     cargo run -p l2d --example render_smoke -- [model3] [outdir] [size] [frames]
//!
//! - model3：皮套清单（默认 assets/models/bai/runtime/bai.model3.json）
//! - outdir：PNG 输出目录（默认 m2-step1-out；不存在会创建）
//! - size：N 或 宽x高（默认 1280x720）
//! - frames：总帧数（默认 30）
//!
//! 输出：adapter 原文、逐帧 ms（总耗时/update 段/render 段）、min/p50/p95/max
//! （全部与稳态两套）、第 0/15/29 帧 PNG 与 alpha coverage；全透明则非零退出
//! （防止「跑绿了但没画出东西」）。

use std::path::PathBuf;
use std::time::Instant;

use l2d::asset::ModelPackage;
use l2d::model::LoadedModel;
use l2d::renderer::{FIXED_DT_60HZ, OffscreenRenderer};

/// 默认模型：仓库内 Bai 皮套（相对仓库根，不硬编码私有绝对路径）。
const DEFAULT_MODEL3: &str = "assets/models/bai/runtime/bai.model3.json";
/// 默认输出目录（相对 cwd）。
const DEFAULT_OUTDIR: &str = "m2-step1-out";
/// 默认画布尺寸：M2 桌面舞台的 720p 目标。
const DEFAULT_SIZE: (u32, u32) = (1280, 720);
/// 默认总帧数（30 帧 ≈ 0.5 秒 @60Hz）。
const DEFAULT_FRAMES: u32 = 30;
/// 需要落盘的帧序号（不足时自动取实际最后一帧）。
const SAVE_AT: [u32; 3] = [0, 15, 29];

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let model3_path = args
        .next()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(DEFAULT_MODEL3));
    let outdir = args
        .next()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(DEFAULT_OUTDIR));
    let (width, height) = args
        .next()
        .as_deref()
        .map(parse_size)
        .transpose()?
        .unwrap_or(DEFAULT_SIZE);
    let frames = args
        .next()
        .as_deref()
        .map(parse_frames)
        .transpose()?
        .unwrap_or(DEFAULT_FRAMES);

    println!("=== l2d render_smoke (M2 Step1) ===");
    println!("model3: {}", model3_path.display());
    println!("outdir: {}", outdir.display());
    println!("size: {width}x{height}");
    println!("frames: {frames}");

    // ---- 1) 统一加载路径：包 → 运行时句柄 + 兼容报告 ----
    let package = ModelPackage::load(&model3_path)?;
    let manifest = package.manifest();
    println!(
        "manifest: model3 v{}，moc3={}，纹理 {} 张，physics={}",
        manifest.version,
        manifest.moc3_file,
        manifest.texture_files.len(),
        manifest.physics_file.as_deref().unwrap_or("<无>"),
    );
    let loaded = LoadedModel::resolve(package)?;
    if let Some(version) = loaded.handle().moc_version() {
        println!("runtime moc3 version: {version}");
    }
    for note in loaded.report().notes() {
        println!("note: {note}");
    }
    for issue in loaded.report().issues() {
        println!("issue: {issue}");
    }

    // ---- 2) headless 离屏渲染：建 device / 装模型 ----
    std::fs::create_dir_all(&outdir)?;
    let mut renderer = OffscreenRenderer::new(width, height)?;
    // adapter 原文（含后端/驱动信息）：M2 判定 WARP 软光栅还是真 GPU 的唯一依据。
    println!("gpu adapter: {}", renderer.gpu_adapter());
    let load_started = Instant::now();
    renderer.load_model(&loaded)?;
    println!("load_model: {:.1}ms", ms(load_started.elapsed()));

    // ---- 3) 逐帧 update + render_frame，记录每帧耗时 ----
    let saved = save_indices(frames);
    let mut total_ms: Vec<f64> = Vec::with_capacity(frames as usize);
    let mut alpha_sum = 0.0f64;
    let mut alpha_saved: Vec<(u32, f64)> = Vec::new();
    for index in 0..frames {
        let t0 = Instant::now();
        renderer.update(FIXED_DT_60HZ)?;
        let update_ms = ms(t0.elapsed());
        let t1 = Instant::now();
        let frame = renderer.render_frame()?;
        let render_ms = ms(t1.elapsed());
        let total = ms(t0.elapsed());
        let alpha = frame.alpha_coverage();
        alpha_sum += alpha;
        total_ms.push(total);
        println!(
            "frame {index:02}: total={total:.3}ms update={update_ms:.3}ms render={render_ms:.3}ms alpha={alpha:.4}"
        );
        if saved.contains(&index) {
            let path = outdir.join(format!("frame-{index:03}.png"));
            frame.save_png(&path)?;
            alpha_saved.push((index, alpha));
            println!("  saved: {} (alpha coverage {:.4})", path.display(), alpha);
        }
    }

    // ---- 4) 统计与判定 ----
    let all = stats(&total_ms);
    println!(
        "STATS frames={frames} all: min={:.3}ms p50={:.3}ms p95={:.3}ms max={:.3}ms",
        all[0], all[1], all[2], all[3]
    );
    // 首帧含管线创建/着色器编译等一次性开销，单列稳态（跳过第 0 帧）。
    if total_ms.len() > 1 {
        let steady = stats(&total_ms[1..]);
        println!(
            "STATS frames={} steady(skip frame 0): min={:.3}ms p50={:.3}ms p95={:.3}ms max={:.3}ms",
            total_ms.len() - 1,
            steady[0],
            steady[1],
            steady[2],
            steady[3]
        );
        let under_33 = steady[2] <= 33.0;
        println!(
            "VERDICT 720p_p95_under_33ms={under_33} (p95={:.3}ms)",
            steady[2]
        );
    }
    for (index, alpha) in &alpha_saved {
        println!("COVERAGE frame {index:03}: {alpha:.4}");
    }
    println!(
        "ALPHA mean={:.6} min_saved={:.6}",
        alpha_sum / f64::from(frames),
        alpha_saved.iter().map(|(_, a)| *a).fold(1.0_f64, f64::min)
    );

    if alpha_saved.iter().all(|(_, a)| *a == 0.0) || alpha_sum == 0.0 {
        eprintln!("FAIL: 渲染结果全透明（没有画出任何内容）——不能当作 M2 GPU 前提成立");
        return Err("渲染结果全透明".into());
    }
    println!("RESULT: OK");
    Ok(())
}

/// 毫秒表示（统一三位小数打印）。
fn ms(duration: std::time::Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

/// 解析尺寸参数：N 或 宽x高（宽高必须 > 0）。
fn parse_size(spec: &str) -> Result<(u32, u32), String> {
    let invalid = || format!("非法尺寸 {spec}（应为 N 或 宽x高，例如 1024 / 1280x720）");
    let parse_u32 = |s: &str| s.trim().parse::<u32>().ok().filter(|n| *n > 0);
    match spec.split_once(['x', 'X']) {
        Some((w, h)) => match (parse_u32(w), parse_u32(h)) {
            (Some(w), Some(h)) => Ok((w, h)),
            _ => Err(invalid()),
        },
        None => {
            let n = parse_u32(spec).ok_or_else(invalid)?;
            Ok((n, n))
        }
    }
}

/// 解析帧数（必须 > 0）。
fn parse_frames(spec: &str) -> Result<u32, String> {
    spec.trim()
        .parse::<u32>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(|| format!("非法帧数 {spec}（必须为 > 0 的整数）"))
}

/// 实际要落盘的帧序号：SAVE_AT 与 [0, frames) 的交集，外加末帧。
fn save_indices(frames: u32) -> Vec<u32> {
    let mut out: Vec<u32> = SAVE_AT.iter().copied().filter(|i| *i < frames).collect();
    if out.is_empty() {
        out.push(0);
    }
    out.dedup();
    if frames > 1 && !out.contains(&(frames - 1)) {
        out.push(frames - 1);
    }
    out
}

/// min / p50 / p95 / max（nearest-rank；空切片返回全 0）。
fn stats(values: &[f64]) -> [f64; 4] {
    if values.is_empty() {
        return [0.0; 4];
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let pick = |percent: f64| -> f64 {
        let rank = (percent / 100.0 * sorted.len() as f64).ceil() as usize;
        sorted[rank.saturating_sub(1).min(sorted.len() - 1)]
    };
    [
        sorted[0],
        pick(50.0),
        pick(95.0),
        *sorted.last().unwrap_or(&0.0),
    ]
}
