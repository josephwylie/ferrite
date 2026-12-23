#!/usr/bin/env python3
"""slow_link.py LISTEN TARGET KIB_PER_SECOND: carry 127.0.0.1:LISTEN to
127.0.0.1:TARGET, what is sent there held to that rate, so an upload lasts.
What comes back is not held. `fv machine` runs it."""

import socket
import sys
import threading
import time

CHUNK = 16 * 1024


def carry(source, sink, kib):
    try:
        while data := source.recv(CHUNK):
            sink.sendall(data)
            if kib:
                time.sleep(len(data) / (kib * 1024))
    except OSError:
        pass
    for end in (source, sink):
        try:
            end.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass


def main(listen, target, kib):
    server = socket.create_server(("127.0.0.1", listen))
    while True:
        client, _ = server.accept()
        try:
            there = socket.create_connection(("127.0.0.1", target))
        except OSError:
            client.close()
            continue
        for source, sink, limit in ((client, there, kib), (there, client, 0)):
            threading.Thread(target=carry, args=(source, sink, limit), daemon=True).start()


if __name__ == "__main__":
    main(*map(int, sys.argv[1:]))
