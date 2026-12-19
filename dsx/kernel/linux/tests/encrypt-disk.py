# /// script
# requires-python = ">=3.10"
# dependencies = ["cryptography"]
# ///
"""Encrypts a disk as the kernel reads a writable disk the host gives a key for.

    uv run encrypt-disk.py <the disk's file> <the disk's name> <its key, 32 bytes>

Each page of 4096 bytes is encrypted with AES-256-XTS, the page's number the tweak, under the
key HMAC-SHA512(<key>, <name>) makes. A page of zeros stays zeros: the kernel reads it as never
written.
"""

import hashlib
import hmac
import sys

from cryptography.hazmat.primitives.ciphers import Cipher, algorithms, modes

PAGE = 4096


def main() -> None:
    disk, name, key = sys.argv[1], sys.argv[2].encode(), sys.argv[3].encode()
    if len(key) != 32:
        sys.exit("the key is not 32 bytes")
    xts = hmac.new(key, name, hashlib.sha512).digest()
    zeros = bytes(PAGE)
    with open(disk, "r+b") as file:
        index = 0
        while page := file.read(PAGE):
            if page != zeros:
                if len(page) != PAGE:
                    sys.exit("the disk is not whole pages")
                encrypt = Cipher(algorithms.AES(xts), modes.XTS(index.to_bytes(16, "little"))).encryptor()
                file.seek(index * PAGE)
                file.write(encrypt.update(page) + encrypt.finalize())
            index += 1


main()
