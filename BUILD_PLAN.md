# pos-admin build plan

Design: `2026-11-30-pos-admin-design.md` (approved). Python app facts below were read from
`POS-Second-time`, branch `Testing-branch` (959cc51).

## Ground rules
- Cargo workspace in this repo. `pos-admin-core` (no screen code), `pos-admin-cli`, later `pos-admin-ui` (Slint).
- Every part ships with tests before the next part starts. Parts 1 and 2 touch no live sales data; Part 3 is the first that does.
- All five parts are built and tested (Part 1: sign-in, pairing, revocation, log; Part 2: status, preview, find, backup; Part 3: archive, restore; Part 4: sessions, close-session; Part 5: the window). What is left is packaging and testing on real Windows PCs.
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

## Part 2: status, preview, find, backup (read-only on live data) - built
- Data folder: `MERCHANTPOS_HOME`, else `C:\MerchantPOS\data`, or a folder picked with `--data`.
- `status`: live file size, receipts, lines, date range, last archive runs, the archive files (a damaged one is
  reported, not hidden), and how many till sessions are still open.
- `preview [--keep-months N]`: what an archive run would move, per year. Same rules as `tools/archive_sales.py`
  (each terminal keeps its newest receipt, a receipt with a refund on or after the cutoff stays, at least 6 months
  kept, default 24). Checked against the Python tool on 30,000 random receipts at 6, 12 and 24 months: identical.
- `find NUMBER`: live file first, then each `archive/sales_<year>.db`, read-only.
- `backup [--to DIR] [--keep N]`: SQLite online backup of every database file that exists (consistent even if a
  till has it open), each copy integrity-checked and counted. Default folder `<data>/admin-backups/backup_<time>/`,
  newest 10 kept. A failed backup is removed and nothing old is pruned. Only folders named `backup_YYYYMMDD_HHMMSS`
  are ever pruned.
- Every one of these needs a signed-in stick and is written to the admin log, including failures.
- Read-only is tested: file bytes and the folder listing are unchanged, and it works while a till has an
  uncommitted sale open.

## Part 3: archive and restore - built
- Ported `archive_sales.py` into `pos-admin-core/src/archive.rs`: same yearly archive files, `archive_log`,
  summary tables, 6-month minimum keep (default 24), newest receipt per terminal kept, receipts with
  recent refunds kept.
- Same refusals: open till session, sales file in use (an exclusive lock on the file, in WAL and the
  default journal mode). The CLI asks for a typed `ARCHIVE` (or `RESTORE`); there is no `--yes`.
- New archive files take their table and index definitions from the live `checkout.db`, so they match the
  POS version in use. A safety copy `archive/pre_archive_*.db` is made first (last 3 kept; only files
  with that exact name pattern are ever pruned).
- Both tools write `admin.db` / `archive_log` entries; pos-admin also logs who ran it (the stick's label).
- Tests: `crates/pos-admin-core/tests/part3.rs` (14: the Python tool's cases plus a copy-mismatch guard,
  journal modes, pruning and the admin log) and `scripts/crosscheck.py`, which runs both tools on the same
  fake shop in both directions and requires identical live files, summaries and archives.
- Not done: refunds are not blocked on archived receipts by the POS itself; the rule is that the 6-month
  minimum keeps anything refundable in the live file, and `restore` handles a late exception.

## Part 4: close a till session - built
- `sessions` lists open sessions with cashier, the POS's session number (C02-0007), age, tills used (receipt number
  prefixes), receipts, completed sales, and what will be left to do after closing. It also says whether the POS is
  running on this PC.
- `close-session <id>` does the POS's own close (status, closing time, completed-sales total) with `closed_by`
  empty and logs the stick in `admin.db`. Checked row for row against the POS's real `close_session` under each cash
  setting (`scripts/crosscheck_sessions.py`).
- Refuses while the POS is running on this PC and while `users.db` or `checkout.db` is held open (an exclusive-lock
  test; it was checked that a POS's idle WAL connection is detected). `--force` skips both for a crashed till, needs
  a typed `FORCE`, and is marked in the log.
- Running-program check: process name `MerchantPOS.exe` (confirmed from a process listing of the Windows build
  running on Linux) and `MerchantPOS`; `--pos-process` adds names. Linux reads `/proc` (name or first argument, so a
  Wine process is found), Windows uses `tasklist`, other Unix uses `ps`. Tested with a stand-in program of the same
  name and with sample outputs of each; **not yet run on a real Windows PC**. Manual check there: start the POS,
  run `pos-admin sessions` (it must say the POS is running), close the POS, run it again (it must say not running).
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

## Part 5: the window - built
- `crates/pos-admin-ui`, binary `pos-admin-gui`, Slint 1.19 (the version the Merchant POS Rust app locks) in the POS's
  amber look. Sign-in screen (data folder, key, PIN, pairing with a manager password, making a key for a new stick) and
  Overview, Till sessions, Archive sales, Find a receipt, Back up, Keys and log.
- Every action goes through `Session` in the core, so the window gets the same checks and the same log as the command
  line. Typed words (CLOSE/FORCE, ARCHIVE, RESTORE) are required by the screen and checked again in the controller.
- Slow jobs (archive, backup, restore, listing) run on a worker thread behind a "working" overlay.
- Tested by driving the real window through every screen against a fake shop (10 tests, Slint testing backend), and by
  drawing every screen with the software renderer to look at the layout (`tests/shots.rs`, `scripts/shots.py`).
- Not done: a file-picker for the data folder and backup destination (they are typed paths for now), and it has not
  been run on a real display or on Windows.

## Packaging - built
- `scripts/build-usb.sh [windows|linux|both]` builds `pos-admin` and `pos-admin-gui` and lays out `dist/pos-admin-usb/`
  (programs, a "Command line here" shortcut for Windows, `usb/README-USB.txt` for the people using the stick, and
  `SHA256SUMS.txt`). The Windows programs are cross-built with MinGW, link the C runtime in and import only standard
  Windows DLLs, so each is one file that runs from the stick; they need Windows 10 or newer.
- The window uses Slint's software renderer only (no OpenGL), for old till PCs and remote desktop.
- Windows programs are not code-signed, so SmartScreen and some antivirus programs will warn; the stick's README says
  what to do. Signing needs a paid certificate and is a separate decision.
- The Windows build was made here and checked as a valid 64-bit Windows program with only system DLL imports, but it
  has not been run on a Windows PC yet (the Part 4 manual check is the first real run).

## Open items
- Run the Part 4 manual check on a real Windows PC (see Part 4).
- Windows data folder: the POS uses `C:\MerchantPOS\data` for installed builds when `MERCHANTPOS_HOME` is unset, which is
  the tool's default; a portable build keeps its data beside the program, so point the tool at it with `--data`.
