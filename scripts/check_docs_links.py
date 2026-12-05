#!/usr/bin/env python3
"""E 批（2026-12-06）：现行入口文档的相对链接 / 锚点检查。

范围刻意只含现行入口（README、CONTRIBUTING、SECURITY、DOC-MAP、CURRENT、0.8、
packaging 说明）。历史文档（docs/plans、docs/releases、docs/audit）按 DOC-MAP §4
的「历史文档不改链」口径不扫——死链在那里的含义是「这份文档写于移出之前」。

用法：
    python3 scripts/check_docs_links.py            # 默认入口集合
    python3 scripts/check_docs_links.py --all      # 扫 docs/**/*.md（可能很多历史死链）

退出码 0 = 全部命中；1 = 有坏链（打印 path:line -> target）。
"""
from __future__ import annotations

import argparse
import pathlib
import re
import sys

ENTRY_DOCS = [
    "README.md",
    "README.zh-CN.md",
    "CONTRIBUTING.md",
    "SECURITY.md",
    "docs/README.md",
    "docs/DOC-MAP.md",
    "docs/architecture/CURRENT.md",
    "docs/versions/0.8.md",
    "packaging/windows/RELEASE_NOTES.md",
    "packaging/windows/README.txt",
]

LINK_RE = re.compile(r"(!?)\[[^\]]*\]\(\s*(<[^>]+>|[^)\s]+)(?:\s+\"[^\"]*\")?\s*\)")


def strip_fenced_code(text: str) -> str:
    fence = chr(96) * 3
    out: list[str] = []
    in_fence = False
    for line in text.splitlines():
        if line.lstrip().startswith(fence):
            in_fence = not in_fence
            out.append("")
            continue
        out.append("" if in_fence else line)
    return "\n".join(out)


def slugify_heading(heading: str) -> str:
    """GitHub 风格 slug：小写、去标点、空格转连字符；保留 CJK / 字母数字 / - / _。"""
    s = heading.strip().lower()
    s = re.sub(r"[^\w\u4e00-\u9fff\- ]", "", s)
    s = s.replace(" ", "-")
    return s


def headings_of(path: pathlib.Path) -> set[str]:
    slugs: set[str] = set()
    for line in path.read_text(encoding="utf-8", errors="replace").splitlines():
        m = re.match(r"^(#{1,6})\s+(.*?)\s*#*\s*$", line)
        if m:
            slugs.add(slugify_heading(m.group(2)))
    return slugs


def check(docs: list[str], root: pathlib.Path) -> list[str]:
    problems: list[str] = []
    heading_cache: dict[pathlib.Path, set[str]] = {}
    for rel in docs:
        path = root / rel
        if not path.is_file():
            problems.append(rel + ": 入口文件不存在")
            continue
        text = strip_fenced_code(path.read_text(encoding="utf-8", errors="replace"))
        for lineno, line in enumerate(text.splitlines(), start=1):
            for match in LINK_RE.finditer(line):
                if match.group(1) == "!":
                    continue
                target = match.group(2).strip()
                if target.startswith("<") and target.endswith(">"):
                    target = target[1:-1].strip()
                if not target or target.startswith(("http://", "https://", "mailto:", "file:")):
                    continue
                if target.startswith("#"):
                    frag = target[1:]
                    if frag and frag not in headings_of(path):
                        problems.append(rel + ":" + str(lineno) + ": 锚点不存在 -> " + target)
                    continue
                file_part, _, frag = target.partition("#")
                if not file_part:
                    continue
                dest = (path.parent / file_part).resolve()
                if not dest.exists():
                    problems.append(rel + ":" + str(lineno) + ": 目标不存在 -> " + target)
                    continue
                if frag:
                    if dest.is_dir():
                        problems.append(rel + ":" + str(lineno) + ": 目录不能带锚点 -> " + target)
                        continue
                    if dest.suffix.lower() not in {".md", ".markdown"}:
                        continue
                    if dest not in heading_cache:
                        heading_cache[dest] = headings_of(dest)
                    if frag not in heading_cache[dest]:
                        problems.append(rel + ":" + str(lineno) + ": 目标锚点不存在 -> " + target)
    return problems


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--all", action="store_true", help="扫描 docs/**/*.md（含历史文档）")
    args = parser.parse_args()
    root = pathlib.Path(__file__).resolve().parent.parent
    docs = ENTRY_DOCS
    if args.all:
        docs = sorted(str(p.relative_to(root)) for p in (root / "docs").rglob("*.md"))
    problems = check(docs, root)
    if problems:
        print("坏链 " + str(len(problems)) + " 条：")
        for item in problems:
            print(" -", item)
        return 1
    print("ok (" + str(len(docs)) + " 份入口文档，相对链接与锚点全部命中)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
