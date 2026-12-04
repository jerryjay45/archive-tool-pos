pos-admin - maintenance tool for Merchant POS
=============================================

This stick is the key. Keep it somewhere safe. Anyone holding it (and its PIN, if it has one) can sign in
to every shop it has been paired with, so tell a manager at once if it is lost: they can cancel it.

TO USE IT
  1. Plug the stick into the till PC (or the back-office PC) that has the shop's data.
  2. Open the "windows" folder and double-click  pos-admin-gui.exe
  3. Follow the sign-in screen:
       - The data folder is normally  C:\MerchantPOS\data  . If the POS keeps its data somewhere else,
         type that folder in. It is the one that contains users.db and checkout.db.
       - First time with this stick: give it a name (and a PIN if you want one) and press "Make the key".
       - First time at this shop: a manager types their password once, to approve the stick.
  4. Choose what you need on the left. Everything asks you to type a word (CLOSE, ARCHIVE, RESTORE) before it
     changes anything, and the tool refuses, and changes nothing, if a till session is still open or the POS
     is running.

NOTHING IS INSTALLED on the PC. The key file (pos-admin.key) is created in the same folder as the program,
so it stays on the stick. Do not copy the key file to a PC.

THE COMMAND-LINE VERSION
  Double-click  "Command line here.bat"  then type, for example:
      pos-admin help
      pos-admin status
  It does the same things as the window.

IF WINDOWS WARNS YOU
  - "Windows protected your PC": the program is not signed with a paid certificate. Choose "More info", then
    "Run anyway". Ask whoever set up the stick if you are not sure.
  - An antivirus may flag a program that deletes old sales. It is expected for this kind of tool; ask your
    technician to allow it.

REQUIREMENTS
  Windows 10 or newer (64-bit). It will not run on Windows 7 or 8.

CHECK THE COPY
  SHA256SUMS.txt lists a checksum for every file, so you can confirm a copy on the stick is complete.
