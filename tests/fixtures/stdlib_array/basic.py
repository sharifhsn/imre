import bisect
from array import array

starts: array[int] = array("I", (0, 10, 20, 30, 4000000000))
weights = array("d", [0.5, 1.5, 2.5])
signed = array("b", [-128, 127])


def find(cp: int) -> int:
    return bisect.bisect_right(starts, cp) - 1


def left(cp: int) -> int:
    return bisect.bisect_left(starts, cp)


def attempt(label: str, action: int) -> None:
    try:
        if action == 0:
            signed.append(200)
        elif action == 1:
            signed.append(-129)
        elif action == 2:
            starts.append(-1)
        elif action == 3:
            print(starts[9])
        elif action == 4:
            starts[-9] = 1
        elif action == 5:
            starts.append(1 << 70)
        else:
            weights[3] = 1.0
    except OverflowError as error:
        print(label, "OverflowError", error)
    except IndexError as error:
        print(label, "IndexError", error)


print(find(5), find(20), find(99), left(20), left(21), find(4000000000))
print(len(starts), starts[0], starts[-1], starts.typecode, starts.itemsize, len(weights))
starts[1] = 11
starts.append(7)
print(starts[1], starts[5], len(starts), weights[1], weights[-1], signed[0])
weights[0] = 9.0
weights.append(4.25)
print(weights[0], weights[3], bisect.bisect_left(weights, 2.0), signed.itemsize, weights.typecode)
for action in range(7):
    attempt("case" + str(action), action)
