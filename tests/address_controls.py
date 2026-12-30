"""Linux address controls for generated Imre code and a Rust runtime load.

Build two system-allocator archives from the same sources. One is the usual
Cargo archive. Build the other with the CI sanitizer flags and an explicit
target triple. Both C clients are compiled and linked with Clang ASan.
This checks detection, never leak freedom. No invalid pointer is supplied.
"""
import argparse
from hashlib import file_digest, sha256
import json
import os
from pathlib import Path
import re
from subprocess import run
import sys
from tempfile import TemporaryDirectory
from time import perf_counter_ns


# The runtime checks the length before any allocation. With fewer than
# 128 input bytes it must preserve end and decline scalar promotion. Mark
# the caller-owned pointer *slot* so the first instrumented read of the
# end bound is detectable independently of libc or a bulk memory copy.
CLIENT = r"""
#include <stdint.h>
#include <stddef.h>
#include <stdio.h>

extern void __asan_poison_memory_region(void const volatile *, size_t);
extern void __asan_unpoison_memory_region(void const volatile *, size_t);
extern const uint32_t *imre_decode_scalars(const uint8_t *, const uint8_t **);

int main(int argc, char **argv) {
    static const uint8_t input[] = "sample";
    _Static_assert(sizeof(void *) == 8, "requires 64-bit target");
    _Alignas(8) const uint8_t *end = input + sizeof(input) - 1;
    if (argc == 2)
        __asan_poison_memory_region(&end, sizeof end);
    const uint32_t *out = imre_decode_scalars(input, &end);
    __asan_unpoison_memory_region(&end, sizeof end);
    if (out != NULL || end != input + sizeof(input) - 1)
        return 2;
    puts("unchanged");
    return 0;
}
"""

PROGRAM = '''class Row:
    def __init__(self, name: str) -> None:
        self.name = name

def render(row: Row) -> str:
    return "[" + row.name + "]"

print(render(Row("界")))
'''


def digest(path):
    with path.open("rb") as f:
        return file_digest(f, "sha256").hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True)
    for flag in ("compiler", "clang", "ordinary", "instrumented"):
        parser.add_argument("--" + flag, type=Path, required=True)
    args = parser.parse_args()
    tools = {k: p.resolve(strict=True) for k, p in vars(args).items() if k != "out"}
    if sys.platform != "linux" or not __debug__:
        parser.error("run on Linux with Python assertions enabled")
    initial = {name: digest(p) for name, p in tools.items()}
    assert initial["ordinary"] != initial["instrumented"]
    opts = "detect_leaks=0:halt_on_error=1:allow_user_poisoning=1:symbolize=0"
    with TemporaryDirectory() as home, args.out.open("x") as log:
        root = Path(home)
        env = dict(LANG="C.UTF-8", LC_ALL="C.UTF-8", PYTHONHASHSEED="0",
                   PYTHONDONTWRITEBYTECODE="1", TZ="UTC", HOME=home, TMPDIR=home,
                   ASAN_OPTIONS=opts, **{k: os.environ[k] for k in ("PATH", "LD_LIBRARY_PATH")
                                       if k in os.environ})

        def record(**fields):
            print(json.dumps(fields, sort_keys=True, separators=(",", ":")), file=log, flush=True)

        record(stage="context", tools=initial, python=digest(Path(sys.executable)),
               driver=digest(Path(__file__)), asan_options=opts, leak_check=False,
               generated=sha256(PROGRAM.encode()).hexdigest(),
               runtime_control=sha256(CLIENT.encode()).hexdigest())

        def call(stage, args, *, detect=False, expected=None):
            start = perf_counter_ns()
            p = run(args, cwd=root, env=env, capture_output=True, timeout=300)
            duration = perf_counter_ns() - start
            report = b"ERROR: AddressSanitizer: use-after-poison" in p.stderr
            ok = ((p.returncode != 0 and report and b"READ of size 8" in p.stderr
                   and not p.stdout) if detect else
                  (p.returncode == 0 and not p.stderr
                   and (expected is None or p.stdout == expected)))
            record(stage=stage, elapsed_ns=duration, status=p.returncode,
                   expected_detection=detect, detected=report, passed=ok,
                   stdout_sha256=sha256(p.stdout).hexdigest(),
                   stderr_sha256=sha256(p.stderr).hexdigest())
            if not ok:
                raise RuntimeError(f"{stage} exited {p.returncode}\n"
                                   + p.stderr.decode(errors="replace")[:1600])
            return p.stdout

        c = root / "load.c"
        c.write_text(CLIENT)
        for tag in ("ordinary", "instrumented"):
            binary = root / tag
            call("link-" + tag, [tools["clang"], "-O0", "-fsanitize=address",
                               "-fno-omit-frame-pointer", c, tools[tag], "-ldl", "-lpthread",
                               "-lm", "-lrt", "-lutil", "-Wl,--gc-sections", "-o", binary])
            record(stage="client-" + tag, binary=digest(binary))
            call("clean-" + tag, [binary], expected=b"unchanged\n")
            call("marked-" + tag, [binary, "mark"], detect=tag == "instrumented",
                 expected=b"unchanged\n")
        source = root / "program.py"
        source.write_text(PROGRAM)
        expected = call("oracle", [sys.executable, "-BSP", source], expected="[界]\n".encode())
        binary, ir = root / "native", root / "out.ll"
        call("compile", [tools["compiler"], "build", source, "--runtime", tools["instrumented"],
                         "--clang", tools["clang"], "--sanitize", "--quiet", "--no-cache",
                         "--opt-level", "0", "--emit-llvm", ir, "-o", binary])
        definitions = re.findall(r"^define .*", ir.read_text(), re.MULTILINE)
        checked = sum("sanitize_address" in line for line in definitions)
        bodies = [line for line in definitions if "@fn_" in line]
        record(stage="ir", definitions=len(definitions), sanitized_functions=checked,
               generated_functions=len(bodies),
               llvm=digest(ir), binary=digest(binary))
        assert bodies and all("sanitize_address" in s for s in bodies)
        call("native", [binary], expected=expected)
        assert initial == {name: digest(p) for name, p in tools.items()}
        record(stage="complete", passed=True)


if __name__ == "__main__":
    main()
