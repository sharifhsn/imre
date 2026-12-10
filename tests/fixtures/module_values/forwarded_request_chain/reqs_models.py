"""Reduced from requests/models.py."""

from __future__ import annotations


class Request:
    def __init__(
        self,
        method: str,
        url: str,
        headers: dict[str, str] | None = None,
        data: str | None = None,
        params: dict[str, str] | None = None,
        json: str | None = None,
    ) -> None:
        self.method = method
        self.url = url
        self.headers: dict[str, str] = headers or {}
        self.data = data
        self.params: dict[str, str] = params or {}
        self.json = json


class Response:
    def __init__(self, request: Request, allow_redirects: bool, timeout: float | None, stream: bool) -> None:
        self.method = request.method
        self.url = request.url
        self.headers = request.headers
        self.params = request.params
        self.data = request.data if request.json is None else f"{request.data}+{request.json}"
        self.allow_redirects = allow_redirects
        self.timeout = timeout
        self.stream = stream
