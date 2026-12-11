#!/usr/bin/env python3
"""The demo's threads as hand-offs two levels deep, one unread and one at work, for
HandOffsUITests.

    flotilla serve --demo --data-dir <dir>          # once, then stopped: it makes the threads
    python3 -I ios/script/hand-offs.py <dir>
    flotilla serve --offline --data-dir <dir>
"""

import os
import sqlite3
import sys

TOP = "fc759ff4-7108-4936-abc3-c4bbe2bc20e4"
UNREAD = "936bcd7f-18d0-49bb-9c84-3e7afda2a761"
MIDDLE = "a866986f-1097-4727-8a2b-63218953dc43"
WORKING = "9f92ac5b-2122-4b44-8659-0d9c04687380"
DEEP = "1aa7e161-203c-41a6-8b2f-3cfd0b4850f1"
HANDED = {UNREAD: TOP, MIDDLE: TOP, WORKING: MIDDLE, DEEP: MIDDLE}


def main():
    db = sqlite3.connect(os.path.join(sys.argv[1], "flotilla.db"))
    now = db.execute("SELECT strftime('%Y-%m-%dT%H:%M:%S.000Z', 'now', '-4 minutes')").fetchone()[0]
    for child, parent in HANDED.items():
        db.execute("INSERT OR REPLACE INTO kv (key, value, updated_at) VALUES (?, ?, ?)", (f"parent:{child}", parent, now))
    db.execute("INSERT OR REPLACE INTO thread_views (thread_id, viewed_at) VALUES (?, '2026-01-01T00:00:00Z')", (UNREAD,))
    db.execute("UPDATE threads SET state='running' WHERE id=?", (WORKING,))
    db.execute("INSERT INTO turns (thread_id, prompt_id, status, done, settled, done_at, created_at) VALUES (?, 'hand-off', 'running', 0, 0, NULL, ?)", (WORKING, now))
    db.commit()


main()
