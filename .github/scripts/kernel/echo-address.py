"""Writes the addresses that the kernel's first program pings where it has no program of the host to
reach: a sockaddr_in and a sockaddr_in6, as a program of the guest hands them to its kernel.

    python -I echo-address.py <file> <IPv4 address, or "own"> <IPv6 address>

"own" is the address that this computer has in its network.
"""

import socket
import struct
import sys

file, v4, v6 = sys.argv[1:]
if v4 == "own":
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as way:
        # Sends nothing: the host only says by which address it would.
        way.connect(("192.0.2.1", 9))
        v4 = way.getsockname()[0]
with open(file, "wb") as out:
    out.write(struct.pack("<H2x", 2) + socket.inet_aton(v4) + bytes(8))
    out.write(struct.pack("<H6x", 10) + socket.inet_pton(socket.AF_INET6, v6) + bytes(4))
print(f"the first program is to ping {v4} and {v6}")
