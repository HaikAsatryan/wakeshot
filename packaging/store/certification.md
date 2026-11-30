# Store certification: justification and notes for testers

What Haik pastes in Partner Center for the first submission, and what to do about the trailer. Copy what is inside each
box, without the box. Field labels as seen in Partner Center on 2026-12-01.

## Why the package needs `runFullTrust`

Partner Center asks for it because `runFullTrust` is a restricted capability, and it is the only capability the package
declares (`packaging/msix/`). The box is under **Submission options** > **Restricted capabilities** ("Why do you need the
runFullTrust capability, and how will it be used in your product?"), shows once a package is uploaded and takes at most
500 characters, so the short text goes there (counted 487) and the long one goes under the notes for testers below.

```text
Wakeshot is a Win32 tray app that keeps the PC awake while work runs. It needs full trust for documented Win32 APIs: PowerSetRequest; PowerWriteACValueIndex and PowerWriteDCValueIndex for the user's own power plan (lid action, sleep and screen timeouts), saved first and always put back; LockWorkStation; SetSuspendState. It reads AI coding tools' status files in the user's profile, read only. No admin rights, no service or driver, no network calls. Full text: notes for certification.
```

The long text:

```text
Wakeshot is a Win32 desktop app that lives in the notification area (tray). It needs full trust because its job is done with documented Win32 APIs that a sandboxed app cannot use:

- It reads and writes the signed-in user's own active power plan values with PowerReadACValueIndex, PowerReadDCValueIndex, PowerWriteACValueIndex, PowerWriteDCValueIndex and PowerSetActiveScheme: the lid close action and sleep on battery while something needs the PC, and after work that ended with the lid closed, the screen and sleep timeouts. It saves the user's own values first and always puts them back.
- It holds a system power request with PowerCreateRequest and PowerSetRequest while work runs.
- It reads, read only, the status files that AI coding tools keep in the user's profile folder (Claude Code, Codex CLI, Copilot CLI and OpenCode, such as %USERPROFILE%\.claude), to see when an agent is at work.
- It locks the PC (LockWorkStation) when the lid closes during work, and can hibernate a closed laptop that did not go to sleep after the work ended (SetSuspendState).
- It shows a tray icon, a menu, notices and sounds.

It changes power settings only while something keeps the PC awake, never needs admin rights, installs no service or driver, and makes no network calls.
```

## Notes for certification

Under **Supplemental info** > **Additional Testing Information** > **Notes for certification** (6000 characters). The
first submission appended the long `runFullTrust` text to it, under "Why the package needs runFullTrust".

```text
No account, no sign-in and no network are needed. Nothing else needs to be installed to test it.

How to see it work:
1. Open Wakeshot from Start. It has no window: it adds an icon to the notification area. The icon may be in the taskbar's overflow (the ^ arrow); the first notice says how to keep it in view.
2. Click or right-click the icon to open the menu. The top row says "Not holding, the PC sleeps as usual".
3. Choose Keep awake > 30 minutes. The icon's light fills in, and the top row names what holds the PC awake.
4. While it holds, the lid close action is Do nothing (plugged in and on battery) and sleep on battery is Never. See Control Panel > Hardware and Sound > Power Options > Choose what closing the lid does, or run: powercfg /qh SCHEME_CURRENT SUB_BUTTONS LIDACTION and powercfg /qh SCHEME_CURRENT SUB_SLEEP STANDBYIDLE (in "Current AC Power Setting Index" and "Current DC Power Setting Index", Do nothing and Never are both 0). The lid setting can be hidden: powercfg /q may leave it out, while /qh shows it.
5. Choose Keep awake > Off, or Quit from the menu. The lid action and sleep on battery go back to their earlier values at once.
6. Removing the app while Keep awake is on also puts them back.

While settings are changed, a second small Wakeshot process (a guard) runs. If the app crashes or is ended, it puts the settings back, then exits.

What it changes, and the user's consent (Store Policies 10.2.8): Wakeshot changes only the signed-in user's active power plan, only while something keeps the PC awake (an AI coding agent at work, a command started with wakeshot run, a hold file, or Keep awake from the menu), through the documented Power Management APIs, and always puts the user's own values back. The user turns this on by installing a keep-awake app. Automatic in the menu, on by default, can be turned off; then only Keep awake, which the user picks each time, changes anything. A change the user makes to one of these settings during a hold wins at once, and Restore my power settings in the menu puts everything back.

Other notes: the AI agent part needs Claude Code, Codex CLI, Copilot CLI or OpenCode, which a test PC may not have; Keep awake shows the same behavior with nothing else installed. After its first start, Wakeshot starts at each sign-in through a startup task, which the user can turn off in Settings > Apps > Startup. The interface is in English. It needs Windows 11, version 24H2 or later.
```

## The trailer

Partner Center's MSIX listing takes trailers (Learn, "App screenshots, images, and trailers for MSIX app", read
2026-11-21): an MP4 or MOV file at 1920 x 1080, a 1920 x 1080 PNG thumbnail and a title of up to 255 characters;
"60 seconds or less and less than 2 GB recommended". They show at the top of the listing only "as long as you include a
16:9 Super hero art image" (1920 x 1080 or 3840 x 2160 PNG, no text, and Learn asks to avoid showing the app's UI).

Our files fit: `media/out/wakeshot-promo.mp4` (H.264 and AAC, 1920 x 1080, 30 fps, 38 s, under 10 MB, as
`npm run check-video` in `media/` checks) and its thumbnail `media/out/wakeshot-promo-poster.png` (1920 x 1080). The
video shows agent names only, no owners' logos, with a trademark line (`docs/research/promo-video.md`, "Agent logos").

Pick: **leave the trailer out of the first submission, and add it later with a Store cut of the end card.** The end
card's install line is `github.com/HaikAsatryan/wakeshot` (`media/src/copy.ts`, `install`). No Store policy forbids a
web address in a trailer: 10.1 asks that metadata, trailers included, "accurately and clearly reflect the source,
functionality, and features", and 10.1.5 limits only acquisition of other products from inside the app. But on the
Store's own page that line reads as another place to download it, Learn asks for no URLs in the description, and a
failed certification costs up to three business days more. The viewer is already on the Store page, so the Store cut
simply drops the install line (an empty `install` for a Store render, or a second end card); the rest stays. The
trailer also needs the 16:9 Super hero art to show at the top, which is not made yet.

Change it when: a Store cut of the video and a Super hero art image exist (then upload both in a listing update, with
the title from the listing files), or Microsoft confirms the repo address is fine in a trailer.
