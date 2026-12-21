#!/usr/bin/env python3
"""Print a workspace's server layout tree: layout.py <session> <workspace-name>."""
import json, socket, sys, os
sess, name = sys.argv[1], sys.argv[2]
s = socket.socket(socket.AF_UNIX)
s.connect(f"{os.environ.get('XDG_RUNTIME_DIR','/run/user/%d' % os.getuid())}/cmux-tui-{os.getuid()}/{sess}.sock")
f = s.makefile("rwb")
f.write(b'{"id":1,"cmd":"list-workspaces"}\n'); f.flush()
d = json.loads(f.readline())["data"]
w = [w for w in d["workspaces"] if w["name"] == name][0]
sc = w["screens"][0]
def show(l):
    if l["type"] == "leaf": return f"L{l['pane']}"
    return f"({l['dir'][0].upper()} r={l['ratio']:.2f} {show(l['a'])} {show(l['b'])})"
print(f"layout {show(sc['layout'])} zoomed={sc['zoomed_pane']} panes={len(sc['panes'])}")
