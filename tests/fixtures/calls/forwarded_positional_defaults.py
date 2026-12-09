def request(
    method: str,
    url: str,
    timeout: float = 1.0,
    verify: bool = True,
    *,
    stream: bool = False,
) -> str:
    print("request", method)
    return f"{method} {url} {timeout} {verify} {stream}"


def get(url: str, **kwargs) -> str:
    return request("GET", url, **kwargs)


def post(url: str, data: str = "", **kwargs) -> str:
    if data:
        print("body", data)
    return request("POST", url, verify=False, **kwargs)


def guarded(url: str, **kwargs) -> str:
    result = "empty"
    try:
        if url:
            result = request("HEAD", url, **kwargs)
    finally:
        print("done")
    return result


class Session:
    def __init__(self, base: str) -> None:
        self.base: str = base

    def get(self, path: str, **kwargs) -> str:
        with open("log", "w", encoding="utf-8") as log:
            log.write(path + "\n")
            return request("GET", self.base + path, **kwargs)


def observe(label: str, value: float) -> float:
    print(label)
    return value


print(get("http://x"))
print(get("http://x", timeout=2.5))
print(get("http://x", verify=False, timeout=observe("timeout", 3.0), stream=True))
print(post("http://y", "payload", timeout=4.0))
print(post("http://y", stream=True))
print(guarded("http://z", verify=False))
print(guarded(""))
session = Session("http://base")
print(session.get("/a"))
print(session.get("/b", stream=True, timeout=0.5))
