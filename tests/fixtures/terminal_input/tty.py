import sys


def read(kind: str) -> str:
    import getpass as terminal

    if kind == "default":
        return terminal.getpass()
    if kind == "masked":
        return terminal.getpass(prompt="ask> ", echo_char="*")
    if kind == "stream":
        return terminal.getpass(stream=sys.stderr, prompt="ask> ")
    return terminal.getpass("ask> ")


try:
    response = read(sys.argv[1])
    print("line", len(response), response == "a雪b")
except EOFError as error:
    print("eof", str(error))
except KeyboardInterrupt:
    print("interrupt")
