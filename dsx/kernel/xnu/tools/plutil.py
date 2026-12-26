# SPDX-License-Identifier: Apache-2.0
"""The two uses the kernel's build makes of macOS's plutil.

    plutil.py -lint [-s] <file>...
    plutil.py -convert binary1|xml1 [-s] [-o <output>] <file>
"""

import plistlib
import sys


def main(arguments):
    arguments = [argument for argument in arguments if argument != "-s"]
    if arguments[:1] == ["-lint"]:
        for path in arguments[1:]:
            with open(path, "rb") as file:
                plistlib.load(file)
        return
    if arguments[:1] == ["-convert"] and len(arguments) >= 3:
        formats = {"binary1": plistlib.FMT_BINARY, "xml1": plistlib.FMT_XML}
        rest = arguments[2:]
        output = None
        if rest[0] == "-o":
            output, rest = rest[1], rest[2:]
        (path,) = rest
        with open(path, "rb") as file:
            value = plistlib.load(file)
        with open(output or path, "wb") as file:
            plistlib.dump(value, file, fmt=formats[arguments[1]])
        return
    sys.exit(f"plutil.py: not one of the uses it knows: {' '.join(arguments)}")


if __name__ == "__main__":
    main(sys.argv[1:])
