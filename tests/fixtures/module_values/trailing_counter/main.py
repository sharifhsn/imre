def drain():
    global count
    previous = count
    count = 0
    return previous


def double():
    global count
    count += drain()


log = []
total = 0
for size in [1, 3, 5]:
    total += size

count = total
log.append(f"start {count}")
count += drain()
log.append(f"doubled to {count}")
double()
print(total, count, log)
print([drain() + count for count in (1, 2)], count)
