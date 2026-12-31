A = True
B = 1
C = False
D = 0
for key, value in list(vars().items()):
    if type(value) is not bool:
        continue
    print(key, value)
