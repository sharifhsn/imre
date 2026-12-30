import subprocess


def child(command: list[str], directory: str, checked: bool) -> None:
    try:
        result = subprocess.run(
            command,
            cwd=directory,
            env={"ITEM": "compiled", "EMPTY": ""},
            capture_output=True,
            encoding="utf-8",
            text=True,
            check=checked,
        )
        print(result.returncode)
        print(repr(result.stdout))
        print(repr(result.stderr))
    except subprocess.CalledProcessError as failure:
        print(failure.returncode)
        print(repr(failure.stdout))
        print(repr(failure.stderr))
    except FileNotFoundError as missing:
        name = missing.filename
        assert isinstance(name, str)
        print("missing", name)
    except NotADirectoryError as bad:
        name = bad.filename
        assert isinstance(name, str)
        print("bad directory", name)


command = ["/bin/sh", "-c", 'printf "%s=%s" "$ITEM" "$EMPTY"; pwd >&2; exit 7']
child(command, "/", False)
child(command, "/", True)
child(command, "/dev/null/child", False)
child(["/dev/null/child"], "/", False)
child(["/no-such-imre-program/absent"], "/", False)
child(["/bin/sh", "-c", 'printf "%s" "$ITEM"; printf "second" >&2'], "/", True)


def expanded_check(checked: bool) -> None:
    try:
        result = subprocess.run(  # noqa: PLW1510 - check is supplied by the display below
            ["/bin/sh", "-c", "echo hello; exit 7"],
            capture_output=True,
            encoding="utf-8",
            **{"check": checked},  # noqa: PIE804 - exercise static keyword expansion
        )
        print("returned", result.returncode, repr(result.stdout))
    except subprocess.CalledProcessError as failure:
        print("raised", failure.returncode, repr(failure.stdout))


expanded_check(True)
expanded_check(False)
