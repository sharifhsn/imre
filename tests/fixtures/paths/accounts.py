"""Compare struct-sequence fields without printing host account data."""
import os
import pwd
from contextlib import suppress


def home_present(lookup: bool, uid: int) -> bool:
    if lookup:
        with suppress(KeyError, ImportError):
            import pwd as accounts

            return len(accounts.getpwuid(uid).pw_dir) != 0
    return False


def compare(uid: int) -> None:
    try:
        entry = pwd.getpwuid(uid)
        again = pwd.getpwnam(entry.pw_name)
    except KeyError:
        print("unavailable")
    else:
        print(len(entry), entry[2] == entry.pw_uid, entry[5] == entry.pw_dir)
        print(entry.pw_gid == again.pw_gid, entry.pw_shell == again.pw_shell)
        print(entry.pw_dir == again.pw_dir, entry.pw_name == again.pw_name)


def missing(uid: int) -> None:
    try:
        pwd.getpwuid(uid)
    except KeyError as e:
        print(str(e))


compare(os.getuid())
print(home_present(True, os.getuid()), home_present(True, -2), home_present(False, 0))
missing(-2)
missing(1 << 100)
try:
    pwd.getpwnam("no-such-account-imre-0123456789")
except KeyError as err:
    print(str(err))
try:
    pwd.getpwnam("invalid\x00name")
except ValueError as err:
    print(str(err))


def in_either(branch: bool, uid: int) -> bool:
    if branch:
        with suppress(KeyError):
            import pwd as source

            return source.getpwuid(uid).pw_uid == uid
    else:
        with suppress(KeyError):
            import pwd as source

            return source.getpwuid(uid).pw_uid == uid
    return False


print(in_either(True, os.getuid()), in_either(False, os.getuid()), in_either(False, -2))
