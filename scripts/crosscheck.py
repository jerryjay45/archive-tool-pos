#!/usr/bin/env python3
"""
Cross-check: the Python archive tool (POS-Second-time/tools/archive_sales.py) and pos-admin must be
interchangeable. On two copies of the same fake shop:

  A: the Python tool archives, then pos-admin reads, finds, restores and re-archives.
  B: pos-admin archives, then the Python tool reads, finds, restores and re-archives.

Both must end with identical live receipts, summary tables and per-year archive totals.

    POS_PY_REPO=/path/to/POS-Second-time POS_ADMIN_BIN=target/debug/pos-admin python3 scripts/crosscheck.py

Needs Python 3, PyQt-free parts of the POS repo (core/), and a built pos-admin. It makes a throw-away
shop under the system temp folder and never touches real data.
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
PY_TOOL = os.path.join(PY_REPO, "tools", "archive_sales.py")
KEEP = "12"
MANAGER_PW = "Cross1234"


def sh(cmd, inp=None, env=None):
    r = subprocess.run(cmd, input=inp, capture_output=True, text=True, env=env)
    if r.returncode != 0:
        sys.exit(f"FAILED: {' '.join(cmd)}\n{r.stdout}\n{r.stderr}")
    return r.stdout


def seed():
    """A fake shop from the Python benchmark, kept on disk, with a manager account."""
    out = sh([sys.executable, os.path.join(PY_REPO, "tools", "bench_scale.py"),
              "--products", "3000", "--receipts", "30000", "--keep"])
    home = [l.split("kept: ")[1] for l in out.splitlines() if l.startswith("kept: ")][0].strip()
    code = ("import sys; sys.path.insert(0, %r); from core import db_users as U; "
            "U.add_user('Cross Manager', 'crossmgr', %r, 'manager')" % (PY_REPO, MANAGER_PW))
    sh([sys.executable, "-c", code], env=dict(os.environ, MERCHANTPOS_HOME=home))
    return os.path.join(home, "data"), home


def pair(data, key):
    sh([BIN, "init-key", "--label", "crosscheck", "--key", key])
    pid, fd = pty.fork()
    if pid == 0:
        os.execv(BIN, [BIN, "pair", "--data", data, "--key", key])
    out, sent = b"", False
    while True:
        r, _, _ = select.select([fd], [], [], 8)
        if not r:
            break
        try:
            d = os.read(fd, 1024)
        except OSError:
            break
        if not d:
            break
        out += d
        if b"Manager password" in out and not sent:
            os.write(fd, (MANAGER_PW + "\n").encode())
            sent = True
    if b"Paired" not in out:
        sys.exit("pairing failed:\n" + out.decode(errors="replace"))


def py(data, *args, inp=None):
    return sh([sys.executable, PY_TOOL, *args, "--data-dir", data], inp=inp)


def rs(data, key, *args, inp=None):
    return sh([BIN, *args, "--data", data, "--key", key], inp=inp)


def snapshot(data):
    c = sqlite3.connect(os.path.join(data, "checkout.db"))
    snap = {
        "live": c.execute("SELECT receipt_number, total, status FROM receipts ORDER BY id").fetchall(),
        "daily": c.execute("SELECT day, status, payment_method, receipts, total FROM sales_daily ORDER BY 1,2,3").fetchall(),
        "monthly": c.execute("SELECT month, product_id, product_name, quantity, amount FROM sales_monthly_items ORDER BY 1,2,3").fetchall(),
        "refunds": c.execute("SELECT day, refund_type, refunds, amount FROM sales_daily_refunds ORDER BY 1,2").fetchall(),
    }
    c.close()
    arch = {}
    adir = os.path.join(data, "archive")
    for f in sorted(os.listdir(adir)):
        if f.startswith("sales_") and f.endswith(".db"):
            a = sqlite3.connect(os.path.join(adir, f))
            arch[f] = (a.execute("SELECT COUNT(*), ROUND(SUM(total), 2) FROM receipts").fetchone(),
                       a.execute("SELECT COUNT(*) FROM receipt_items").fetchone(),
                       a.execute("SELECT COUNT(*), ROUND(COALESCE(SUM(amount), 0), 2) FROM refunds").fetchone())
            a.close()
    snap["archives"] = arch
    return snap


def pick_archived(data):
    adir = os.path.join(data, "archive")
    f = sorted(x for x in os.listdir(adir) if x.startswith("sales_"))[0]
    a = sqlite3.connect(os.path.join(adir, f))
    n = a.execute("SELECT receipt_number FROM receipts ORDER BY id LIMIT 1 OFFSET 17").fetchone()[0]
    a.close()
    return n


def same(a, b, what):
    if a != b:
        for k in a:
            if a[k] != b[k]:
                print(f"  DIFFERENT in {k}: {str(a[k])[:300]}  <>  {str(b[k])[:300]}")
        sys.exit(f"FAIL: {what}")
    print(f"  ok: {what}")


root = tempfile.mkdtemp(prefix="crosscheck_")
home = None
try:
    print("making the fake shop ...")
    base, home = seed()
    A, B = os.path.join(root, "A"), os.path.join(root, "B")
    shutil.copytree(base, A)
    shutil.copytree(base, B)
    keyA, keyB = os.path.join(root, "a.key"), os.path.join(root, "b.key")
    pair(A, keyA)
    pair(B, keyB)

    print("A: Python archives, pos-admin takes over")
    py(A, "run", "--keep-months", KEEP, "--yes")
    after_py = snapshot(A)
    status = rs(A, keyA, "status")
    assert "sales_2024.db" in status, status
    n = pick_archived(A)
    found = rs(A, keyA, "find", n)
    assert "sales_20" in found, found
    rs(A, keyA, "restore", n, inp="RESTORE\n")
    assert n in [r[0] for r in snapshot(A)["live"]], "restore by pos-admin of a Python archive"
    rs(A, keyA, "archive", "--keep-months", KEEP, inp="ARCHIVE\n")
    same(after_py, snapshot(A), "A: restore then re-archive by pos-admin ends where the Python run left it")

    print("B: pos-admin archives, the Python tool takes over")
    rs(B, keyB, "archive", "--keep-months", KEEP, inp="ARCHIVE\n")
    after_rs = snapshot(B)
    same(after_py, after_rs, "both tools' first archive runs give the same live file, summaries and archives")
    py(B, "status")
    py(B, "find", n)
    py(B, "restore", n, "--yes")
    assert n in [r[0] for r in snapshot(B)["live"]], "restore by Python of a pos-admin archive"
    py(B, "run", "--keep-months", KEEP, "--yes")
    same(after_rs, snapshot(B), "B: restore then re-archive by Python ends where the pos-admin run left it")
    print("\nALL CROSS-CHECKS PASSED")
finally:
    shutil.rmtree(root, ignore_errors=True)
    if home:
        shutil.rmtree(home, ignore_errors=True)
