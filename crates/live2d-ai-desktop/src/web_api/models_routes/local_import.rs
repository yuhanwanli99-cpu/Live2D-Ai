use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use l2d::asset::ModelPackage;
use l2d::model::LoadedModel;
use l2d::renderer::RenderTier;

use super::registry::StoredManifest;

const STAGED_NAME: &str = "model.model3.json";

pub(super) fn new_id() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!(
        "model-{nanos:x}-{:x}-{:x}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

/// Owns the temporary copy and removes it if validation or registry persistence fails.
pub(super) struct StagedImport {
    directory: Option<PathBuf>,
    pub display_name: String,
    pub manifest: StoredManifest,
}

impl StagedImport {
    pub(super) fn prepare(assets_root: &Path, selected: &Path) -> Result<Self, String> {
        let name = selected
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| name.to_ascii_lowercase().ends_with(".model3.json"))
            .filter(|_| selected.is_absolute())
            .ok_or("请选择已解压的 .model3.json 文件")?;
        let parent = assets_root.parent().ok_or("模型库缺少父目录")?;
        fs::create_dir_all(assets_root).map_err(|error| format!("无法访问模型库：{error}"))?;
        let directory = parent.join(format!(".importing-{}", new_id()));
        fs::create_dir(&directory).map_err(|error| format!("无法暂存模型：{error}"))?;

        let prepared = (|| {
            let package = ModelPackage::stage_import(selected, &directory.join(STAGED_NAME))
                .map_err(|error| format!("模型资源不完整或不可读取：{error}"))?;
            if package.manifest().version != 3 {
                return Err("请选择 Cubism 3 或以上导出的 .model3.json".to_owned());
            }
            if !matches!(
                package.texture_max_dimension(),
                Some(edge) if edge > 0 && RenderTier::smallest_covering(edge).is_some()
            ) {
                return Err("模型需要有效的 PNG 贴图，且最长边须在支持范围内".to_owned());
            }
            let manifest = StoredManifest::from(package.manifest());
            LoadedModel::resolve(package)
                .map_err(|error| format!("无法解析 Cubism 模型：{error}"))?;
            Ok(manifest)
        })();

        match prepared {
            Ok(manifest) => Ok(Self {
                directory: Some(directory),
                display_name: name[..name.len() - ".model3.json".len()].trim().to_owned(),
                manifest,
            }),
            Err(error) => {
                let _ = fs::remove_dir_all(directory);
                Err(error)
            }
        }
    }

    pub(super) fn relative_manifest(id: &str) -> String {
        format!("{id}/{STAGED_NAME}")
    }

    pub(super) fn publish(&mut self, destination: PathBuf) -> io::Result<()> {
        match fs::symlink_metadata(&destination) {
            Ok(_) => return Err(io::ErrorKind::AlreadyExists.into()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let directory = self
            .directory
            .as_ref()
            .expect("unpublished staging directory");
        fs::rename(directory, &destination)?;
        self.directory = Some(destination);
        Ok(())
    }

    pub(super) fn keep(mut self) {
        self.directory = None;
    }
}

impl Drop for StagedImport {
    fn drop(&mut self) {
        if let Some(path) = &self.directory {
            let _ = fs::remove_dir_all(path);
        }
    }
}
