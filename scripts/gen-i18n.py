#!/usr/bin/env python3
"""Builds crates/app/i18n/<lang>.json from the Mac app's translation catalog
(Resources/Localizable.xcstrings): English text -> translation, for the
English strings the Linux UI uses. Usage: gen-i18n.py [~/src/cmux]"""
import json, os, re, sys, glob
mac = os.path.expanduser(sys.argv[1] if len(sys.argv) > 1 else "~/src/cmux")
root = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..")
cat = json.load(open(os.path.join(mac, "Resources/Localizable.xcstrings")))["strings"]
used = set()
for f in glob.glob(os.path.join(root, "crates/*/src/*.rs")):
    for m in re.finditer(r'"((?:[^"\\]|\\.){2,80})"', open(f).read()):
        used.add(m.group(1).replace('\\"', '"'))
out = {}
for key, v in cat.items():
    locs = v.get("localizations", {})
    en = locs.get("en", {}).get("stringUnit", {}).get("value") or key
    if en not in used:
        continue
    for lang, l in locs.items():
        t = l.get("stringUnit", {}).get("value")
        if lang != "en" and t and t != en:
            out.setdefault(lang, {}).setdefault(en, t)
d = os.path.join(root, "crates/app/i18n")
for lang, m in out.items():
    json.dump(dict(sorted(m.items())), open(os.path.join(d, f"{lang}.json"), "w"), ensure_ascii=False, indent=0)
print(len(used), "UI strings;", {k: len(v) for k, v in sorted(out.items())})
