# /// script
# requires-python = ">=3.11"
# dependencies = []
# ///
"""Serves one file as the server behind GitHub's releases does, for a start of Android from pieces.

    uv run pieces-server.py <file> <port> <log>

It gives one range in an answer, and says 501 to a question for several. The log has a line for each range:
where it begins, and how long it is.
"""

import re
import shutil
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path


class Bounded:
    """What is left of a range, for copyfileobj."""

    def __init__(self, file, left):
        self.file, self.left = file, left

    def read(self, size):
        some = self.file.read(min(size, self.left))
        self.left -= len(some)
        return some


def handler(path, log):
    length = path.stat().st_size

    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def refuse(self, status):
            self.send_response(status)
            self.send_header("Content-Length", "0")
            self.end_headers()

        def do_GET(self):
            asked = self.headers.get("Range")
            if asked is None:
                return self.refuse(400)
            if "," in asked:
                return self.refuse(501)
            found = re.fullmatch(r"bytes=(\d+)-(\d+)", asked)
            start, end = map(int, found.groups()) if found else (1, 0)
            if not start <= end < length:
                return self.refuse(416)
            self.send_response(206)
            self.send_header("Content-Range", f"bytes {start}-{end}/{length}")
            self.send_header("Content-Length", str(end - start + 1))
            self.end_headers()
            log.write(f"{start} {end - start + 1}\n")
            log.flush()
            with path.open("rb") as file:
                file.seek(start)
                shutil.copyfileobj(Bounded(file, end - start + 1), self.wfile, 1 << 20)

        def log_message(self, *_):
            pass

    return Handler


def main():
    path, port, log = Path(sys.argv[1]), int(sys.argv[2]), sys.argv[3]
    with open(log, "a", encoding="utf-8") as lines:
        server = ThreadingHTTPServer(("127.0.0.1", port), handler(path, lines))
        print("ready", flush=True)
        server.serve_forever()


if __name__ == "__main__":
    main()
