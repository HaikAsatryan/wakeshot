# Wakeshot Store listing: English (en-us)

What Haik pastes into Partner Center for this listing language, field by field, for the first submission. The only
listing language: the Store build is for English speakers (Haik, 2026-11-22).

Field names and limits are Learn's ("Add and edit Store listing info for MSIX app", "Add additional information for MSIX
app", "App screenshots, images, and trailers for MSIX app", read 2026-11-21). The lengths at the end were counted by
script on 2026-11-21, in characters; recount a field after editing it. Copy what is inside each box, without the box.

If the Store build ships without `wakeshot run`, delete feature 6 and the "Any command" line of the description before
pasting.

## Product name

```text
Wakeshot
```

## Description

Plain text: Learn asks for no HTML, code or URLs here; the links have their own fields.

```text
Wakeshot keeps your Windows PC awake while something needs it, then lets it sleep as usual.

An AI agent at work, a long build or any other command, or Keep awake from the tray menu: while one of them runs, the PC stays awake, even with the laptop lid closed. When the work is done, your own power settings come back. A small tray app: no window to learn, nothing else to install.

WHAT KEEPS THE PC AWAKE
- AI agents: Claude Code, Codex CLI, Copilot CLI, Copilot in VS Code and OpenCode. The PC stays awake while an agent works on your task, or runs work it started in the background. Each one was tested live. Wakeshot reads the small files each agent keeps and never changes an agent's settings.
- Any command: start a build, a test suite or a backup with the wakeshot run command, and the PC stays awake until the command ends. The command keeps its exit code.
- Any script: a small hold file keeps the PC awake while the process named in it runs.
- You: Keep awake in the menu, for 30 minutes, 1, 2 or 4 hours, or until you turn it off, with Keep screen on if the screen should stay on too.

Automatic in the menu, on by default, is the switch for the agents, commands and hold files. Keep awake works either way.

A NIGHT WITH WAKESHOT
1. You give your AI agent a long task and walk away. The tray icon's light comes on. Your screen still turns off on its usual timer; only sleep waits.
2. You close the lid. A short chime says the laptop keeps running, and Wakeshot locks it, so a closed laptop never runs unlocked.
3. The work ends in the night. Wakeshot puts your lid and sleep settings back at once. After 5 minutes with no input, a soft sound plays and Wakeshot puts the laptop to sleep.
4. Morning. You open the lid and sign in. A notice says how long the PC ran with the lid closed, and what kept it running.
5. The battery ran low instead? Below Windows' own energy saver level, Wakeshot steps back and puts your settings back.

WHAT IT CHANGES ON YOUR PC
When nothing holds, Wakeshot changes nothing. While something holds, it asks Windows to keep the system running and changes three settings of your active power plan: lid close to Do nothing, plugged in and on battery, and sleep on battery to Never. Your own values come back when the work ends, at Quit, at sign-out, at the next start and when you uninstall. Change one of them yourself during a hold, and your change wins at once. Restore my power settings in the menu puts them back right away. Wakeshot never needs admin rights and never touches other apps.

PRIVACY
No account, no telemetry and no network calls. Updates come from the Microsoft Store and wait until Wakeshot next starts. The log stays on your PC and never holds your prompts or chat text.

LIMITS
Not supported yet: Cursor, Antigravity and VS Code's own Local chats. Each can stop without a sign that its work ended, and Wakeshot never guesses with a timer. If Windows crashes or the power is cut during a hold, your settings come back when Wakeshot next starts.

GETTING STARTED
After you install it, open Wakeshot once from Start. From then on it starts by itself each time you sign in. Its icon may hide under the ^ arrow on the taskbar; the first notice says how to keep it in view.

REQUIREMENTS
Windows 11, version 24H2 or later, on x64 or ARM64. Free and open source (MIT).
```

## What's new in this version

Leave it blank for the first submission (Learn: "If this is the first time you're submitting your app, leave this field
blank"). Kept for the first update, or if Partner Center asks:

```text
First version in the Microsoft Store. The same Wakeshot as on GitHub, updated by the Store. An update waits until Wakeshot next starts.
```

## Product features

One feature per box line, each into its own field (no bullets: the Store adds them).

```text
Keeps the PC awake while Claude Code, Codex CLI, Copilot CLI, Copilot in VS Code or OpenCode works on your task
Lets the PC sleep as usual when the work is done, with your own power settings back
Keeps a laptop working with the lid closed while something holds, and locks it
Keep awake from the tray menu: 30 minutes, 1, 2 or 4 hours, or until you turn it off
Keep screen on, for when the screen should stay on too
The wakeshot run command keeps the PC awake until any command ends: a build, a test suite, a backup
Hold files let any script keep the PC awake while its process runs
A tray icon that shows the state, and a tooltip that names what holds the PC awake
Changes power settings only while something holds, then puts your own values back
Your own change to a setting wins at once
Puts a closed laptop to sleep after the work ends
Steps back when the battery runs low, below Windows' own energy saver level
A morning notice says how long the PC ran with the lid closed, and what kept it running
The menu follows your taskbar's light or dark mode
No admin rights, no account, no telemetry
Free and open source (MIT)
```

## Screenshots

Upload from `packaging/store/screenshots/` in this order, each with its caption. Every language needs its own upload of
the same files (Learn).

| # | File | Caption |
|---|---|---|
| 1 | `1-tooltip-and-menu-light.png` | While two agents work, the tooltip names them. Click the icon for the menu. |
| 2 | `2-keep-awake-dark.png` | Keep awake from the menu: 30 minutes, 1, 2 or 4 hours, or until you turn it off. |
| 3 | `3-not-holding-then-holding-light.png` | The icon's light comes on while something holds the PC awake. |
| 4 | `4-tooltip-and-menu-dark.png` | The same in dark mode: the tooltip names what holds the PC awake, and the menu has every control. |
| 5 | `5-not-holding-then-holding-dark.png` | Not holding: the PC sleeps as usual. Holding: it stays awake. |

The captions as plain text, one per line:

```text
While two agents work, the tooltip names them. Click the icon for the menu.
Keep awake from the menu: 30 minutes, 1, 2 or 4 hours, or until you turn it off.
The icon's light comes on while something holds the PC awake.
The same in dark mode: the tooltip names what holds the PC awake, and the menu has every control.
Not holding: the PC sleeps as usual. Holding: it stays awake.
```

## Store logos and trailer

Logos come from `packaging/store/images/`. Trailer: leave it out of the first submission; why and what to upload later
are in `packaging/store/certification.md`, "The trailer". Its title, when it goes in:

```text
Wakeshot in 38 seconds
```

## Short description

Under "Supplemental fields". Learn: best under 270 characters.

```text
Your PC stays awake while your AI agent works. Then it sleeps as usual, with your own power settings back. Keep awake on demand comes in the same tray menu, so you never need a second tool.
```

## Additional system requirements: Minimum hardware

The listing form of 2026-12-01 has no such field; nothing was entered (the system requirements there are fixed choices
under Properties, left empty). Kept for a form that has it: one item per line, each into its own field. The Store also
shows the Windows version from the package (`MinVersion` 10.0.26100.0).

```text
Windows 11, version 24H2 (build 26100) or later
An x64 or ARM64 processor
The lid features need a laptop
```

Recommended hardware: leave empty.

## Keywords

Up to 7, each up to 40 characters, at most 21 words in all (Learn). Store Policies 10.1.3: relevant, no pricing words,
no other product's name, so no agent names here.

```text
keep awake
prevent sleep
stay awake
lid closed
AI agent
coding agent
keep screen on
```

## Copyright and trademark info

```text
Copyright (c) 2026 Haik Asatryan. Product names are trademarks of their owners; Wakeshot is not affiliated with them.
```

## Additional license terms, Developed by

Leave both blank. Blank license terms mean the Store's Standard Application License Terms; the MIT license covers the
source on GitHub. Published by already shows Haik Asatryan.

## Properties (one set for all languages)

| Field | Value |
|---|---|
| Privacy policy URL | `https://haikasatryan.github.io/wakeshot/privacy.html` |
| Website | `https://haikasatryan.github.io/wakeshot/` |
| Support contact info | `https://github.com/HaikAsatryan/wakeshot/issues` |
| Category | Utilities + tools, no subcategory |
| Personal information question | Yes: only this answer shows the privacy policy URL field, and Store Policies 10.5.1 ask Win32 products for one |
| Automatic backups to OneDrive (product declarations, on by default) | Off: the privacy page says the files stay on the PC |
| Secondary category | Developer tools (optional: it is where people look for tools that work beside builds and coding agents) |

## Lengths

Keywords: 7 of 7, 15 words of 21.

| Field | Limit | Length |
|---|---|---|
| Product name | picked from the reserved name | 8 |
| Description | 10000 | 3321 |
| What's new in this version | 1500 | 135 |
| Product feature 1 | 200 | 111 |
| Product feature 2 | 200 | 83 |
| Product feature 3 | 200 | 78 |
| Product feature 4 | 200 | 84 |
| Product feature 5 | 200 | 54 |
| Product feature 6 | 200 | 99 |
| Product feature 7 | 200 | 66 |
| Product feature 8 | 200 | 82 |
| Product feature 9 | 200 | 81 |
| Product feature 10 | 200 | 41 |
| Product feature 11 | 200 | 49 |
| Product feature 12 | 200 | 75 |
| Product feature 13 | 200 | 87 |
| Product feature 14 | 200 | 50 |
| Product feature 15 | 200 | 41 |
| Product feature 16 | 200 | 26 |
| Screenshot caption 1 | 200 | 75 |
| Screenshot caption 2 | 200 | 80 |
| Screenshot caption 3 | 200 | 61 |
| Screenshot caption 4 | 200 | 97 |
| Screenshot caption 5 | 200 | 61 |
| Trailer title | 255 | 22 |
| Short description | 1000 | 189 |
| Minimum hardware item 1 | 200 | 47 |
| Minimum hardware item 2 | 200 | 25 |
| Minimum hardware item 3 | 200 | 30 |
| Keyword 1 | 40 | 10 |
| Keyword 2 | 40 | 13 |
| Keyword 3 | 40 | 10 |
| Keyword 4 | 40 | 10 |
| Keyword 5 | 40 | 8 |
| Keyword 6 | 40 | 12 |
| Keyword 7 | 40 | 14 |
| Copyright and trademark info | 200 | 117 |

Short description: Learn shows the first 270 characters in some views.
