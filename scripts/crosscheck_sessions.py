#!/usr/bin/env python3
"""
Cross-check for Part 4: closing a till session with pos-admin must write exactly what the Python POS writes.

For each cash drawer setting, a fake shop is made with the POS's own code (core.db_users / core.db_checkout /
core.db_config). Two identical copies are made. On A the POS's own close_session() closes a session; on B
`pos-admin close-session` does. Every column of the sessions table must match (closed_at only has to be set),
and nothing else may differ: the other sessions, users, sales file and settings stay byte for byte as they were.

    POS_PY_REPO=/path/to/POS-Second-time POS_ADMIN_BIN=target/debug/pos-admin python3 scripts/crosscheck_sessions.py

Makes throw-away shops under the system temp folder; never touches real data.
"""
import os
import pty
import select
import shutil
import sqlite3
import subprocess
import sys
import tempfile

PY_REPO = os.environ.get("POS_PY_REPO")
BIN = os.path.abspath(os.environ.get("POS_ADMIN_BIN", "target/debug/pos-admin"))
if not PY_REPO or not os.path.exists(BIN):
    sys.exit("Set POS_PY_REPO to the POS-Second-time folder and build pos-admin first (see the header).")

SETUP = r"""
import sqlite3
from core import db_users, db_checkout, db_config
db_users.init_db(); db_checkout.init_db(); db_config.init_db()
if {tracking!r} != None:
    db_config.set("cash_drawer_enabled", {tracking!r})
if {count!r} != None:
    db_config.set("cash_drawer_count_enabled", {count!r})
boss = db_users.add_user("Boss", "BOSS", "HUNTER22", "manager")
mary = db_users.add_user("Mary Cashier", "MARY", "pw1234", "cashier")
joe = db_users.add_user("Joe Cashier", "JOE", "pw1234", "cashier")
s_old = db_users.open_session(mary); db_users.close_session(s_old, 0.0, closed_by=boss)
s1 = db_users.open_session(mary)                      # gets a float only when tracking is on
s2 = db_users.open_session(joe, float_amount=None)
con = sqlite3.connect(__import__("config").DB_CHECKOUT)
rows = [("T01-0001", mary, s1, 30.0, "completed"), ("T02-0001", mary, s1, 20.5, "completed"),
        ("T01-0002", mary, s1, 99.0, "voided"), ("T01-0003", joe, s2, 10.0, "completed")]
for n, u, s, t, st in rows:
    con.execute("INSERT INTO receipts (receipt_number, user_id, session_id, subtotal, total, status) VALUES (?,?,?,?,?,?)", (n, u, s, t, t, st))
con.commit(); con.close()
print(s1, s2)
"""

CLOSE = r"""
from core.db_users import close_session
from core.db_checkout import session_totals
sid = {sid}
print(close_session(sid, session_totals(sid).get("total_sales", 0)))
"""


def py(code, home):
    env = dict(os.environ, MERCHANTPOS_HOME=home, PYTHONPATH=PY_REPO, QT_QPA_PLATFORM="offscreen")
    r = subprocess.run([sys.executable, "-c", code], cwd=PY_REPO, env=env, capture_output=True, text=True)
    if r.returncode != 0:
        sys.exit("Python side failed:\n" + r.stderr)
    return r.stdout.strip()


def pair(data, key):
    subprocess.run([BIN, "init-key", "--label", "crosscheck", "--key", key], check=True, capture_output=True)
    pid, fd = pty.fork()
    if pid == 0:
        os.execv(BIN, [BIN, "pair", "--data", data, "--key", key])
    out, sent = b"", False
    while True:
        r, _, _ = select.select([fd], [], [], 8)
        if not r:
            break
        try:
            chunk = os.read(fd, 4096)
        except OSError:
            break
        if not chunk:
            break
        out += chunk
        if not sent and b": " in out:
            os.write(fd, b"HUNTER22\n")
            sent = True
    _, status = os.waitpid(pid, 0)
    if os.waitstatus_to_exitcode(status) != 0:
        sys.exit("pairing failed:\n" + out.decode(errors="replace"))


def sessions(data):
    con = sqlite3.connect(os.path.join(data, "users.db"))
    con.row_factory = sqlite3.Row
    rows = [dict(r) for r in con.execute("SELECT * FROM sessions ORDER BY id")]
    users = [tuple(r) for r in con.execute("SELECT * FROM users ORDER BY id")]
    con.close()
    return rows, users


def blob(data, name):
    p = os.path.join(data, name)
    return open(p, "rb").read() if os.path.exists(p) else b""


def run_case(label, tracking, count, expect):
    work = tempfile.mkdtemp(prefix="pos-admin-xc-")
    try:
        home0 = os.path.join(work, "orig")
        os.makedirs(os.path.join(home0, "data"))
        sid, other = py(SETUP.format(tracking=tracking, count=count), home0).split()
        homeA, homeB = os.path.join(work, "A"), os.path.join(work, "B")
        shutil.copytree(home0, homeA)
        shutil.copytree(home0, homeB)
        dataA, dataB = os.path.join(homeA, "data"), os.path.join(homeB, "data")

        py(CLOSE.format(sid=sid), homeA)

        key = os.path.join(work, "stick.key")
        pair(dataB, key)
        r = subprocess.run([BIN, "close-session", sid, "--data", dataB, "--key", key], input="CLOSE\n", capture_output=True, text=True)
        if r.returncode != 0:
            sys.exit(f"[{label}] pos-admin failed:\n{r.stdout}\n{r.stderr}")
        if expect not in r.stdout:
            sys.exit(f"[{label}] expected the advice '{expect}' in:\n{r.stdout}")

        a_rows, a_users = sessions(dataA)
        b_rows, b_users = sessions(dataB)
        for ra, rb in zip(a_rows, b_rows):
            if str(ra["id"]) == sid:
                assert ra["closed_at"] and rb["closed_at"], f"[{label}] closed_at not set"
                ra, rb = dict(ra, closed_at="set"), dict(rb, closed_at="set")
            if ra != rb:
                sys.exit(f"[{label}] session row differs:\n  python   {ra}\n  pos-admin {rb}")
        assert a_users == b_users, f"[{label}] users differ"
        orig_rows, orig_users = sessions(os.path.join(home0, "data"))
        assert b_users == orig_users
        for name in ("checkout.db", "config.db"):
            assert blob(dataB, name) == blob(os.path.join(home0, "data"), name), f"[{label}] {name} changed"
        # the other open session is still open
        assert [r for r in b_rows if str(r["id"]) == other][0]["status"] == "open"
        closed = [r for r in b_rows if str(r["id"]) == sid][0]
        print(f"OK  {label:<34} session {sid}: status={closed['status']} total_sales={closed['total_sales']} "
              f"closed_by={closed['closed_by']} float={closed['float_amount']} counted={closed['counted_cash']}")
    finally:
        shutil.rmtree(work, ignore_errors=True)


run_case("tracking on, count on", "1", "1", "drawer count is still to do")
run_case("tracking on, count off", "1", "0", "Counting is switched off")
run_case("tracking off (POS defaults)", None, None, "tracking is off")
print("pos-admin close-session matches the POS's own close_session in every case.")
