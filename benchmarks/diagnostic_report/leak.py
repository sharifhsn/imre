"""Probe LeakSanitizer separately from AddressSanitizer and timings."""

from pathlib import Path
from argparse import Namespace
import sys
import argparse
import subprocess
import re

sys.path.insert(0, str(Path(__file__).resolve().parent))
from run import Run, digest, store

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("directory", type=Path)
parser.add_argument("--cpu", type=int)
args = parser.parse_args()
r = Run(
    Namespace(
        directory=args.directory,
        cpu=args.cpu,
        compiler=None,
        runtime=None,
        previous_compiler=None,
        previous_runtime=None,
    )
)
r.inputs(gate=True)
env = r.env | {"ASAN_OPTIONS": "detect_leaks=1:halt_on_error=1"}
Path("report.txt").write_bytes(b"")
test = subprocess.run(
    [r.bin / "tracked-asan", "100", "1"],
    capture_output=True,
    input=b"",
    env=env,
    timeout=240,
)
lines = test.stderr.decode(errors="replace").splitlines()
print("LeakSanitizer exit", test.returncode, flush=True)
print(*[line[:180] for line in lines[:5]], sep="\n")
summary = {
    "engine": "tracked-asan",
    "density": 100,
    "ASAN_OPTIONS": env["ASAN_OPTIONS"],
    "returncode": test.returncode,
    "stdout_matches": test.stdout == r.expected["stdout"].encode(),
    "report_matches": digest(Path("report.txt")) == r.expected["report_sha256"],
}
if test.returncode == 0:
    assert not test.stderr
    r.verify(test.stdout)
elif any(
    "LeakSanitizer has encountered a fatal error" in line for line in lines
) and any("ptrace" in line for line in lines):
    r.verify(test.stdout)
    summary["diagnostic"] = [
        re.sub(r"==[0-9]+==", "==PID==", line)
        for line in lines
        if "LeakSanitizer" in line or "ptrace" in line
    ]
else:
    (r.root / "unexpected-leak.log").write_bytes(test.stderr)
    raise RuntimeError("investigate unexpected sanitizer result before timing")
store(r.out / "leak.json", summary)
