"""Read and update the actual Click option-help field schema."""

from __future__ import annotations

import sys
from gettext import gettext as _
from click.types import OptionHelpExtra


def options(case: str) -> OptionHelpExtra:
    extra: OptionHelpExtra = {}
    if case in ("env", "all"):
        extra["envvars"] = ("APP_TOKEN", "BACKUP")
    if case == "single":
        extra["envvars"] = ("ONLY",)
    if case in ("default", "all"):
        extra["default"] = "café"
    if case == "all":
        extra["range"] = "1<=x<=5"
        extra["required"] = "required"
    return extra


def show(extra: OptionHelpExtra) -> None:
    if "envvars" in extra:
        print(_("env var: {var}").format(var=", ".join(extra["envvars"])))
    if "default" in extra:
        print(_("default: {default}").format(default=extra["default"]))
    if "range" in extra:
        print(extra["range"])
    if "required" in extra:
        print(_(extra["required"]))
    print(len(extra))


show(options(sys.argv[1]))
