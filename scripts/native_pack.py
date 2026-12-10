#!/usr/bin/env python3
"""原生 Windows 发行包打包器（0.8 起唯一入口的确定性内核）。

职责边界（刻意收窄，便于单测与审计）：

1. 校验「待打包目录」（payload）不夹带不该发的东西：模型二进制、密钥、
   运行期数据、Web/WASM 产物、构建缓存、日志、符号链接等；
2. 生成包内 pack-manifest.json：产品/版本/变体/平台/构建时间、源码与
   工具链身份、协议版本、许可证、逐文件 SHA-256、可选功能包清单。
   **不**记录本 ZIP 自己的 SHA-256（那会让身份随归档格式变化）；
3. 生成确定性便携 ZIP（UTF-8 文件名、固定时间戳、条目排序）与包外
   SHA256SUMS.txt（便携 ZIP + 可选安装程序）。

编译 Flutter/Rust、组装 payload、暂停运行中宿主、生成 Setup 由
scripts/pack-native-windows.ps1 编排；本模块不调用任何编译器。

用法::

    python3 scripts/native_pack.py pack \
        --payload build/native/payload --out build/native/out \
        --version 0.8.0-rc.5 --variant noskin \
        --source host=68a14cae --source launcher=68a14cae \
        --toolchain rustc=1.98.1 --toolchain flutter=3.50.1 \
        --protocol 1 --protocol 2 \
        --docs README.txt RELEASE_NOTES.md VERSION-COMPAT.md \
        --desk-pet-dir build/desk-pet --desk-pet-id desk-pet \
        --desk-pet-version 2.0.0

桌宠构建完成时，在同一产物目录保存 UTF-8 `build-source.json`，字段为
`source_commit`（完整构建提交）、`entry`（相对入口，如 `desk-pet.exe`）
及 `sha256`（构建入口的 SHA-256）。打包会用实际入包的入口复核摘要。
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import shutil
import stat
import sys
import zipfile
from dataclasses import dataclass
from pathlib import Path, PureWindowsPath

MANIFEST_NAME = "pack-manifest.json"
SUMS_NAME = "SHA256SUMS.txt"
DESK_PET_BUILD_SOURCE = "build-source.json"
FULL_COMMIT = r"[0-9a-fA-F]{40}|[0-9a-fA-F]{64}"
# 确定性 ZIP 时间戳（1980-01-01 是 ZIP/DOS 能表示的最早时间；不随打包机时钟变）。
ZIP_TIMESTAMP = (1980, 1, 1, 0, 0, 0)

# 不允许出现在发行 payload 里的目录（运行期数据 / 构建缓存 / 版本库元数据）。
FORBIDDEN_DIR_PARTS = frozenset(
    {".git", ".dart_tool", "target", "logs", "node_modules", "__pycache__"}
)
# 不允许出现的运行期/密钥/用户数据文件（名字精确匹配，大小写不敏感）。
FORBIDDEN_FILES = frozenset(
    {
        ".env",
        "model_registry.json",
        "mods.json",
        "install-and-launch.cmd",
        "create-shortcut.ps1",
    }
)
# 原生包里不应有的 Web/WASM 产物（0.8「无皮套原生」口径；Web 退出期另行决定）。
FORBIDDEN_SUFFIXES = (".wasm", ".moc3", ".model3.json", ".log", ".pdb", ".ilk", ".ts")
FORBIDDEN_WEB_NAMES = frozenset(
    {"flutter_service_worker.js", "manifest.json", "flutter_bootstrap.js"}
)
DENY_MODEL_ASSET_PARTS = ("assets/models/",)
DENY_WEB_PREFIXES = ("web/",)
ALLOW_MODEL_ASSET_FILES = frozenset({"assets/models/README.txt", "assets/models/README.md"})

# 运行库白名单说明（只用于 manifest 的 runtime_components 字段，不强制校验文件）。
RUNTIME_COMPONENTS = (
    "flutter_windows.dll",
    "file_selector_windows_plugin.dll",
    "msvcp140.dll",
    "msvcp140_1.dll",
    "msvcp140_2.dll",
    "msvcp140_atomic_wait.dll",
    "msvcp140_codecvt_ids.dll",
    "vcruntime140.dll",
    "vcruntime140_1.dll",
    "vcruntime140_threads.dll",
    "concrt140.dll",
)


class PackError(RuntimeError):
    """打包前置校验失败（可读原因，CLI 以非零退出）。"""


@dataclass(frozen=True)
class FileDigest:
    path: str
    bytes: int
    sha256: str

    def to_json(self) -> dict:
        return {"path": self.path, "bytes": self.bytes, "sha256": self.sha256}


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def _rel_posix(payload: Path, path: Path) -> str:
    return path.relative_to(payload).as_posix()


def _is_link(path: Path) -> bool:
    info = path.lstat()
    return stat.S_ISLNK(info.st_mode) or bool(
        getattr(info, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT
    )


def _iter_payload_files(payload: Path, *, skip_generated: bool = True) -> list[Path]:
    files: list[Path] = []
    for root, dirs, names in os.walk(payload, followlinks=False):
        root_path = Path(root)
        for name in dirs:
            candidate = root_path / name
            if _is_link(candidate):
                raise PackError(f"payload 不允许符号链接目录：{_rel_posix(payload, candidate)}")
        for name in names:
            # 上一次打包留下的这两个文件由本次重新生成；不参与校验/哈希。
            if skip_generated and root_path == payload and name in (MANIFEST_NAME, SUMS_NAME):
                continue
            candidate = root_path / name
            if _is_link(candidate):
                raise PackError(f"payload 不允许符号链接：{_rel_posix(payload, candidate)}")
            if candidate.is_file():
                files.append(candidate)
    return sorted(files, key=lambda item: _rel_posix(payload, item))


def _check_forbidden(payload: Path, rel: str) -> None:
    lowered = rel.lower()
    parts = lowered.split("/")
    for part in parts[:-1]:
        if part in FORBIDDEN_DIR_PARTS:
            raise PackError(f"payload 含禁止目录 {part!r}：{rel}")
    name = parts[-1]
    if name in FORBIDDEN_FILES:
        raise PackError(f"payload 含运行期/密钥文件：{rel}")
    if any(name.endswith(suffix) for suffix in FORBIDDEN_SUFFIXES):
        raise PackError(f"payload 含禁止产物类型：{rel}")
    if name in FORBIDDEN_WEB_NAMES or any(rel.startswith(prefix) for prefix in DENY_WEB_PREFIXES):
        raise PackError(f"payload 含 Web 产物：{rel}")
    if any(rel.startswith(prefix) for prefix in DENY_MODEL_ASSET_PARTS) and rel not in ALLOW_MODEL_ASSET_FILES:
        raise PackError(f"payload 夹带模型资产（皮套不得随包分发）：{rel}")


def validate_payload(payload: Path, docs: list[str]) -> list[Path]:
    if not payload.is_dir():
        raise PackError(f"payload 目录不存在：{payload}")
    files = _iter_payload_files(payload)
    if not files:
        raise PackError(f"payload 为空：{payload}")
    for path in files:
        _check_forbidden(payload, _rel_posix(payload, path))
    missing_docs = [doc for doc in docs if not (payload / doc).is_file()]
    if missing_docs:
        raise PackError("payload 缺包内文档：" + "、".join(missing_docs))
    required = ["live2d-ai-launcher.exe", "live2d-ai-desktop.exe"]
    missing = [name for name in required if not (payload / name).is_file()]
    if missing:
        raise PackError("payload 缺必需程序：" + "、".join(missing))
    return files


def collect_digests(payload: Path, files: list[Path]) -> list[FileDigest]:
    return [
        FileDigest(
            path=_rel_posix(payload, path),
            bytes=path.stat().st_size,
            sha256=sha256_file(path),
        )
        for path in files
    ]


def _split_kv(items: list[str], flag: str) -> dict[str, str]:
    result: dict[str, str] = {}
    for item in items:
        key, sep, value = item.partition("=")
        if not sep or not key or not value:
            raise PackError(f"{flag} 需要 KEY=VALUE：{item!r}")
        result[key] = value
    return result


def build_manifest(
    *,
    version: str,
    variant: str,
    platform: str,
    built_at: str,
    sources: dict[str, str],
    toolchain: dict[str, str],
    protocols: list[str],
    product: str,
    docs: list[str],
    licenses: list[str],
    digests: list[FileDigest],
    function_packages: list[dict],
) -> dict:
    package_files = [digest.path for digest in digests]
    for package in function_packages:
        package_paths = [
            item["path"] if isinstance(item, dict) else item for item in package["files"]
        ]
        missing = [name for name in package_paths if name not in package_files]
        if missing:
            raise PackError(
                f"功能包 {package.get('id')} 的文件不在 payload 清单里：" + "、".join(missing)
            )
    desk_pet = next((package for package in function_packages if package["id"] == "desk-pet"), None)
    pet_executables = {path for path in package_files if Path(path).name.lower() == "desk-pet.exe"}
    if desk_pet is None:
        if pet_executables:
            raise PackError("发现 desk-pet.exe，缺少桌宠构建来源")
        pet_commit = "none"
    else:
        pet_entry = f"{desk_pet['dir']}/{desk_pet['entry']}"
        pet_commit = desk_pet["source_commit"]
        pet_digest = next((item for item in digests if item.path == pet_entry), None)
        if (pet_executables != {pet_entry} or not isinstance(pet_commit, str)
                or not re.fullmatch(FULL_COMMIT, pet_commit)
                or pet_digest is None or pet_digest.sha256 != desk_pet.get("entry_sha256")):
            raise PackError("桌宠入口的源码提交或 SHA-256 与构建来源不匹配")
    if "desk_pet" in sources and sources["desk_pet"].lower() != pet_commit:
        raise PackError("指定的桌宠源码提交与构建来源不匹配")
    sources = {**sources, "desk_pet": pet_commit}
    runtime = [name for name in RUNTIME_COMPONENTS if name in package_files]
    return {
        "product": product,
        "version": version,
        "variant": variant,
        "platform": platform,
        "built_at": built_at,
        "sources": sources,
        "toolchain": toolchain,
        "hosted_protocols": protocols,
        "runtime_components": runtime,
        "docs": list(docs),
        "licenses": list(licenses),
        "files": [digest.to_json() for digest in digests],
        "function_packages": function_packages,
        "policy": {
            "self_zip_sha256_included": False,
            "external_sums": f"{SUMS_NAME}（包外；记录便携 ZIP 与安装程序的 SHA-256）",
            "runtime_data_excluded": True,
            "models_excluded": True,
            "web_assets_excluded": True,
        },
    }


def write_manifest(payload: Path, manifest: dict) -> Path:
    target = payload / MANIFEST_NAME
    text = json.dumps(manifest, ensure_ascii=False, indent=2, sort_keys=True) + "\n"
    target.write_text(text, encoding="utf-8")
    return target


def write_zip(payload: Path, archive: Path, files: list[Path]) -> None:
    archive.parent.mkdir(parents=True, exist_ok=True)
    tmp = archive.with_suffix(archive.suffix + ".tmp")
    if tmp.exists():
        tmp.unlink()
    with zipfile.ZipFile(tmp, "w", compression=zipfile.ZIP_DEFLATED) as zf:
        for path in files:
            rel = _rel_posix(payload, path)
            info = zipfile.ZipInfo(rel, date_time=ZIP_TIMESTAMP)
            info.compress_type = zipfile.ZIP_DEFLATED
            info.external_attr = 0o644 << 16
            info.flag_bits |= 0x800  # 显式 UTF-8 文件名（中文文件名必须）
            info.file_size = path.stat().st_size
            with path.open("rb") as source, zf.open(info, "w") as target:
                shutil.copyfileobj(source, target, length=1024 * 1024)
    tmp.replace(archive)


def write_external_sums(out_dir: Path, entries: list[tuple[str, str]]) -> Path:
    target = out_dir / SUMS_NAME
    lines = [f"{digest}  {name}" for name, digest in sorted(entries)]
    target.write_text("\n".join(lines) + "\n", encoding="utf-8")
    return target


def _collect_function_package(
    dir_rel: str,
    package_id: str,
    version: str,
    digests: list[FileDigest],
    *,
    entry: str,
    protocol: str,
    source_commit: str | None,
    dependencies: list[str],
    entry_sha256: str | None = None,
) -> dict:
    prefix = dir_rel.rstrip("/") + "/"
    files = [digest for digest in digests if digest.path.startswith(prefix)]
    if not files:
        raise PackError(f"功能包目录为空或不存在：{dir_rel}")
    required = {prefix + "mod.toml", prefix + entry}
    missing = [name for name in sorted(required) if name not in {digest.path for digest in files}]
    if missing:
        raise PackError("功能包缺文件：" + "、".join(missing))
    return {
        "id": package_id,
        "version": version,
        "dir": dir_rel,
        "protocol": protocol,
        "entry": entry,
        "source_commit": source_commit,
        **({"entry_sha256": entry_sha256} if entry_sha256 is not None else {}),
        "dependencies": dependencies,
        "files": [digest.to_json() for digest in files],
    }


def _desk_pet_build_source(folder: Path, entry: str) -> tuple[str, str]:
    source = folder / DESK_PET_BUILD_SOURCE
    try:
        metadata = json.loads(source.read_text(encoding="utf-8"))
    except (ValueError, OSError) as exc:
        raise PackError(f"读取桌宠构建来源失败：{source}：{exc}") from exc
    if not isinstance(metadata, dict):
        raise PackError(f"桌宠构建来源格式无效：{source}")
    commit, digest = metadata.get("source_commit"), metadata.get("sha256")
    if (not isinstance(commit, str) or not re.fullmatch(FULL_COMMIT, commit)
            or not isinstance(digest, str) or not re.fullmatch(r"[0-9a-fA-F]{64}", digest)
            or metadata.get("entry") != entry):
        raise PackError(f"桌宠构建来源缺少有效的提交、入口或 SHA-256：{source}")
    if sha256_file(folder / entry) != digest.lower():
        raise PackError(f"桌宠构建产物的 SHA-256 与构建来源不匹配：{folder / entry}")
    return commit.lower(), digest.lower()


def _stage_function_packages(
    root: Path | None, payload: Path, sources: dict[str, str], protocols: list[str],
    desk_pet: tuple[Path, str, str] | None,
) -> list[dict]:
    try:
        import tomllib
    except ImportError as exc:
        raise PackError("打包功能包需要 Python 3.11 或更新版本") from exc

    distribution = payload / "mods-packages"
    folders = []
    if root is not None:
        if not root.is_dir() or _is_link(root):
            raise PackError(f"功能包来源必须是普通目录：{root}")
        if distribution.resolve().is_relative_to(root.resolve()):
            raise PackError("功能包来源不能包含输出的 mods-packages 目录")
        folders.extend(sorted(root.iterdir()))
    if desk_pet is not None:
        folders.append(desk_pet[0])
    if distribution.exists() and _is_link(distribution):
        raise PackError(f"功能包输出不能是链接：{distribution}")
    packages = []
    seen = set()
    for folder in folders:
        if not folder.is_dir() or _is_link(folder):
            raise PackError(f"功能包来源下只能有普通包目录：{folder}")
        if distribution.resolve().is_relative_to(folder.resolve()):
            raise PackError(f"功能包来源不能包含输出的 mods-packages 目录：{folder}")
        files = _iter_payload_files(folder, skip_generated=False)
        entries = {_rel_posix(folder, path) for path in files}
        if "mod.toml" not in entries:
            raise PackError(f"功能包缺 mod.toml：{folder}")
        try:
            with (folder / "mod.toml").open("rb") as handle:
                manifest = tomllib.load(handle)
        except (ValueError, OSError) as exc:
            raise PackError(f"读取功能包清单失败：{folder}：{exc}") from exc
        package_id = manifest.get("id")
        if not isinstance(package_id, str) or not re.fullmatch(r"[a-z][a-z0-9-]{0,63}", package_id):
            raise PackError(f"功能包 id 无效：{folder}")
        destination = distribution / package_id
        if package_id in seen or destination.exists():
            raise PackError(f"功能包 id 重复：{package_id}")
        seen.add(package_id)
        version, protocol = manifest.get("version"), manifest.get("protocol")
        if (manifest.get("schema") != 2 or manifest.get("kind") != "process"
                or manifest.get("api_version") != 1 or protocol not in protocols
                or not isinstance(version, str) or not version.strip()
                or not isinstance(manifest.get("name"), str) or not manifest["name"].strip()):
            raise PackError(f"功能包清单版本、类型、名称或协议无效：{package_id}")
        entry = manifest.get("entry")
        if not isinstance(entry, str):
            raise PackError(f"功能包缺入口：{package_id}")
        entry_path = PureWindowsPath(entry)
        entry = entry_path.as_posix()
        if (entry_path.anchor or '..' in entry_path.parts or ':' in entry
                or entry_path.suffix.lower() != '.exe' or entry not in entries):
            raise PackError(f"功能包入口必须是包内现有 EXE：{package_id}：{entry}")
        depends = manifest.get("depends", "")
        if not isinstance(depends, str):
            raise PackError(f"功能包依赖必须是逗号分隔的字符串：{package_id}")
        dependencies = [dep.strip() for dep in depends.split(",")] if depends.strip() else []
        if any(not re.fullmatch(r"[a-z][a-z0-9-]{0,63}(?:@[a-zA-Z0-9.+-]+)?", dep)
               for dep in dependencies):
            raise PackError(f"功能包依赖无效：{package_id}")
        if (desk_pet is not None and folder == desk_pet[0]
                and ((package_id, version) != desk_pet[1:] or package_id != "desk-pet")):
            raise PackError("单独提供的桌宠目录必须匹配指定的 id 与版本")
        commit = sources.get(package_id, "")
        entry_sha256 = None
        if package_id == "desk-pet":
            if DESK_PET_BUILD_SOURCE not in entries:
                raise PackError(f"缺少桌宠构建来源：{folder / DESK_PET_BUILD_SOURCE}")
            actual_commit, entry_sha256 = _desk_pet_build_source(folder, entry)
            if commit and commit.lower() != actual_commit:
                raise PackError("指定的桌宠源码提交与构建来源不匹配")
            commit = actual_commit
            files = [path for path in files if path != folder / DESK_PET_BUILD_SOURCE]
        if not re.fullmatch(FULL_COMMIT, commit):
            raise PackError(f"功能包需要完整源码提交：{package_id}")
        for relative in entries:
            _check_forbidden(payload, f"mods-packages/{package_id}/{relative}")
        packages.append((destination, files, folder, {
            "dir_rel": f"mods-packages/{package_id}", "package_id": package_id,
            "version": version, "entry": entry, "protocol": protocol,
            "source_commit": commit.lower(), "dependencies": dependencies,
            "entry_sha256": entry_sha256,
        }))
    if set(sources) - seen:
        raise PackError("功能包源码提交列表含未打包的 id：" + "、".join(sorted(set(sources) - seen)))
    for destination, files, folder, _ in packages:
        for path in files:
            target = destination / path.relative_to(folder)
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(path, target)
    return sorted((metadata for _, _, _, metadata in packages), key=lambda item: item["package_id"])


def pack(
    *,
    payload: Path,
    out_dir: Path,
    version: str,
    variant: str,
    platform: str = "windows-x86_64",
    product: str = "Live2D-Ai",
    built_at: str | None = None,
    sources: dict[str, str] | None = None,
    toolchain: dict[str, str] | None = None,
    protocols: list[str] | None = None,
    docs: list[str] | None = None,
    licenses: list[str] | None = None,
    zip_name: str | None = None,
    setup_path: Path | None = None,
    desk_pet: tuple[Path, str, str] | None = None,
    function_packages_dir: Path | None = None,
    function_package_sources: dict[str, str] | None = None,
) -> dict:
    """打包并返回摘要；所有失败抛 PackError。"""
    docs = list(docs or ["README.txt", "RELEASE_NOTES.md", "VERSION-COMPAT.md"])
    licenses = list(licenses or [])
    protocols = list(protocols or ["1", "2"])
    built_at = built_at or "1970-01-01T00:00:00Z"
    archive_name = zip_name or f"{product.lower()}-{version}-{variant}.zip"
    out_dir.mkdir(parents=True, exist_ok=True)

    metadata = []
    if function_packages_dir is not None or desk_pet is not None or function_package_sources:
        metadata = _stage_function_packages(
            function_packages_dir, payload, function_package_sources or {}, protocols, desk_pet
        )
    files = validate_payload(payload, docs)
    digests = collect_digests(payload, files)
    function_packages = [_collect_function_package(digests=digests, **item) for item in metadata]
    manifest = build_manifest(
        version=version,
        variant=variant,
        platform=platform,
        built_at=built_at,
        sources=dict(sources or {}),
        toolchain=dict(toolchain or {}),
        protocols=protocols,
        product=product,
        docs=docs,
        licenses=licenses,
        digests=digests,
        function_packages=function_packages,
    )
    write_manifest(payload, manifest)
    zip_path = out_dir / archive_name
    # manifest 必须进 ZIP，但它不在自己的 files[] 清单里（不能自哈希）。
    zip_files = sorted(
        files + [payload / MANIFEST_NAME],
        key=lambda item: _rel_posix(payload, item),
    )
    write_zip(payload, zip_path, zip_files)
    entries: list[tuple[str, str]] = [(zip_path.name, sha256_file(zip_path))]
    if setup_path is not None:
        if not setup_path.is_file():
            raise PackError(f"安装程序不存在：{setup_path}")
        entries.append((setup_path.name, sha256_file(setup_path)))
    sums_path = write_external_sums(out_dir, entries)
    return {
        "product": product,
        "version": version,
        "variant": variant,
        "zip": str(zip_path),
        "zip_sha256": sha256_file(zip_path),
        "zip_bytes": zip_path.stat().st_size,
        "sums": str(sums_path),
        "manifest": str(payload / MANIFEST_NAME),
        "file_count": len(files) + 1,
        "function_packages": [package["id"] for package in function_packages],
    }


def _cmd_pack(args: argparse.Namespace) -> int:
    desk_pet = None
    if args.desk_pet_dir:
        if not args.desk_pet_id or not args.desk_pet_version:
            raise PackError("--desk-pet-dir 需要同时给 --desk-pet-id 与 --desk-pet-version")
        desk_pet = (Path(args.desk_pet_dir), args.desk_pet_id, args.desk_pet_version)
    summary = pack(
        payload=Path(args.payload),
        out_dir=Path(args.out),
        version=args.version,
        variant=args.variant,
        platform=args.platform,
        product=args.product,
        built_at=args.built_at,
        sources=_split_kv(args.source, "--source"),
        toolchain=_split_kv(args.toolchain, "--toolchain"),
        protocols=args.protocol,
        docs=args.docs,
        licenses=args.license,
        zip_name=args.zip_name,
        setup_path=Path(args.setup) if args.setup else None,
        desk_pet=desk_pet,
        function_packages_dir=Path(args.function_packages_dir) if args.function_packages_dir else None,
        function_package_sources=_split_kv(args.function_package_source, "--function-package-source"),
    )
    print(json.dumps(summary, ensure_ascii=False, indent=2))
    return 0


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description="Live2D-Ai 原生 Windows 打包器（确定性内核）")
    sub = parser.add_subparsers(dest="command", required=True)
    pack_cmd = sub.add_parser("pack", help="校验 payload、写 manifest、出 ZIP 与外部 SHA256SUMS")
    pack_cmd.add_argument("--payload", required=True, help="已暂存好的便携目录")
    pack_cmd.add_argument("--out", required=True, help="输出目录（ZIP / SHA256SUMS / summary）")
    pack_cmd.add_argument("--version", required=True)
    pack_cmd.add_argument("--variant", required=True, help="如 noskin / with-desk-pet")
    pack_cmd.add_argument("--product", default="Live2D-Ai")
    pack_cmd.add_argument("--platform", default="windows-x86_64")
    pack_cmd.add_argument("--built-at", default=None, help="ISO-8601；确定性构建请显式给")
    pack_cmd.add_argument("--source", action="append", default=[], metavar="KEY=COMMIT", help="源码身份（宿主/启动器/桌宠）")
    pack_cmd.add_argument("--toolchain", action="append", default=[], metavar="KEY=VERSION", help="工具链身份（rustc/flutter）")
    pack_cmd.add_argument("--protocol", action="append", default=None, help="宿主协议版本（可多次）")
    pack_cmd.add_argument("--docs", nargs="+", default=None, help="包内文档相对路径")
    pack_cmd.add_argument("--license", action="append", default=[], help="许可证文件相对路径")
    pack_cmd.add_argument("--zip-name", default=None)
    pack_cmd.add_argument("--setup", default=None, help="可选安装程序路径（只进外部 SHA256SUMS）")
    pack_cmd.add_argument("--desk-pet-dir", default=None, help="桌宠构建产物目录（包含 build-source.json）")
    pack_cmd.add_argument("--desk-pet-id", default=None)
    pack_cmd.add_argument("--desk-pet-version", default=None)
    pack_cmd.add_argument("--function-packages-dir", default=None, help="已构建功能包的父目录")
    pack_cmd.add_argument("--function-package-source", action="append", default=[], metavar="ID=COMMIT")
    pack_cmd.set_defaults(func=_cmd_pack)
    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    try:
        return args.func(args)
    except PackError as err:
        print(f"[native_pack] 失败：{err}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
