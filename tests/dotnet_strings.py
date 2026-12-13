"""Acceptance: str iteration and len() on the .NET backend match CPython, through the real `imre build`.

Builds each program with `imre build --target dotnet`, runs the DLL on the stock `dotnet` host and compares
stdout byte-for-byte with CPython. Inputs come from a file named on argv, so the compiler cannot fold them.
Covers the fused `for b in s.encode()` path (StringCursor.NextByte), `for c in s` (NextCodePoint/NextString)
and len() over ASCII, BMP, astral and empty strings.

usage: python3 tests/dotnet_strings.py --imre IMRE [--dotnet DOTNET] [--python PYTHON] [--keep DIR]
"""

import argparse
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

WORDS = ["", "abc", "café", "部品", "😀", "a😀b", "naïve façade", "𐍈\U0010ffff", "x" * 40, "é" * 17, "0123456789"]

PROGRAMS = {
    # The fused str -> UTF-8 byte loop. Sticks to the .NET backend's supported subset (f-string print, +=).
    "encode_bytes": """
import sys

def main() -> None:
    with open(sys.argv[1], "r", encoding="utf-8") as handle:
        words = handle.read().splitlines()
    total = 0
    for word in words:
        out = ""
        acc = 0
        count = 0
        for b in word.encode():
            out += f"{b},"
            acc = (acc * 31 + b) % 1000003
            count += 1
        total += acc
        print(f"{len(word)} {count} {out} {acc}")
    print(f"total {total}")

main()
""",
    # Iterating a str by character and len() repeatedly on the same object.
    "chars_and_len": """
import sys

def main() -> None:
    with open(sys.argv[1], "r", encoding="utf-8") as handle:
        words = handle.read().splitlines()
    for word in words:
        seen = ""
        steps = 0
        for c in word:
            seen += c + "|"
            steps += 1
        n = 0
        for _ in range(3):
            n += len(word)
        print(f"{len(word)} {n} {steps} {seen}")

main()
""",
    # Many short tokens through the fused loop: the telemetry_mixed shape (digits.encode() per token).
    "digit_tokens": """
import sys

def main() -> None:
    with open(sys.argv[1], "r", encoding="utf-8") as handle:
        text = handle.read()
    checksum = 0
    count = 0
    for token in text.split():
        value = 0
        for character in token.encode():
            if 48 <= character <= 57:
                value = value * 10 + character - 48
        checksum = (checksum * 131 + value) % 2147483647
        count += 1
    print(f"{count} {checksum}")

main()
""",
}


def digit_text() -> str:
    tokens = [str((i * 7919) % 100003) for i in range(5000)]
    tokens[17] = "12é4"  # non-ASCII inside a token must not desync the byte stream
    tokens[42] = "９９"  # fullwidth digits: three UTF-8 bytes each, none in 48..57
    return " ".join(tokens) + "\n"


def run(argv, **kw):
    return subprocess.run(argv, capture_output=True, **kw)


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--imre", required=True)
    ap.add_argument("--dotnet", default=os.environ.get("DOTNET", "dotnet"))
    ap.add_argument("--python", default=sys.executable)
    ap.add_argument("--keep", help="build directory to keep (default: a temporary one under /home)")
    args = ap.parse_args()

    base = Path(args.keep) if args.keep else Path(tempfile.mkdtemp(prefix="dotnet-strings-"))
    base.mkdir(parents=True, exist_ok=True)
    env = {k: v for k, v in os.environ.items() if k != "TMPDIR"}
    root = str(Path(args.dotnet).parent)
    # imre build finds the SDK through DOTNET; no shared compiler servers (they pin to the spawner's CPUs).
    env.update(DOTNET=args.dotnet, DOTNET_ROOT=root, PATH=f"{root}:{env.get('PATH', '')}", DOTNET_CLI_TELEMETRY_OPTOUT="1",
               UseSharedCompilation="false", MSBUILDDISABLENODEREUSE="1", DOTNET_CLI_USE_MSBUILD_SERVER="0")
    inputs = {"words": "\n".join(WORDS), "digits": digit_text()}
    for name, text in inputs.items():
        (base / f"{name}.txt").write_text(text, encoding="utf-8")
    data_for = {"encode_bytes": "words", "chars_and_len": "words", "digit_tokens": "digits"}

    failures = 0
    for name, source in PROGRAMS.items():
        src = base / f"{name}.py"
        src.write_text(source.lstrip(), encoding="utf-8")
        data = str(base / f"{data_for[name]}.txt")
        want = run([args.python, "-B", "-s", str(src), data], check=True).stdout
        out = base / "out" / name
        out.parent.mkdir(exist_ok=True)
        built = run([args.imre, "build", str(src), "--target", "dotnet", "-o", str(out)], env=env)
        if built.returncode != 0:
            print(f"FAIL {name}: imre build exited {built.returncode}\n{built.stderr.decode(errors='replace')[-2000:]}")
            failures += 1
            continue
        got = run([args.dotnet, str(out / f"{name}.dll"), data], env=env)
        if got.returncode != 0 or got.stdout != want:
            print(f"FAIL {name}: exit {got.returncode}")
            for i, (w, g) in enumerate(zip(want.splitlines(), got.stdout.splitlines())):
                if w != g:
                    print(f"  first diff at line {i + 1}\n  cpython: {w[:200]!r}\n  dotnet:  {g[:200]!r}")
                    break
            print(f"  lines cpython={len(want.splitlines())} dotnet={len(got.stdout.splitlines())}")
            print(got.stderr.decode(errors="replace")[-1500:])
            failures += 1
        else:
            print(f"ok   {name} ({len(want.splitlines())} lines)")

    if not args.keep and failures == 0:
        shutil.rmtree(base, ignore_errors=True)
    else:
        print(f"build dir kept: {base}")
    print("PASS" if failures == 0 else f"{failures} FAILED")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
