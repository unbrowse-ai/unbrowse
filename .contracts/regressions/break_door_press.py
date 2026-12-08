#!/usr/bin/env python3
"""Break one door-press property in a scratch checkout. Exits 0 only after the break lands.

The contract runner applies this on a copy. A missing needle exits 1, so a control that
changes nothing is not counted as a failure of the test.
"""
import pathlib
import sys

root = pathlib.Path(__file__).resolve().parents[2]
mode = sys.argv[1] if len(sys.argv) > 1 else ""


def swap(rel, old, new):
    path = root / rel
    text = path.read_text()
    count = text.count(old)
    if count != 1:
        print(f"BREAK_DOOR_PRESS_FAIL: {rel} has {count} of the needle, wanted 1")
        sys.exit(1)
    path.write_text(text.replace(old, new, 1))
    print(f"BREAK_DOOR_PRESS_OK: {mode} {rel}")


if mode == "check-line":
    swap(
        "unbrowse-node/crates/learn/src/graph.rs",
        "self.press = Self::press_seen(capture);",
        "self.press = None;",
    )
elif mode == "rebuild":
    swap(
        "unbrowse-node/crates/learn/src/client.rs",
        "fresh.press = old.door.as_ref().and_then(|d| d.press);",
        "fresh.press = None;",
    )
elif mode == "learn":
    swap(
        "unbrowse-node/crates/learn/src/graph.rs",
        "self.press = Self::press_seen(capture);",
        "self.press = None;",
    )
    swap(
        "unbrowse-node/crates/learn/src/client.rs",
        "fresh.press = old.door.as_ref().and_then(|d| d.press);",
        "fresh.press = None;",
    )
elif mode == "live":
    swap(
        "unbrowse-node/crates/learn/src/client.rs",
        """    match meta.get(name).and_then(|m| m.expires) {
        Some(at) => at > now_secs(),
        None => true,
    }""",
        """    match meta.get(name).and_then(|m| m.expires) {
        Some(at) => false && at > now_secs(),
        None => false,
    }""",
    )
elif mode == "geometry":
    swap(
        "unbrowse-node/crates/browser/src/session.rs",
        'return Some((x, frame.y + frame.h / 2.0, "widget"));',
        "return None;",
    )
elif mode == "xray":
    swap(
        "scripts/xray/route_graph.py",
        "'the browser pressed %s, and the wall issues the cookie to that browser'",
        "'the wall issues it to a browser it lets through'",
    )
elif mode == "stamp":
    swap(
        "unbrowse-node/app/src/learn.rs",
        "door.press = press;",
        "door.press = None;",
    )
    swap(
        "unbrowse-node/app/src/learn.rs",
        ".noting(",
        ".skip_noting(",
    )
else:
    print("BREAK_DOOR_PRESS_FAIL: name check-line, rebuild, learn, live, geometry, xray, or stamp")
    sys.exit(1)
