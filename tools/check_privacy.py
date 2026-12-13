#!/usr/bin/env python3
"""Zero-PII privacy gate for the SuMo Rust workspace."""

from __future__ import annotations

import os
import re
import sys
from pathlib import Path

IGNORED_DIRS = {
    ".git",
    "target",
    "release",
    ".superpowers",
    ".worktrees",
    "__pycache__",
    "node_modules",
    "dist",
    "dist-electron",
}

IGNORED_FILES = {
    ".git",
    "Cargo.lock",
    "pnpm-lock.yaml",
    "package-lock.json",
}

BINARY_EXTS = {
    ".png",
    ".jpg",
    ".jpeg",
    ".webp",
    ".ico",
    ".icns",
    ".deb",
    ".woff",
    ".woff2",
}

ALLOWED_EMAIL_DOMAINS = {
    "sumo-cube.invalid",
    "cubebase-linux.invalid",
    "example.invalid",
    "example.com",
    "users.noreply.github.com",
}

HOME_PATH_RE = re.compile(
    r"(?:/home/[a-zA-Z0-9._-]+|/Users/[a-zA-Z0-9._-]+|[A-Za-z]:\\{1,2}Users\\{1,2}[a-zA-Z0-9._-]+)"
)
EMAIL_RE = re.compile(r"\b[a-zA-Z0-9._%+-]+@([a-zA-Z0-9.-]+\.[a-zA-Z]{2,})\b")
QQ_RE = re.compile(r"(?:QQ群|QQ号|Q群)\s*[:：]?\s*\d{6,12}", re.IGNORECASE)
DONATE_RE = re.compile("donate" + "[-_](?:wechat|alipay)|收款" + "码|打赏" + "码", re.IGNORECASE)
DONATE_BINARY_RE = re.compile("donate" + "[-_](?:wechat|alipay)", re.IGNORECASE)
SECRET_RE = re.compile(
    r"(?:\b(?:ghp_[A-Za-z0-9]{30,}|sk-[A-Za-z0-9]{20,}|AKIA[0-9A-Z]{16})|"
    r"-----BEGIN (?:RSA |OPENSSH |EC )?PRIVATE KEY-----)"
)


def scan_content_for_pii(content: str, relative_path: str) -> list[str]:
    """Scan text content for personal or machine-sensitive data across all 5 rules."""
    violations: list[str] = []
    for idx, line in enumerate(content.splitlines(), start=1):
        for match in HOME_PATH_RE.findall(line):
            if "[" in match or "<" in match or "..." in match:
                continue
            violations.append(
                f"{relative_path}:{idx} contains absolute user home path ({match})"
            )

        for email_match in EMAIL_RE.finditer(line):
            domain = email_match.group(1).lower()
            if domain not in ALLOWED_EMAIL_DOMAINS:
                violations.append(
                    f"{relative_path}:{idx} contains non-placeholder email ({email_match.group(0)})"
                )

        if QQ_RE.search(line):
            violations.append(f"{relative_path}:{idx} contains personal QQ identifier")

        if DONATE_RE.search(line) and not relative_path.startswith("docs/"):
            violations.append(
                f"{relative_path}:{idx} contains donation/payment asset reference"
            )

        if SECRET_RE.search(line):
            violations.append(
                f"{relative_path}:{idx} contains potential secret/private key"
            )

    return violations


def walk_files(root_dir: Path) -> list[tuple[Path, str, bool]]:
    """Collect scannable files under root_dir while skipping ignored directories and binaries."""
    results: list[tuple[Path, str, bool]] = []
    for dirpath, dirnames, filenames in os.walk(root_dir):
        dirnames[:] = sorted(d for d in dirnames if d not in IGNORED_DIRS)
        for name in sorted(filenames):
            if name in IGNORED_FILES:
                continue
            full_path = Path(dirpath) / name
            rel = full_path.relative_to(root_dir).as_posix()
            ext = full_path.suffix.lower()
            if ext in BINARY_EXTS:
                if DONATE_BINARY_RE.search(name):
                    results.append((full_path, rel, True))
                continue
            results.append((full_path, rel, False))
    return results


def scan_repository(root_dir: Path) -> tuple[int, list[str]]:
    """Scan all eligible files in the repository and return (file_count, violations)."""
    files = walk_files(root_dir)
    violations: list[str] = []
    for full_path, rel, forbidden_binary in files:
        if forbidden_binary:
            violations.append(f"{rel}: forbidden donation image asset")
            continue
        content = full_path.read_text(encoding="utf-8", errors="replace")
        violations.extend(scan_content_for_pii(content, rel))
    return len(files), violations


def main() -> int:
    repo_root = Path(__file__).resolve().parent.parent
    file_count, violations = scan_repository(repo_root)
    if violations:
        print(
            f"[check-privacy] FAILED with {len(violations)} violation(s):",
            file=sys.stderr,
        )
        for v in violations:
            print(f"  - {v}", file=sys.stderr)
        return 1
    print(
        f"[check-privacy] PASS — scanned {file_count} files, 0 personal/sensitive leaks found."
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
