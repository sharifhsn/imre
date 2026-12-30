def scan(flag: bool, data: list[int]) -> None:
    if flag:
        items = {"b": 3, "a": 2, "c": 1}
        try:
            choices = (key for key, size in items.items() if size > 1)
            for k in choices:
                print(k)
                items["d"] = 4
        except RuntimeError as e:
            print("caught", str(e))
    print("end")


scan(True, [4, 2, 0, 9])
scan(False, [3, 1])
scan(True, [])
