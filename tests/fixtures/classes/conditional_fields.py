"""Constructor branches establish the same slots in different orders."""


def describe(label: str) -> str:
    print("called", label)
    return label


class Entry:
    files: bool
    folders: bool
    name: str
    width: int

    def __init__(self, files: bool, folders: bool) -> None:
        self.files = files
        self.folders = folders
        if self.files and not self.folders:
            self.name = describe("file")
            self.width = len(self.name)
        elif self.folders and not self.files:
            self.width = 9
            self.name = describe("directory")
        else:
            if self.files:
                self.name = describe("both")
            else:
                self.name = describe("neither")
            self.width = len(self.name)


for files in [False, True]:
    for folders in [False, True]:
        entry = Entry(files, folders)
        print(entry.name, entry.width)
