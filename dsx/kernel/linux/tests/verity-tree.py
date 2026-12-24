# /// script
# requires-python = ">=3.10"
# ///
"""Makes the tree of hashes dm-verity checks a file system with.

    uv run verity-tree.py <the file system> <the disk it will be on, as 7:6> <the tree to make>

Prints the table dm-verity is told: the file system, in blocks of 4096 bytes, is followed on the
same disk by the tree, as in one of Android's APEXes. The hashes are SHA-256 of the salt and the
block (version 1 of the format).
"""

import hashlib
import sys

PAGE = 4096
SALT = bytes(range(32))


def hashes(blocks: bytes) -> bytes:
    """The hash of each block, in blocks of their own, filled up with zeros."""
    level = b"".join(
        hashlib.sha256(SALT + blocks[at : at + PAGE]).digest()
        for at in range(0, len(blocks), PAGE)
    )
    return level + bytes(-len(level) % PAGE)


def main() -> None:
    system, disk, tree = sys.argv[1:4]
    with open(system, "rb") as file:
        data = file.read()
    if not data or len(data) % PAGE:
        sys.exit("the file system is not whole blocks")
    levels = [hashes(data)]
    while len(levels[-1]) > PAGE:
        levels.append(hashes(levels[-1]))
    # The top of the tree comes first.
    with open(tree, "wb") as file:
        file.write(b"".join(reversed(levels)))
    root = hashlib.sha256(SALT + levels[-1]).hexdigest()
    blocks = len(data) // PAGE
    print(
        f"1 {disk} {disk} {PAGE} {PAGE} {blocks} {blocks} sha256 {root} {SALT.hex()}",
        end="",
    )


if __name__ == "__main__":
    main()
