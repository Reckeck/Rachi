#!/usr/bin/env python3
"""Проверка относительных ссылок и якорей в Markdown: docs/, ___specs/ и *.md в корне.

Использование: python3 scripts/check-links.py [корень]   (по умолчанию — текущий каталог)
Код выхода: 0 — всё в порядке, 1 — есть битые ссылки.
"""
import os
import re
import sys

root = sys.argv[1] if len(sys.argv) > 1 else "."
CODE = re.compile(r"```.*?```", re.S)


def slug(h):
    h = h.strip().lower()
    h = re.sub(r"[`*_]", "", h)
    h = "".join(c for c in h if c.isalnum() or c in " -")
    return h.replace(" ", "-")


files = [os.path.join(root, f) for f in os.listdir(root) if f.endswith(".md")]
for sub in ("docs", "___specs"):
    for d, dirs, fs in os.walk(os.path.join(root, sub)):
        dirs[:] = [x for x in dirs if not x.startswith(".")]
        files += [os.path.join(d, f) for f in fs if f.endswith(".md")]

texts = {p: CODE.sub("", open(p, encoding="utf-8").read()) for p in files}
heads = {os.path.realpath(p): {slug(m) for m in re.findall(r"^#+\s+(.*)$", t, re.M)} for p, t in texts.items()}

bad = 0
for p, txt in texts.items():
    for t in re.findall(r"\]\(([^)\s]+)\)", txt):
        if re.match(r"[a-z]+:", t):
            continue
        if t.startswith("/"):
            print("ABSOLUTE", p, t)
            bad += 1
            continue
        path, _, anc = t.partition("#")
        tgt = os.path.realpath(os.path.join(os.path.dirname(p), path)) if path else os.path.realpath(p)
        if not os.path.exists(tgt):
            print("MISSING", p, t)
            bad += 1
        elif anc and tgt in heads and anc not in heads[tgt]:
            print("ANCHOR", p, t)
            bad += 1

print("bad", bad)
sys.exit(1 if bad else 0)
