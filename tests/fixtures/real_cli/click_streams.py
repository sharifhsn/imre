"""Run the installed Click stream providers and public echo paths."""

import sys
from click import echo
from click._compat import _default_text_stdin, _default_text_stdout, _default_text_stderr
from click._compat import binary_streams, text_streams


def exercise(case: str) -> None:
    if case == "cache":
        first = _default_text_stdout()
        print(first is _default_text_stdout(), first is _default_text_stderr())
        print(_default_text_stderr() is _default_text_stderr())
    elif case == "read":
        source = _default_text_stdin()
        if source is not None:
            print(source.readline().strip())
            again = _default_text_stdin()
            if again is not None:
                print(again is source, again.readline().strip())
    elif case == "bytes":
        data = binary_streams["stdin"]().read()
        echo(data, nl=False)
    elif case == "table":
        print(text_streams["stdout"](None, None) is _default_text_stdout())
        print(text_streams["stderr"]("utf-8", None) is _default_text_stderr())
    elif case == "mixed":
        echo("café", nl=False)
        echo(b" plus bytes")
        echo("猫", err=True)
    elif case == "empty":
        echo(None, nl=False)
        echo()
    elif case == "ansi":
        echo("\x1b[32mgreen\x1b[0m")
        echo("\x1b[31mred\x1b[0m", err=True, color=True)
    else:
        raise RuntimeError("unknown stream case")


exercise(sys.argv[1])
