"""Reduced from requests/api.py."""

from __future__ import annotations

import reqs_sessions as sessions
from reqs_models import Response


def request(method: str, url: str, **kwargs) -> Response:
    """Constructs and sends a :class:`Request <Request>`."""
    # By using the 'with' statement we are sure the session is closed, thus we
    # avoid leaving sockets open which can trigger a ResourceWarning in some
    # cases, and look like a memory leak in others.
    with sessions.Session() as session:
        return session.request(method=method, url=url, **kwargs)


def get(url: str, params: dict[str, str] | None = None, **kwargs) -> Response:
    r"""Sends a GET request."""
    return request("get", url, params=params, **kwargs)


def options(url: str, **kwargs) -> Response:
    r"""Sends an OPTIONS request."""
    return request("options", url, **kwargs)


def head(url: str, **kwargs) -> Response:
    r"""Sends a HEAD request."""
    kwargs.setdefault("allow_redirects", False)
    return request("head", url, **kwargs)


def post(url: str, data: str | None = None, json: str | None = None, **kwargs) -> Response:
    r"""Sends a POST request."""
    return request("post", url, data=data, json=json, **kwargs)


def put(url: str, data: str | None = None, **kwargs) -> Response:
    r"""Sends a PUT request."""
    return request("put", url, data=data, **kwargs)


def patch(url: str, data: str | None = None, **kwargs) -> Response:
    r"""Sends a PATCH request."""
    return request("patch", url, data=data, **kwargs)


def delete(url: str, **kwargs) -> Response:
    r"""Sends a DELETE request."""
    return request("delete", url, **kwargs)
