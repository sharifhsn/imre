from typing import Any


def count() -> int:
    print("count")
    return 42


def title() -> str:
    print("title")
    return "snow 雪"


class Server:
    state: dict[str, Any]

    def __init__(self, initial: dict[str, Any]):
        self.state = initial

    def run(self) -> Any:
        f = self.state["fn"]
        if callable(f):
            return f()
        return f


def main() -> None:
    items: dict[str, Any] = {"fn": count}
    srv = Server(items)
    print(srv.run())
    items["fn"] = title
    print(srv.run())


main()
