def edit(*groups: list[int]) -> None:
    groups[0].append(3)
    groups = ([1], [2])
    groups[-1].append(4)
    print(groups[0], groups[1])


a = [17]
edit(a)
print(a)
