"""Run the upstream telemetry differential on the packaged .NET application."""

import argparse
import json
import os
from pathlib import Path
import sys

from telemetry_validate import python_command, validate_commands


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("assembly", type=Path, help="managed DLL or NativeAOT executable")
    parser.add_argument("--aot", action="store_true", help="run the executable directly")
    parser.add_argument("--native", required=True, type=Path)
    parser.add_argument("--python", default=sys.executable)
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    assembly = str(args.assembly.resolve(strict=True))
    app = [assembly] if args.aot else [os.environ.get("DOTNET", "dotnet"), assembly]
    commands = {
        "cpython": python_command(args.python),
        "native": [str(args.native.resolve(strict=True))],
        ("dotnet-aot" if args.aot else "dotnet"): app,
    }
    report = validate_commands(commands)
    if args.output:
        args.output.write_text(json.dumps(report, indent=2) + "\n")
    print(f"{report['cases']} cases matched across {', '.join(report['engines'])}")
    if report["output_device"]:
        print("/dev/full write failure matched across all engines")


if __name__ == "__main__":
    main()
