# Glance Dev — 5 minute check

**What this is:** a separately signed test build (`com.heyimteee.glance.dev`, display name
"Glance Dev"). It is not your installed Glance. It installs in `~/Applications`, never in
`/Applications`, and it will **not** ask for Calendar access unless you click the Calendar button
yourself.

**Launch (one line):**

```bash
open -n "$HOME/Applications/Glance Dev.app"
```

**Capture evidence (recommended):** in Terminal run `~/glance-dev-log.sh` — it starts Glance Dev if
needed and shows `~/Library/Logs/GlanceDev.log` live. Leave it running during the check.

## Steps (8)

1. Start the log: `~/glance-dev-log.sh`. The Glance Dev icon appears in the menu bar; its menu
   starts with a grey **“Glance Dev — test build”** item so you can tell it apart.
2. Switch to another app you use (Helium or Ghostty) and keep it frontmost.
3. Click the **Glance Dev menu-bar icon → Settings…**. Do not click anything else yet.
4. Immediately click **General**, **Media & Calendar**, **Memory & Performance** in the sidebar.
5. Toggle one switch, change the **Display** popup, and drag **Animation Speed**. Then press
   **Tab** and **Esc**.
6. Hover the notch and click the **gear** to reopen Settings. Check it opens in the same place.
7. Note anything that does not respond, any window jump, and whether Helium/Ghostty stayed in front.
   The log records `key_window=1/0`, `show active=…`, `sidebar row=…`, `action tab=…` with
   timestamps.
8. Quit Glance Dev from its menu (**Quit Glance Dev**). Remove it later with:
   `rm -rf "$HOME/Applications/Glance Dev.app"`.

Do **not** click the Calendar “Request Access” button during this check; if you do, macOS will ask
for Calendar access for `com.heyimteee.glance.dev` only.
