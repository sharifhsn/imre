class Config:
    def __init__(self, enabled: bool, names: list[str]) -> None:
        self.enabled = enabled
        self.names = names


class Options:
    def __init__(self, config: Config | None = None):
        self.active: bool = True
        self.labels: list[str] = ["default"]
        if config is not None:
            self.active = config.enabled
            self.labels = config.names
        self.size = len(self.labels)


a = Options()
print(a.active, a.labels, a.size)
source = Config(False, ["one", "two"])
b = Options(source)
source.names.append("later")
print(b.active, b.labels, b.size, b.labels is source.names)
