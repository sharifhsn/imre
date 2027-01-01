"""Safe-mode compile and execution probe against an unmodified Black install."""

from black import Mode, format_file_contents

print(format_file_contents("x=1", fast=False, mode=Mode()))
