"""Reduced from requests/sessions.py."""

from __future__ import annotations

from typing import Any

from reqs_models import Request, Response



class Session:
    def __init__(self) -> None:
        self.headers: dict[str, str] = {"User-Agent": "reqs"}
        self.stream = False
        self.sent = 0
        self.closed = False

    def __enter__(self) -> Session:
        return self

    def __exit__(self, *args: Any) -> None:
        self.close()

    def close(self) -> None:
        self.closed = True

    def request(
        self,
        method: str,
        url: str,
        params: dict[str, str] | None = None,
        data: str | None = None,
        headers: dict[str, str] | None = None,
        cookies: dict[str, str] | None = None,
        files: dict[str, str] | None = None,
        auth: tuple[str, str] | None = None,
        timeout: float | None = None,
        allow_redirects: bool = True,
        proxies: dict[str, str] | None = None,
        hooks: dict[str, str] | None = None,
        stream: bool | None = None,
        verify: bool | None = None,
        cert: str | None = None,
        json: str | None = None,
    ) -> Response:
        """Constructs a :class:`Request <Request>`, prepares it and sends it."""
        if not url.startswith("http"):
            raise ValueError(f"No connection adapters were found for {url!r}")
        merged = dict(self.headers)
        if headers is not None:
            merged.update(headers)
        if cert is not None:
            merged["cert"] = cert
        if verify is not None:
            merged["verify"] = str(verify)
        req = Request(method=method.upper(), url=url, headers=merged, data=data, params=params, json=json)
        self.sent += 1
        return Response(req, allow_redirects, timeout, self.stream if stream is None else stream)

    def get(self, url: str, **kwargs) -> Response:
        r"""Sends a GET request. Returns :class:`Response` object."""
        kwargs.setdefault("allow_redirects", True)
        return self.request("GET", url, **kwargs)

    def options(self, url: str, **kwargs) -> Response:
        r"""Sends a OPTIONS request. Returns :class:`Response` object."""
        kwargs.setdefault("allow_redirects", True)
        return self.request("OPTIONS", url, **kwargs)

    def head(self, url: str, **kwargs) -> Response:
        r"""Sends a HEAD request. Returns :class:`Response` object."""
        kwargs.setdefault("allow_redirects", False)
        return self.request("HEAD", url, **kwargs)

    def post(self, url: str, data: str | None = None, json: str | None = None, **kwargs) -> Response:
        r"""Sends a POST request. Returns :class:`Response` object."""
        return self.request("POST", url, data=data, json=json, **kwargs)

    def put(self, url: str, data: str | None = None, **kwargs) -> Response:
        r"""Sends a PUT request. Returns :class:`Response` object."""
        return self.request("PUT", url, data=data, **kwargs)

    def patch(self, url: str, data: str | None = None, **kwargs) -> Response:
        r"""Sends a PATCH request. Returns :class:`Response` object."""
        return self.request("PATCH", url, data=data, **kwargs)

    def delete(self, url: str, **kwargs) -> Response:
        r"""Sends a DELETE request. Returns :class:`Response` object."""
        return self.request("DELETE", url, **kwargs)
