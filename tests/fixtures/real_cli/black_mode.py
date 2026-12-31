from black.mode import Mode, Preview, TargetVersion
import sys


def check(mode: Mode) -> None:
    print(mode.line_length, mode.preview, mode.unstable)
    print(len(mode.target_versions), len(mode.python_cell_magics), len(mode.enabled_features))
    # FEATURE CHECKS


def main(case: str) -> None:
    if case == "preview":
        mode = Mode(preview=True)
    elif case == "unstable":
        mode = Mode(unstable=True, line_length=50)
    elif case == "enabled":
        mode = Mode()
        mode.enabled_features.add(Preview.string_processing)
        mode.target_versions.add(TargetVersion.PY314)
        mode.python_cell_magics.add("example")
    elif case == "opt-in":
        mode = Mode(preview=True, line_length=100)
        mode.enabled_features.add(Preview.string_processing)
    else:
        mode = Mode()
    check(mode)
    check(Mode())


main(sys.argv[1])
