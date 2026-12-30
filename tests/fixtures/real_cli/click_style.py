from click.termui import style
import sys


def run(case: str) -> None:
    try:
        if case == "plain":
            print(style("café 雪"))
        elif case == "empty":
            print(style("", reset=False))
        elif case == "integer":
            print(style(42, fg=0, bg=255))
        elif case == "boolean":
            print(style(False, bold=False, italic=True))
        elif case == "bytes":
            print(style(b"raw", fg="bright_blue", dim=True, blink=False))
        elif case == "none":
            print(style(None, fg="reset", bg="red", underline=False))
        elif case == "rgb":
            print(style("αβ", fg=(255, 17, 0), bg=(0, 47, 255), reset=False))
        elif case == "flags":
            print(
                style(
                    "x",
                    bold=True,
                    dim=False,
                    underline=True,
                    overline=True,
                    italic=False,
                    blink=True,
                    reverse=True,
                    strikethrough=False,
                )
            )
        elif case == "unknown":
            print(style("invalid", fg="turquoise"))
        elif case == "high":
            print(style("invalid", bg=256))
        elif case == "negative":
            print(style("invalid", fg=(23, -1, 31)))
        else:
            raise RuntimeError("unknown probe")
    except ValueError as exc:
        print(type(exc).__name__, str(exc))


run(sys.argv[1])
