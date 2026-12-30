"""CSV reader for the default dialect on the UTF-8 registry inputs."""


def reader(stream):
    # Scan ASCII separators by byte offset. A quoted field may span lines.
    data = stream.read().encode("utf-8")
    size = len(data)
    index = 0
    while index < size:
        row = list[str]()
        if data[index] != 10 and data[index] != 13:
            while True:
                value = b""
                if index < size and data[index] == 34:
                    index += 1
                    start = index
                    while index < size:
                        if data[index] == 34:
                            if index + 1 >= size or data[index + 1] != 34:
                                break
                            index += 1
                        index += 1
                    value = data[start:index].replace(b'""', b'"')
                    if index < size:
                        index += 1
                start = index
                while index < size and data[index] not in (44, 10, 13):
                    index += 1
                row.append((value + data[start:index]).decode("utf-8"))
                if index == size or data[index] != 44:
                    break
                index += 1
        if index < size and data[index] == 13:
            index += 1
        if index < size and data[index] == 10:
            index += 1
        yield row
