from typing import Any


class Pool:
    def __init__(self, host: str, **conn_kw: Any) -> None:
        self.host = host
        self.conn_kw = conn_kw


pool = Pool("h", a=1, b="x")
print(pool.host, len(pool.conn_kw), pool.conn_kw["b"])
