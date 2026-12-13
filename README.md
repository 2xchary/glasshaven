# Glasshaven

A replacement taskbar (dock) and home screen for Windows, written in Rust: dock, home-screen cards,
Win key launcher, island. (The program file is still called `homebase.exe`, and its settings live in
`%APPDATA%\Homebase`.)

## What works now

- A glass dock on every monitor, with blurred see-through acrylic and a light violet tint.
- The Windows taskbar is hidden and stays hidden. Its screen strip is handed
  to the dock (by turning on auto-hide; your own setting is saved and put back).
- Open apps, grouped by program, with a dot under each and a pill under the one in front.
  - Click an app: brings it up, or minimizes it if it is already in front.
  - Click an app with several windows: cycles through them.
- The ^ button brings up the real Windows taskbar with the tray icons focused (Win+B).
  Clicking anywhere else puts it away again.
- Battery and clock. The clock updates once a minute; nothing redraws in between.
- The launcher button opens the Windows Start menu for now. Glasshaven's own launcher comes later.

### Built but not tested yet

- Clicking app icons with a real mouse: bring up, minimize and cycle windows.
- Hiding the dock for full-screen games and videos.
- Explorer restarting while the dock runs.
- More than one monitor. Only a single screen was available. Each monitor should get
  its own dock showing the apps on that monitor.

Memory: about 12 MB private (about 32 MB working set, most of it shared Windows DLLs).
It is drawn on the CPU on purpose: GPU drawing made the Intel driver load and cost about 100 MB.

## Commands

```powershell
cargo build --release
.\target\release\homebase.exe            # start the dock
.\target\release\homebase.exe --quit     # stop it (puts the taskbar back)
.\target\release\homebase.exe --restore  # put the Windows taskbar back, no matter what
```

## If the Windows taskbar ever stays hidden

1. Run `homebase --restore`, or
2. press Ctrl+Alt+Shift+Q (works while Glasshaven is running), or
3. open Task Manager (Ctrl+Shift+Esc), find "Windows Explorer" and choose Restart.
   If auto-hide stays on after that, run `homebase --restore` once.

## Build notes

- The `windows` crate is pinned to 0.58. Newer versions need `dlltool` and an
  assembler for the GNU toolchain, which this PC does not have. 0.58 ships its import
  libraries prebuilt.

## Home screen cards

Nine glass cards sit on the desktop (main monitor) in place of the desktop icons:
Calendar, Desktop, Clock + weather, Today, Habits + water, System, Games, Now playing, GitHub.
The desktop icons come back when Glasshaven quits.

- Weather: put your city in `%APPDATA%\Homebase\config.json` (`"city": "Town, State"`, optional `"other_city"` shown smaller underneath, `"units": "fahrenheit"` or `"celsius"`).
  Clicking the weather line opens that file. It is picked up within 10 seconds, no restart needed.
- To-dos, habits and water are saved in `%APPDATA%\Homebase\data.json`.
- Games come from the installed Steam library; Spin picks one, clicking a cover launches it.
- Now playing shows whatever Windows media controls report (Spotify, browser, ...), with previous/play/next.
- Calendar: connect Google Calendar, Canvas (or any other iCal link) right on the card. Click **+ Google Calendar**
  or **+ Canvas**, follow the steps to copy the calendar's private feed link, then click **Paste link**.
  Up next lists what's coming (classes, events, homework due); clicking one opens it in Canvas, or that day in
  Google Calendar. Days with something on them get a dot. Feeds refresh every 15 minutes.
  **Calendars** on the card shows what is connected and removes one.
  - The links are kept in `config.json` under `"calendars"`. Treat them like passwords: anyone with one can read that calendar.
  - Google: the link is the "Secret address in iCal format" (Settings → your calendar → Integrate calendar).
    Some school or work accounts have it turned off by the admin.
  - Repeating events: daily, weekly, monthly and yearly repeats are shown; rarer rules show only their first time.
    Times with a time zone are read as your own local time.
- GitHub is a placeholder until it is connected.

## Launcher (Win key)

Tapping Win on its own opens Glasshaven's launcher instead of Start (so does the dock's launcher button).
Win shortcuts (Win+E, Win+V, Win+Shift+S, ...) still go to Windows, and Ctrl+Esc still opens the real Start.

- Type right away to search apps (Store apps too), folders and recent files. Arrows move, Enter opens, Esc closes.
- Pinned apps: right-click an app (in the grid or in search results) to pin or unpin it. Saved in `data.json`.
- Power: Sleep turns the screen off (this laptop uses Modern Standby). Restart and Shut down need a second
  click within 4 seconds. Lock locks right away.

## Ctrl+Tab wheel

Ctrl+Tab opens a round glass wheel in the middle of the screen. Alt+Tab is left to Windows. (Since the wheel
takes Ctrl+Tab everywhere, apps no longer get it: in browsers, use Ctrl+Page Down / Ctrl+Page Up to change tabs.)

- The open apps go around the ring, most recent first, starting at the top and going clockwise
  (up to 7 apps). A number badge shows when an app has several windows. The middle shows the app's name, a live
  picture of its window and the window's title.
- Hold Ctrl, then Tab / Shift+Tab (or the arrow keys) to move, or move the mouse toward a slice. Let go of Ctrl to
  switch. Clicking a slice switches right away. Esc cancels.
- A quick Ctrl+Tab (let go within about 0.1 s) switches straight to the previous app without showing the wheel.
- The last slice, **All windows**, opens a list of every open window: click one to switch to it, ✕ closes it,
  **Close all** closes everything (click it twice). Arrows move, Enter switches, Delete closes, Esc goes back.
  Apps can still ask to save first.
- In games, in old-taskbar mode, and while an app running as administrator is in front (Task Manager, for example),
  Ctrl+Tab goes to the app as usual.
- Code: `src/wheel.rs`. It runs on its own thread, so it opens instantly even while the cards are busy.

## Dock

- Left: launcher button and a Search pill (both open the launcher). Middle: running apps. Right: the button
  for the old taskbar, the ^ tray peek, Wi-Fi, volume, battery (amber dot = restart needed), clock.
- Glass is a light blur with a thin violet wash, so the wallpaper shows through. The home cards, the island and
  the launcher use the same glass (the launcher's tint is deeper, as it opens over app windows). Glasshaven
  measures how bright the wallpaper is and thickens the wash on a light one, so white text and icons stay
  readable whatever wallpaper is set. A new wallpaper is picked up within 10 seconds.
- The dock hides only while the window in front really fills the screen (games, videos).
- Game mode: while a full-screen game is in front (also exclusive full screen at its own resolution), the dock and
  island hide and Glasshaven stands completely still. Nothing is rebuilt or moved, no alerts pop up, and Win goes to
  Windows instead of the launcher. It ends 2.5 seconds after nothing full-screen is in front, then catches up on
  anything it held back. If the screen mode changes 3 times within 10 seconds for any reason, Glasshaven also hides
  and waits until the changes stop for 4 seconds. If a game ever still misbehaves, Ctrl+Alt+Shift+Q quits Glasshaven.
- Right-click an app in the dock to close it (all its windows if it has several). Apps can still ask to save first.
  Apps running as administrator ignore this; close those from the app itself.
- Buttons and cards fade in a highlight on hover and darken when pressed. Animations only run while something moves;
  a window keeps its drawing surface while it animates and lets it go a few seconds after. About once a minute
  (not while the launcher is open) Glasshaven hands back memory it isn't using, so it idles at about 20 MB.
- App and file icons are fetched at the exact pixel size they are drawn at, so they stay sharp at any scaling.
- Monotone icons: right-click any app in the dock and pick "Monotone icons" (pick it again for full colour). Each
  icon becomes a white line glyph on a glass tile, like the dock's own buttons: a crisp outline round its shape, its
  inner details solid, and its main fill faint, so it suits any wallpaper. It also applies to the launcher and the
  desktop card. It's saved in `config.json` as `"icon_style": "monotone"` or `"color"`. An optional `"icon_tint": "#RRGGBB"` changes the white.
- While music plays, little equalizer bars move on the Now playing card and the island.
- Glasshaven windows ignore "minimize all" (Win+D / Win+M), so cards never end up as title bars at the bottom.

## Old taskbar on demand

The little screen button on the right of the dock swaps the dock for the normal Windows taskbar (and the Win
key goes back to the real Start). A floating "Back to Glasshaven dock" button appears; click it to return.

## Dynamic island

Replaces the old Island app. A small pill in the dock row, just left of the clock. It shows only while a window
hides the cards (maximized, or covering most of the screen); it hides with the dock for full-screen apps, and sits
at the top centre while the old taskbar is up. It skips what the dock already shows (time, battery) and shows
what you can't see: the song (with moving equalizer bars), Claude's status, or the weather and open to-dos.
Rest the mouse on it for a moment to open the sheet, which grows upward:

- Claude Code: how many sessions are working or waiting for you.
- Music with previous / play-pause / next, volume (click the speaker to mute, click a step to set the level).
- CPU, GPU and RAM bars.
- From the hidden cards: weather, open to-dos, water and habits for today.
- Alerts pop up on their own for 5 seconds: charger plugged/unplugged, battery 20/10/5 %, CPU or RAM at 90 %+
  for 30 seconds (at most once per 10 minutes), and a Claude session finishing or needing you.

The old island no longer starts at sign-in. Its startup entry is saved in
`%APPDATA%\Homebase\old-island-startup.txt` with the command to put it back. Running `Start with Windows.cmd`
in the old Island folder would also bring it back.

Memory: about 21 MB private when idle, about 30 MB while animating (what Task Manager shows), well under the
100 MB budget.

## Starts at sign-in

Glasshaven starts when you sign in from the `Homebase` value in
`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`, which runs an installed copy:
`%LOCALAPPDATA%\Homebase\homebase.exe`. Builds in `target\release` never change what starts at sign-in, so a
half-finished test build can't show up after a restart. When a build is good, install it:

    cargo build --release
    powershell -ExecutionPolicy Bypass -File .\install.ps1

`install.ps1` stops the running copy, copies the build over, sets the sign-in entry and starts the installed copy.
It has no console window; to see its messages, redirect them: `homebase > log.txt`.
To turn autostart off:
`Remove-ItemProperty HKCU:\Software\Microsoft\Windows\CurrentVersion\Run -Name Homebase`
