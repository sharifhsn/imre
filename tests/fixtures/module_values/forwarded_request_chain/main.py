"""Drive the reduced requests.api -> Session.request chain."""

import reqs_api as api
from reqs_sessions import Session


def show(label: str, response: api.Response) -> None:
    print(label, response.method, response.url, response.allow_redirects, response.stream)
    timeout = response.timeout
    print("none" if timeout is None else str(timeout))
    print(sorted(response.headers.items()))
    print(sorted(response.params.items()))
    print(response.data)


def main() -> None:
    show("get", api.get("http://a/"))
    show("get+", api.get("http://a/", params={"q": "1"}, headers={"X": "y"}, timeout=2.5, stream=True))
    show("head", api.head("http://a/"))
    show("head+", api.head("http://a/", allow_redirects=True))
    show("options", api.options("http://a/", timeout=1.0))
    show("post", api.post("http://a/", data="body", headers={"A": "b"}))
    show("put", api.put("http://a/", "payload", allow_redirects=False))
    show("patch", api.patch("http://a/", data="p"))
    show("delete", api.delete("http://a/", verify=False))
    show("request", api.request("TRACE", "http://a/", params={"k": "v"}, cert="c.pem"))
    with Session() as session:
        show("s.get", session.get("http://b/", headers={"H": "1"}))
        show("s.head", session.head("http://b/"))
        show("s.post", session.post("http://b/", data="d", json="j", timeout=3.0))
        show("s.options", session.options("http://b/", allow_redirects=False))
        show("s.delete", session.delete("http://b/"))
        print(session.sent, session.closed)
    print(session.closed)
    failing = Session()
    try:
        with failing:
            failing.get("bad://")
    except ValueError as error:
        print("error:", error, failing.closed)


main()
