class Meter:
    label = "device"

    @property
    def title(owner) -> str:
        print("read")
        return owner.label


def inspect(it: object, flag: bool) -> None:
    if isinstance(it, Meter) and flag:
        saved = it
        it = "gone"
        print(saved.title, it)
    else:
        print("skip")


def scan(it: object) -> None:
    if not isinstance(it, Meter):
        return
    print(it.title)


inspect(Meter(), True)
inspect(Meter(), False)
inspect("txt", True)
scan(None)
scan(Meter())
