"""Class data that holds an instance, an optional instance or a frozenset."""


class Url:
    def __init__(self, host: str, port: int) -> None:
        self.host = host
        self.port = port

    def render(self) -> str:
        return f"{self.host}:{self.port}"


class Environment:
    linked_to: "Environment | None" = None
    fallback: Url = Url("fallback.example", 80)
    proxy: Url | None = None
    allowed = frozenset(["GET", "HEAD", "OPTIONS"])
    retry_codes = frozenset([413, 429, 503])

    def __init__(self, name: str) -> None:
        self.name = name

    def overlay(self, name: str) -> "Environment":
        child = Environment(name)
        child.linked_to = self
        return child

    def use(self, proxy: Url) -> None:
        self.proxy = proxy

    def route(self) -> str:
        if self.proxy is None:
            return self.fallback.render()
        return self.proxy.render()

    def chain(self) -> str:
        if self.linked_to is None:
            return self.name
        return self.name + " <- " + self.linked_to.chain()


base = Environment("base")
child = base.overlay("child")
grandchild = child.overlay("grandchild")
print(base.chain())
print(grandchild.chain())
print(Environment.linked_to is None, base.linked_to is None, child.linked_to is base)

print(base.route(), child.route())
child.use(Url("proxy.example", 3128))
print(base.route(), child.route(), grandchild.route())
print(Environment.proxy is None, base.fallback is child.fallback, base.fallback is Environment.fallback)

print("GET" in base.allowed, "POST" in Environment.allowed, len(child.allowed))
print(429 in base.retry_codes, 500 in Environment.retry_codes, sorted(Environment.retry_codes))
