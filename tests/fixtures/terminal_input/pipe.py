import getpass
import io
import sys
import warnings


def fallback(mode: str) -> str:
    from getpass import getpass as read

    if mode == "default":
        return read()
    if mode == "keyword":
        return read(prompt="é> ", stream=sys.stderr)
    if mode == "mask":
        return read("ask> ", echo_char="*")
    if mode == "stream":
        sink = io.StringIO()
        result = read("ask> ", sink)
        print("output", repr(sink.getvalue()))
        return result
    if mode == "empty":
        return getpass.getpass("")
    if mode == "invalid":
        return read(echo_char="ab")
    if mode == "nonascii":
        return read(echo_char="é")
    if mode == "control":
        return read(echo_char="\n")
    if mode == "order":
        print("earlier", sys.stdin.readline().strip())
    return read("ask> ")


kind = sys.argv[1]
if kind == "error":
    warnings.simplefilter("error", getpass.GetPassWarning)
elif kind == "parent":
    warnings.simplefilter("error", UserWarning)
else:
    warnings.simplefilter("ignore", getpass.GetPassWarning)
try:
    answer = fallback(kind)
    print("answer", len(answer), answer == "a雪b")
    if kind == "order":
        print("later", sys.stdin.readline().strip())
except EOFError as exc:
    print("eof", str(exc))
except getpass.GetPassWarning as exc:
    print("warning", str(exc))
except ValueError as exc:
    print("value", str(exc))
