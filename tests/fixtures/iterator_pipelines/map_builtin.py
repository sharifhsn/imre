def run(items: list[int]) -> None:
    classes = tuple(map(type, items))
    print(len(classes), classes)
    for cls in classes:
        print(cls is int, cls.__name__)


run([2, 4, 5])
run([])
