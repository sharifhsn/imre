"""Check each spelling at both recursion and visibility settings."""

import glob
import os
from pathlib import Path


def names(pattern: str, recursive: bool, hidden: bool) -> None:
    from glob import glob as matches

    print(
        matches(pattern, root_dir="sample", recursive=recursive, include_hidden=hidden)
    )
    print(
        glob.glob(
            pattern.encode(),
            include_hidden=hidden,
            recursive=recursive,
            root_dir=b"sample",
        )
    )


def flag(name: str, value: bool) -> bool:
    print(name)
    return value


def source() -> str:
    print("pattern")
    return "*.txt"


def root() -> str:
    print("root")
    return "sample"


def module_import(pattern: str) -> list[str]:
    import glob as local

    return local.glob(pattern)


os.mkdir("sample")
os.mkdir("sample/sub")
os.mkdir("sample/sub/nested")
os.mkdir("sample/.private")
for item in [
    "one.txt",
    "other.md",
    ".hidden",
    "中.py",
    "[abc",
    "sub/two.txt",
    "sub/.hidden2",
    "sub/nested/three.txt",
    ".private/four.txt",
    "x",
    "]",
    "a\nb",
]:
    Path("sample/" + item).write_text("here")
Path("sample/link").symlink_to("sub")
Path("sample/broken").symlink_to("absent")

for path in [
    "",
    "absent",
    "one.txt",
    "broken",
    "*",
    ".*",
    ".h*",
    "[.]hidden",
    "?",
    "?.py",
    "???.py",
    "*.txt",
    "sub/*",
    "sub/**",
    "sub/**/",
    "sub//**",
    "**",
    "**/",
    "**/*.txt",
    "**/two.txt",
    "**/nested",
    "**/nested/",
    "*/nested/three.txt",
    "*/nested/*",
    "*/nested/**",
    "*/*.txt",
    "*//*.txt",
    "no-such-directory/*.missing",
    "**/**",
    "**/**/",
    "**/**/three.txt",
    "**/**/nested/*",
    "**/**/two.txt",
    "**/.hidden*",
    "./**/*.txt",
    "./*/*",
    "sub//",
    "sub//two.txt",
    "sub///nested/*",
    "link/*",
    "link/**",
    "link/**/three.txt",
    ".private/**",
    "*/",
    "*[",
    "[[]*",
    "[ot]*",
    "[a-z]*",
    "[!a-z]*",
    "[!]]",
    "[bad",
    "*/../one.txt",
    "*/../*",
    "*/.",
    "*/..",
    "sub/**/*",
    "**/t*/*",
    "**/*/**",
    "**/.*",
    "*/**/.*",
    "*/**/*.txt",
    "*/**/nested/",
    "**/*/",
    "*/two.txt/",
    "./**//",
    ".////*/",
    "***",
    "*?*",
    "?*.py",
    "sub*//nested//three*",
    ".private/*",
    "sub/nested/",
    "*/*/three.txt",
    "[!a-z]*/*",
    "*/*/*.txt",
]:
    names(path, False, False)
    names(path, False, True)
    names(path, True, False)
    names(path, True, True)

print(module_import("sample/*/*.txt"))
print(
    glob.glob(
        include_hidden=flag("hidden", True),
        pathname=source(),
        recursive=flag("recursive", False),
        root_dir=root(),
    )
)
print(glob.glob("**/*.txt", root_dir=Path("sample")))
print(glob.glob("sample/*/**/three.txt", recursive=True))
print(glob.glob("sample/sub//two.txt"))
print(glob.glob("missing\x00"))
try:
    glob.glob("bad\x00/*")
except ValueError as exc:
    print(str(exc))
