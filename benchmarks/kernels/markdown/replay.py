"""Record escapeHtml calls in render order, including unchanged tokens."""

import inspect
import subprocess
from pathlib import Path
from unittest.mock import patch

REVISION = "eb4fdaf779cb0b0be24df2904dfc8861e6e90e64"


def capture(repo, source, smoke):
    install = "--markdown requires markdown-it-py==3.0.0 and mdurl==0.1.2"
    try:
        import markdown_it
        import mdurl
        from markdown_it import renderer
    except ImportError as exc:
        raise SystemExit(install) from exc
    if (markdown_it.__version__, mdurl.__version__) != ("3.0.0", "0.1.2"):
        raise SystemExit(install)

    def git(*args):
        return subprocess.check_output(["git", "-C", repo, *args]).decode()

    calls, fences = [], []
    escape = renderer.escapeHtml

    def record(text):
        if "\0" in text:
            raise ValueError("Cannot encode a token containing a NUL character")
        result = escape(text)
        calls.append((text, result))
        return result

    def highlight(text, *_):
        fences.append((text, escape(text)))
        return ""  # Let the renderer escape and record the call as usual.

    render = markdown_it.MarkdownIt("commonmark", {"highlight": highlight}).render
    paths = git("ls-tree", "-rz", "--name-only", REVISION).split("\0")
    with patch.object(renderer, "escapeHtml", record):
        for path in paths:
            if path.endswith(".md"):
                render(git("show", f"{REVISION}:{path}"))

    driver = Path(__file__).with_name("driver.py.in").read_text()
    source.write_text(inspect.getsource(escape) + "\n" + driver)

    def trace(name, pairs, passes):
        inputs, outputs = zip(*pairs)
        rounds = 1 if smoke else passes
        return {
            "group": ((name,), len(pairs), rounds),
            "stdin": "\0".join(inputs).encode(),
            "expected": "\0".join(outputs),
            "argv": [str(rounds)],
        }

    return trace("markdown_all", calls, 32), trace("markdown_fence", fences, 256)
