"""desk-pet 拆分 P0 预言：裸核心的「无 D 普通构建」（2026-11-21）。

背景见 plan/PLAN-desk-pet-frontend-split-2026-11-21.md（P0 阶段）：
desk-pet 原生前端迁入独立仓库后，主仓**普通构建**（无 packed-mods 特性）
必须不引用 live2d-ai-mod-desk-pet——依赖只允许出现在打包脚本生成的临时树里。

本文件钉住三件事（全部是「现在为真、拆分后仍必须为真」的预言）：
1. `cargo metadata --no-deps` 的包列表不含 desk-pet crate；
2. workspace 根 Cargo.toml 与 crates/*/Cargo.toml 无 desk-pet path/git 依赖
   （源码级检查，比 metadata 更早红：不依赖 cargo 能跑）；
3. 静态工厂表缺省为空的既有断言（main.rs 的 mod_count_is_zero）仍在位
   （只做存在性检查，语义回归由 Rust 测试负责）。

运行成本：前两条是纯文本/子进程检查（秒级）；不跑编译。
"""
import json
import os
import re
import subprocess
import unittest

REPO_ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), ".."))

# desk-pet crate 名（一旦出现即违反「裸核心不引用 D」）。
DESK_PET_CRATE = "live2d-ai-mod-desk-pet"


def _cargo_metadata_packages():
    """`cargo metadata --no-deps` 的包名列表（失败时抛异常让用例红）。"""
    proc = subprocess.run(
        ["cargo", "metadata", "--no-deps", "--format-version", "1"],
        cwd=REPO_ROOT,
        capture_output=True,
        text=True,
        check=True,
    )
    meta = json.loads(proc.stdout)
    return [pkg["name"] for pkg in meta["packages"]]


class TestBareCoreHasNoDeskPet(unittest.TestCase):
    def test_cargo_metadata_lists_no_desk_pet_package(self):
        """预言①：workspace 包列表不含 desk-pet crate。"""
        packages = _cargo_metadata_packages()
        self.assertNotIn(
            DESK_PET_CRATE,
            packages,
            f"裸 workspace 出现了 {DESK_PET_CRATE}：拆分方向要求它只经打包临时树挂载",
        )

    def test_workspace_manifests_have_no_desk_pet_dependency(self):
        """预言②：根 + crates/*/Cargo.toml 无 desk-pet 依赖声明。"""
        manifests = [os.path.join(REPO_ROOT, "Cargo.toml")]
        crates_dir = os.path.join(REPO_ROOT, "crates")
        for entry in sorted(os.listdir(crates_dir)):
            path = os.path.join(crates_dir, entry, "Cargo.toml")
            if os.path.isfile(path):
                manifests.append(path)
        # 依赖形态：path / git / version（任何一种都算引用）。
        pattern = re.compile(r'live2d-ai-mod-desk-pet\s*=')
        for manifest in manifests:
            with open(manifest, encoding="utf-8") as f:
                text = f.read()
            self.assertNotRegex(
                text,
                pattern,
                f"{os.path.relpath(manifest, REPO_ROOT)} 声明了 desk-pet 依赖",
            )

    def test_default_factory_table_assertion_still_exists(self):
        """预言③：main.rs 的空工厂表断言（mod_count_is_zero）仍在位。

        它是「缺省二进制没有任何 Mod 工厂」的 Rust 侧守卫；这里只确认
        断言没被顺手删掉——语义回归由 cargo test 负责。
        """
        main_rs = os.path.join(REPO_ROOT, "crates", "live2d-ai-desktop", "src", "main.rs")
        with open(main_rs, encoding="utf-8") as f:
            text = f.read()
        self.assertIn(
            "mod_count_is_zero",
            text,
            "main.rs 的 mod_count_is_zero 断言不见了：裸核心「无工厂」守卫被破坏",
        )
        self.assertIn(
            "AVAILABLE_MOD_FACTORIES: &[&dyn live2d_ai_mod_system::ModFactory] = &[]",
            text,
            "缺省 AVAILABLE_MOD_FACTORIES 不再是空表：裸核心开始内置工厂了？",
        )


if __name__ == "__main__":
    unittest.main()
