# pos-admin build plan

Design: `2026-11-30-pos-admin-design.md` (approved). Python app facts below were read from
`POS-Second-time`, branch `Testing-branch` (959cc51).

## Ground rules
- Cargo workspace in this repo. `pos-admin-core` (no screen code), `pos-admin-cli`, later `pos-admin-ui` (Slint).
- Every part ships with tests before the next part starts. Parts 1 to 3 touch no live sales data until Part 3.
- Part 1 is built (sign-in, pairing, revocation, log) and tested; Parts 2 to 5 follow in order.
- Part 3 must pass the same cases as `tools/archive_sales.py` (10 tests) before the Python tool is retired.
- Work arrives as numbered patches (`0001-...`), applied with `git am`, authored as Claude.

## Facts from the Python app that the tool must follow
- `users.db`: roles are cashier, supervisor, manager only. Passwords: upper-cased, salted SHA-256
  (`authenticate`, `authenticate_supervisor_or_above` in `core/db_users.py`). The tool never copies the
  hashing by hand without a cross-check test against a Python-made hash.
- `sessions`: `status` open or closed, `closed_at`, `closed_by` (nullable), `total_sales`, `float_amount`,
  `counted_cash`, `counted_by`, `counted_at`. `counted_cash` NULL on a closed session means count pending.
- Close = `UPDATE sessions SET status='closed', closed_at=now, total_sales=?, closed_by=? WHERE id=? AND
  status='open'`, with `total_sales` from `session_totals()`. The tool must compute the same total.
- The POS tells an open cashier window about a close through an in-app signal. A separate program cannot
  send it, which is why a session is closed only while the POS on that PC is shut.
- Counts go in through `set_session_count`, which needs a supervisor or manager and writes `session_cash_log`.
  The tool never writes counts.
- The cash count is optional. `config.db` table `settings` holds `cash_drawer_enabled` (default off) and
  `cash_drawer_count_enabled` (default on, only meaningful while tracking is on), stored as "1" or "0".
  The POS counts only when both are on (`core/cash_drawer.py`, `count_enabled()`).
- A session opened while tracking was off has `float_amount` NULL: it has no cash summary and no count.

## Part 1: sign-in, pairing, revocation, log
1. `admin.db` schema: `paired_keys` (id, label, public_key, paired_at, revoked_at, revoked_reason),
   `admin_log` (id, at, key_id, action, detail, ok).
2. Key file on the stick: Ed25519 secret key, optional Argon2-encrypted with a PIN.
3. Commands: `init-key`, `pair`, `revoke`, `list-keys`, `whoami`. `pair` and `revoke` ask for a manager
   password and check it against `users.db` (manager only, as designed).
4. Challenge/response sign-in: random challenge, signed by the stick, checked against unrevoked keys.
5. Tests: wrong manager password, supervisor password refused for pairing, revoked key refused, wrong PIN,
   tampered signature, every action logged.

## Part 2: status, preview, find, backup (read-only on live data)
- Data folder: `MERCHANTPOS_HOME`, else `C:\MerchantPOS\data`, or a folder picked by the user.
- `status`, `preview`, `find`, `backup` (copy plus `PRAGMA integrity_check`, keep last 3).
- Read-only database connections; a test proves nothing is written.

## Part 3: archive and restore
- Port `archive_sales.py`: same yearly archive files, `archive_log`, summary tables, 6-month minimum
  keep (default 24), newest receipt per terminal kept, receipts with recent refunds kept.
- Same refusals: open till session, sales file in use. Typed `ARCHIVE` confirmation.
- Cross-test: an archive made by the Python tool is readable by Rust and the reverse, row counts and
  money totals equal.
- `find` searches archives read-only; `restore` brings one receipt back.

## Part 4: close a till session
- `sessions` command lists open sessions with till (terminal), cashier and age.
- `close-session <id>`: refuses if the POS process is running; otherwise performs the Python close with
  `closed_by` empty and logs the key in `admin.db`. Count stays pending.
- Force close for a crashed till, marked and logged.
- Running-program check: look for `MerchantPOS.exe` on Windows and the equivalent process name on Linux.
  Needs a manual test on a real Windows PC; the plan includes a checklist for that.
- Count rules, read from the same settings as the POS, so the tool never says a count is pending when the shop
  does not use one:
  | Shop setting | Session | After the close the tool says |
  |---|---|---|
  | tracking on, count on | `float_amount` set | count pending: a supervisor or manager enters it in the POS, then prints the report |
  | tracking on, count off | `float_amount` set | closed; nothing pending; print the report from the POS |
  | tracking off | `float_amount` NULL | closed; no cash figures exist; print the report from the POS |
  | tracking on, count on | `float_amount` NULL (opened while tracking was off) | closed; this session was not tracked, so no count is expected |
  The `sessions` list shows the same state for each open session before it is closed.
- The tool never prints the report and never enters a count.

## Part 5: Slint window
Status, Open sessions, Preview, Archive, Find/Restore, Backup, Keys. Calls the same core as the CLI.

## Packaging
Single executable that runs from the USB stick. Windows build first, built and tested on Arch as well.
Code signing is advised, since an unsigned tool that deletes sales is likely to be flagged.

## Open items
- Exact process name and install path of the Windows POS build (check `build_windows.sh`).
- Where the Windows build keeps the data folder when `MERCHANTPOS_HOME` is unset.
