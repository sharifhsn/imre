from click.termui import _interpret_color
import sys


def run(case: str) -> None:
    try:
        if case == "name":
            print(_interpret_color("red"))
        elif case == "bright":
            print(_interpret_color("bright_cyan", 10))
        elif case == "reset":
            print(_interpret_color("reset"))
        elif case == "lower":
            print(_interpret_color(0))
        elif case == "upper":
            print(_interpret_color(255, 10))
        elif case == "rgb":
            print(_interpret_color((255, 0, 7)))
        elif case == "rgb-bg":
            print(_interpret_color((1, 2, 3), 10))
        elif case == "low":
            print(_interpret_color(-1))
        elif case == "high":
            print(_interpret_color(256))
        elif case == "unknown":
            print(_interpret_color("mauve"))
        elif case == "invalid-rgb":
            print(_interpret_color((0, 10, 256)))
        elif case == "negative-rgb":
            print(_interpret_color((-1, 20, 30)))
        else:
            raise RuntimeError("unknown probe")
    except ValueError as exc:
        print(type(exc).__name__, str(exc))


run(sys.argv[1])
