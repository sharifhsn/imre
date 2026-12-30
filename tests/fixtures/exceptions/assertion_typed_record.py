class Data:
    def __init__(self, code: int):
        self.code = code

    def __str__(self) -> str:
        print("convert")
        return str(self.code)


def run() -> None:
    item = Data(3)
    try:
        assert False, item
    except AssertionError as e:
        print("caught")
        item.code = 8
        print(e)


run()
