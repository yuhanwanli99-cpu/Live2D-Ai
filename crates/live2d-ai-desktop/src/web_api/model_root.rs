//! **唯一模型根**（2026-09-12，rc.2 裁决）。
//!
//! 前端舞台（`/render` iframe）按 `/models/<id>/...` 取模型，服务端把它解析成
//! `<cwd>/assets/models/<id>/...`；模型库的 import / registry **必须**写同一个根，
//! 否则会出现「导入成功、界面也显示已激活，但皮套不换」——iframe 永远拉 cwd，
//! 被导入的模型却在别的地方。
//!
//! # 这里以前有两个根
//!
//! | 用途 | rc.2 之前 | 现在 |
//! |---|---|---|
//! | 静态 `/models/*`（`wasm_assets.rs`） | `<cwd>/assets/models/` | **同一个**（本模块） |
//! | registry / import（`models_routes`） | XDG `~/.local/share/live2d-ai/models/` | **同一个**（本模块） |
//!
//! XDG 那条路径已删除（该目录在本机从未存在，无需迁移）。**不得再引入第二个根**：
//! 两个根的表现是「激活了但没换皮」，而这不是报错，是最难查的一类缺陷。
//!
//! # 为什么是 cwd 相对
//!
//! 与静态服务用的是**同一个解析口径**，因此「进程 cwd 变了」会让两边一起失效，
//! 而不是让两边不一致（不一致才是真正难查的）。点火脚本 `scripts/ignite.sh`
//! 已把 cwd 固定在仓库根，`LIVE2D_AI_FLUTTER_WEB_DIR` 也由它锚定成绝对路径。
//!
//! 2026-10-22（0.4.0 rc.1）：打包布局把 `assets/models` 放在 **exe 旁边**，
//! 候选序列 = cwd → exe 目录 → 往上找仓库根。exe 在 WSL 网络路径上时该层被
//! 跳过（`crate::host_layout`）。
//!
//! 该目录被 `.gitignore` 排除（`assets/models/*`，仅 `README.md` / `.gitkeep`
//! 例外）：**仓库不分发模型二进制**，registry 也是可重建的运行时数据。

use std::path::PathBuf;

/// 渲染面自带默认模型的 URL（`/models/` 前缀，可直接 `GET`）。
///
/// **必须与 `l2d-wasm-demo` 的 `DEFAULT_MODEL_URL` 一致**——stage 首帧加载的就是
/// 这个地址，所以「没激活过任何模型」时状态栏报它是**如实**而非猜测。
/// 该常量在 `crates/l2d-wasm-demo/src/main.rs`（wasm bin，桌面侧不能依赖它，
/// 故此处重述；改一处必须改两处）。
pub(crate) const BUILTIN_MODEL_URL: &str = "/models/bai/runtime/bai.model3.json";

/// 内置模型相对**模型根**的 `*.model3.json` 路径（`bai/runtime/bai.model3.json`）。
///
/// 与 [`BUILTIN_MODEL_URL`] 是同一份事实的两种表达：URL 给前端 / 渲染面，
/// 相对路径给 registry / 文件存在性检查。**不得**各写一份字面量。
pub(crate) fn builtin_model3_rel_path() -> &'static str {
    BUILTIN_MODEL_URL
        .strip_prefix("/models/")
        .unwrap_or(BUILTIN_MODEL_URL)
}

/// 把 registry 里相对模型根的路径转成舞台 URL。
pub(crate) fn model_url_for_rel(rel: &str) -> String {
    format!("/models/{rel}")
}

/// 在**唯一模型根**内解析 registry 给出的 `*.model3.json` 相对路径。
///
/// 原生渲染流（`/ws/render`）用它，不再走「cwd + 固定 bai 路径」：
/// - 必须是相对路径，拒绝绝对路径、`..`、反斜杠（盘符 / UNC 也在此拒绝）；
/// - 目标必须是 `.model3.json` 文件且存在；
/// - 规范化后必须仍在 `root` 内（防 symlink / junction 指到根外）。
///
/// 错误是可读字符串：调用方原样放进 `error.message`，排障时要能一眼区分
/// 「没有模型」「文件被删」「路径越界」。
pub(crate) fn resolve_model3_in_root(root: &std::path::Path, rel: &str) -> Result<PathBuf, String> {
    use std::path::Component;

    if rel.is_empty() {
        return Err("模型路径为空".to_string());
    }
    if rel.contains('\\') {
        return Err(format!("模型路径含反斜杠：{rel}"));
    }
    let rel_path = std::path::Path::new(rel);
    if rel_path.is_absolute() {
        return Err(format!("模型路径必须是相对路径：{rel}"));
    }
    if rel_path
        .components()
        .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err(format!("模型路径含 . / .. 等非普通段：{rel}"));
    }
    if !rel.ends_with(".model3.json") {
        return Err(format!("模型路径不是 .model3.json：{rel}"));
    }

    let root_canon = root
        .canonicalize()
        .map_err(|err| format!("模型根不可用（{}）：{err}", root.display()))?;
    let path = root.join(rel_path);
    if !path.is_file() {
        return Err(format!("模型文件不存在：{}", path.display()));
    }
    let canonical = path
        .canonicalize()
        .map_err(|err| format!("模型文件无法规范化（{}）：{err}", path.display()))?;
    if !canonical.starts_with(&root_canon) {
        return Err(format!("模型路径越出模型根：{rel}"));
    }
    Ok(canonical)
}

/// 仓库内模型根：`<cwd>/assets/models`；cwd 不在仓库根时**向上找**仓库根。
///
/// 静态服务与 registry / import 都只能用它，见模块头注。
///
/// 两级解析的理由与 `flutter_app` 的构建目录同一条：`/app/` 曾经因为「cwd 不对
/// → 503」而整片打不开，模型根同样会因 cwd 不对而「模型库是空的 / model_url 404」。
/// 常态是第一级命中（`scripts/ignite.sh` 把 cwd 固定在仓库根）；第二级是为
/// 「从 `crates/` 下启动」准备的，判定条件与 `flutter_app::repo_root` 同一口径
/// （同时含 `Cargo.toml` 与 `assets/`，避免在 `crates/*/Cargo.toml` 就停下）。
pub(crate) fn model_root() -> PathBuf {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let direct = cwd.join("assets").join("models");
    if direct.is_dir() {
        return direct;
    }
    // 0.4.0 rc.1：打包布局把 assets/models 放在 exe 旁边（cwd 不对时靠这层）。
    if let Ok(exe) = std::env::current_exe()
        && let Some(packaged) = crate::host_layout::packaged_models_dir(&exe)
        && packaged.is_dir()
    {
        return packaged;
    }
    for d in cwd.ancestors() {
        if d.join("Cargo.toml").is_file() && d.join("assets/models").is_dir() {
            return d.join("assets/models");
        }
    }
    direct
}

/// registry 文件路径：模型根**内部**的 `model_registry.json`。
///
/// 放在模型根内部而不是另找一个数据目录：两者是同一件事（「这个根里有哪些模型」），
/// 分开只会重新制造出两个根。该文件被 `.gitignore` 覆盖，属运行时数据。
pub(crate) fn registry_path() -> PathBuf {
    model_root().join("model_registry.json")
}

/// 模型目录快照（desk-pet 拆分 M1，2026-11-21）：`ModModelCatalog` 能力的读源。
///
/// 扫描语义与原生桌宠换肤菜单（`desk_pet::skin::installed`）**同一张表**：
/// 模型根下**一层模型目录**（再往下一层 runtime）里各取一个 `*.model3.json`，
/// 相对路径用 `/` 分隔、去重、排序；内建模型即使不在目录里也保证有一项可回退。
/// 迁移完成后（P2/P3）桌宠 Mod 将直接消费本能力，主仓的 `skin::installed`
/// 随专用实现一起删除——**不得**各留一份会漂移的扫描。
pub(crate) fn catalog() -> live2d_ai_mod_system::ModelCatalog {
    let root = model_root();
    let builtin = builtin_model3_rel_path().to_string();
    live2d_ai_mod_system::ModelCatalog {
        root: root.clone(),
        builtin_rel_path: builtin.clone(),
        entries: scan_installed_model3(&root, &builtin),
    }
}

/// 模型根扫描（`catalog` 的内核，纯函数便于单测）。
///
/// 每个一级目录取**最靠前**（排序后第一个）的 model3.json；根读不动 / 一个
/// 模型都没有时返回空表（换肤 UI 如实显示「没有可选项」，不报错、不 panic）。
fn scan_installed_model3(
    root: &std::path::Path,
    builtin: &str,
) -> Vec<live2d_ai_mod_system::ModelCatalogEntry> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut out: Vec<(String, String)> = Vec::new();
    for dir in entries.flatten() {
        let path = dir.path();
        if !path.is_dir() {
            continue;
        }
        let mut found: Vec<String> = Vec::new();
        collect_model3(&path, root, 2, &mut found);
        found.sort();
        if let Some(rel) = found.into_iter().next() {
            out.push((display_name(&rel), rel));
        }
    }
    out.sort_by(|a, b| a.1.cmp(&b.1));
    // 出厂皮套兜底：不在目录里（例如只挂了 registry）也要有一项可回退。
    if !out.iter().any(|(_, rel)| *rel == builtin) && root.join(builtin).is_file() {
        out.push((display_name(builtin), builtin.to_string()));
        out.sort_by(|a, b| a.1.cmp(&b.1));
    }
    out.into_iter()
        .map(|(name, rel_path)| live2d_ai_mod_system::ModelCatalogEntry { name, rel_path })
        .collect()
}

/// 递归收集 `*.model3.json`（`depth` 层封顶，路径转 `/` 分隔的相对路径）。
fn collect_model3(dir: &std::path::Path, root: &std::path::Path, depth: u8, out: &mut Vec<String>) {
    if depth == 0 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_model3(&path, root, depth - 1, out);
            continue;
        }
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if !name.ends_with(".model3.json") {
            continue;
        }
        if let Ok(rel) = path.strip_prefix(root)
            && let Some(text) = rel.to_str()
        {
            out.push(text.replace('\\', "/"));
        }
    }
}

/// 模型 id（一级目录名），给目录条目当显示名。
fn display_name(rel: &str) -> String {
    std::path::Path::new(rel)
        .components()
        .next()
        .and_then(|c| c.as_os_str().to_str())
        .map(str::to_string)
        .unwrap_or_else(|| {
            std::path::Path::new(rel)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("模型")
                .to_string()
        })
}

/// 把 `BUILTIN_MODEL_URL` 的 id 段取出来（`/models/bai/runtime/...` → `bai`）。
///
/// 失败（常量被写成别的形状）= 空串：宁可状态栏空着，也不要报一个猜出来的 id。
pub(crate) fn builtin_model_id() -> &'static str {
    BUILTIN_MODEL_URL
        .strip_prefix("/models/")
        .and_then(|rest| rest.split('/').next())
        .unwrap_or("")
}

/// 默认模型在磁盘上的 `*.model3.json` 绝对路径（仅测试使用；运行期
/// 一律用 `assets_root.join(builtin_model3_rel_path())`，避免第二个根）。
#[cfg(test)]
pub(crate) fn builtin_model3_path() -> PathBuf {
    let rel = BUILTIN_MODEL_URL
        .strip_prefix("/models/")
        .unwrap_or(BUILTIN_MODEL_URL);
    model_root().join(rel)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_root_is_the_single_root() {
        let root = model_root();
        assert!(
            root.ends_with("assets/models"),
            "模型根应以 assets/models 结尾：{}",
            root.display()
        );
        // registry 必须在模型根内部——两个根正是这次裁决要消灭的东西。
        assert!(
            registry_path().starts_with(&root),
            "registry 必须住在模型根内部：{}",
            registry_path().display()
        );
    }

    /// 从 crate 目录启动时也要落到仓库根（`cargo test` 的 cwd 就是 crate 目录）。
    #[test]
    fn model_root_walks_up_to_the_repo_root() {
        let root = model_root();
        assert!(
            root.join("bai/runtime/bai.model3.json").is_file() || !root.join("bai").is_dir(),
            "向上找到的根应含内置模型的 model3.json：{}",
            root.display()
        );
        assert!(
            root.parent().is_some_and(|p| p.ends_with("assets")),
            "模型根的父目录应是 assets：{}",
            root.display()
        );
    }

    /// 状态栏在两处必须报同一个 id：URL 常量与从 URL 推出的 id。
    #[test]
    fn builtin_id_matches_the_url() {
        assert_eq!(builtin_model_id(), "bai");
        assert!(BUILTIN_MODEL_URL.starts_with("/models/"));
        assert!(BUILTIN_MODEL_URL.ends_with(".model3.json"));
        assert!(builtin_model3_path().ends_with("bai/runtime/bai.model3.json"));
    }

    /// M1：`catalog` 的快照必须带唯一根 + 内建兜底，条目路径用 `/` 分隔。
    #[test]
    fn catalog_reports_root_builtin_and_slash_paths() {
        let c = catalog();
        assert!(c.root.ends_with("assets/models"), "根 = 唯一模型根");
        assert_eq!(c.builtin_rel_path, "bai/runtime/bai.model3.json");
        for e in &c.entries {
            assert!(!e.rel_path.contains('\\'), "相对路径必须是 `/` 分隔");
            assert!(e.rel_path.ends_with(".model3.json"));
            assert!(!e.name.is_empty());
        }
        // 仓库内置 bai 存在时必须出现在目录里（换肤的出厂兜底）。
        if c.root.join(&c.builtin_rel_path).is_file() {
            assert!(
                c.entries.iter().any(|e| e.rel_path == c.builtin_rel_path),
                "内建模型必须出现在目录里"
            );
        }
    }

    /// M1：扫描内核与目录形态（每个一级目录一个条目、排序、去重）。
    #[test]
    fn scan_kernel_picks_one_model3_per_top_dir() {
        let dir = std::env::temp_dir().join(format!(
            "model-catalog-scan-{}-{:x}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(dir.join("modelA/runtime")).unwrap();
        std::fs::create_dir_all(dir.join("modelA/extra")).unwrap();
        std::fs::create_dir_all(dir.join("zeta")).unwrap();
        std::fs::write(dir.join("modelA/runtime/a.model3.json"), "{}").unwrap();
        std::fs::write(dir.join("modelA/extra/b.model3.json"), "{}").unwrap();
        std::fs::write(dir.join("zeta/c.model3.json"), "{}").unwrap();
        // 非 model3 的文件不该被收进来。
        std::fs::write(dir.join("zeta/notes.txt"), "x").unwrap();

        let entries = scan_installed_model3(&dir, "no/builtin.model3.json");
        // modelA 有两个（runtime 与 extra，深度 2 内）→ 取排序后第一个；
        // zeta 直接放一个；目录整体按相对路径排序。
        let rels: Vec<&str> = entries.iter().map(|e| e.rel_path.as_str()).collect();
        assert_eq!(
            rels,
            vec!["modelA/extra/b.model3.json", "zeta/c.model3.json"]
        );
        assert_eq!(entries[0].name, "modelA");
        assert_eq!(entries[1].name, "zeta");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// M1：根里什么都没有 → 空表（换肤 UI 如实显示没有可选项）。
    #[test]
    fn scan_kernel_empty_root_yields_empty_list() {
        let empty = std::path::Path::new("/definitely/not/a/real/model/root");
        let entries = scan_installed_model3(empty, "x/y.model3.json");
        assert!(entries.is_empty());
    }

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "model-root-resolve-{tag}-{}-{:x}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    /// 正常模型：解析成根内的规范绝对路径。
    #[test]
    fn resolve_model3_accepts_a_model_inside_the_root() {
        let root = temp_root("ok");
        std::fs::create_dir_all(root.join("neko/runtime")).unwrap();
        let model = root.join("neko/runtime/neko.model3.json");
        std::fs::write(&model, "{}").unwrap();
        let resolved = resolve_model3_in_root(&root, "neko/runtime/neko.model3.json").unwrap();
        assert!(resolved.ends_with("neko/runtime/neko.model3.json"));
        assert!(resolved.is_absolute());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 文件被删：明确报「不存在」，不是路径越界。
    #[test]
    fn resolve_model3_reports_missing_file() {
        let root = temp_root("missing");
        std::fs::create_dir_all(&root).unwrap();
        let err = resolve_model3_in_root(&root, "neko/runtime/neko.model3.json").unwrap_err();
        assert!(err.contains("不存在"), "{err}");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 越界路径（.. / 绝对路径 / 反斜杠 / 非 model3）一律拒绝。
    #[test]
    fn resolve_model3_rejects_escape_shapes() {
        let root = temp_root("escape");
        std::fs::create_dir_all(root.join("neko")).unwrap();
        std::fs::write(root.join("neko/a.model3.json"), "{}").unwrap();
        let outside = root.parent().unwrap().join("outside.model3.json");
        std::fs::write(&outside, "{}").unwrap();
        for rel in [
            "../outside.model3.json",
            "neko/../../outside.model3.json",
            "neko\\a.model3.json",
            "/etc/a.model3.json",
            "neko/a.model3.json.bak",
            "",
        ] {
            assert!(
                resolve_model3_in_root(&root, rel).is_err(),
                "应拒绝 {rel:?}"
            );
        }
        let _ = std::fs::remove_file(&outside);
        let _ = std::fs::remove_dir_all(&root);
    }
}
