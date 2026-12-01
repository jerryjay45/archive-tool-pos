# pos-admin: standalone admin tool (design, awaiting approval)

## Intent
Upper management and tech staff need to archive old sales and do related maintenance without the POS,
and tech support must be able to work without waiting on shop staff.
Its own executable, Rust + Slint, in `merchant-pos-v2` as `crates/pos-admin`.

## Goals / non-goals / anti-goals
- Goals: status, preview, archive, find and restore receipts, backup, close a till session, key sign-in.
- Not in scope: PostgreSQL (not built), new till features, changes to the users table or roles.
- Failure would be: lost or double-counted sales, a secret shipped inside the program, a tech locked out on a support call.

## Constraints
- Works on the existing `users.db`, `checkout.db`, `config.db`, `products.db` used by both POS apps.
- The Python app runs the tills today, so behaviour must match it.
- Passwords are checked with `pos-core`'s `verify_password` (it reads Python's hashes); passwords are case-insensitive.

## Sign-in: key pairing
- One `root` identity per USB stick (one stick per tech). It has no password and may do everything.
- First run creates an Ed25519 key pair; the private key stays on the stick.
- Pairing a shop: a **manager** password approves it; the shop stores the public key, a label and the date in
  `admin.db` (new file beside the other databases).
- Later runs: random challenge, signed by the stick, checked against the stored key.
- Optional PIN encrypts the private key (Argon2). Forgotten PIN = new key, paired again. A copied key file can
  be guessed offline, so the tool suggests 6 or more characters.
- Lost stick: a manager password approves a new stick and revokes the one the manager picks, per shop.
- Every pairing, revocation and action is logged in `admin.db` with the key's label.
- Limit: this controls use of the tool. It does not protect against anyone who can edit the database files.

## Approaches considered (sign-in)
| Approach | Trade-off | Result |
|---|---|---|
| New role in `users` table | Table rebuild, both apps change | Rejected |
| Tool accounts with supervisor/manager approval | Support waits on shop staff | Rejected |
| Superuser with a password (shared or per shop) | Leaks, or a list to maintain | Rejected |
| One-time unlock code from support | Needs a signing program | Replaced |
| **Key pairing on a USB stick** | The stick is the password | **Chosen**, PIN optional |

## Parts, in build order
1. Sign-in, pairing, revocation, log.
2. Status, preview, find, backup (read-only on live data).
3. Archive and restore: port `tools/archive_sales.py` with its safety rules and its tests, same archive file
   format and `archive_log`. Keep at least 6 months, default 24. Logic in a module with no screen code.
4. Close a till session, matching the Python app's close, including the drawer count.

## My calls (change any)
- Manager approval is needed for the first pairing too, not only for replacements.
- The tool is pointed at a data folder; each folder is paired separately.
- A command line comes with each part; the Slint window follows it.
- Closing without a count (crashed till) is allowed, clearly marked and logged.
- A session is closed only when the POS on that till is shut, since a running till is not told about the close.
- When root closes a session, `closed_by` is left empty in `users.db`; `admin.db` records which key did it.
- Archived sales do not appear in the POS reports (no screen reads the summary tables yet). The tool says so
  before archiving; adding them to reports is separate work.

## Open
- Does each till keep its own database files, or do tills share one folder over the network?
- Does upper management use a root stick like tech staff, or sign in another way?
- Which operating systems must it run on, and does it run from the stick or get installed on the shop PC?

## Left to the builder
Screen layout, module names, `admin.db` columns, key file format.
