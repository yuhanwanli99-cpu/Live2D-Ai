"""scripts/native_pack.py 回归：身份、安全、确定性、UTF-8。

这些用例不构建产品、不运行安装包：只验证「把 payload 打成可审计发行物」这一层
的契约。产品级真机验收另见发布检查表。
"""

from __future__ import annotations

import hashlib
import json
import os
import zipfile
from pathlib import Path

import pytest

from scripts import native_pack as pack

DOCS = ["README.txt", "RELEASE_NOTES.md", "VERSION-COMPAT.md"]
ZIP_NAME = "live2d-ai-0.8.0-rc.5-windows-noskin.zip"


def _write(root: Path, relative: str, data: bytes) -> None:
    path = root / relative
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)


def make_payload(tmp_path: Path, extra: dict[str, bytes] | None = None) -> Path:
    root = tmp_path / "payload"
    base: dict[str, bytes] = {
        "live2d-ai-launcher.exe": b"MZ launcher",
        "live2d-ai-desktop.exe": b"MZ host",
        "flutter_windows.dll": b"dll",
        "msvcp140.dll": b"dll",
        "vcruntime140.dll": b"dll",
        "data/app.so": b"so",
        "data/flutter_assets/AssetManifest.bin": b"bin",
        "assets/actions/presets.json": b"{}",
        "assets/models/README.txt": "模型说明".encode("utf-8"),
        "live2d-ai.toml": b"[llm]",
        "README.txt": b"readme",
        "RELEASE_NOTES.md": b"notes",
        "VERSION-COMPAT.md": b"compat",
        "启动 Live2D-Ai.cmd": b"@echo off\n",
    }
    base.update(extra or {})
    for relative, data in base.items():
        _write(root, relative, data)
    return root


def pack_once(payload: Path, out: Path, **overrides) -> dict:
    kwargs = dict(
        payload=payload,
        out_dir=out,
        version="0.8.0-rc.5",
        variant="noskin",
        built_at="2026-12-05T00:00:00Z",
        sources={"host": "68a14cae", "launcher": "68a14cae"},
        toolchain={"rustc": "1.98.1", "flutter": "3.50.1"},
        docs=DOCS,
        zip_name=ZIP_NAME,
    )
    kwargs.update(overrides)
    return pack.pack(**kwargs)


def sha256(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def test_pack_writes_manifest_zip_and_external_sums(tmp_path: Path) -> None:
    payload = make_payload(tmp_path)
    setup = tmp_path / "Live2D-Ai-0.8.0-rc.5-windows-noskin-setup.exe"
    setup.write_bytes(b"MZ setup")
    out = tmp_path / "out"

    summary = pack_once(payload, out, setup_path=setup)
    zip_path = out / ZIP_NAME
    assert zip_path.is_file()
    assert summary["zip_sha256"] == sha256(zip_path)

    sums = (out / pack.SUMS_NAME).read_text(encoding="utf-8").splitlines()
    assert f"{sha256(zip_path)}  {ZIP_NAME}" in sums
    assert f"{sha256(setup)}  {setup.name}" in sums

    manifest = json.loads((payload / pack.MANIFEST_NAME).read_text(encoding="utf-8"))
    assert manifest["product"] == "Live2D-Ai"
    assert manifest["version"] == "0.8.0-rc.5"
    assert manifest["variant"] == "noskin"
    assert manifest["sources"] == {"host": "68a14cae", "launcher": "68a14cae", "desk_pet": "none"}
    assert manifest["function_packages"] == []
    assert manifest["toolchain"]["rustc"] == "1.98.1"
    assert manifest["hosted_protocols"] == ["1", "2"]
    assert "flutter_windows.dll" in manifest["runtime_components"]
    # 逐文件身份：与磁盘实算一致；manifest 自己不在清单里。
    listed = {entry["path"]: entry for entry in manifest["files"]}
    assert pack.MANIFEST_NAME not in listed
    for relative, entry in listed.items():
        assert entry["sha256"] == sha256(payload / relative)
        assert entry["bytes"] == (payload / relative).stat().st_size
    # 不嵌自身 ZIP 的 SHA（身份不随归档格式漂移）。
    assert "zip_sha256" not in manifest
    assert manifest["policy"]["self_zip_sha256_included"] is False


def test_zip_names_sorted_and_utf8_flag(tmp_path: Path) -> None:
    payload = make_payload(tmp_path)
    out = tmp_path / "out"
    pack_once(payload, out)
    with zipfile.ZipFile(out / ZIP_NAME) as zf:
        names = zf.namelist()
        assert names == sorted(names)
        assert pack.MANIFEST_NAME in names, "包内 manifest 必须随 ZIP 分发"
        chinese = zf.getinfo("启动 Live2D-Ai.cmd")
        assert chinese.flag_bits & 0x800, "中文文件名必须带 UTF-8 标志"
        assert zf.testzip() is None


def test_pack_is_deterministic_for_same_inputs(tmp_path: Path) -> None:
    payload = make_payload(tmp_path)
    first = pack_once(payload, tmp_path / "out1")
    second = pack_once(payload, tmp_path / "out2")
    assert first["zip_sha256"] == second["zip_sha256"]


@pytest.mark.parametrize(
    "extra",
    [
        {".env": b"DEEPSEEK_API_KEY=x"},
        {"assets/models/bai/runtime/bai.moc3": b"MOC3"},
        {"assets/models/bai/runtime/bai.model3.json": b"{}"},
        {"web/index.html": b"<html>"},
        {"web/render/index.html": b"<html>"},
        {"data/render.wasm": b"wasm"},
        {"logs/run.log": b"log"},
    ],
)
def test_payload_rejects_models_web_keys_and_runtime_data(
    tmp_path: Path, extra: dict[str, bytes]
) -> None:
    payload = make_payload(tmp_path, extra)
    with pytest.raises(pack.PackError):
        pack_once(payload, tmp_path / "out")


def test_payload_requires_docs_and_programs(tmp_path: Path) -> None:
    programs_only = tmp_path / "programs-only"
    programs_only.mkdir()
    (programs_only / "live2d-ai-launcher.exe").write_bytes(b"MZ")
    (programs_only / "live2d-ai-desktop.exe").write_bytes(b"MZ")
    with pytest.raises(pack.PackError, match="文档"):
        pack.pack(payload=programs_only, out_dir=tmp_path / "out", version="0.8.0", variant="x")

    docs_only = tmp_path / "docs-only"
    docs_only.mkdir()
    for name in DOCS:
        (docs_only / name).write_text("x", encoding="utf-8")
    with pytest.raises(pack.PackError, match="必需程序"):
        pack.pack(payload=docs_only, out_dir=tmp_path / "out2", version="0.8.0", variant="x")


def _make_desk_pet(folder: Path) -> tuple[str, str]:
    binary = b"MZ pet"
    commit = "c" * 40
    digest = hashlib.sha256(binary).hexdigest()
    _write(folder, "desk-pet.exe", binary)
    _write(folder, "mod.toml", (
        'id = "desk-pet"\nname = "桌宠"\nversion = "2.0.0"\n'
        'schema = 2\napi_version = 1\nkind = "process"\nprotocol = "2"\n'
        'entry = "desk-pet.exe"\n'
    ).encode("utf-8"))
    _write(folder, pack.DESK_PET_BUILD_SOURCE, json.dumps({
        "source_commit": commit, "entry": "desk-pet.exe", "sha256": digest,
    }).encode())
    return commit, digest


@pytest.mark.parametrize("standalone", [True, False])
def test_desk_pet_build_source_and_digest_in_zip(tmp_path: Path, standalone: bool) -> None:
    payload = make_payload(tmp_path)
    packages = tmp_path / "packages"
    folder = packages / "desk-pet-artifact"
    commit, digest = _make_desk_pet(folder)
    if standalone:
        options = {"desk_pet": (folder, "desk-pet", "2.0.0")}
    else:
        ids = ["a2a", "external-input", "memory", "persona", "voice-input"]
        for package_id in ids:
            _make_function_package(packages, package_id, package_id)
        options = {"function_packages_dir": packages,
                   "function_package_sources": {package_id: "b" * 40 for package_id in ids}}
    summary = pack_once(payload, tmp_path / "out", **options)
    assert len(summary["function_packages"]) == (1 if standalone else 6)
    with zipfile.ZipFile(summary["zip"]) as archive:
        manifest = json.loads(archive.read(pack.MANIFEST_NAME))
        assert manifest["sources"]["desk_pet"] == commit
        package = next(item for item in manifest["function_packages"] if item["id"] == "desk-pet")
        assert package["version"] == "2.0.0"
        assert package["protocol"] == "2"
        assert package["source_commit"] == commit
        assert package["entry_sha256"] == digest
        path = "mods-packages/desk-pet/desk-pet.exe"
        for records in [package["files"], manifest["files"]]:
            assert next(item for item in records if item["path"] == path)["sha256"] == digest
        assert hashlib.sha256(archive.read(path)).hexdigest() == digest
        assert f"mods-packages/desk-pet/{pack.DESK_PET_BUILD_SOURCE}" not in archive.namelist()


@pytest.mark.parametrize("problem", ["missing-source", "changed-binary", "conflicting-source"])
def test_desk_pet_rejects_inconsistent_build_source(tmp_path: Path, problem: str) -> None:
    payload = make_payload(tmp_path)
    packages = tmp_path / "packages"
    folder = packages / "desk-pet"
    _make_desk_pet(folder)
    sources = {}
    if problem == "missing-source":
        (folder / pack.DESK_PET_BUILD_SOURCE).unlink()
        sources["desk-pet"] = "c" * 40
    elif problem == "changed-binary":
        _write(folder, "desk-pet.exe", b"changed")
    else:
        sources["desk-pet"] = "d" * 40
    with pytest.raises(pack.PackError, match="桌宠构建|桌宠源码"):
        pack_once(payload, tmp_path / "out", function_packages_dir=packages,
                  function_package_sources=sources)
    assert not (payload / "mods-packages").exists()


def test_pre_staged_desk_pet_cannot_bypass_provenance(tmp_path: Path) -> None:
    payload = make_payload(tmp_path, {"mods-packages/desk-pet/desk-pet.exe": b"MZ pet"})
    with pytest.raises(pack.PackError, match="缺少桌宠构建来源"):
        pack_once(payload, tmp_path / "out")


def _make_function_package(root: Path, folder: str, package_id: str) -> Path:
    directory = root / folder
    _write(directory, "bin/my entry.exe", b"MZ entry")
    _write(directory, "mod.toml", (
        f'id = "{package_id}"\nname = "功能包"\nversion = "1.2.3"\n'
        'schema = 2\napi_version = 1\nkind = "process"\nprotocol = "2"\n'
        'entry = "bin/my entry.exe"\ndepends = "helper@1, support"\n'
    ).encode("utf-8"))
    return directory


def test_multiple_function_packages_record_metadata_and_hashes(tmp_path: Path) -> None:
    payload = make_payload(tmp_path)
    packages = tmp_path / "功能包 暂存"
    _make_function_package(packages, "z release", "first")
    _make_function_package(packages, "a release", "second")
    summary = pack_once(payload, tmp_path / "out", function_packages_dir=packages,
                        function_package_sources={"first": "a" * 40, "second": "b" * 40})
    assert summary["function_packages"] == ["first", "second"]
    assert not (payload / "mods").exists()
    with zipfile.ZipFile(summary["zip"]) as archive:
        manifest = json.loads(archive.read(pack.MANIFEST_NAME))
        first = manifest["function_packages"][0]
        assert first["source_commit"] == "a" * 40
        assert first["entry"] == "bin/my entry.exe"
        assert first["dependencies"] == ["helper@1", "support"]
        assert first["version"] == "1.2.3"
        assert first["protocol"] == "2"
        for package in manifest["function_packages"]:
            for item in package["files"]:
                assert hashlib.sha256(archive.read(item["path"])).hexdigest() == item["sha256"]


@pytest.mark.parametrize("problem", ["missing-entry", "duplicate", "missing-source"])
def test_invalid_function_package_does_not_stage_files(tmp_path: Path, problem: str) -> None:
    payload = make_payload(tmp_path)
    packages = tmp_path / "packages"
    folder = _make_function_package(packages, "first", "example")
    sources = {"example": "a" * 40}
    if problem == "missing-entry":
        (folder / "bin/my entry.exe").unlink()
    elif problem == "duplicate":
        _make_function_package(packages, "second", "example")
    else:
        sources.clear()
    with pytest.raises(pack.PackError):
        pack_once(payload, tmp_path / "out", function_packages_dir=packages,
                  function_package_sources=sources)
    assert not (payload / "mods-packages").exists()


@pytest.mark.skipif(os.name == "nt", reason="Windows 建 symlink 需要额外权限")
def test_payload_rejects_symlinks(tmp_path: Path) -> None:
    payload = make_payload(tmp_path)
    outside = tmp_path / "outside.bin"
    outside.write_bytes(b"secret")
    (payload / "extra.bin").symlink_to(outside)
    with pytest.raises(pack.PackError, match="符号链接"):
        pack_once(payload, tmp_path / "out")


def test_cli_returns_two_on_validation_error(tmp_path: Path, capsys) -> None:
    payload = make_payload(tmp_path, {".env": b"secret"})
    code = pack.main(
        ["pack", "--payload", str(payload), "--out", str(tmp_path / "out"), "--version", "0.8.0", "--variant", "noskin"]
    )
    assert code == 2
    assert "失败" in capsys.readouterr().err
