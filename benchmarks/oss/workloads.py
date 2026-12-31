"""Stage real inputs and declare the complete outputs of each timed job."""

import ast
import csv
import errno
import gzip
import json
import math
import os
import re
import shutil
import subprocess
from dataclasses import dataclass, field, replace
from hashlib import sha256
from pathlib import Path

import biopython
import gpu
import weblate

LPA = (
    "pangenome/odgi/fb43f0817d8f3b81ce854f111d6daed8c4c8cbf4/test/LPA.gfa",
    "9017b433f35b604bdcafd9339318f1649585bceda4ccf263f1ee1f16adf0cdf3",
)
PANGENOMES = {
    "poales": (
        "hubner-lab/MineGraph/b8c9ebfd7511d968d8f2ce763a39a83f2242d473/data/subgraph.gfa.gz",
        "2e910a52fbe656ec46b145f0f21d869653fcd9e30ce4e3a36f95058eba4a420e",
    ),
    "mhc": (
        "at-cg/PHI/910f42890ff79837d6a89a504cb04fd4b553b0b8/test/MHC_4.gfa.gz",
        "d4e37769721af8a50f278e783f502584214386e577cbda31b578c44cb64ddfe7",
    ),
}


@dataclass(frozen=True)
class Repetitions:
    """Repeat a batch in one process. One pass produces the same output."""

    passes: int
    calls_per_pass: int


@dataclass
class Job:
    name: str
    calls: list[list[str]]
    outputs: dict[str, str | None]  # None requires the input file to be removed.
    stdin: Path | None = None
    in_place: dict[str, bytes] = field(default_factory=dict)
    inputs: tuple[Path, ...] = ()
    env: dict[str, str] = field(default_factory=dict)
    cwd: Path | None = None
    stderr: str = ""
    status: int = 0
    absolute_path_output: str | None = None
    absolute_path_count: int = 1
    creates_directory: Path | None = None
    input_pins: dict[str, dict[str, str]] = field(default_factory=dict)
    checks: tuple["Job", ...] = ()
    python_only: bool = False  # Acceptance input outside the Rust reference's domain.
    repetitions: Repetitions | None = None
    traceback: str = (
        ""  # Untimed checks can require an exact traceback or the final line.
    )

    def with_passes(self, passes):
        return replace(self, calls=[[*args, str(passes)] for args in self.calls])


def graph_inputs(work, name, cache):
    """Stage LPA at two scales, then each larger upstream graph without replication."""
    source = work / "LPA.gfa"
    shutil.copyfile(cache.raw(*LPA), source)
    yield "small", name, graph_input(source, name)
    yield "large", f"{name}-64x", replicate_lpa(source, name, 64)
    yield from pangenome_inputs(work, name, cache)


def pangenome_inputs(work, name, cache):
    for key, pin in PANGENOMES.items():
        source = work / f"{key}.gfa"
        with gzip.open(cache.raw(*pin)) as inp, source.open("wb") as out:
            shutil.copyfileobj(inp, out)
        yield key, f"{name}-{key}", graph_input(source, name)


def graph_input(source, name):
    if name == "graphaligner":
        return source
    dest = source.with_suffix(".txt")
    with source.open(encoding="ascii") as inp, dest.open("w", encoding="ascii") as out:
        for line in inp:
            if line.startswith("L\t"):
                row = line.split("\t", 4)
                print(row[1], row[3], file=out)
    return dest


def merging_tables(spec, work, cache):
    """Weight each MHC segment by its sequence length and merge linked segments."""
    weights = []
    links = []
    with gzip.open(cache.raw(*PANGENOMES["mhc"]), "rt", encoding="ascii") as inp:
        for line in inp:
            if line.startswith("S\t"):
                row = line.rstrip("\n").split("\t", 3)
                if int(row[1]) != len(weights) + 1 or row[2] == "*":
                    raise ValueError(
                        "Expected consecutive MHC IDs and segment sequences"
                    )
                weights.append(str(len(row[2])))
            elif line.startswith("L\t"):
                row = line.split("\t", 4)
                links.append(f"{row[1]} {row[3]}\n")
    # The first link joins segments 1 and 2.
    path = work / "tables.txt"
    for label, counts, queries, outputs in (
        (f"{spec['name']}-minimum", weights[:2], links[:1], spec["minimum"]),
        (spec["name"], weights, links, {"stdout": spec["stdout"]}),
    ):
        with path.open("w", encoding="ascii") as out:
            print(len(counts), len(queries), file=out)
            print(" ".join(counts), file=out)
            out.writelines(queries)
        yield Job(label, [[]], outputs, stdin=path, inputs=(path,))


def substring_equality(spec, work, cache):
    """Test extensions of recurring eight-base seeds on the CHM13 MHC walk."""
    segments = {}
    with gzip.open(cache.raw(*PANGENOMES["mhc"])) as inp:
        for line in inp:
            if line.startswith(b"S\t"):
                row = line.rstrip(b"\n").split(b"\t", 3)
                segments[row[1]] = row[2]
            elif line.startswith(b"W\tCHM13\t"):
                walk = line.rstrip(b"\n").split(b"\t")[6]
                if not walk.startswith(b">") or b"<" in walk:
                    raise ValueError("Expected forward segments in CHM13 walk")
                sequence = b"".join(segments[n] for n in walk[1:].split(b">"))[:250_000]
                break
        else:
            raise ValueError("Missing CHM13 walk")

    previous = {}
    queries = []
    expected = sha256()
    lengths = (16, 32, 64)
    for b in range(len(sequence) - max(lengths) + 1):
        seed = sequence[b : b + 8]
        a = previous.get(seed)
        previous[seed] = b
        if a is not None:
            length = lengths[b % len(lengths)]
            queries.append(f"{a} {b} {length}\n")
            equal = sequence[a : a + length] == sequence[b : b + length]
            expected.update(b"Yes\n" if equal else b"No\n")
    if expected.hexdigest() != spec["stdout"]:
        raise ValueError("Direct substring comparisons differ from pinned answers")
    path = work / "queries.txt"
    with path.open("w", encoding="ascii") as out:
        print(sequence.decode("ascii"), len(queries), sep="\n", file=out)
        out.writelines(queries)
    return Job(
        spec["name"], [[]], {"stdout": spec["stdout"]}, stdin=path, inputs=(path,)
    )


def replicate_lpa(source, name, copies):
    records = [
        line.split("\t")
        for line in source.read_text(encoding="ascii").splitlines()
        if line.startswith(("S\t", "L\t"))
    ]
    width = max(int(row[1]) for row in records if row[0] == "S")
    dest = source.parent / f"{name}-{copies}x.txt"
    with dest.open("w", encoding="ascii") as out:
        for i in range(copies):
            for row in records:
                if name == "odgi":
                    if row[0] == "L":
                        print(
                            i * width + int(row[1]), i * width + int(row[3]), file=out
                        )
                else:
                    fields = row.copy()
                    fields[1] = f"g{i}n{row[1]}"
                    if row[0] == "L":
                        fields[3] = f"g{i}n{row[3]}"
                    print("\t".join(fields), file=out)
    return dest


def cmake_keywords(work):
    # The generated CMake.qhp is not checked in. Recreate the keyword
    # section from the command and variable manuals used to build it.
    lines = ['<QtHelpProject version="1.0">', "<filterSection>", "<keywords>"]
    for manual in ("cmake-commands.7.rst", "cmake-variables.7.rst"):
        text = (work / manual).read_text(encoding="utf-8")
        for kind, name in re.findall(
            r"^   /(command|variable)/([\w-]+)$", text, re.MULTILINE
        ):
            ref = f"{kind}/{name}.html#{kind}:{name}"
            lines.append(f'    <keyword name="{kind}" ref="{ref}"/>')
    lines.extend(["</keywords>", "</filterSection>", "</QtHelpProject>"])
    return ("\n".join(lines) + "\n").encode()


def kaldi_text(work):
    # Use disjoint TED talks for vocabulary and held-out text.
    csv.field_size_limit(2**23)
    vocab = set()
    with (
        (work / "transcripts.csv").open(encoding="mac_roman", newline="") as inp,
        (work / "text").open("w", encoding="ascii") as out,
    ):
        for i, talk in enumerate(csv.DictReader(inp)):
            if i == 640:
                break
            text = talk["transcript"].replace("’", "'")
            for sentence in re.split(r"[.!?\n]", text):
                words = re.findall(r"[A-Z]+(?:'[A-Z]+)?", sentence.upper())
                if i < 128:
                    vocab.update(words)
                elif words:
                    print(" ".join(words), file=out)
    (work / "vocab").write_text("\n".join(sorted(vocab)) + "\n", encoding="ascii")


def kaldi_scores(work):
    # The Broadcast News recipe generates its own score file. Approximate
    # its utterance names and vary the sign and size of each decimal score.
    with (work / "ratio").open("w", encoding="ascii") as out:
        for i in range(262_144):
            kind = "speech" if i % 4 else "music"
            score = (i * 7919 % 20_000 - 10_000) / 1000
            print(f"bn{i // 256}-{kind}-{i % 256 + 1}", f"{score:.3f}", file=out)


def transcripts(source, dest):
    # The public TED corpus uses Mac Roman. Approximate TED-LIUM's separated
    # suffixes without modifying the script or claiming to reproduce its STM.
    csv.field_size_limit(2**23)
    with (
        source.open(encoding="mac_roman", newline="") as inp,
        dest.open("w", encoding="utf-8") as out,
    ):
        for talk in csv.DictReader(inp):
            for text in re.split(r"(?<=[.!?])\s+|[\r\n]+", talk["transcript"]):
                text = " ".join(text.replace("’", "'").split())
                if text:
                    text = re.sub(
                        r"(?<=[a-z])('(?:s|t|d|ll|re|ve|m)\b)",
                        r" \1",
                        text,
                        flags=re.IGNORECASE,
                    )
                    print(text, file=out)


def verkko_alignments(work, long_paths=False):
    def gaf(i, path, quality):
        return f"r{i}\t100\t0\t100\t+\t{path}\t100\t0\t100\t99\t100\t{quality}\n"

    reads = range(120_000 if long_paths else 40_000)
    (work / "selected").write_text("".join(f"r{i}\n" for i in reads if i % 11))
    (work / "gaps").write_text("".join(f"r{i}\t>A<B\n" for i in reads[::7]))
    if long_paths:
        # Overlapping walks of 4 to 20 nodes, with a cut every 31 nodes.
        nodes = [f"{'<' if n % 3 else '>'}n{n}" for n in range(4096)]
        walks = ["".join(nodes[i : i + 4 + i % 17]) for i in range(len(nodes) - 19)]
        patched = "".join(
            gaf(n + 1, nodes[n] + "_cut1", 60) for n in range(0, len(nodes), 31)
        )
    else:
        walks = [">A<B", ">A<C", ">A<C"]
        patched = gaf(1, ">A>B_cut", 60)
    (work / "patched").write_text(patched)
    with (work / "original").open("w") as out:
        out.writelines(gaf(i, walks[i % len(walks)], 19 + i % 5) for i in reads)


def verkko_coverage(spec, work, cache):
    def job(suffix, graph, gaf, expected):
        return Job(
            spec["name"] + suffix,
            [[graph.name]],
            {"stdout": expected},
            stdin=gaf,
            inputs=(graph, gaf),
        )

    def chain(file, count, sequence):
        nodes = [f"v{i:06}" for i in range(count)]
        with file.open("w") as f:
            print("H\tVN:Z:1.0", file=f)
            f.writelines(f"S\t{n}\t{sequence}\n" for n in nodes)
            f.writelines(f"L\t{a}\t+\t{b}\t+\t0M\n" for a, b in zip(nodes, nodes[1:]))
        return nodes

    def row(name, path, size, start=0, clip=0):
        end = size - clip
        n = end - start
        return f"{name}\t{n}\t0\t{n}\t+\t{path}\t{size}\t{start}\t{end}\t{n}\t{n}\t60\n"

    # Overlapping read placements with exactly representable partial coverage.
    graph, gaf = work / "reads.gfa", work / "reads.gaf"
    nodes = chain(graph, 4096, "ACGT" * 1024)
    with gaf.open("w") as f:
        for i in range(8192):
            count = 1 + i % 32
            offset = (37 * i) % (len(nodes) - count + 1)
            span = nodes[offset : offset + count]
            path = "<" + "<".join(reversed(span)) if i & 32 else ">" + ">".join(span)
            f.write(row(f"read{i}", path, count * 4096, 512, 1024))
    yield job("", graph, gaf, spec["stdout"])

    # Identical graph, visits and output. Vary only how the walk is partitioned.
    graph = work / "chain.gfa"
    nodes = chain(graph, 32768, "A")
    for count in (16, len(nodes)):
        gaf = work / f"{count}.gaf"
        with gaf.open("w") as f:
            for i in range(0, len(nodes), count):
                path = ">" + ">".join(nodes[i : i + count])
                f.write(row(f"path{i}", path, count))
        yield job(f"-{count}", graph, gaf, spec["chain_stdout"])

    # Full haplotype walks are an extreme path-length test.
    graph, gaf = work / "mhc.gfa", work / "mhc.gaf"
    with gzip.open(cache.raw(*PANGENOMES["mhc"])) as inp, graph.open("wb") as out:
        shutil.copyfileobj(inp, out)
    with graph.open() as inp, gaf.open("w") as out:
        for line in inp:
            if line.startswith("W\t"):
                _, sample, hap, _, start, end, path = line.rstrip("\n").split("\t")[:7]
                out.write(row(f"{sample}#{hap}", path, int(end) - int(start)))
    yield job("-mhc", graph, gaf, spec["mhc_stdout"])


def grpc_sources(work):
    # banned_functions.py requires a tree with over 18,000 files. Hard
    # links save disk space while exercising every read and check.
    src = work / "src"
    src.mkdir()
    sample = src / "sample.cc"
    sample.write_text(
        "#include <grpcpp/grpcpp.h>\nvoid example() { absl::LogInfo(); }\n"
    )
    for i in range(18_000):
        (src / f"example{i}.cc").hardlink_to(sample)


def utterance_manifest(work):
    # Repeated durations exercise both sort-key and heap tie breaking.
    with (
        (work / "wav.scp").open("w", encoding="utf-8") as manifest,
        (work / "durations").open("w", encoding="ascii") as lengths,
    ):
        for i in range(25_000):
            key = f"spk{i % 97:02d}-utt{i:05d}"
            print(key, f"音声/{key}.wav", file=manifest)
            print(key, (i * 433 % 2017) / 8, file=lengths)


DIGITS_AT_LIMIT = "9" * 4300


def digit_limit_error(detail=""):
    return (
        f"ValueError: Exceeds the limit (4300 digits) for integer string conversion{detail}; "
        "use sys.set_int_max_str_digits() to increase the limit\n"
    )


def bed_errors(work, prefix, outputs, *bad_rows):
    """Each malformed row must preserve the output of all preceding rows."""
    case = Job(
        "malformed", [[]], outputs, status=1, traceback="exact", python_only=True
    )
    checks = []
    for name, row, error in bad_rows:
        path = work / (name + ".stdin")
        path.write_text(prefix + row, encoding="utf-8")
        checks.append(replace(case, name=name, stdin=path, stderr=error))
    return tuple(checks)


def vcflib_inputs(spec, work, cache):
    pos = 2**128
    good = f"chr1\t{pos}\tα\tCAT\n"
    expected = f"chr1\t{pos - 1}\t{pos + 2}\tα\n"
    checks = bed_errors(
        work,
        good,
        {"stdout": sha256(expected.encode()).hexdigest()},
        ("missing-allele", "chr1 2 n", "IndexError: list index out of range\n"),
        (
            "parse-limit",
            f"chr1 {DIGITS_AT_LIMIT}1 n AAA",
            digit_limit_error(": value has 4301 digits"),
        ),
        # Parsing succeeds, but adding the allele length gives end a 4301st digit.
        ("format-limit", f"chr1 {DIGITS_AT_LIMIT} n AAA", digit_limit_error()),
    )
    for fixture in spec["input"]:
        pin = {k: fixture[k] for k in ("source", "sha256")}
        path = cache.raw(pin["source"], pin["sha256"])
        if pin["source"].endswith(".gz"):
            vcf = work / (fixture["name"] + ".vcf")
            with gzip.open(path) as src, vcf.open("wb") as dst:
                shutil.copyfileobj(src, dst)
            path = vcf
        yield Job(
            f"{spec['name']}-{fixture['name']}",
            [[]],
            {"stdout": fixture["stdout"]},
            stdin=path,
            inputs=(path,),
            input_pins={"vcf": pin},
            checks=checks,
        )
        checks = ()


def sized_inputs(spec, original):
    """Reuse the input path across sizes. Run untimed checks at the original size."""
    job = replace(original, checks=())
    (path,) = job.inputs
    block = path.read_bytes()
    # Galaxy's id_only mode needs a FASTA title even without any sequence.
    path.write_bytes(b">r\n" if job.name == "galaxy-length" else b"")
    yield replace(job, name=f"{job.name}-minimum", outputs=spec["minimum"])
    path.write_bytes(block)
    yield original
    path.write_bytes(block * 64)
    yield replace(job, name=f"{job.name}-64x", outputs=spec["large"])
    if job.name == "galaxy-fastq":
        with path.open("w", encoding="ascii") as out:
            seq = "ACGT" * 37 + "AG"
            for i in range(262_144):
                out.write(f"read{i}\t{seq}\t{'!' * 150}\n")
            out.write("bad\n")
        yield replace(job, name="galaxy-fastq-150bp", outputs=spec["long"])


def executable_sidecars(dist, published, sums, expected):
    """Write sidecars whose bytes match the GitHub release assets."""
    manifest = json.loads(published)
    checksums = {
        file: digest
        for digest, file in (
            line.split(" *") for line in sums.decode().strip().splitlines()
        )
    }
    dist.mkdir()
    digests = []
    for archive, entry in sorted(manifest["artifacts"].items()):
        if entry["kind"] != "executable-zip":
            continue
        if not re.fullmatch(r"[\w.-]+\.(zip|tar\.gz)", archive):
            raise ValueError(f"Unexpected release filename: {archive}")
        checksum = checksums[archive]
        if entry.pop("checksums") != {"sha256": checksum}:
            raise ValueError(f"Manifest and sha256.sum disagree for {archive}")
        raw = f"{checksum}  {archive}\n".encode()
        digests.append(sha256(raw).digest())
        (dist / f"{archive}.sha256").write_bytes(raw)
        # Ruff tests is_file(); neither CLI opens the executable archive.
        (dist / archive).touch()
    if sha256(b"".join(digests)).hexdigest() != expected:
        raise ValueError("Sidecars differ from GitHub release asset digests")
    return (json.dumps(manifest, indent=2) + "\n").encode(), len(digests)


def dist_checksums(spec, work, cache):
    """Require the published manifest byte for byte and check the failure paths."""
    name = spec["name"]
    project = spec["source"].split("/")[1]
    pins = {key: spec[key] for key in ("manifest", "sums")}
    published, sums = (
        cache.fetch(pin["source"], pin["sha256"]).read_bytes() for pin in pins.values()
    )
    dist = work / "dist"
    original, count = executable_sidecars(
        dist, published, sums, spec["sidecars_sha256"]
    )
    last = max(dist.glob("*.sha256")).name

    def case(directory, output, stdout="", stderr="", status=0, traceback=""):
        return Job(
            name if directory == "dist" else f"{name}-{directory}",
            [["--manifest", "manifest.json", "--artifacts-dir", directory]],
            {
                "stdout": sha256(stdout.encode()).hexdigest(),
                "manifest.json": sha256(output).hexdigest(),
            },
            in_place={"manifest.json": original},
            env={"CHECKSUM_PROJECT": project},
            stderr=stderr,
            status=status,
            traceback=traceback,
        )

    def failure(directory, error, traceback="exact"):
        return case(
            directory, original, stderr=error + "\n", status=1, traceback=traceback
        )

    (work / "empty").mkdir()
    shutil.copytree(dist, work / "malformed")
    (work / "malformed" / last).write_bytes(b"bad\n")
    if project == "uv":
        report = f"patched {count} artifact checksum(s) in manifest.json"
        job = case("dist", published, stderr=report + "\n")
        shutil.copytree(dist, work / "warning")
        (work / "warning/unmatched.sha256").touch()
        warning = "warning: checksum file unmatched.sha256 does not match any artifact in manifest.json\n"
        checks = [
            case(
                "warning",
                published,
                stderr=warning + report + " (1 checksum file(s) skipped)\n",
            ),
            failure(
                "empty", "error: no artifact checksums were patched from empty", ""
            ),
        ]
        reason = "unexpected sha256 length"
    else:

        def archive_report(n):
            return f"patched {n} archive checksum(s) in manifest.json\n"

        job = case("dist", published, stdout=archive_report(count))
        shutil.copytree(dist, work / "omitted")
        archive = last.removesuffix(".sha256")
        (work / "omitted" / archive).unlink()
        partial = json.loads(published)
        del partial["artifacts"][archive]["checksums"]
        shutil.copytree(dist, work / "missing")
        (work / "missing" / last).unlink()
        checks = [
            case(
                "omitted",
                (json.dumps(partial, indent=2) + "\n").encode(),
                stdout=archive_report(count - 1),
            ),
            failure("empty", "ValueError: no executable archives found in empty"),
            failure(
                "missing",
                f"FileNotFoundError: [Errno 2] No such file or directory: 'missing/{last}'",
                traceback="last-line",
            ),
        ]
        reason = "invalid SHA-256 checksum"
    checks.append(
        failure("malformed", f"ValueError: {reason} in malformed/{last}: 'bad'")
    )
    # Also exercise setdefault on an existing object whose digest must change.
    stale = json.loads(published)
    stale["artifacts"][last.removesuffix(".sha256")]["checksums"]["sha256"] = "0" * 64
    checks.append(
        replace(
            job,
            name=name + "-stale",
            in_place={"manifest.json": json.dumps(stale).encode()},
        )
    )
    return replace(job, input_pins=pins, checks=tuple(checks))


def uv_locks(spec, work, cache):
    name = spec["name"]
    pins = spec["input"]
    locks = [cache.raw(item["source"], item["sha256"]) for item in pins]
    if name == "uv-trampoline":
        workspace, current, stale = locks
        shutil.copyfile(workspace, work / "Cargo.lock")
        trampoline = "crates/uv-trampoline/Cargo.lock"
        (work / trampoline).parent.mkdir(parents=True)
        yield Job(
            name,
            [[]],
            {"stdout": spec["stdout"]},
            in_place={trampoline: current.read_bytes()},
            input_pins={"workspace": pins[0], "trampoline": pins[1]},
        )
        yield Job(
            name + "-mismatch",
            [[]],
            {"stdout": spec["mismatch_stdout"]},
            in_place={trampoline: stale.read_bytes()},
            input_pins={"workspace": pins[0], "trampoline": pins[2]},
            status=1,
            stderr=spec["mismatch_stderr"],
        )
        return

    # Recreate the two upstream lockfile diffs without a remote or user hooks.
    env = {
        "PATH": os.defpath,
        "HOME": str(work),
        "GIT_CONFIG_NOSYSTEM": "1",
        "GIT_CONFIG_GLOBAL": os.devnull,
        "GIT_ATTR_NOSYSTEM": "1",
        "GH_REPOSITORY": "astral-sh/uv",
    }

    def git(*args):
        subprocess.run(["git", *args], cwd=work, env=env, check=True, timeout=30)

    git("init", "-q", "--template=")
    git("config", "user.name", "Benchmark")
    git("config", "user.email", "benchmark@example.invalid")
    for lock in locks:
        shutil.copyfile(lock, work / "Cargo.lock")
        git("add", "Cargo.lock")
        git("commit", "-qm", "Cargo.lock")

    refs = dict(zip(("HEAD~2", "HEAD^", "HEAD"), pins, strict=True))
    for suffix, base, head, status in (
        ("", "HEAD^", "HEAD", 0),
        ("-unchanged", "HEAD", "HEAD", 0),
        ("-rejected", "HEAD~2", "HEAD^", 1),
    ):
        yield Job(
            name + suffix,
            [[base, head]],
            {"stdout": spec["rejected_stdout"] if status else sha256(b"").hexdigest()},
            input_pins={"base": refs[base], "head": refs[head]},
            status=status,
            env=env,
        )


def scipy_boost(spec, work, cache):
    """Convert two disjoint sets of Boost.Math tables using the same binary."""
    dest = Path("scipy/special/tests/data/boost")

    def stage(dataset, subdir=""):
        cwd = work / subdir
        src = cwd / "boostmath/test"
        src.mkdir(parents=True)
        outputs = {"stdout": dataset["stdout"]}
        pins = {}
        for item in dataset["input"]:
            path = src / Path(item["source"]).name
            pins[path.name] = {k: item[k] for k in ("source", "sha256")}
            shutil.copyfile(cache.raw(item["source"], item["sha256"]), path)
            table = dest / f"{path.stem}_ipp" / f"{path.stem}.txt"
            outputs[str(Path(subdir) / table)] = item["output_sha256"]
        return Job(
            spec["name"] + ("-" + subdir if subdir else ""),
            [[]],
            outputs,
            cwd=cwd,
            creates_directory=cwd / dest,
            inputs=tuple(src / name for name in pins),
            input_pins=pins,
        )

    primary = stage(spec)
    bad = work / "bad"
    bad_src = shutil.copytree(work / "boostmath/test", bad / "boostmath/test")
    broken = bad_src / "ibeta_large_data.ipp"
    broken.write_bytes(broken.read_bytes().replace(b", 1210>", b", 1211>", 1))
    # This basename must be skipped even though it sorts before the bad table.
    shutil.copyfile(broken, bad_src / "beta_small_data.ipp")
    partial = {"stdout": spec["bad_count_stdout"]}
    for table, digest in primary.outputs.items():
        if table != "stdout":
            partial[f"bad/{table}"] = (
                None if Path(table).stem == broken.stem else digest
            )
    case = Job(
        "scipy-boost-bad-count",
        [[]],
        partial,
        cwd=bad,
        creates_directory=bad / dest,
        status=1,
        stderr="ValueError: parsed data: 1210, expected 1211\n",
        traceback="exact",
    )
    yield replace(primary, checks=(case,))
    yield stage(spec["larger"], "6200")


def biopython_pwm(spec, work, cache):
    def read(pin):
        return cache.raw(pin["source"], pin["sha256"]).read_bytes()

    matrix = biopython.log_odds(read(spec["motif"]))
    weights = work / "matrix"
    weights.write_text("".join(f"{x!r}\n" for row in matrix for x in row))
    plasmid = b"".join(read(spec["plasmid"]).splitlines()[1:])

    def stage(case, sequence, mode, *, timed=False):
        path = work / case
        path.write_bytes(sequence)
        scores, hits = biopython.reference(matrix, sequence)
        digest = sha256(scores).hexdigest()
        if case in ("published", "plasmid") and digest != spec[f"{case}_scores"]:
            raise ValueError(f"SRF reference disagrees with pinned {case} scores")
        stdout = hits if mode == "filter" else b""
        if mode == "recovery":
            stdout = b"scores array has incorrect data format ('d', expected 'f')\n"
        pins = {"matrix": spec["motif"]}
        command = [mode, case]
        repeats = None
        if timed:
            pins[case] = spec["plasmid"]
            windows = len(sequence) - len(matrix) + 1
            repeats = Repetitions(1 + math.ceil(2_000_000 / windows), 1)
        else:
            command.append("1")
        return Job(
            f"{spec['name']}-{case}-{mode}",
            [command],
            {"scores": digest, "stdout": sha256(stdout).hexdigest()},
            inputs=(path, weights),
            input_pins=pins,
            python_only=mode == "recovery",
            repetitions=repeats,
        )

    test = b"ACGTGTGCGTAGTGCGT"
    checks = (
        stage("published", test, "scan"),
        stage("ambiguous", b"AcGTgTGCGtaGTGCGTN", "filter"),
        stage("zero", plasmid[: len(matrix) - 1], "filter"),
        stage("published", test, "recovery"),
    )
    # Flanks of the first nonnegative site, at position 217.
    for case, dna in (("fragment", plasmid[208:240]), ("plasmid", plasmid)):
        job = stage(case, dna, "scan", timed=True)
        yield replace(job, checks=checks) if case == "fragment" else job
        yield stage(case, dna, "filter", timed=True)


def weblate_hash(spec, work, cache):
    edges = Job(
        "siphashc-arguments", [["edges"]], {"stdout": spec["edges"]}, python_only=True
    )
    for catalog in spec["catalog"]:
        pin = {k: catalog[k] for k in ("source", "sha256")}
        data = cache.raw(pin["source"], pin["sha256"]).read_bytes()
        messages = list(weblate.messages(data.decode()))
        if len(messages) != catalog["messages"]:
            raise ValueError(f"Unexpected message count for {pin['source']}")

        def stage(case):
            name = f"{spec['name']}-{catalog['name']}-{case}"
            path = work / name
            rows, mode = messages, case
            if case == "with-context":
                rows = [msg for msg in messages if msg.get("msgctxt")]
                mode = "content"
            if mode == "bulk":
                payload = data
                repeats = Repetitions(256, 1)
            else:
                fields = list(weblate.hash_inputs(rows, mode))
                if any("\0" in f for f in fields):
                    raise ValueError(f"{name} contains a NUL field separator")
                payload = "\0".join(fields).encode()
                # At least half a million timed hashes after the one-pass control.
                passes = 1 + math.ceil(500_000 / len(rows))
                repeats = Repetitions(passes, len(rows))
            path.write_bytes(payload)
            command = ["single" if mode in ("msgid", "target") else mode, name]
            if mode == "raw":
                command.append("1")
            return Job(
                name,
                [command],
                {"ids": catalog[case], "stdout": sha256(b"").hexdigest()},
                inputs=(path,),
                input_pins={name: pin},
                repetitions=repeats if mode != "raw" else None,
            )

        single = stage(catalog["single"])
        yield replace(single, checks=(stage("raw"),))
        if catalog["single"] == "target":
            yield replace(
                single, name=single.name + "-fresh", calls=[["fresh", single.name]]
            )
            yield replace(
                single,
                name=f"siphashc-{catalog['name']}-target-bytes-fresh",
                calls=[["fresh-bytes", single.name]],
                outputs={**single.outputs, "ids": catalog["target-bytes"]},
            )
        yield stage("content")
        if "with-context" in catalog:
            yield stage("with-context")
        if "bulk" in catalog:
            yield replace(stage("bulk"), checks=(edges,))


def prepare(spec, work, cache):
    owner, project, rev, _ = spec["source"].split("/", 3)
    repo = f"{owner}/{project}"
    name = spec["name"]
    if name == "weblate-hash":
        yield from weblate_hash(spec, work, cache)
        return
    if name == "biopython-pwm":
        yield from biopython_pwm(spec, work, cache)
        return
    if name == "scipy-boost":
        yield from scipy_boost(spec, work, cache)
        return
    if name == "vcflib-bed":
        yield from vcflib_inputs(spec, work, cache)
        return
    if name in ("uv-trampoline", "uv-lock-changes"):
        yield from uv_locks(spec, work, cache)
        return
    if name in ("uv-checksums", "ruff-checksums"):
        yield dist_checksums(spec, work, cache)
        return
    if repo in gpu.ARCHIVES:
        calls, outputs = gpu.prepare(repo, rev, work, cache.fetch)
        outputs["stdout"] = sha256(b"").hexdigest()
        yield Job(name, calls, outputs)
        return
    if name == "merging-tables":
        yield from merging_tables(spec, work, cache)
        return
    if name == "substring-equality":
        yield substring_equality(spec, work, cache)
        return
    if name == "keon-crossings":
        for key, label, path in pangenome_inputs(work, name, cache):
            yield Job(label, [[path.name]], spec[key], inputs=(path,))
        return
    if name in ("graphaligner", "odgi"):
        for key, label, path in graph_inputs(work, name, cache):
            args = (
                [path.name, "out.gfa", "names.txt"]
                if name == "graphaligner"
                else ["-a", path.name]
            )
            hashes = {"stdout": sha256(b"").hexdigest(), **spec[key]}
            yield Job(label, [args], hashes, inputs=(path,))
        return

    for item in spec.get("input", []):
        source = item["source"]
        if source.startswith("https://repo.maven.apache.org/maven2/"):
            path = cache.fetch(source, item["sha256"])
        else:
            path = cache.raw(source, item["sha256"])
        shutil.copyfile(path, work / Path(source).name)
    outputs = {"stdout": spec.get("stdout", sha256(b"").hexdigest())}
    outputs.update(spec.get("files", {}))
    job = Job(
        name,
        [spec.get("args", [])],
        outputs,
        status=spec.get("exit_status", 0),
        stderr=spec.get("stderr", ""),
    )
    for key in ("minimum", "large", "long"):
        if key in spec and spec[key].keys() != job.outputs.keys():
            raise ValueError(f"{job.name}: inconsistent outputs for {key}")
    if name == "godot-dotnet":
        for project in ("cs/src", "cs/other", "cs/.hidden"):
            root = work / project
            root.mkdir(parents=True)
            (root / "demo.csproj").touch()
        # Print each argument separately so incorrectly splitting a path fails.
        job.creates_directory = work / "modules"
        job.env = {"PATH": str(work)}
        stub = work / "dotnet"
        stub.write_text('#!/bin/sh\nprintf "%s\\n" "$GodotSkipGenerated" "$@"\n')
        stub.chmod(0o755)
    elif name == "grpc-banned":
        grpc_sources(work)
        header = work / "include/grpc/support/log.h"
        header.parent.mkdir(parents=True)
        header.write_text("void grpc_absl_log(void);\n")
    elif name == "grpc-deprecated":
        source = work / spec["source"].split("/", 3)[3]
        constants = {
            item.targets[0].id: ast.literal_eval(item.value)
            for item in ast.parse(source.read_text()).body
            if isinstance(item, ast.Assign)
            and item.targets[0].id in {"file_template", "expected_files"}
        }
        for path in constants["expected_files"]:
            header = work / path
            header.parent.mkdir(parents=True, exist_ok=True)
            rel = path.removeprefix("include/grpc++/")
            guard = re.sub(r"[./]", "_", rel.upper()).replace("+", "X")
            header.write_text(
                constants["file_template"]
                .replace("FILE_PATH_NAME_LOWER", rel.replace("+", "p"))
                .replace("FILE_PATH_NAME_UPPER", guard)
            )
            job.outputs[path + ".expected"] = None
        grpc_sources(work)
        (work / "src/demo.cc").write_text("#include <grpc++/grpc++.h>\n")
    elif name == "meson-copy":
        (work / "inputs/sub").mkdir(parents=True)
        (work / "inputs/name.txt").write_text("name = café\n")
        (work / "inputs/sub/π.bin").write_bytes(bytes(range(256)) * 256)
        job.creates_directory = work / "out"
    elif name == "openssl-helper":
        (work / "corpora/probe-seed").mkdir(parents=True)
        job.creates_directory = work / "corpora/probe"
        stub = work / "probe"
        stub.write_text(
            "#!/bin/sh\n"
            'test "$#" = 5 && test "$2" = "-artifact_prefix=$4/" &&\n'
            'test -d "$3" && test -d "$4" && test -d "$5" &&\n'
            'printf "%s\\n" "$1" > corpora/probe/called\n'
        )
        stub.chmod(0o755)
        job.absolute_path_output = "stdout"
        job.absolute_path_count = 5
    elif name == "binaryen":
        job.calls = [["optimize-instructions-mvp.wast"]]
    elif name == "cpython-md5":
        job.calls = [[Path(spec["input"][0]["source"]).name]]
    elif name == "llvm":
        job.calls = [
            [f"--format={fmt}", "lto.exports", fmt] for fmt in ("linux", "mac", "win")
        ]
    elif name == "cmake":
        job.calls = [["."]]
        job.in_place["CMake.qhp"] = cmake_keywords(work)
    elif name == "kaldi-filt":
        kaldi_text(work)
        job.calls = [["vocab", "text"]]
    elif name == "kaldi-scores":
        kaldi_scores(work)
        job.calls = [["ratio"]]
    elif name == "verkko":
        files = ("selected", "gaps", "patched", "original")
        paths = tuple(work / file for file in files)
        for label, key in [(name, "stdout"), (name + "-walks", "walks_stdout")]:
            verkko_alignments(work, long_paths=label != name)
            yield Job(label, [[*files, "20"]], {"stdout": spec[key]}, inputs=paths)
        return
    elif name == "verkko-coverage":
        yield from verkko_coverage(spec, work, cache)
        return
    elif name == "bazel-lock":
        generated = work / "generated"
        checked = work / "checked"
        job.inputs = (generated, checked)
        # A null or absent field must leave the generated field alone.
        generated.write_text(
            '{"facts":{"π":[1,true,null]},"factsVersions":{"β":-3}}', encoding="utf-8"
        )
        checked.write_text('{"facts":null}', encoding="ascii")
        yield replace(job, name=f"{name}-minimum", outputs=spec["minimum"])
        pin = work / "MODULE.bazel.lock"
        shutil.copyfile(pin, checked)
        lockfile = json.loads(pin.read_bytes())
        fresh = lockfile | {"facts": {"obsolete": "remove me"}}
        del fresh["factsVersions"]
        fresh["registryFileHashes"] = lockfile["registryFileHashes"].copy()
        fresh["registryFileHashes"].popitem()
        generated.write_text(json.dumps(fresh, indent=2), encoding="utf-8")
        yield job
        # Keep each extension's facts intact and give each copy its own ID.
        lockfile["facts"] = {
            f"{key}_{i}": value
            for i in range(32)
            for key, value in lockfile["facts"].items()
        }
        checked.write_text(json.dumps(lockfile, indent=2), encoding="utf-8")
        yield replace(job, name=f"{name}-32x", outputs=spec["large"])
        return
    elif name == "esp-rom":
        job.env = {"ESP_ROM_ELF_DIR": "/tools/roms/π"}
        targets = json.loads((work / "roms.json").read_bytes())
        job.calls = [[target] for target in targets] + [["unknown-target"]]
    elif name == "bazel-sha256":
        job.calls = [[Path(spec["input"][0]["source"]).name, "digest"]]
    elif name == "blender-tabs":
        job.stdin = work / "tabs.cc"
        job.stdin.write_text(
            "".join(
                f"int get_{i}() {{\n\treturn\t{i};\t// Étape {i} \t\n}}\n\n"
                for i in range(2048)
            ),
            encoding="utf-8",
        )
    elif name == "esp-libgcc":
        # Build an ELF symbol table for the real objdump. No target code runs.
        symbols = (
            '.section .iram0.text,"ax"\n__udivdi3: .byte 0\n'
            '.section .dram0.data,"aw"\n__clz_tab: .byte 1\n'
            '.section .flash.text,"ax"\n__adddf3: .byte 2\n'
        )
        symbols += "".join(f"helper_{i}: .byte 0\n" for i in range(4096))
        subprocess.run(
            ["as", "-o", work / "image.o"], input=symbols.encode(), check=True
        )
        job.calls = [
            ["--objdump", "objdump", "--elf-file", "image.o", "--double-in", "flash"]
        ]
    elif name == "godot-ci":
        job.calls = [["build.log"]]
        (work / "build.log").write_text(
            "Compiling module...\n" * 16384
            + "\x1b[31mERROR: LeakSanitizer:\x1b[0m detected memory leaks\n"
            + "Direct leak of 16 bytes\n#1 0x1234 (<unknown module>)\n#4 0xabcd\n"
            + "Indirect leak of 8 bytes\n#1 0x4321 libdriver.so\n",
            encoding="ascii",
        )
    elif name == "godot-copyright":
        job.in_place = {
            "sample.cpp": b"\n/**********/\n/* old */\n\n"
            + b"// Keep this comment.\n" * 1024,
            "node.h": b"\n#pragma once\n",
        }
        job.calls = [list(job.in_place)]
    elif name == "godot-format":
        body = "".join(f"int item_{i} = {i};\t\r\n" for i in range(8192))
        job.in_place = {
            "src.cpp": body.encode("utf-8-sig"),
            "sample.csproj": b"<Project> \n</Project>\n",
        }
        job.calls = [list(job.in_place)]
    elif name == "godot-headers":
        body = b"".join(f"int item_{i}();\n".encode() for i in range(1024))
        job.in_place = {
            "legacy.h": b"#ifndef OLD_H\n#define OLD_H\n" + body + b"#endif\n",
            "missing.h": b"/**********\n * header\n */\n\n" + body,
        }
        job.calls = [list(job.in_place)]
    elif name == "grpc-leaks":
        job.stdin = work / "refs.log"
        with job.stdin.open("w", encoding="ascii") as log:
            for i in range(8192):
                print(f"error.cc:37] a{i}: create", file=log)
                print(f"error.cc:42] realloc a{i} -> b{i}", file=log)
                if i % 3000:
                    print(f"error.cc:45] b{i}: 1 -> 0", file=log)
                print("transport.cc:32] connection closed", file=log)
    elif name == "meson-clean":
        job.calls = [["build", "o"]]
        for i in range(16):
            folder = f"build/lib{i}/src"
            (work / folder).mkdir(parents=True)
            for ext in ("c", "o"):
                path = f"{folder}/entry.{ext}"
                data = f"{i}\n".encode()
                job.in_place[path] = data
                job.outputs[path] = sha256(data).hexdigest() if ext == "c" else None
    elif name == "meson-tag":
        (work / "version.in").write_bytes(b'#define VERSION "@VERSION@"\n')
        job.calls = [
            [
                "version.in",
                "version.h",
                "unknown",
                ".",
                "@VERSION@",
                r"v(.*)",
                "printf",
                "v2.0.0-10-gdeadbeef\n",
            ]
        ]
    elif name == "meson-config":
        source = (work / "ac_converter.py").read_text(encoding="utf-8")
        names = re.findall(r"'(HAVE_\w+)':", source)
        names.extend(
            [
                "HAVE_SYS_TYPES_H",
                "HAVE_STDLIB_H",
                "HAVE_OTHER",
                "SIZEOF_VOID_P",
                "SIZEOF_SIZE_T",
            ]
        )
        (work / "config.h.meson").write_text(
            "\n" + "".join(f"#mesondefine {token}\n" for token in names)
        )
        job.calls = [["config.h.meson"]]
    elif name == "lwip-sarif":
        warnings = [{"defaultConfiguration": {"level": "warning"}}]
        errors = [{"defaultConfiguration": {"level": "error"}}]
        runs = [
            {
                "tool": {"driver": {"rules": warnings + errors}},
                "results": [{"ruleIndex": 0, "rule": {"index": 1}}] * 4096,
            },
            {
                "tool": {
                    "driver": {"rules": []},
                    "extensions": [{"rules": errors + warnings}],
                },
                "results": [{"rule": {"index": 1}}] * 4096
                + [{}, {"rule": {"index": 7}}],
            },
        ]
        (work / "report.sarif").write_text(json.dumps({"runs": runs}), encoding="utf-8")
        job.calls = [["report.sarif"]]
    elif name == "zephyr-errno":
        job.env = {"ZEPHYR_BASE": ".", "ZEPHYR_SDK_INSTALL_DIR": "."}
        codes = [f"#define {name} {n}\n" for n, name in sorted(errno.errorcode.items())]
        for header, rows in (
            ("lib/libc/minimal/include/errno.h", codes),
            (
                "gnu/arm-zephyr-eabi/arm-zephyr-eabi/include/sys/errno.h",
                reversed(codes),
            ),
        ):
            path = work / header
            path.parent.mkdir(parents=True)
            path.write_text("".join(rows), encoding="ascii")
    elif name == "systemd-dns-gperf":
        # Same extraction as systemd's generate-dns_type-list.sed.
        header = (work / "dns-type.h").read_text(encoding="utf-8")
        names = re.findall(r".* DNS_TYPE_(\w+)", header)
        (work / "dns_type-list.txt").write_text("\n".join(names) + "\n", encoding="ascii")
    elif name == "systemd-gperf":
        (work / "names").write_text("".join(f"CODE_{i}\n" for i in range(1000)))
        job.calls = [["error", "ERR_", "names", "<stddef.h>", '"errors.h"']]
        yield job
        # Reproduce generate-arphrd-list.sh with Clang's sorted macro order.
        header = (work / "if_arp.h").read_text(encoding="ascii")
        names = sorted(re.findall(r"^#define[ \t]+ARPHRD_(\w+)", header, re.M))
        (work / "arphrd-list.txt").write_text("\n".join(names) + "\n", encoding="ascii")
        job = Job(
            "systemd-arphrd",
            [["arphrd", "ARPHRD_", "arphrd-list.txt", "<linux/if_arp.h>"]],
            {"stdout": spec["arphrd_stdout"]},
        )
    elif name == "llvm-microtasks":
        job.calls = [["--max_args", "16", "--output", "cases.h"]]
    elif name == "micropython":
        # The generator itself contains quotes, backslashes and blank lines.
        shutil.copyfile(cache.raw(spec["source"], spec["sha256"]), work / "text")
        job.calls = [["text"]]
    elif name == "espnet-split":
        utterance_manifest(work)
        job.calls = [["--lengths", "durations", "wav.scp", *spec["files"]]]
    elif name == "glib-data":
        source = cache.raw(spec["source"], spec["sha256"]).read_bytes()
        (work / "data").write_bytes(source * 2048 + b"\xff\r\n\xc3\xa9\xe2\x82")
        job.calls = [["data", "source", "out.c"]]
        yield job
        for item in spec["input"]:
            header = Path(item["source"])
            dest = f"{header.stem}_as_data.h"
            yield Job(
                f"glib-{header.stem}",
                [[header.name, f"{header.stem}_code", dest]],
                {"stdout": outputs["stdout"], dest: item["output_sha256"]},
            )
        return
    elif name == "v8-asm":
        job.calls = [["x86-64.s", "inline.cc"]]
    elif name == "lldb-enum":
        job.calls = [["Dwarf.def", "--output", "include/SBLanguages.h"]]
    elif name == "espnet":
        job.stdin = work / "transcripts.txt"
        transcripts(work / "transcripts.csv", job.stdin)
    elif name == "vg":
        reads = (work / "sim.fq").read_bytes().splitlines(keepends=True)[1::4]
        (work / "reads.txt").write_bytes(b"".join(reads))
        job.calls = [["-i", "reads.txt", "-q", "I", "-n", "vg"]]
    elif name == "sra-tools":
        job.stdin = work / "sample1.fa.fastq.sam"
        yield job
        # Keep the SAM header once. The larger job exposes per-record costs.
        data = job.stdin.read_bytes()
        records = b"".join(
            line for line in data.splitlines(keepends=True) if not line.startswith(b"@")
        )
        large = work / "repeat.sam"
        with large.open("wb") as stream:
            stream.write(data)
            for _ in range(31):
                stream.write(records)
        job = Job(name + "-32x", [[]], {"stdout": spec["scaled_stdout"]}, large)
    elif name == "autocycler-summary":
        (work / "wiki").write_text(
            "## Assembly\n* [[Step 1: Load reads]]\n* [[Résumé]]\n"
        )
    elif name == "blender-bytes":
        numbers = ",".join(map(str, bytes(range(256)) * 128))
        (work / "icon.c").write_text("const char icon[] = {" + numbers + ",0};\n")
    elif name == "blender-comments":
        job.stdin = work / "comments"
        job.stdin.write_text("int n; // début\n  // alpha\n  // beta\n" * 2048)
    elif name == "clang-scan":
        (work / "scan.log").write_text(
            (
                "1 2 3 4 5 6 0.125 (50%) Analyzer total time\n"
                "7 The # of steps executed\n2 warnings generated.\n"
            )
            * 4096
        )
    elif name == "duckdb-extensions":
        job.creates_directory = work / "out"
        for group in ("release-core", "a", "b"):
            root = work / "artifacts" / f"{group}-extensions-test"
            for path in ("v1/j/δ", "v1/j-long", "v2/json"):
                dest = root / path
                dest.parent.mkdir(parents=True, exist_ok=True)
                dest.write_bytes(group.encode() + bytes(range(256)))
            if group == "release-core":
                (root / "v2/icu").write_bytes(b"core")
    elif name == "duckdb-html":
        src = work / "src/common/tree_renderer"
        src.mkdir(parents=True)
        job.inputs = ((work / "html_template.html").rename(src / "html_template.html"),)
        (work / "src/include/duckdb/common/tree_renderer").mkdir(parents=True)
        job.absolute_path_output = "stdout"
    elif name == "esp-softfloat":
        (work / "symbols").write_text(
            "".join(f"{i:08x} T foo_{i}\n" for i in range(8192))
            + "\n00000020 T __subsf3\n00000030 T __muldf3\n"
        )
    elif name in {"galaxy-fasta", "galaxy-length"}:
        (work / "in").write_text(
            "".join(f">seq{i} test\nACGT\n{'A' * (i % 11)}\n" for i in range(8192))
        )
        if name == "galaxy-length":
            job.inputs = (work / "in",)
    elif name == "galaxy-fastq":
        job.inputs = (work / "in",)
        (work / "in").write_text(
            "".join(f"read{i}\tGTCA\t!!!!\n" for i in range(8192)) + "bad\n"
        )
    elif name == "gcc-param":
        (work / "help").write_text(
            "  --param=inline-insns=  Limit inline instructions.\n"
            "  --param=x86-foo=  Target specific.\n"
            "  --param=branch-cost=  Cost of a branch.\n"
        )
        (work / "params.texi").write_text("@item inline-insns\n@itemx stale\n")
    elif name == "grpc-includes":
        (work / "src/core").mkdir(parents=True)
        (work / "src/core/local.h").touch()
        job.in_place["src/core/sample.cc"] = (
            b'#include "local.h" // comment\n#include "external.h"\n'
        )
    elif name == "grpc-tracers":
        (work / "src/core").mkdir(parents=True)
        (work / "doc").mkdir()
        (work / "src/core/trace.c").write_text(
            'GRPC_TRACER_INITIALIZER(true, "channel")\nGRPC_TRACER_INITIALIZER(false, "ping")\n'
        )
        (work / "doc/environment_variables.md").write_text("channel\nping\n")
    elif name == "libadwaita-palette":
        (work / "src/stylesheet").mkdir(parents=True)
        (work / "_palette.scss").rename(work / "src/stylesheet/_palette.scss")
        job.cwd = work / "doc/tools"
    elif name == "libvirt-pot":
        template = work / "libvirt.pot"
        job.inputs = (template,)
        job.input_pins = {template.name: spec["input"][0]}
        # Break two continuation lines in one message and a separate msgid.
        data = template.read_bytes()
        for placeholder, suffix in (
            (b"%1$s", b"/libvirt/virtlockd.conf"),
            (b"%2$s", b"/libvirt/virtlockd-sock"),
            (b"%1$s", b" (help keyword"),
        ):
            data = data.replace(placeholder + suffix, b"%s" + suffix, 1)
        (work / "bad.pot").write_bytes(data)
        expected = (
            b"src/locking/lock_daemon.c:756\n"
            b"        %s/libvirt/virtlockd.conf\\n\n"
            b"        %s/libvirt/virtlockd-sock\\n\n"
            b"tools/virsh.c:466\ntools/virt-admin.c:1242\n"
            b"   %s (help keyword '%2$s')\\n\n"
        )
        # A message without a closing msgstr is never reported by the checker.
        (work / "truncated.pot").write_bytes(b'#, c-format\nmsgid "%s"')
        job.checks = (
            Job(
                "non-positional-formats",
                [["bad.pot"]],
                {"stdout": sha256(expected).hexdigest()},
                status=1,
                stderr="Found 2 messages without permutable format strings!\n",
            ),
            Job("truncated-message", [["truncated.pot"]], outputs),
        )
    elif name == "libvirt-merge":
        (work / "base").write_text(
            "[Unit]\nDescription=Daemon\n[Service]\nExecStart=/usr/sbin/libvirtd\n"
            "[Install]\nWantedBy=multi-user.target\n"
        )
        (work / "extra").write_text(
            "[Service]\nRestart=always\n[Unit]\nAfter=network.target\n"
        )
    elif name == "numpy-docs":
        job.in_place["doc.tex"] = (
            b"\\section{numpy.fft}\r\ntext\n\\paragraph{numpy.random}\n\\subsection{other}\n"
            * 2048
        )
    elif name == "pytorch-hsa":
        for gpu_name in ("gfx942", "gfx950"):
            folder = work / "hsa" / gpu_name / "fmha_v3_bwd"
            folder.mkdir(parents=True)
            (folder / "z-1.co").write_bytes(bytes(range(256)) * 64)
            (folder / "a.co").write_bytes(bytes(range(17)))
        job.inputs = tuple(sorted((work / "hsa").rglob("*.co")))
        yield job
        for path in job.inputs:
            path.write_bytes(path.read_bytes() * 64)
        job = replace(job, name="pytorch-hsa-64x", outputs=spec["large"])
    elif name == "pytorch-ref":
        job.env = {"GITHUB_REF": "refs/heads/dev/π", "GITHUB_OUTPUT": "output"}
        job.in_place["output"] = b"preexisting=yes\n"
    elif name == "pytorch-wrap":
        for path in (
            "torch/a.h",
            "torch/data/π.hpp",
            "torch/csrc/stable/a.h",
            "pybind11/q.h",
        ):
            (work / "include" / path).parent.mkdir(parents=True, exist_ok=True)
            job.in_place["include/" + path] = b"#pragma once\n// keep\r\n"
    elif name == "ucsc-bed12":
        job.stdin = work / "input"
        job.inputs = (job.stdin,)
        rows = (
            "chr1\t215\t1032\tBAC-A\t500\t+\t2\t215,1000,\t40,32,\n"
            "chr2\t0\t1\tBAC-B\t0\t-\t1\t0\t1\n"
        ) * 4096
        job.stdin.write_text(rows)
        # The block start fits the parse limit. Its offset from chromStart does not.
        bad = f"chr1\t-{DIGITS_AT_LIMIT}\t1\tn\t0\t+\t1\t{DIGITS_AT_LIMIT}\t1"
        job.checks = bed_errors(
            work, rows, outputs, ("format-limit", bad, digit_limit_error())
        )
    elif name == "ucsc-variants":

        def variant(gene, mutation_id, pathogenic, loss_of_function):
            counts = [pathogenic] + ["0"] * 10 + [loss_of_function, ""]
            return (
                f"chr1\t42\t43\tA>G\t3\t.\t42\t43\t0\t{gene}\t{mutation_id}\t1-43-A-G\t"
                + "\t".join(counts)
                + "\told summary\n"
            )

        rows = (
            variant("GENE1", "rs42", "0", "1")
            + variant('A&B "α"', "5'<&lt;>", "2", "-1")
        ) * 4096
        job.stdin = work / "variants.bed"
        job.stdin.write_text(rows, encoding="utf-8")

        def malformed(label, row, message):
            path = work / label
            path.write_text(rows + row, encoding="utf-8")
            # Keep the valid rows' expected stdout when the last row fails.
            return replace(job, name=label, stdin=path, status=1, stderr=message)

        job.checks = (
            malformed("short-row", "chr1\n", "line 8193: 1 fields, expected 26\n"),
            malformed(
                "invalid-count",
                variant("GENE2", "rs43", "?", "0"),
                "line 8193: field 13 is not a count: ?\n",
            ),
        )
    elif name == "wireshark-ignore":
        job.stdin = work / "paths"
        job.stdin.write_text(
            "".join(
                f"packaging/{i}.py\nepan/dissectors/packet-{i}.c\n" for i in range(2048)
            )
            + "cli_main.c\nepan/dissectors/packet-http.c\n"
        )
    elif name in {"zephyr-strerror", "zephyr-strsignal"}:
        job.absolute_path_output = "build/out.h"
    elif name == "numpy-release":
        notes = work / "doc/source/release/2.3.2-notes.rst"
        notes.parent.mkdir(parents=True)
        notes.write_text("NumPy 2.3.2\n===========\n\nFix π.\n", encoding="utf-8")
        job.creates_directory = work / "release"
        # Keep the real cp. Require the copy to exist and capture Pandoc's arguments.
        job.env = {"PATH": str(work) + os.pathsep + os.defpath}
        stub = work / "pandoc"
        stub.write_text(
            '#!/bin/sh\ntest -f "$4" && printf "%s\\n" "$@" > release/README.md\n'
        )
        stub.chmod(0o755)
    elif name == "scipy-submodules":
        modules = work / ".gitmodules"
        modules.write_text(
            '[submodule "a"]\r\n\tpath = scipy/lib a\r\n'
            '[submodule "b"]\n\tpath = vendor/π\n path = ignored\n',
            encoding="utf-8",
        )
        job.absolute_path_output = "stdout"
        job.absolute_path_count = 4
    if "minimum" in spec:
        yield from sized_inputs(spec, job)
    else:
        yield job
