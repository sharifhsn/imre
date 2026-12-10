from typing import Any


class Failure:
    def __init__(self, **kwargs: Any) -> None:
        self.response = kwargs.pop("response", None)
        self.request = kwargs.pop("request", None)
        self.rest = kwargs


failure = Failure(response=5, other="kept")
print(failure.response, failure.request)
print(failure.response is None, failure.request is None)
print(len(failure.rest), failure.rest["other"])
failure.request = "sent"
print(failure.request)
