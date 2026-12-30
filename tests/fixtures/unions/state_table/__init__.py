import state_ids as sign

rows = "A PLAY\r\nB\u001fPAUSE\x85C\u2003STOP\u2028\nA STOP\n"
commands = {}
for row in rows.splitlines():
    if row:
        label, member = row.split()
        commands[label] = getattr(sign, member)
