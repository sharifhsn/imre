from typing import override


class Pipeline:
    label = "base"

    def __init__(self, enabled: bool, number: int) -> None:
        if enabled:
            factor = self.scale()
            value = self.combine(b=factor, a=number)
            text = self.render(value, label="input")
        else:
            value = -1
            text = "off"
        self.value: int = value
        self.text: str = text

    @staticmethod
    def scale() -> int:
        print("scale")
        return 4

    @staticmethod
    def combine(a: int, b: int) -> int:
        print("base", a, b)
        return a - b

    @classmethod
    def render(cls, n: int, label: str) -> str:
        return f"{cls.label}/{label}/{n}"


class Child(Pipeline):
    label = "child"

    @override
    @staticmethod
    def combine(a: int, b: int) -> int:
        print("child", a, b)
        if a < 0:
            raise ValueError("negative")
        return a * b


print(Pipeline(True, 7).text)
print(Child(True, 3).text)
print(Child(False, -1).text)
try:
    Child(True, -5)
except ValueError as error:
    print("caught", str(error))
