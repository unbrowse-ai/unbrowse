#!/usr/bin/env python3
"""The walk's press is copied onto the route's door, and a failed walk notes it from the same capture.

Deletes of those two assignments pass a unit suite that never builds a route. This fails when either is gone.
"""
import pathlib
import sys

root = pathlib.Path(__file__).resolve().parents[2]
text = (root / "unbrowse-node/app/src/learn.rs").read_text()
missing = []
if "door.press = press;" not in text:
    missing.append("keep_as does not copy the walk's press onto the door")
if ".noting(" not in text:
    missing.append("a failed walk does not note the press from its capture")
if missing:
    print("DOOR_PRESS_STAMP_FAIL")
    for line in missing:
        print(line)
    sys.exit(1)
print("DOOR_PRESS_STAMP_OK")
