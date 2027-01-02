"""Run compiler surveys and compact reference checks without dumping the IR."""

import argparse
import ast
import json
import os
import re
import shutil
import subprocess
import sys
import sysconfig
import tempfile
from pathlib import Path

from black_graph import digest, fingerprint, reference

HERE = Path(__file__).resolve().parent


def pytest_reference(site):
    with tempfile.TemporaryDirectory() as tmp:
        shutil.copyfile(HERE / "pytest_smoke.py", Path(tmp) / "test_smoke.py")
        result = subprocess.check_output(
            [sys.executable, "-BS", HERE / "pytest_entry.py"],
            cwd=tmp,
            env={
                **os.environ,
                "PYTHONPATH": str(site),
                "PYTEST_DISABLE_PLUGIN_AUTOLOAD": "1",
                "PYTEST_ADDOPTS": "",
            },
            timeout=30,
        )
    if b"2 passed" not in result or result.splitlines()[-1] != b"0":
        raise ValueError(result)
    return "2 passed"


def survey(args, path, site, lib):
    cmd = [args.compiler, "survey", path, "-C", "int-overflow=" + args.policy]
    if site:
        cmd.extend(["-I", site])
    if lib:
        cmd.extend(["--stdlib", args.stdlib])
    proc = subprocess.run(
        [args.time, "-f", "wall=%e cpu=%U sys=%S rss=%M", *cmd],
        capture_output=True,
        check=False,
        env={**os.environ, "IMRE_TIMINGS": "1"},
        timeout=180,
    )
    if proc.returncode:
        raise RuntimeError(proc.stderr.decode(errors="replace")[-2048:])
    record = json.loads(proc.stdout)
    if sum(record["issues_by_op"].values()) != record["issues"]:
        raise ValueError("issue coordinates lost")
    if sum(v[0] for v in record["by_module"].values()) != record["functions"]["live"]:
        raise ValueError("live functions lost")
    if record["first_blocker"] is not None and record["functions"]["verified_physical"]:
        raise ValueError("partial plan reported as verified")
    record["timing"] = {
        name: float(value)
        for name, value in re.findall(
            r"\b(frontend_us|verify_us|analysis_us|expansions|deferred|wall|cpu|sys|rss)=([0-9.]+)",
            proc.stderr.decode(),
        )
    }
    record["source"] = digest(path.read_bytes())
    print(
        path.stem,
        *(record["modules"][k] for k in ("discovered", "live", "locally_clear")),
        *(
            record["functions"][k]
            for k in ("discovered", "live", "locally_clear", "verified_physical")
        ),
        record["unresolved"],
        record["unbounded"],
        record["issues"],
        record["timing"]["wall"],
        flush=True,
    )
    return record


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path, required=True)
    parser.add_argument(
        "--stdlib", type=Path, default=Path(sysconfig.get_path("stdlib"))
    )
    parser.add_argument("--black", type=Path, help="Black source-only site-packages")
    parser.add_argument("--pytest", type=Path, help="pytest site-packages")
    parser.add_argument("--ast", action="store_true")
    parser.add_argument("--codon", type=Path, help="Codon checkout")
    parser.add_argument(
        "--codon-stdlib",
        action="store_true",
        help="Include Python stdlib sources for Codon programs",
    )
    parser.add_argument("--policy", choices=("python", "wrap64"), default="python")
    parser.add_argument("--time", default="/usr/bin/time", help="GNU time")
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    if not any((args.black, args.pytest, args.ast, args.codon)):
        parser.error("select an application or the Codon directory")
    if sys.version_info[:2] != (3, 14):
        parser.error("use the CPython 3.14 reference")
    apps = {}
    sites = {}
    info = {
        "python": sys.version.split()[0],
        "compiler": digest(args.compiler.read_bytes()),
        "affinity": sorted(os.sched_getaffinity(0)),
        "applications": apps,
        "sites": sites,
        "codon_stdlib": args.codon_stdlib,
    }
    print(
        "case modules live clear functions live clear verified bottom unbounded issues wall_s"
    )
    for name, site in [
        ("black", args.black),
        ("pytest", args.pytest),
        ("ast", args.ast),
    ]:
        if not site:
            continue
        path = HERE / (name + "_entry.py")
        if name == "ast":
            if subprocess.check_output([sys.executable, "-IBS", path]) != b"Module 1\n":
                raise ValueError("unexpected AST reference")
            site = None
        else:
            site = site.resolve()
            sites[name] = fingerprint(site)
            sites[name]["reference"] = (
                reference(site) if name == "black" else pytest_reference(site)
            )
        apps[name] = survey(args, path, site, True)
    if args.codon:
        programs = sorted((args.codon / "bench/codon").glob("*.py"))
        if not programs:
            parser.error("no Python programs found")
        for path in programs:
            apps[path.stem] = survey(args, path, None, args.codon_stdlib)
        # Codon's catalogue derives its NumPy suite from these run calls.
        # Keep all entries visible until there is an array backend and a
        # validated Python input path. Do not execute Codon source here.
        suite = args.codon / "bench/codon/npbench.codon"
        names = [
            ast.parse(line).body[0].value.args[0].attr
            for line in suite.read_text().splitlines()
            if line.startswith("run(")
        ]
        if not names or len(names) != len(set(names)):
            raise ValueError("unexpected NPBench catalogue")
        info["npbench"] = {"unsupported": names, "source": digest(suite.read_bytes())}
        print("NPBench arrays unsupported", len(names))
    if any((args.black, args.pytest, args.ast, args.codon_stdlib)):
        info["stdlib"] = fingerprint(args.stdlib)
    args.output.write_text(json.dumps(info, sort_keys=True) + "\n")


if __name__ == "__main__":
    main()
