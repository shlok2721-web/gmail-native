#!/usr/bin/env python3
"""Regenerate src/ui/bundled_icons.rs after adding or removing data/icons/*.svg.

Usage (from the repository root): tools/gen-bundled-icons.py
Only the `ICONS` table is rewritten; the rest of the file is kept as it is.
"""
import glob
import os
import re

PATH = "src/ui/bundled_icons.rs"
stems = sorted(os.path.basename(p)[:-4] for p in glob.glob("data/icons/*.svg"))
table = "pub const ICONS: &[(&str, &str)] = &[\n" + "".join(
    f'    ("{s}", include_str!("../../data/icons/{s}.svg")),\n' for s in stems
) + "];"
source = open(PATH, encoding="utf-8").read()
updated, count = re.subn(r"pub const ICONS: &\[\(&str, &str\)\] = &\[.*?\n\];", lambda _: table, source, count=1, flags=re.S)
if count != 1:
    raise SystemExit("could not find the ICONS table in " + PATH)
open(PATH, "w", encoding="utf-8").write(updated)
print(f"{len(stems)} icons written to {PATH}")
