# pos-admin

Maintenance tool for the Merchant POS. It is for upper management and tech staff, not for cashiers. It runs from a
USB stick, on the PC that holds the shop's data, and works on the same database files as the POS. It comes as a
window (`pos-admin-gui`) and as a command line (`pos-admin`); both do the same things with the same checks, and share
the same key and the same log.

**Quick start (the USB stick)**

1. Build the stick's folder with `scripts/build-usb.sh` and copy `dist/pos-admin-usb/` to a USB stick (section 2).
2. At the shop PC, plug it in and open `windows\pos-admin-gui.exe` (section 2a).
3. First time only: name the stick and make its key, then have a manager type their password once to pair it with
   this shop (section 3).
4. Choose what you need on the left. Anything that changes data asks you to type a word first, and the tool refuses,
   and changes nothing, if it is not safe (a till session open, the POS running, a file in use).

What it does:

| Command | What it does | Changes data? |
|---|---|---|
| `status` | What is in the live sales file and in the archives | No |
| `preview` | What an archive run **would** move | No |
| `find` | Look up one receipt, live or archived | No |
| `backup` | Copy every database file and check the copies | No (it only writes the copies) |
| `sessions` | List the open till sessions and what each needs after it is closed | No |
| `close-session` | Close one till session (without a drawer count) | **Yes** |
| `archive` | Move old sales into yearly archive files | **Yes** |
| `restore` | Bring one archived receipt back (for a late refund) | **Yes** |
| `init-key`, `pair`, `revoke`, `list-keys`, `log`, `whoami` | Manage the sticks that may use the tool | Admin records only |

Everything in the table can be done in the window as well as on the command line (section 2a). See `BUILD_PLAN.md` for
how it was built.

---

## 1. Before you start

- **Close the POS on every till** before `archive` or `restore`, and close every cashier's shift. A supervisor closes a
  shift in the POS (and counts the drawer, if the shop counts). When that cannot be done, `close-session` can close it
  (section 7a). The tool refuses to run otherwise, and tells you which of the two is the problem.
- **Windows is the main target.** The programs are built for Windows 10 or newer from Linux and tested on Linux. They
  have not yet been run on a real Windows PC, so do the 2-minute check in `BUILD_PLAN.md` (Part 4) before relying on
  them in a shop. Section 12 lists the other known limits.
- **Make a backup first** if you are unsure. `archive` and `restore` take their own safety copy, but a full
  `backup` to another drive costs a minute and is worth it before the first archive in a shop.

## 2. Getting the program

You need Rust 1.95 or newer (the window's Slint 1.19 requires it; it has been built with 1.97 and 1.100, and the tests run on 1.97).

For the USB stick, one script builds everything and lays it out ready to copy:

```
scripts/build-usb.sh            # the Windows programs (the tills run Windows)
scripts/build-usb.sh linux      # or the Linux programs; "both" does both
```

The result is `dist/pos-admin-usb/` with `windows/pos-admin.exe`, `windows/pos-admin-gui.exe`, a "Command line here"
shortcut, `README-USB.txt` for the people who use the stick, and `SHA256SUMS.txt`. Copy the contents to the stick; the
stick's key file will live next to the program.

The Windows programs are built from Linux with MinGW (on Arch: `sudo pacman -S mingw-w64-gcc` and
`rustup target add x86_64-pc-windows-gnu`; `.cargo/config.toml` sets the linker and links the C runtime in). They are
single files with no installer and no extra DLLs, and need **Windows 10 or newer** (Rust's own requirement). The window
draws with Slint's software renderer, so it opens on old till PCs and over remote desktop without a graphics driver.

To build just the command line on the machine you are on: `cargo build --release -p pos-admin`.

## 2a. The window

`pos-admin-gui` (`pos-admin-gui.exe` on Windows) is the same tool as a window. It takes the same `--data DIR` and
`--key FILE` options and uses the same defaults, and it shares the key file and `admin.db` with the command-line
program, so you can use either on the same stick. Building it needs Rust 1.95 or newer; on Linux it uses the X11 or
Wayland libraries any desktop program uses.

The window has a sign-in screen (the shop's data folder, the stick's key, and a manager's password the first time a
stick is paired with a shop) and six screens: **Overview**, **Till sessions**, **Archive sales**, **Find a receipt**,
**Back up**, and **Keys and log**. They do exactly what the commands of the same names do (`status`; `sessions` and
`close-session`; `preview` and `archive`; `find` and `restore`; `backup`; `list-keys`, `revoke` and `log`), including:

- **The same typed words.** Closing a session needs `CLOSE` (or `FORCE`), archiving `ARCHIVE`, restoring `RESTORE`. The
  button stays grey until the word matches, and the program checks it again before doing anything.
- **The same refusals, in plain words.** An open till session, a POS still running, a file in use, a key that was
  cancelled: each shows a red message and nothing is changed.
- **Slow jobs do not freeze it.** An archive or backup runs in the background behind a "working" message.
- **Everything is logged** with the stick's name, exactly as on the command line.
- **Cancelling the key you are signed in with** signs the window out at once.

## 3. First-time setup of a stick

Do this once per stick. (In the window, the sign-in screen does both steps: it offers to make the key if the stick has
none, and to pair it if the shop does not know it yet.)

**a) Make the stick's key**

```
pos-admin init-key --label "Tech Jay" --pin
```

- `--label` is a name for the stick. It appears in the log next to everything this stick does.
- `--pin` locks the key with a PIN, which it asks you to type twice. Use 6 or more characters: the tool warns about
  shorter ones but does not enforce a minimum. Without a PIN, anyone who copies the key file can use it on every shop
  it is paired with. **Use a PIN.** If you forget it, make a new key and pair it again.
- This creates `pos-admin.key` next to the program. Do not email it or copy it anywhere else.

**b) Pair the stick with a shop**

Do this on each shop PC, once:

```
pos-admin pair
```

A **manager** must type their password to approve it. The shop records the stick's public key, its label, the date
and who approved it in a new file, `admin.db`, beside the other databases. After that, the stick can sign in to
that shop.

## 4. Telling the tool where the shop's data is

By default it looks in:

- `MERCHANTPOS_HOME\data` if that environment variable is set,
- otherwise `C:\MerchantPOS\data` on Windows (`~/.local/share/merchantpos/data` on Linux).

If the POS keeps its data somewhere else (a portable or source install), add `--data` to every command:

```
pos-admin status --data "D:\MyShop\data"
```

To use a key file in another place, add `--key FILE`.

In the window, the data folder is a field on the sign-in screen, and "Check this folder" says whether `users.db` was
found there. The window does not remember it between runs. To avoid retyping it on a till that is not at the default
location, make a shortcut: right-click `pos-admin-gui.exe`, choose "Create shortcut", open its Properties, and add
`--data "D:\MyShop\data"` to the end of the Target box.

Every command except `init-key`, `pair` and `revoke` signs in with the stick first, and asks for the PIN if the key
has one.

## 5. Looking around (changes nothing)

```
pos-admin status
```

Shows the live sales file (size, receipts, date range), any archives, the last archive runs, and how many till
sessions are still open.

```
pos-admin find T01-0042
```

Finds a receipt in the live file or in any archive and prints its lines and refunds. Use it first when a customer
brings in an old receipt.

```
pos-admin backup --to E:\Backups --keep 10
```

Copies `checkout.db`, `users.db`, `config.db` and `products.db` into a new `backup_<date>_<time>` folder inside
`--to`, checks every copy, and keeps the newest 10 backup folders (`--keep`). Without `--to` it uses
`admin-backups` inside the data folder, which is on the same disk as the shop's data, so for a real backup point
`--to` at another drive.

```
Backup made in E:\Backups\backup_20261202_020745
  checkout.db       11.3 MB  checked ok, 7483 receipts
  users.db           0.1 MB  checked ok
  config.db          0.0 MB  checked ok
  products.db        0.5 MB  checked ok
```

## 6. Archiving old sales

Over the years the sales file only grows, which slows reports and backups. `archive` moves old sales into one file
per year (`archive/sales_2024.db` and so on) so the live file stays small.

**Step 1: preview** (changes nothing)

```
pos-admin preview --keep-months 24
```

```
Keeping the last 12 months in the live file (receipts before 2025-12-02 can move).
  2024:      6588 receipts       26624 lines  $   53418943.28  (2024-01-01 to 2024-12-31)
  2025:      6030 receipts       24061 lines  $   48160205.49  (2025-01-01 to 2025-12-01)
  total: 12618 receipts, 50685 lines - about 7 MB of the 10 MB file
```

(Those figures are from a fake test shop.)

`--keep-months` is how many months stay in the live file. The default is 24. **It can never be less than 6**,
because refunds are normally valid for about two months and the live file must keep everything that might still be
refunded.

**Step 2: archive**

Close the POS everywhere and every shift (section 7a if one cannot be closed in the POS), then:

```
pos-admin archive --keep-months 24
```

It shows the same preview, then asks you to type `ARCHIVE`. Anything else cancels and changes nothing. When you
confirm it prints:

```
Safety copy: D:\MerchantPOS\data\archive\pre_archive_20261202_020635.db
  2024: moved 6588 receipts (26624 lines, $53418943.28) to D:\MerchantPOS\data\archive\sales_2024.db
  2025: moved 6030 receipts (24061 lines, $48160205.49) to D:\MerchantPOS\data\archive\sales_2025.db
```

What it does, in order:

1. Checks the sales file is healthy and not in use, and that no shift is open.
2. Makes a safety copy, `archive/pre_archive_<date>_<time>.db` (the last 3 are kept).
3. For each year: copies the old receipts (with their lines and refunds) into that year's archive file, then checks
   that the counts and money totals match exactly. **Only if they match** does it continue.
4. Adds the moved sales to small summary tables in the live file (`sales_daily`, `sales_monthly_items`,
   `sales_daily_refunds`) so reports can still show the totals, then removes the old receipts from the live file.

What it never moves:

- anything newer than the cutoff,
- the newest receipt of each terminal (so receipt numbering carries on),
- any old receipt that has a refund dated after the cutoff.

If anything does not match or fails, it stops and the receipts that had not been verified stay in the live file.
Running it again is safe: it will not move or count anything twice.

**Afterwards:** the live file does not get smaller by itself, but it stops growing. To shrink it on disk, run
`VACUUM` on `checkout.db` after hours (it needs free disk space; a tech can do it with any SQLite tool).

**Back up the archive folder.** The archive files hold the only copy of old sales. `backup` does not include them,
so copy the `archive` folder to your backup drive yourself.

## 7. Bringing a receipt back

A customer returns something from a receipt that has been archived:

```
pos-admin find T01-0042
pos-admin restore T01-0042
```

`find` first:

```
T01-0042 is in sales_2024.db
  2024-01-03 10:46:40  status completed  cash  total $15832.23  (...)
```

`restore` shows where the receipt is and asks you to type `RESTORE`. It makes a safety copy, copies the receipt (with
its lines and refunds) back into the live file, takes it out of the summary tables so nothing is counted twice, and
removes it from the archive file. The POS can then refund it as normal. The next `archive` will move it again.

`restore` refuses, and changes nothing, if the report summaries never included the receipt (an archive put together by
hand rather than by this tool or the Python tool): taking it out of the summaries would leave the reports wrong.

Quantities may be decimals (0.5, 3.5), as the POS now allows. They are shown the way people write them (`3`, `0.5`,
never `3.000`), and the monthly summary keeps three decimals, like the POS's stock, so adding and taking out receipts
never leaves a speck behind.

## 7a. Closing a till session

Archiving needs every till session closed. A supervisor normally ends the shift in the POS. When that cannot be done
(a cashier went home without ending the shift, or a till has died) the tool can close it:

```
pos-admin sessions
pos-admin close-session 7
```

`sessions` lists what is open and whether the POS is running on this PC:

```
The POS is not running on this PC.

ID   SESSION    CASHIER              AGE      TILLS       RECEIPTS        SALES  AFTER IT IS CLOSED
3    C03-0001   JOE CASHIER          3d 0h    T01                1        10.00  not tracked, no count
2    C02-0002   MARY CASHIER         1h 30m   T01,T02            3        50.50  count pending after close
```

`close-session` shows the session and asks you to type `CLOSE`. It does what the POS does when a supervisor closes
a session from Reports: the session is marked closed, the closing time is set and the session's sales total (completed
receipts only) is stored. "Closed by" is left empty because the person is the stick, which is recorded in `log`.

**It refuses while the POS is running on this PC** (it looks for `MerchantPOS.exe`, which is also the name when the
Windows build runs under Wine, and for `MerchantPOS`; add others with `--pos-process NAME`). It also refuses if
`users.db` or `checkout.db` is open in another program. The reason: the POS only learns that its session was closed
through its own window, so a cashier still selling would be selling on a closed session.

**What is left to do after the close** follows the shop's Cash Drawer settings, and the tool says which applies:

| Shop setting | Session | After the close |
|---|---|---|
| tracking on, count on | has a float | **Count pending**: a supervisor or manager enters the drawer count from the Cash button in Reports in the POS, then prints the session report |
| tracking on, count off | has a float | nothing pending; print the report from the POS if needed |
| tracking off | no float | no cash figures exist; print the report from the POS if needed |
| tracking on | no float (opened while tracking was off) | not tracked, so no count is expected |

The tool never enters a count and never prints the report: those are done in the POS by a supervisor or manager.

`--force` is for a till that has crashed and left the program or its files open: it skips the two checks above, asks
you to type `FORCE`, and the log marks the close as forced. Do not use it while a cashier is selling.

The check only sees programs on the PC where the tool runs. For a till on another PC, only the "file is open" check
helps, so make sure every till is closed first. The check has been tested against a stand-in program with the same
name on Linux and against the output formats of Windows' `tasklist`, but not yet on a real Windows PC (see
`BUILD_PLAN.md`, Part 4, for the 2-minute check).

## 8. Lost or retired sticks

If a stick is lost, cancel its key from any PC that has a manager:

```
pos-admin list-keys
pos-admin revoke 2 --reason "lost 2026-12-01"
```

It asks for a manager password. A cancelled key can no longer sign in to that shop. Pair a new stick with
`pos-admin pair`.

```
pos-admin log --limit 30
```

shows who did what, and when, including refused attempts:

```
2026-12-02 02:06:36  restore  ok   [Tech Jay] T01-0042; restored from sales_2024.db
2026-12-02 02:06:36  find     ok   [Tech Jay] T01-0042; found: sales_2024.db
2026-12-02 02:06:36  sign-in  ok   [Tech Jay]
```

A refused or failed attempt shows `FAIL` in place of `ok`.

## 9. If something goes wrong

| Message | What to do |
|---|---|
| `the sales file is in use` | A till (or a report or backup program) has the sales file open. Close the POS on every till and try again. |
| `N till sessions are still open` | A shift is still open. Close it in the POS, or with `pos-admin close-session ID` (see 7a), then try again. |
| `the POS is running on this PC` | Close the POS on this PC. Use `--force` only for a till that has crashed. |
| `users.db is open in another program` (or `checkout.db`) | A till has the file open. Close the POS on every till. `--force` only for a crashed till. |
| `there is no till session with id N` / `session N is already closed` | Run `pos-admin sessions` for the open ones. |
| `keeping N months is too small` | `--keep-months` must be 6 or more. |
| `the copy does not match the original` | The tool stopped before removing anything for that year. Keep the safety copy, note the message, and call whoever maintains the tool. |
| `that is not a manager password` | The manager password was wrong. |
| `this shop has no active manager account to approve this` | Create or re-activate a manager account in the POS first. |
| `this key is not paired with this shop` | Run `pos-admin pair` on this PC. |
| `this key was cancelled for this shop` | The stick was revoked. Make and pair a new key. |
| `wrong PIN` | Try again. If you have forgotten it, make a new key (`init-key`) and pair it. |
| `the report summaries do not include R (its archive was made without them)` | That archive was not made by this tool or the Python tool, so `restore` would leave the reports wrong. Nothing was changed. |
| `the key file is not usable` | The key file is damaged or is not a pos-admin key. Use the right stick, or move the file away and make a new key. |
| Windows says "Windows protected your PC" | The programs are not signed. Choose "More info", then "Run anyway". An antivirus may need to be told to allow them. |

If a run is ever interrupted (power cut, PC switched off), run `status`, then run `archive` again. Each step is
all-or-nothing and the tool is written so that running it again finishes the job, but this has not been tested
with a real power cut, so take the first archive in a shop with a full `backup` beside it. The safety copy in
`archive/` is the file to restore from if the live file is damaged.

## 10. Working with the Python tool

`tools/archive_sales.py` in the POS repo does the same job. The two tools use the same archive files and summary
tables, so they can be mixed: an archive made by one can be searched, restored from, and added to by the other.
`scripts/crosscheck.py` proves this on a fake shop in both directions:

```
POS_PY_REPO=/path/to/POS-Second-time python3 scripts/crosscheck.py
```

With decimal quantities the Python tool adds up the monthly item summary without rounding. If the two tools are mixed,
a speck of floating-point error (far below 0.001) can remain in a summary row; `restore` here tolerates it, and the
POS's reports are unaffected. (`scripts/crosscheck.py` also expects `tools/bench_scale.py` in the POS repo, which the
current `main` and `Testing-branch` do not have; point it at a checkout that does.)

`scripts/crosscheck_sessions.py` does the same for closing a session: the POS's own `close_session` and
`pos-admin close-session` must write identical session rows under each cash drawer setting.

## 11. For developers

- `crates/pos-admin-core`: all the logic (no screen code). Everything goes through `Session`, which checks the key and
  writes the log, so the command line and the window get the same checks.
- `crates/pos-admin-cli`: the command line.
- `crates/pos-admin-ui`: the window (Slint, software renderer only). `ui/*.slint` only show and ask;
  `src/controller.rs` connects them to the core and `src/view.rs` is only wording and number formatting. The window can
  do nothing the core would refuse.
- `scripts/build-usb.sh`: builds the stick's folder (section 2). `.cargo/config.toml`: Windows cross-build settings.
- `scripts/crosscheck.py`, `scripts/crosscheck_sessions.py`: the checks against the Python POS (section 10).
- `scripts/shots.py`: turns the screen pictures into PNGs (below). `usb/README-USB.txt`: the stick's instructions.
- `BUILD_PLAN.md`: the five-part plan and what each part covers. `2026-11-30-pos-admin-design.md`: the approved design.

```
cargo test                                                     # all tests
cargo test -p pos-admin-core --test part3                      # archive and restore only
cargo test -p pos-admin-core --test part4                      # till sessions and the running-POS check
cargo test -p pos-admin-ui                                     # drives every screen against a fake shop
POS_ADMIN_SHOTS=/tmp/shots cargo test -p pos-admin-ui --test shots && python3 scripts/shots.py /tmp/shots
                                                               # draws every screen to PNG files to look at
```

If the debug build of Slint fills the disk, `CARGO_PROFILE_DEV_DEBUG=0 cargo test` builds without debug symbols.

## 12. Known limits

- **Not yet run on a real Windows PC.** The Windows programs were cross-built on Linux and checked to be valid
  64-bit Windows programs that need only standard Windows DLLs, but nobody has run them on Windows yet. The running-POS
  check in particular needs the 2-minute check in `BUILD_PLAN.md` (Part 4).
- **Windows 10 or newer, 64-bit.** Current Rust does not support Windows 7 or 8.
- **Not code-signed.** Windows SmartScreen and some antivirus programs will warn (see section 9). Signing needs a paid
  certificate.
- **The running-POS check only sees this PC.** For a till on another PC, only the "file is open" check helps.
- **The window has no file picker and does not remember the data folder** (section 4).
- **A power cut during an archive has not been tested** for real (section 9).
