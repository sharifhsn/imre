print("early: start")


def peek() -> str:
    import late

    return late.NAME


# main imports late after this module, but this call starts it now.
SEEN = peek()
print("early: end")
