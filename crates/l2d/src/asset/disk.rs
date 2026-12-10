use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use super::{LoadError, ModelPackage, adapter};
use super::{manifest::ManifestFile, normalize_resource_ref};

const MAX_MANIFEST_BYTES: u64 = 4 * 1024 * 1024;
const MAX_ADAPTER_BYTES: u64 = 1024 * 1024;
const MAX_PACKAGE_BYTES: u64 = 512 * 1024 * 1024;

pub(super) struct DiskModel {
    base: PathBuf,
    root: PathBuf,
    manifest: PathBuf,
    remaining: u64,
}

impl DiskModel {
    pub(super) fn open(manifest: &Path) -> Result<Self, LoadError> {
        let base = manifest.parent().unwrap_or_else(|| Path::new(""));
        let root = if base.as_os_str().is_empty() {
            Path::new(".")
        } else {
            base
        };
        let root = root
            .canonicalize()
            .map_err(|source| io_error(root, source))?;
        Ok(Self {
            base: base.to_path_buf(),
            root,
            manifest: manifest.to_path_buf(),
            remaining: MAX_PACKAGE_BYTES,
        })
    }

    pub(super) fn load(mut self) -> Result<ModelPackage, LoadError> {
        let raw = self.read_manifest()?;
        let adapter = self.read_adapter();
        ModelPackage::assemble(&raw, self.base.clone(), adapter.as_deref(), |name| {
            self.read_resource(name)
        })
    }

    pub(super) fn preflight(mut self) -> Result<(), LoadError> {
        let raw = self.read_manifest()?;
        let manifest: ManifestFile = serde_json::from_slice(&raw).map_err(LoadError::Json)?;
        let refs = manifest.file_references;
        let resources = std::iter::once(refs.moc)
            .chain(refs.textures)
            .chain(refs.physics)
            .chain(refs.display_info)
            .chain(refs.pose);
        for reference in resources {
            let path = self.base.join(normalize_resource_ref(&reference)?);
            let canonical = path
                .canonicalize()
                .map_err(|source| io_error(&path, source))?;
            if !canonical.starts_with(&self.root) {
                return Err(invalid_path(&path));
            }
            let meta = canonical
                .metadata()
                .map_err(|source| io_error(&path, source))?;
            if !meta.is_file() || meta.len() > self.remaining {
                return Err(invalid_path(&path));
            }
            self.remaining -= meta.len();
        }
        Ok(())
    }

    pub(super) fn stage_import(mut self, manifest: &Path) -> Result<ModelPackage, LoadError> {
        let raw = self.read_manifest()?;
        let adapter = self.read_adapter();
        let base = manifest.parent().ok_or_else(|| invalid_path(manifest))?;
        let package =
            ModelPackage::assemble(&raw, base.to_path_buf(), adapter.as_deref(), |name| {
                let path = Path::new(name);
                if !is_cubism_resource(path) {
                    return Err(invalid_path(path));
                }
                let bytes = self.read_resource(name)?;
                write(&base.join(path), &bytes)?;
                Ok(bytes)
            })?;
        write(manifest, &raw)?;
        if let Some(adapter) = adapter {
            write(&adapter::adapter_path(base), &adapter)?;
        }
        Ok(package)
    }

    fn read_manifest(&self) -> Result<Vec<u8>, LoadError> {
        self.read(&self.manifest, MAX_MANIFEST_BYTES)
    }

    fn read_adapter(&self) -> Option<Vec<u8>> {
        let path = adapter::adapter_path(&self.base);
        let directory = path
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let root = directory.canonicalize().ok()?;
        Self::read_within(&root, &path, MAX_ADAPTER_BYTES).ok()
    }

    fn read_resource(&mut self, name: &str) -> Result<Vec<u8>, LoadError> {
        let bytes = self.read(&self.base.join(name), self.remaining)?;
        self.remaining -= bytes.len() as u64;
        Ok(bytes)
    }

    fn read(&self, path: &Path, limit: u64) -> Result<Vec<u8>, LoadError> {
        Self::read_within(&self.root, path, limit)
    }

    fn read_within(root: &Path, path: &Path, limit: u64) -> Result<Vec<u8>, LoadError> {
        let canonical = path
            .canonicalize()
            .map_err(|source| io_error(path, source))?;
        if !canonical.starts_with(root) {
            return Err(invalid_path(path));
        }
        let result = (|| -> io::Result<_> {
            let metadata = canonical.metadata()?;
            if !metadata.is_file() || metadata.len() > limit {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "模型资源必须是普通文件且未超过大小限制",
                ));
            }
            let mut bytes = Vec::new();
            File::open(canonical)?
                .take(limit + 1)
                .read_to_end(&mut bytes)?;
            if bytes.len() as u64 > limit {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "模型资源超过大小限制",
                ));
            }
            Ok(bytes)
        })();
        result.map_err(|source| io_error(path, source))
    }
}

fn write(path: &Path, bytes: &[u8]) -> Result<(), LoadError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|source| io_error(parent, source))?;
    }
    fs::write(path, bytes).map_err(|source| io_error(path, source))
}

fn is_cubism_resource(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    let name = name.to_ascii_lowercase();
    [
        ".moc3",
        ".png",
        ".physics3.json",
        ".cdi3.json",
        ".pose3.json",
        ".exp3.json",
        ".motion3.json",
    ]
    .iter()
    .any(|suffix| name.ends_with(suffix) || name == suffix.trim_start_matches('.'))
}

fn io_error(path: &Path, source: io::Error) -> LoadError {
    LoadError::Io {
        path: path.to_path_buf(),
        source,
    }
}

fn invalid_path(path: &Path) -> LoadError {
    LoadError::InvalidResourcePath {
        name: path.display().to_string(),
    }
}
