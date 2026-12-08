# A classmethod stores through `cls`; that is a class attribute, not an instance field.
class Config:
    limit = 10

    @classmethod
    def widen(cls) -> None:
        cls.limit = cls.limit * 2

    def read(self) -> int:
        return self.limit


c = Config()
Config.widen()
print(c.read(), Config.limit)
d = Config()
Config.widen()
print(c.read(), d.read(), Config.limit)
