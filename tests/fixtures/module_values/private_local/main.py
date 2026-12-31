__title = "Untitled"


def publish():
    global __title
    __title = "Release notes"


class Report:
    @staticmethod
    def preview():
        __title = "Draft"
        publish()
        return __title


print(Report.preview(), __title)
