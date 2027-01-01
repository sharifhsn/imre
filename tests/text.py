"""Compare native text parsing, fixed regexes and bounded URL decoding with CPython."""

import argparse
import os
from pathlib import Path
import resource
import subprocess
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parent))
from comprehensions import require_result, run

FIXTURES = Path(__file__).resolve().parent / "fixtures" / "text"
REJECTED = {
    "query_nontext": "from urllib.parse import parse_qs\nprint(parse_qs(1))\n",
    "query_mixed_layouts": "from urllib.parse import parse_qs\nparse_qs('a=1')['a'].append(b'x')\n",
    "uuid_subclass_key": (
        "from uuid import UUID\nclass Ticket(UUID):\n    pass\n"
        "def lookup(key: UUID, query: UUID) -> str:\n    values: dict[UUID, str] = {key: 'found'}\n    return values[query]\n"
        "print(lookup(Ticket(int=1), UUID(int=1)))"
    ),
    "decimal_ordering": 'from decimal import Decimal\nprint(Decimal("1.00") < Decimal(1))',
    "decimal_float_equality": 'from decimal import Decimal\nprint(Decimal("1.00") == 1.0)',
    "decimal_fallback_invalid_call": (
        "from decimal import Decimal\n"
        "def compare(): return Decimal('1') == '1'\n"
        "def needs_int(value: int): pass\n"
        "def invalid(): needs_int('invalid')\n"
        "print(compare())"
    ),
    "formatter_unknown_export": "from _string import no_such_export",
    "formatter_unknown_neighbor": "import _string, missing_formatter_neighbor",
    "formatter_nested_argument": 'from _string import formatter_parser\ndef number(item: int) -> int:\n    return item\nformatter_parser(number("bad"))',
    "isalnum_union_descriptor_receiver": "def test(value: str | int) -> bool:\n    return str.isalnum(value)",
    "isalnum_nested_descriptor_argument": "def required(value: int) -> int:\n    return value\nstr.isalnum(required())",
    "ord_nested_argument": 'def required(x: str) -> str:\n    return x\nord(c=required())',
    "quote_from_bytes_unrelated_return": (
        'from urllib.parse import quote_from_bytes as escape\n'
        'def fetch() -> int:\n    return "wrong"\n'
        'print(escape(b"/"), fetch())'
    ),
    "splitlines_nested_argument": 'def number(value: int) -> int:\n    return value\n"x".splitlines(number("x"))',
    "isspace_nested_argument": 'def number(value: int) -> int:\n    return value\n"x".isspace(number("x"))',
    "splitlines_unproven_unpack": 'def lines(options: list[int]) -> list[str]:\n    return "x".splitlines(*options)',
    "expandtabs_deprecated_index": "class Width:\n    def __index__(self) -> bool:\n        return True\n'x'.expandtabs(Width())",
    "expandtabs_dynamic_args": "def run(args: list[int]) -> str:\n    return 'x'.expandtabs(*args)",
    "split_bytes": '"abc".split(b"b")',
    "split_wrong_limit": '"abc".split("b", True)',
    "split_duplicate": '"abc".split("b", sep="c")',
    "split_unknown_keyword": '"abc".split(limit=1)',
    "split_extra": '"abc".split("b", 1, 2)',
    "strip_keyword": '"abc".strip(chars="c")',
    "strip_wrong_type": '"abc".lstrip(1)',
    "startswith_mixed_tuple": '"abc".startswith(("x", 1))',
    "startswith_excess_bounds": '"abc".startswith("a", 0, 1, 2)',
    "endswith_keyword": '"abc".endswith(suffix="c")',
    "find_keyword": '"abc".find("a", start=0)',
    "find_excess_bounds": '"abc".find("a", 0, 1, 2)',
    "rfind_keyword": '"abc".rfind("a", end=1)',
    "bytes_affix_integer": 'b"abc".endswith(99, 0)',
    "bytes_count_string": 'b"abc".count("a")',
    "find_wrong_start": '"abc".find("a", 1.5)',
    "partition_keyword": '"abc".partition(sep="b")',
    "partition_missing": '"abc".partition()',
    "rpartition_keyword": '"abc".rpartition(sep="b")',
    "rpartition_missing": '"abc".rpartition()',
    "rpartition_extra": '"abc".rpartition("a", "c")',
    "rpartition_wrong_type": '"abc".rpartition(b"b")',
    "translate_sequence": 'def tr(table: list[str]) -> str:\n    return "a".translate(table)',
    "translate_counter_missing": 'from collections import Counter\ntable = Counter({97: 98})\n"a".translate(table)',
    "translate_nested_keyword": 'def number(value: int, /) -> int:\n    return value\n"a".translate(table=number(value=1))',
    "quote_safe_type": 'from urllib.parse import quote\nquote("abc", safe=1)',
    "unquote_codec_type": 'from urllib.parse import unquote\nunquote("abc", encoding=1)',
    "unquote_unknown_keyword": 'from urllib.parse import unquote\nunquote("abc", codec="ascii")',
    "unknown_url_export": "from urllib.parse import no_such_url_export",
    "escaped_unquote": 'from urllib.parse import unquote\ncallback = unquote',
    "unused_invalid_method": 'def unused(value: str) -> str:\n    return value.strip(chars="x")',
    "regex_unchecked_subscript": 'import re\nprint(re.match("x", "y")[0])',
    "regex_dynamic_subscript": 'import re\ndef bad(i: int):\n    if m := re.match("(x)", "x"):\n        print(m[i])',
    "regex_optional_rows": 'import re\nprint(re.findall("(yes|no)?:(.*)", ":"))',
    "regex_optional_subscript": 'import re\ndef bad() -> str:\n    for m in re.finditer("(x)?y", "y"):\n        return m[1]\n    return ""',
    "regex_rebound_wrong_type": 'import re\ndef f(new: int) -> None:\n    re.compile(new)\nf(1)',
    "regex_non_pattern": 'import re\nre.compile(17)',
    "regex_bytes_ignorecase": 'import re\nre.compile(b"x", re.IGNORECASE)',
    "regex_compiled_flags": 'import re\np = re.compile("x")\nre.search(p, "x", re.UNICODE)',
    "regex_search_bytes": 'import re\nre.search("x", b"x")',
    "regex_dynamic_group": 'import re\ndef bad(index: int) -> None:\n    if m := re.search("(x)", "x"):\n        m.group(index)',
    "regex_region_missing": 'import re\np = re.compile("x")\np.match(pos=1)',
    "regex_region_duplicate": 'import re\np = re.compile("x")\np.search("x",1,pos=0)',
    "regex_region_typestart": 'import re\np = re.compile("x")\np.match("x", "1")',
    "regex_region_typeend": 'import re\np = re.compile("x")\np.fullmatch("x",1,None)',
    "regex_region_unknown": 'import re\np = re.compile("x")\np.search("x",start=1)',
    "regex_region_overflow": 'import re\np = re.compile("x")\np.search("x",0,5,6)',
    "regex_region_nested": 'import re\np = re.compile("x")\np.match(b"x", len(3), 4)',
    "regex_region_unsupported": 'import re\np = re.compile("x")\np.finditer("xxx",1)',
    "regex_backreference": 'import re\nre.compile(r"(x)\\1")',
    "regex_interior_end_anchor": 'import re\nre.compile("x$y")',
    "regex_branch_group_arity": 'import re\ndef bad(first: bool) -> None:\n    if first:\n        match = re.match("(a)", "a")\n    else:\n        match = re.match("(a)(b)", "ab")\n    print(match.groups())',
    "regex_optional_group_as_str": 'import re\ndef bad() -> str:\n    if m := re.search("(?P<x>x)?z", "z"):\n        a, = m.groups()\n        return a\n    return ""',
    "regex_aliased_dict_as_str": 'import re\ndef bad() -> str:\n    match = re.search("(?P<x>x)", "x")\n    if match is None:\n        return ""\n    groups = match.groupdict()\n    alias = groups\n    alias["x"] = None\n    return groups["x"]',
    "regex_nested_repeat": 'import re\nre.compile("(x?)*")',
    "findall_dynamic": 'import re\ndef bad(p: str) -> None:\n    print(re.findall(p, "a"))',
    "fullmatch_dynamic": 'import re\ndef bad(p: str) -> None:\n    print(re.fullmatch(p, "x"))',
    "fullmatch_lookahead": 'import re\nre.fullmatch("(?=a)a", "a")',
    "finditer_nullable": 'import re\nre.finditer("a?", "a")',
    "sub_nullable_choice": 'import re\nre.sub("a?|b", "", "x")',
    "sub_nullable_lookahead": 'import re\nre.sub("x*(?=y)", "!", "xy")',
    "sub_variable_lookahead": 'import re\nre.sub("x(?=y+)", "!", "xy")',
    "findall_nullable_prefix": 'import re\nprint(re.findall("x*(?=y)", "xy"))',
    "search_capturing_suffix": 'import re\nprint(re.search("x(?=(y))", "xy") is None)',
    "search_unbounded_suffix": 'import re\nprint(re.search("x(?=y+)", "xy") is None)',
    "sub_hidden_group": 'import re\nre.sub("(x)(?=y)", r"\\2", "xy")',
    "subn_nullable_choice": 'import re\nre.compile("(a+|b)?").subn("!", "x")',
    "finditer_nullable_choice": 'import re\nre.finditer("a?|b", "x")',
    "repeat_nullable_choice": 'import re\nre.compile("(?:a?|b)+")',
    "sub_count_is_not_flags": 'import re\nre.sub("a", "b", "a", 8)',
    "subn_nullable": 'import re\nre.subn("a*", "x", "a")',
    "subn_invalid_group": 'import re\nre.subn("(a)", r"\\2", "none")',
    "escape_invalid_type": 'import re\nre.escape(42)',
    "purge_invalid_arity": 'import re\nre.purge("a")',
    "escaped_sub_group": "import re\nre.sub(re.escape(\"x\"), r\"\\1\", \"x\")",
    "escaped_sub_function": "import re\ndef escape(value: str) -> str: return \".\"\nre.sub(escape(\"x\"), \"r\", \"x\")",
    "escaped_sub_prefix": "import re\nre.sub(\".*\" + re.escape(\"x\"), \"\", \"\")",
    "escaped_sub_suffix": "import re\nre.sub(re.escape(\"x\") + \"$\", \"\", \"\")",
    "escaped_sub_rebind": "import re\ndef replace() -> str:\n    return re.sub(re.escape(\"x\"), text, \"xxx\")\ntext = \"a\"\ntext = \"b\"\nprint(replace())",
    "escaped_sub_bad_flags": "import re\nre.sub(re.escape(\"x\"), \"r\", \"X\", flags=re.IGNORECASE)",
    "escaped_sub_bytes": "import re\nre.sub(re.escape(b\"x\"), \"r\", \"x\")",
    "escaped_sub_unknown_template": "import re\ndef run(template: str) -> str:\n    return re.sub(re.escape(\"x\"), template, \"x\")\nprint(run(\"r\"))",
    "escaped_sub_arbitrary": "import re\ndef run(pattern: str) -> str:\n    return re.sub(pattern, \"\", \"\")\nprint(run(\".\"))",
    "sub_nullable": 'import re\nre.sub("x*", "!", "xxx")',
    # Only the text pattern can consume a character outside the byte range.
    "sub_text_after_bytes_layout": (
        "import re\n"
        r"bytes_pat = re.compile(br'(?:(?P<a>x)|[^\x00-\xff])?')" "\n"
        r"text_pat = re.compile(r'(?:(?P<a>x)|[^\x00-\xff])?')" "\n"
        "print(text_pat.sub('m', ''))"
    ),
    "sub_invalid_group": 'import re\nre.sub("(x)", r"\\2", "none")',
    "sub_unclosed_group": 'import re\nre.sub("(x)", r"\\g<1", "none")',
    "sub_dynamic_template": 'import re\ndef bad(s: str) -> str:\n    return re.sub("x", s, "x")',
    "regex_invalid_before_split": (
        'import re\nre.compile("[")\npattern = re.compile(b"x")\nprint(pattern.split(b"xy"))'
    ),
    "regex_invalid_unused": 'import re\ndef unused() -> None:\n    re.compile("[")',
}


def limit_address_space() -> None:
    cap = 128 * 1024 * 1024
    resource.setrlimit(resource.RLIMIT_AS, (cap, cap))


def limited_output(command: list[str]) -> bytes:
    result = subprocess.run(
        command,
        check=True,
        capture_output=True,
        preexec_fn=limit_address_space,
        timeout=60,
        # CPython runs in isolated mode and ignores this override.
        env={k: v for k, v in os.environ.items() if k != "PYTHONINTMAXSTRDIGITS"},
    )
    assert not result.stderr and result.stdout.startswith(b"MemoryError()\n"), result
    return result.stdout


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", required=True, type=Path)
    parser.add_argument("--runtime", required=True, type=Path)
    parser.add_argument("--python", default=sys.executable)
    parser.add_argument("--clang", default="clang")
    parser.add_argument("--lto-linker", type=Path)
    parser.add_argument("--target")
    parser.add_argument("--opt-levels", nargs="+", default=["0", "3"])
    parser.add_argument("--sanitize", action="store_true")
    args = parser.parse_args()
    if sys.flags.optimize:
        parser.error("validation requires assertions")
    compiler = str(args.compiler.resolve())
    flags = ["--quiet", "--runtime", str(args.runtime.resolve()), "--clang", args.clang]
    if args.target:
        flags += ["--target", args.target]
    if args.lto_linker:
        flags += ["--lto-linker", str(args.lto_linker.absolute())]
    if args.sanitize:
        flags += ["--sanitize"]
    checks = 0
    with tempfile.TemporaryDirectory(prefix="imre-text-") as directory:
        temporary = Path(directory)
        for source in sorted(FIXTURES.glob("*.py")):
            expected = run([args.python, "-I", "-B", str(source)], temporary)
            require_result(expected, None)
            for level in args.opt_levels:
                binary = temporary / f"{source.stem}-O{level}"
                built = run([
                    compiler, "build", str(source), "--module-root", str(source.parent),
                    "-o", str(binary), "--opt-level", level, *flags,
                ], temporary)
                require_result(built, None)
                actual = run([str(binary)], temporary)
                require_result(actual, None)
                assert actual.stdout == expected.stdout, (source.name, level, actual.stdout, expected.stdout)
                binary.unlink()
                checks += 1
        if sys.platform == "linux" and not args.sanitize:
            for source in sorted((FIXTURES.parent / "text_limits").glob("*.py")):
                expected = limited_output([args.python, "-I", str(source)])
                binary = temporary / source.stem
                for level in args.opt_levels:
                    built = run([compiler, "build", str(source), "-o", str(binary),
                                 "--opt-level", level, *flags], temporary)
                    require_result(built, None)
                    assert limited_output([str(binary)]) == expected, (source, level)
                    checks += 1
        for name, source in REJECTED.items():
            path = temporary / f"{name}.py"
            path.write_text(source + "\n", encoding="utf-8")
            result = run([compiler, "check", str(path)], temporary)
            assert result.returncode == 1 and result.stderr and "panicked" not in result.stderr, (name, result)
            checks += 1
    print(f"Passed {checks} text checks ({len(REJECTED)} rejections; optimization levels {args.opt_levels}; ASan={args.sanitize})")


if __name__ == "__main__":
    main()
