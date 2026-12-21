#!/usr/bin/env python3
"""Send raw protocol requests to a session: rq.py <session> '<json>' ..."""
import socket, json, sys, os
sess, reqs = sys.argv[1], sys.argv[2:]
s = socket.socket(socket.AF_UNIX)
s.connect(f"{os.environ.get('XDG_RUNTIME_DIR', '/run/user/%d' % os.getuid())}/cmux-tui-{os.getuid()}/{sess}.sock")
f = s.makefile("rwb")
for i, r in enumerate(reqs):
    d = json.loads(r); d.setdefault("id", i + 1)
    f.write((json.dumps(d) + "\n").encode()); f.flush()
    while True:
        line = json.loads(f.readline())
        if line.get("id") == d["id"]:
            print(json.dumps(line)); break
