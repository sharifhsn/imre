print("transport: start")
import absent_protocol.config

print("transport: unreachable")


class Connection:
    def __init__(self) -> None:
        self.name = absent_protocol.config.NAME
