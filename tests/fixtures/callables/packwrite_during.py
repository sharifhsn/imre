def read(*items: str) -> None:
    for x in items:
        items = ("new", x)
        print(x)
    print(",".join(items))


read()
read("p","r")
