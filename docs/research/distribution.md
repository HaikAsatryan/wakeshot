# Distribution facts: installer, updates, winget, signing, CI, scoop, MSIX, the Store

Sections 1 to 5 checked 2026-11-03, sections 6 and 7 on 2026-11-21. Each fact has a source and a mark:

- **verified**: seen in source code, official docs, a real manifest, or tested on the test laptop. Sections 6 and 7
  say which: "seen in test" or "read in <URL>".
- **reported**: from a third party (issue, blog). Not checked by us.
- **not verified**: a guess or unclear. Says what would settle it.

## 1. Velopack with a Rust app

Current release: Velopack 1.2.161 (GitHub release 2026-09-29), MIT, crate `velopack` 1.2.161. Verified: GitHub API
and docs.rs.

### SDK use in Rust

- `VelopackApp::build().run()` must be the first thing in `main`. It may exit or restart the process. Verified:
  docs.velopack.io/getting-started/rust and `src/lib-rust/src/app.rs`.
- Hook callbacks on `VelopackApp`, all `FnOnce(Version)`, all `#[cfg(target_os = "windows")]`. Verified in
  `app.rs` (develop branch, 2026-11-03):
  - `on_after_install_fast_callback` (arg `--veloapp-install`)
  - `on_before_update_fast_callback` (arg `--veloapp-obsolete`, runs on the old version)
  - `on_after_update_fast_callback` (arg `--veloapp-updated`, runs on the new version)
  - `on_before_uninstall_fast_callback` (arg `--veloapp-uninstall`)
  - `on_first_run`, `on_restarted` (env vars `VELOPACK_FIRSTRUN`, `VELOPACK_RESTART`; the app keeps running)
- After a fast callback returns, `run()` calls `std::process::exit(0)`, unless env `VELOPACK_DEBUG` is set. The hook
  arg must be the first arg and a version must follow it. Verified in `app.rs`.
- docs.rs shows the Linux build, so the four fast callbacks do not appear there. Verified (docs.rs page lacks them,
  source has them).
- Hook time limits. Docs (docs.velopack.io/integrating/hooks): install 30 s, uninstall 30 s, obsolete and updated
  15 s; a hook that does not exit in time is killed; hooks cannot cancel the operation and must not show UI. The
  Rust doc comments say the same. The updater source passes 30 s for install, 15 s for update hooks and **60 s** for
  uninstall (`src/bins/src/commands/uninstall.rs`). Plan for the doc value, 30 s. Verified in docs and source.

### What Update.exe and Setup.exe do (source read, `src/bins/src/commands/`)

- **Uninstall** (`uninstall.rs`): first `force_stop_package` kills every process whose exe is inside the install
  folder (TerminateProcess, no clean shutdown), then runs the uninstall hook, removes shortcuts and the folder, the
  temp folder `%TEMP%\velopack_{packId}`, and the uninstall registry key. A failed hook does not stop the uninstall.
  Verified.
- **Update apply** (`apply_windows_impl.rs`): runs `--veloapp-obsolete` on the old version (15 s), then
  `force_stop_package` on the install folder, swaps the files, then runs `--veloapp-updated` on the new version
  (15 s). Verified.
- **Install** (`install.rs`): if the folder already has files, it asks to overwrite (yes when silent), kills the
  running app with `force_stop_package`, renames the old folder for rollback, installs, runs `--veloapp-install`
  (30 s; on failure only a warning dialog), writes the uninstall registry key, and starts the app **only when not
  silent**. Verified.
- **After every hook** (`run_hook` in `src/bins/src/windows/util.rs`), Velopack calls `force_stop_package` again
  "in case the hook left running processes". So a hook cannot start the tray app or a helper from the install
  folder: it gets killed. Verified in source; not tested.
- **PATH**: no Velopack feature that adds the app folder to PATH was found in the docs, `vpk pack -H` or a web
  search. Not verified that none exists.
- **Uninstall registry key**: `HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\{packId}` with
  `DisplayName` (pack title), `DisplayVersion`, `Publisher` (pack authors), `InstallLocation`,
  `UninstallString` = `"...\Update.exe" --uninstall`, `QuietUninstallString` = `"...\Update.exe" --uninstall
  --silent`, `NoModify`, `NoRepair`. Rewritten on each update, so `DisplayVersion` follows self-updates. Verified in
  `src/bins/src/windows/registry.rs`.

### Install path, scope, silent flag

- Setup.exe installs per user to `%LocalAppData%\{packId}`, no admin. Shortcuts default to Desktop and Start Menu
  root (`--shortcuts`). Verified: docs.velopack.io/packaging/installer.
- `--instLocation` (`PerUser`, `PerMachine`, `Either`, default `Either`) applies to the optional MSI (`--msi`), not
  to Setup.exe. Verified in the same doc.
- Setup.exe flags (1.2.161): `-s, --silent`, `-v, --verbose`, `-l, --log <FILE>`, `-t, --installto <DIR>`; args for
  the app go after `--`. Verified: docs.velopack.io/reference/cli/content/setup-windows.
- Update.exe commands: `apply`, `start`, `patch`, `uninstall`, global `-s, --silent`. Verified:
  docs.velopack.io/reference/cli/content/update-windows.

### Updates from GitHub Releases

- `velopack::sources::GithubSource::new(repo_url: &str, access_token: Option<String>, prerelease: bool)`. Verified
  on docs.rs 1.2.161.
- It reads `https://api.github.com/repos/{owner}/{repo}/releases?per_page=10&page=1`, picks the newest by
  `published_at`, drops pre-releases unless asked, and downloads assets by `browser_download_url`. Doc comment:
  "Without [a token], rate limited to 60 req/hr per IP." Verified in `src/lib-rust/src/sources/github.rs`.
- Publish with `vpk upload github --repoUrl ... --token ... [--publish] [--pre] [--tag ...]`. Verified: `vpk upload
  github -h` on the test laptop.
- The default channel on Windows is `win` (`--channel`). Verified: `vpk pack -H`.

### vpk on the installed .NET 10 SDK

- Verified on the test laptop: the only SDK is 10.0.403 (runtime 10.0.14). `dotnet tool install -g vpk` installed
  `vpk` 1.2.161 and `vpk --help` runs. The tool package ships `net8.0`, `net9.0` and `net10.0` builds, so it runs
  natively on .NET 10 with no roll-forward. The Rust guide still says ".NET Core SDK 8"; that is a minimum, not a
  limit.
- Side effect seen: the first `dotnet` command on the test laptop printed "Installed an ASP.NET Core HTTPS development
  certificate" (the .NET first-run step, in the user store, not trusted). Harmless.

### Signing hooks in vpk

`vpk pack` has `--signParams` (signtool args), `--signTemplate` (custom command, `{{file}}` substituted),
`--signExclude`, `--signParallel`, `--azureTrustedSignFile`. Verified: `vpk pack -H` on the test laptop.

### Trial on the test laptop (2026-11-03, all verified)

A throwaway Rust crate (`velopack = "=1.2.161"`, Rust 1.99.1) that logs every hook to a file outside the install
folder. Packed with `vpk pack -u WakeshotTrial -v 0.1.0 -r win-x64 -p <dir> -e vtrial.exe --packTitle "Wakeshot
Trial" --packAuthors "Trial Author" --channel win-x64 --shortcuts None`. No power settings touched; everything
removed at the end (folder, registry key, temp folder all gone).

- **Sizes.** The release exe grew from about 130 KB (plain hello-world) to 1.49 MB with the
  `velopack` crate. The package also carries Velopack's `Update.exe` (5.2 MB) and a root launcher stub (467 KB).
  Full `.nupkg` 3.2 MB, `Setup.exe` **10.7 MB**, portable zip 3.2 MB. A 0.1.0 to 0.2.0 delta with one changed file
  was 2.2 KB. `vpk pack` took 1 to 6 s.
- Without `-r win-x64`, `vpk` warns "No architecture specified with --runtime, defaulting to x86". Always pass `-r`.
- **Silent install** (`Setup.exe --silent`): exit 0 in 3 s, no admin prompt, no window. Layout:
  `%LocalAppData%\WakeshotTrial\Update.exe`, `Wakeshot Trial.exe` (stub named after the pack title),
  `current\vtrial.exe`, `current\sq.version`, `packages\WakeshotTrial-0.1.0-full.nupkg`. Registry key written as in
  the source. Only `--veloapp-install 0.1.0` ran; **the app was not started** and `on_first_run` did not fire.
- **Update** from a local folder with `FileSource` and `apply_updates_and_restart`: hooks ran in this order:
  `--veloapp-obsolete 0.1.0` (old exe), `--veloapp-updated 0.2.0` (new exe), then a normal start with
  `on_restarted(0.2.0)`. ARP `DisplayVersion` became 0.2.0. `GithubSource` was not tested (no repo yet); it shares
  the same update code, only the feed differs.
- **Setup.exe over an existing install while the app runs** (what `winget upgrade` with `UpgradeBehavior: install`
  does): the running app was killed (exit code 1), **no uninstall or obsolete hook ran**, the old folder was renamed
  and then deleted, and a test file placed in the install folder was gone. Only the new version's install hook ran.
- **Silent uninstall while the app runs** (`Update.exe --uninstall --silent`, the `QuietUninstallString`): exit 0 in
  0.6 s, no dialog. Log: "Killing process ... vtrial.exe", then the `--veloapp-uninstall 0.2.0` hook ran (48 ms),
  then the folder, `%TEMP%\velopack_WakeshotTrial` and the registry key were removed.
- **Run with no arguments** (what winget validation does): `Update.exe` exited **1**, the root stub exited 0, the app
  exited 0. Two Velopack packages are merged in winget-pkgs anyway, so the `Update.exe` exit code did not block them;
  whether it needed an administrator to clear: unknown.

### x64 and ARM64

- Give each architecture its own channel (`win-x64`, `win-arm64`): "every unique os/rid has its own channel", and the
  default channel is just `win`. With the channel left unset at runtime, the app looks only at the channel it was
  built for. Verified: docs.velopack.io/packaging/channels.
- Setup.exe refuses to install on an unsupported CPU architecture (`CpuArchUnsupported`). Verified in `install.rs`.

## 2. winget

### Manifest for a Velopack Setup.exe

Two real Velopack apps in `microsoft/winget-pkgs` use the same shape. Verified by reading the merged manifests
(`Flowersauce.FSClicker` 1.4.0, `ptmrio.phrasevault` 4.0.0):

```yaml
InstallerType: exe
Scope: user
InstallModes: [silent, silentWithProgress]
InstallerSwitches:
  Silent: --silent
  SilentWithProgress: --silent
UpgradeBehavior: install
ProductCode: <packId>          # the HKCU Uninstall subkey name Velopack writes
AppsAndFeaturesEntries:
- DisplayName: <packTitle>
  Publisher: <packAuthors>
  ProductCode: <packId>
Installers:
- Architecture: x64
  InstallerUrl: https://github.com/<owner>/<repo>/releases/download/v<ver>/<file>-Setup.exe
  InstallerSha256: <hash>
```

- Velopack is not one of the installer types winget knows (`nullsoft`, `inno`, `burn`, `wix`, `msi`, `msix`), so the
  type is `exe` and the silent switch must be given. Verified: `doc/Validation.md` in winget-pkgs.
- ARM64: add a second `Installers` entry with `Architecture: arm64` and the ARM64 Setup.exe. Verified as a schema
  feature (manifests use `Architecture`); no Velopack ARM64 manifest was checked.
- Velopack keeps the ARP `DisplayVersion` current after self-updates (see section 1), so `winget list` and
  `winget upgrade` see the right version. Verified in Velopack source; not tested with winget.

### Rules and checks

- **Unsigned is allowed.** The repository policies (Microsoft Learn, updated 2026-08-30) have no signing rule.
  `Flowersauce.FSClicker` 1.4.0 is merged and its Setup.exe is unsigned: downloaded on the test laptop, SHA256 matched
  the manifest, `Get-AuthenticodeSignature` returned `NotSigned`. Verified.
- Validation runs the installer silently as a standard (non-elevated) user, then scans with Defender and several AV
  engines, checks PUA, checks URL SmartScreen reputation, and looks for the installed executable. Verified:
  `doc/Validation.md`.
- **The pipeline runs installed executables without arguments** and flags a non-zero exit code
  (`Validation-Executable-Error`, needs an administrator to clear). Verified: `doc/ValidationFailureGuide.md` and a
  moderator comment in winget-pkgs issue #323262 ("the validation pipelines ... run applications without
  arguments"). How long it waits for a GUI app that does not exit: unknown. What settles it: our first PR.
- `InstallerUrl` must be the ISV's own release location (policy 1.1.4). GitHub Releases qualifies. Verified.
- Known bug: WinGet 1.29.360 broke Velopack installs (sharing violation on the temp folder); fixed in 1.29.380
  (2026-09-18). Verified: winget-cli issue #6527.
- Tools that open the version-bump PR from CI: Komac (v2.17.1, 2026-10-15, active), `wingetcreate` (v1.12.13.0),
  `vedantmgoyal9/winget-releaser` (last release v2 in 2025-01). Verified: GitHub API. Wakeshot's `release.yml` uses
  `wingetcreate`.
- Whether a winget install avoids the SmartScreen prompt for an unsigned installer: reported yes by one project
  (PaperRoute-Tracker #216), not verified. What settles it: install our package by winget on a clean Windows Sandbox.

## 3. SignPath Foundation

### Requirements (signpath.org/terms, verified 2026-11-03)

- OSI license, no commercial dual license, no proprietary parts, no malware or PUP, actively maintained.
- "The project must already be released in the form that should be signed." So an unsigned release comes first.
- Functionality described on the download page.
- MFA for every team member on SignPath and on GitHub.
- Roles: authors, reviewers, approvers. "Every release needs manual approval for signing." A one-person project holds
  all roles (PaperRoute-Tracker does this, reported).
- Binaries built from source in a verifiable, automated build. For OSS, SignPath checks that every job before the
  signing request ran on GitHub-hosted runners. Verified: docs.signpath.io/trusted-build-systems/github.
- A "Code signing policy" on the home and download pages, with the line "Free code signing provided by SignPath.io,
  certificate by SignPath Foundation", the team roles, and a privacy statement.
- Upstream binaries may ship unsigned; SignPath "reserve[s] the right to require that signed packages only include
  signed program and library files in the future."
- **Reputation**: "For executable programs, we require a certain verifiable reputation" and "We cannot sign binaries
  based on source code that nobody knows."

### Publisher name

"The code signing certificate is issued to SignPath Foundation" and "SignPath Foundation is the publisher of the OSS
project." So Windows shows **SignPath Foundation**, not the author's name. Verified: signpath.org/terms.

### Application and wait

- Form (as described by an applicant, reported): repository URL, license, download URL, description. Follow-up by
  email. After approval: create the SignPath project, link the GitHub trusted build system, define the signing policy.
- **New projects get declined.** Reported cases from 2026:
  - PaperRoute-Tracker: applied 2026-10-30, declined 2026-10-31. SignPath asked for community adoption (stars,
    forks, contributors), independent articles, institutional backing, sustained activity; offered a paid plan.
  - wslkit/skrog (issue 2026-09-16): declined, program "is for projects with an established user base".
  - DiffViewer: applied 2026-05-30, issue still open on 2026-11-03.
  - Approvals reported to take from a few days to about two months.
- Conclusion: Wakeshot will very likely be declined at launch. Plan to ship unsigned and apply once it has real users.
  What settles it: apply after v1 with stars and downloads to show.

### GitHub Actions setup (docs.signpath.io, verified)

1. Upload the unsigned files with `actions/upload-artifact` (v4 or later; it makes a zip).
2. `signpath/github-action-submit-signing-request@v3` with `api-token` (secret), `organization-id`, `project-slug`,
   `signing-policy-slug`, `github-artifact-id`, `wait-for-completion: true`, `output-artifact-directory`.
3. The artifact configuration says what to sign inside the zip (`<zip-file>` with PE files; several files in one
   request are supported as a container). Exact syntax for our files: not verified.
4. A release-approval step in SignPath (manual approval per release, from the terms).

### Velopack plus SignPath: order of signing

Not verified; no public end-to-end example found. What we know:

- Velopack records each package hash in its release feed, so the `.nupkg` cannot be changed after `vpk pack`.
- So sign `wakeshot.exe` (and the CLI exe) **before** `vpk pack`, then sign `Setup.exe` **after** it. That is two
  SignPath requests per release, each needing approval. `vpk` itself signs Setup.exe last when given
  `--signTemplate`, which suggests signing Setup.exe after packing is safe. Not tested.
- Velopack's own `Update.exe` would stay unsigned unless SignPath allows signing an upstream binary with the
  Foundation certificate. Unknown. What settles it: ask SignPath during onboarding.

## 4. GitHub Actions runners (public repo)

Verified: docs.github.com (runners reference, limits, Actions billing), read 2026-11-03.

- "Use of the standard GitHub-hosted runners is free and unlimited on public repositories."
- Windows x64: `windows-latest`, `windows-2025`, `windows-2025-vs2026`, `windows-2022`. 4 CPU, 16 GB RAM, 14 GB SSD.
- Windows ARM64: `windows-11-arm`, `windows-11-vs2026-arm`. Same size. Not marked as preview on the page.
- Larger runners are billed even for public repos. Not needed.
- Limits: 6 h per job, 35 days per run, 20 concurrent jobs (Free plan), `GITHUB_TOKEN` 1,000 API requests per hour
  per repo.
- Storage: Free plan lists 500 MB artifact storage and 10 GB cache per repo. Whether public repos are exempt: not
  stated, not verified. It does not matter much: release files live in GitHub Releases, and CI artifacts are small and
  short-lived.
- We can cross-compile ARM64 on an x64 runner (a local ARM64 cross-build works) and use `windows-11-arm` only to run
  the ARM64 tests.

## 5. scoop

- Manifest: JSON with `version`, `description`, `homepage`, `license` required, plus `url` and `hash` (or per
  architecture under `architecture.64bit` / `architecture.arm64`), `bin`, `shortcuts`, `persist`, `checkver`,
  `autoupdate`. `installer` / `uninstaller` and `pre_uninstall` scripts exist. Verified: Scoop wiki "App Manifests".
- Scoop prefers portable apps (`persist` "highly preferred") and has a bot (Excavator, about every 4 hours) that
  bumps versions through `checkver` / `autoupdate`; version-bump-only PRs are refused. Verified: ScoopInstaller
  CONTRIBUTING.md.
- **Extras bucket** requires "Reasonably well-known and widely used (e.g. if it's a GitHub project, it should have at
  least 100 stars and/or 50 forks)". Verified: Extras `package-request.yml`. So at launch only our own bucket works.
- **Own bucket**: any public GitHub repo with a `bucket/` folder (ScoopInstaller/BucketTemplate); users run
  `scoop bucket add <name> <url>`. Verified as a pattern (template linked from CONTRIBUTING.md); not tried.
- Velopack apps already in Extras use the **portable zip** (`<packId>-win-Portable.zip`), with a shortcut to the root
  exe and `persist` for data. Example: `bucket/stranslate.json`. Verified.
- Risk for Wakeshot: a Scoop uninstall does not run the Velopack uninstall hook, and a Velopack portable app can
  self-update inside Scoop's folder. Scoop manifests can run a `pre_uninstall` script (for example a `wakeshot
  restore` command). Whether Scoop refuses to uninstall while the app runs: not verified.

## 6. MSIX test package (2026-11-21)

Two live tests on the test laptop, 2026-11-21: removal and update of a running packaged app (00:14 to 00:40 local),
then power writes from it (00:54). Everything in this section was seen in test, in the logs of the app, the watcher
and the deploy script, unless it is marked otherwise. Times inside one test come from one clock
(`GetSystemTimePreciseAsFileTime`). The short version is in `docs/research.md`, "MSIX: removal and update while the
app runs (2026-11-21)".

### Machine and tools

- Windows 11 Pro 26H2, build 26300.9974.
- Windows SDK 10.0.26100.0, x64 tools in `C:\Program Files (x86)\Windows Kits\10\bin\10.0.26100.0\x64\`:
  `makeappx.exe` 10.0.26100.9457 and `signtool.exe` 4.00 (WinBuild.160101.0800). `makepri.exe` is there too; no
  `resources.pri` was needed and makeappx gave no warning about it.
- The test app is Rust with `windows` 0.62.2, built with the repo's `.cargo/config.toml` (static CRT), so the package
  needs no VC runtime.

### The test app

One GUI-subsystem exe, `msixtest.exe`, takes its role from the first argument. What it does, so it can be rebuilt:

- **Main (no argument), shaped like the tray.** One thread with three hidden top-level windows, each its own class:
  `loop` (no extended style), `tray` and `menu` (both `WS_EX_TOOLWINDOW`), all `WS_OVERLAPPED` at size 0. A notify
  icon on `tray` and a 250 ms timer on `loop`. If the config asks, it first calls
  `RegisterApplicationRestart(L"--restarted", 0)`. Then it starts two windowless children with `CREATE_NO_WINDOW`: one
  with `PROC_THREAD_ATTRIBUTE_PARENT_PROCESS` set to Explorer (the process of `GetShellWindow`, opened with
  `PROCESS_CREATE_PROCESS`), like the guard, and a plain one. It exits with 119 after `WM_QUIT`.
- **Window procedure.** Logs every message with its name, window, wParam and lParam, and decodes the end-session
  lParam (`ENDSESSION_CLOSEAPP` 0x1, `ENDSESSION_CRITICAL`, `ENDSESSION_LOGOFF`). `WM_QUERYENDSESSION`: run a stand-in
  restore (a 50 ms sleep, once per process), then answer TRUE or FALSE as configured. `WM_ENDSESSION` with TRUE: the
  restore, and quit if configured. `WM_CLOSE` on `tray` or `menu` is posted on to `loop`; on `loop` it restores and
  quits (removes the icon, destroys the windows, `PostQuitMessage`), as the tray's Quit does. The first shutdown-type
  message can sleep a set time first, to measure how long Windows waits.
- **Children** (`--child <kind> --parent <pid>`). They wait on the parent's process handle; when it ends, they log its
  exit code, run the stand-in restore and exit with 102. A 20 minute cap ends a leftover (exit 101). With `child_stay`
  they skip the wait and only keep the heartbeat, to see whether Windows ends them; in the power test build,
  `child_stay` logged the parent's exit and stayed alive.
- **Every process** logs at start its parent pid (Toolhelp snapshot), integrity level (token label),
  `GetCurrentPackageFullName`, `IsProcessInJob`, exe path and arguments, then a heartbeat line every 100 ms from its
  own thread. The heartbeat shows when a process stops running before it is ended.
- **Watcher** (`--watch`, started unpackaged by the runner). Every 20 ms it reads the pid files the others write,
  opens each process with `SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION`, and logs the exit code and the kernel
  exit time (`GetProcessTimes`) when it ends. A stop file ends it.
- **Remover** (`--remove <PackageFullName>`, unpackaged). `PackageManager::new()?.RemovePackageAsync(&HSTRING)`
  (`windows` feature `Management_Deployment`), polls `Status()`, logs `ErrorCode`, then `GetResults()` for `ErrorText`
  and `ExtendedErrorCode`. It worked from an unpackaged Medium process.
- **Probes by command file.** The `loop` timer reads a command file, runs each line, deletes the file and writes a
  done file. `runonce` writes and reads back a value under HKCU `...\CurrentVersion\RunOnce`; `localappdata` writes a
  new file under `%LOCALAPPDATA%\WakeshotMsixTest\` and logs its `GetFinalPathNameByHandleW`; `realfile` writes a file
  in the test folder; `schtask` runs `schtasks /Create /SC ONLOGON`, then `/Change /DISABLE` and `/Query`;
  `schtask-once` does the same with `/SC ONCE /ST 23:59`. The power test build added `power <plan guid> <value>`
  (writes the lid action, 0 to 3, on DC and AC with `PowerWriteDCValueIndex` and `PowerWriteACValueIndex`, and reads
  both before and after) and `powerread <plan guid>`, and the Explorer-parented child polled its own command file.
  The power probe refuses the built-in plans (Balanced `381b4222-...` and three others) and the active plan
  (`PowerGetActiveScheme`). Lid action: subgroup `4f971e89-eebd-4455-a8de-9e59040e7347`, setting
  `5ca83367-6e45-459f-a27b-476b1d01c936`.
- **Files.** Logs, pid files, the config, the command files and the probe file live in
  `%USERPROFILE%\wakeshot-msix-test\`, outside AppData on purpose: a packaged app's new files under AppData go to a
  private copy that removal deletes.
- **Config**, a `key=value` file read at start: `delay_ms` (the sleep on the first shutdown-type message),
  `query_answer`, `exit_on_endsession`, `children`, `child_stay`, `ignore_close` (`WM_CLOSE` does nothing) and
  `register_restart`; the power test build added `plain_child=0` to skip the plain child.

### How a test ran

- An elevated PowerShell runner cleared the logs, wrote the config, started the watcher, launched the app as a user
  would (`explorer.exe shell:AppsFolder\<family>!App`), waited for the three pid files, sent probe commands if any,
  then started the removal or update and waited until the watcher had seen every process end.
- Medium removals and updates ran as a `.cmd` started through `explorer.exe`, which calls Windows PowerShell 5.1 with
  `Remove-AppxPackage` or `Add-AppxPackage` and logs the time just before the call, the integrity level
  (`whoami /groups`) and the result or HRESULT. The elevated removal ran the same script directly.
- Tests: Remove-AppxPackage at Medium and elevated; `RemovePackageAsync` at Medium; Settings > Apps > Installed apps >
  Uninstall, driven by UI Automation ("Quirks and errors"); Add-AppxPackage of 1.0.1.0 at Medium, plain, with
  `-ForceApplicationShutdown` and with `-DeferRegistrationWhenPackagesAreInUse`. Variants: a handler sleep of 0, 0.5,
  5, 30 and 45 s, FALSE to `WM_QUERYENDSESSION`, `WM_CLOSE` ignored, children that stay, `RegisterApplicationRestart`.

### What removal does to a running packaged full-trust app

- Remove-AppxPackage (Medium or elevated), `RemovePackageAsync` (Medium) and Uninstall in Settings behave the same.
- The first `WM_QUERYENDSESSION` came 0.03 s after the `RemovePackageAsync` call and 0.10 to 0.29 s after the log
  line just before Remove-AppxPackage (raw logs read again 2026-11-21). lParam `ENDSESSION_CLOSEAPP` (0x1), sent to
  every top-level window; order seen: menu, tray, loop. Then, per window in the same order: `WM_ENDSESSION` (wParam
  TRUE, lParam `ENDSESSION_CLOSEAPP`), then `WM_CLOSE`. If the app quits on the first `WM_CLOSE`, the rest is not
  sent.
- Answering FALSE to `WM_QUERYENDSESSION` changes nothing: `WM_ENDSESSION` still comes with wParam TRUE, then
  `WM_CLOSE`, and removal goes on.
- The app has about 30 s from the first `WM_QUERYENDSESSION`. At about 30 s every package process still running stops
  (its heartbeat stops; frozen, cause not verified), and at about 33 to 34 s it is ended with exit code 1. A handler
  that sleeps 5 s is waited for; one that sleeps 45 s is cut off. A 30 s handler finished just in time: the app quit
  cleanly 30.06 s after the first message, while the plain child, frozen by then, was ended at 33.2 s (raw logs read
  again 2026-11-21).
- Windowless processes get no message at all; they are ended at the same 30 + 3 s mark.
- A child started with Explorer as parent still has the package identity (`GetCurrentPackageFullName` returns the
  package), but removal does not end it. It keeps running from the removed package, and removal still reports success.
  It saw the tray end (clean exit 119, or killed with 1), ran its stand-in restore and kept writing to a real file
  outside AppData after the removal. Its power writes after removal work too ("Power writes from a packaged app"
  below). How Windows picks the processes to end (job or process tree) is not verified; Explorer itself is in a job on
  this machine, so `IsProcessInJob` does not tell the two children apart.
- While that child runs, removal moves the in-use exe to
  `C:\Program Files\WindowsApps\Deleted\<PackageFullName><GUID>\` (owner SYSTEM) instead of deleting it; the install
  folder is gone. It was still there after the child ended. Other packages' entries there were days old, so Windows
  clears that folder later; when is not verified.
- Removal returns success once the processes it ends are gone: about 0.5 s after a clean exit, about 34 s if it had
  to kill. No `ERROR_PACKAGES_IN_USE` was seen.
- Not read: the MSIX team post "Remove is not uninstall" (devblogs.microsoft.com/insidemsix, 2026-08-04), said to
  describe the same ask-then-terminate order.

### What an update does to a running app

- `Add-AppxPackage -Path <newer>.msix` with no flags while the app runs fails after about 5 s with 0x80073D02
  ("Unable to install because the following apps need to be closed"). The app gets no message.
- With `-ForceApplicationShutdown`: the same sequence as removal (`WM_QUERYENDSESSION` with `ENDSESSION_CLOSEAPP` to
  all windows, `WM_ENDSESSION`, `WM_CLOSE`), the same 30 + 3 s kill of what is left, and the Explorer-parented child
  survives on the old version. Without `RegisterApplicationRestart` (Wakeshot today) the app is not started again.
- With `RegisterApplicationRestart(L"--restarted", 0)` called at start, and the app running 65 s first: after the
  forced update the new version started 0.47 s after the old one exited, parent `sihost.exe`, arguments `--restarted`.
  The 65 s is on purpose: "the system will only restart the application if it has been running for a minimum of 60
  seconds", and for an app being updated "the last opportunity to call this function is while processing the
  WM_QUERYENDSESSION message" (read in
  https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-registerapplicationrestart, updated
  2025-07-01, 2026-11-21).
- With `-DeferRegistrationWhenPackagesAreInUse`: returns OK in 0.3 s, the app gets no message and keeps running on
  the old version. After the app quit, the new version was still not registered 37 s later (`Get-AppxPackage
  -AllUsers` listed both). The next launch from Start ran the new version.
- Which of these the Store uses: not verified (section 7, "Store updates of a running app").

### What a packaged app's writes do

Default manifest: no `desktop6:RegistryWriteVirtualization` or `desktop6:FileSystemWriteVirtualization`.

| Write from inside the packaged app | Seen from outside while installed | After removal |
| --- | --- | --- |
| HKCU `...\CurrentVersion\RunOnce` value | No: it goes to the package's private hive (`%LOCALAPPDATA%\Packages\<family>\SystemAppData\Helium\User.dat`) | Gone with that folder |
| New file under `%LOCALAPPDATA%\WakeshotMsixTest\` | No: redirected to `%LOCALAPPDATA%\Packages\<family>\LocalCache\Local\WakeshotMsixTest\` (`GetFinalPathNameByHandleW` inside shows the LocalCache path) | Gone |
| File under `%USERPROFILE%\wakeshot-msix-test\` (profile, not AppData) | Yes, real path | Stays |
| Scheduled task, `/SC ONLOGON` | Create fails: Access is denied. The same command from an unpackaged Medium process fails the same way, so it is not packaging | n/a |
| Scheduled task, `/SC ONCE /ST 23:59`, then `/DISABLE` | Yes, a real task, author and run-as the user | Stays |
| Lid action on a power plan copy (`PowerWrite*ValueIndex`) | Yes: an unpackaged `powercfg /qh` reads the new value | Stays (next part) |

So for Wakeshot in MSIX, the RunOnce restore entry and new state files under `%LOCALAPPDATA%\HaikAsatryan.Wakeshot`
would land in the private copies and vanish at removal, unless the manifest turns write virtualization off, which
needs a capability meant for games (section 7, "Capabilities").

### Power writes from a packaged app (00:54)

Two questions: can a packaged full-trust app at Medium write power settings, and can the Explorer-parented child still
write them after the package is removed? Both yes, on a throwaway copy of Balanced that was never made active.

Setup:

- No other keep-awake app ran (process list, and `powercfg /requests` showed no SYSTEM request). The installed
  Wakeshot was holding (lid action 0 on AC and DC); a plain `taskkill /PID` on the tray quit it, and tray and guard
  were gone in under 20 s.
- Real values after the quit (`powercfg /qh`): active plan Balanced `381b4222-...`, lid action 1 and 1, sleep after
  2700 s on AC and 18000 s on battery.
- The lid action is a hidden setting on this laptop: `powercfg /q` prints nothing for it, `powercfg /qh` does.
- `powercfg /duplicatescheme` from the elevated shell made the copy. Its security descriptor is the same as
  Balanced's (and as `ActionCreate` and `ActionDefault`):
  `O:BAG:SYD:P(A;CI;KRKW;;;BU)(A;CI;KA;;;BA)(A;CI;KA;;;SY)(A;CI;KA;;;CO)(A;CI;KR;;;AC)(A;CI;KR;;;S-1-15-3-1024-1502825166-1963708345-2616377461-2562897074-4192028372-3968301570-1997628692-1435953622)`.
  So Users may read and write, AppContainers (AC and one capability SID) only read. A full-trust packaged app is not
  an AppContainer, so the Users entry applies to it (inference, not checked in its token). Since both plans have the
  same descriptor, the result on the copy should hold for Balanced; Balanced itself was not written.
- The test app build is the one in "The test app" (`power`, `powerread`, the child's own command file,
  `child_stay=1`, `plain_child=0`).

What happened:

| Step | Who | Seen |
| --- | --- | --- |
| Launch through `explorer.exe shell:AppsFolder\WakeshotMsixTest_ct5hw8sg3sqqm!App` | main and child | Both Medium (0x2000), both with identity `WakeshotMsixTest_1.0.0.0_x64__ct5hw8sg3sqqm`, parent Explorer |
| Write 2 on the copy | packaged main | Read before AC 1, DC 1 (rc 0). `PowerWriteDCValueIndex` rc 0, `PowerWriteACValueIndex` rc 0. Read after AC 2, DC 2 |
| Read back | unpackaged elevated `powercfg /qh <copy> <sub> <setting>` | AC 0x2, DC 0x2. Balanced still 1 and 1, still active |
| `Remove-AppxPackage` at Medium (Windows PowerShell 5.1 through Explorer) | | Returned OK in 0.5 s. Main exited clean with 119. Child kept running. `Get-AppxPackage -AllUsers` empty |
| Write 0 on the copy, 8 s after removal | surviving child | Still Medium, and `GetCurrentPackageFullName` still returned the package. Read before AC 2, DC 2 (rc 0). Both writes rc 0. Read after AC 0, DC 0 |
| Read back | unpackaged elevated `powercfg /qh` | AC 0x0, DC 0x0. Balanced still 1 and 1, still active |

Not tested: writes to the active plan, `PowerSetActiveScheme`, other settings (sleep timers), and a child left running
for long after removal.

Cleanup: the child ended by PID; the copy deleted (`powercfg /delete`, exit 0) after checking it was not active;
Balanced active with lid 1 and 1 and sleep 2700 and 18000, the same as before; the certificate removed from both
stores by thumbprint; test folders gone; no scheduled task; Wakeshot started again through Explorer, tray and guard
at Medium. Left behind: the moved exe in `WindowsApps\Deleted`, owned by SYSTEM, left for Windows to clear.

### Minimal working AppxManifest.xml

Packed, signed, installed with `Add-AppxPackage -Path`, launched from `shell:AppsFolder`, ran at Medium with package
identity. The update test used the same file with `Version="1.0.1.0"`.

```xml
<?xml version="1.0" encoding="utf-8"?>
<Package
  xmlns="http://schemas.microsoft.com/appx/manifest/foundation/windows10"
  xmlns:uap="http://schemas.microsoft.com/appx/manifest/uap/windows10"
  xmlns:uap10="http://schemas.microsoft.com/appx/manifest/uap/windows10/10"
  xmlns:rescap="http://schemas.microsoft.com/appx/manifest/foundation/windows10/restrictedcapabilities"
  IgnorableNamespaces="uap uap10 rescap">
  <Identity Name="WakeshotMsixTest" Publisher="CN=WakeshotMsixTest" Version="1.0.0.0" ProcessorArchitecture="x64" />
  <Properties>
    <DisplayName>Wakeshot MSIX Test</DisplayName>
    <PublisherDisplayName>Wakeshot MSIX Test</PublisherDisplayName>
    <Logo>Assets\StoreLogo.png</Logo>
  </Properties>
  <Dependencies>
    <TargetDeviceFamily Name="Windows.Desktop" MinVersion="10.0.19041.0" MaxVersionTested="10.0.26100.0" />
  </Dependencies>
  <Resources>
    <Resource Language="en-us" />
  </Resources>
  <Applications>
    <Application Id="App" Executable="msixtest.exe" uap10:RuntimeBehavior="packagedClassicApp" uap10:TrustLevel="mediumIL">
      <uap:VisualElements DisplayName="Wakeshot MSIX Test" Description="Wakeshot MSIX removal test"
        BackgroundColor="transparent" Square150x150Logo="Assets\Square150x150Logo.png" Square44x44Logo="Assets\Square44x44Logo.png" />
    </Application>
  </Applications>
  <Capabilities>
    <rescap:Capability Name="runFullTrust" />
  </Capabilities>
</Package>
```

Logos: plain PNGs of 50 x 50 (StoreLogo), 150 x 150 and 44 x 44, made with System.Drawing. Fine for a sideload test;
the Store wants more (section 7, "Other things that could block a Store build").

### Commands that worked

`$sdk` = `C:\Program Files (x86)\Windows Kits\10\bin\10.0.26100.0\x64`.

```powershell
# Self-signed code-signing cert; its subject must equal the manifest Publisher.
$cert = New-SelfSignedCertificate -Type Custom -Subject 'CN=WakeshotMsixTest' -KeyUsage DigitalSignature `
  -FriendlyName 'WakeshotMsixTest signing' -CertStoreLocation 'Cert:\CurrentUser\My' `
  -TextExtension @('2.5.29.37={text}1.3.6.1.5.5.7.3.3', '2.5.29.19={text}') -NotAfter (Get-Date).AddDays(2)
Export-Certificate -Cert $cert -FilePath WakeshotMsixTest.cer
Import-Certificate -FilePath WakeshotMsixTest.cer -CertStoreLocation Cert:\LocalMachine\TrustedPeople   # elevated

# Pack and sign (the layout folder holds AppxManifest.xml, the exe and Assets\).
& "$sdk\makeappx.exe" pack /d <layout> /p WakeshotMsixTest_1.0.0.0.msix /o
& "$sdk\signtool.exe" sign /fd SHA256 /sha1 <thumbprint> /s My WakeshotMsixTest_1.0.0.0.msix

# Install, launch as a user would, remove.
Add-AppxPackage -Path WakeshotMsixTest_1.0.0.0.msix
Start-Process explorer.exe 'shell:AppsFolder\WakeshotMsixTest_ct5hw8sg3sqqm!App'
Remove-AppxPackage -Package WakeshotMsixTest_1.0.0.0_x64__ct5hw8sg3sqqm

# Update flavours.
Add-AppxPackage -Path WakeshotMsixTest_1.0.1.0.msix                                         # fails if running
Add-AppxPackage -Path WakeshotMsixTest_1.0.1.0.msix -ForceApplicationShutdown               # closes the app
Add-AppxPackage -Path WakeshotMsixTest_1.0.1.0.msix -DeferRegistrationWhenPackagesAreInUse  # waits for next launch

# Cleanup: the certificate out of its stores by thumbprint, with its private key. -DeleteKey works only with -Path:
# piped from Get-ChildItem it fails in PowerShell 7 and 5.1 and leaves the certificate (docs/research.md, "MSIX
# package logos, listing images and the pack script"). New-SelfSignedCertificate also puts a copy without the key in
# CurrentUser\CA, which stays when the one in My goes (docs/research.md, "Two builds on one PC: the handover live").
Get-ChildItem Cert:\LocalMachine\TrustedPeople | Where-Object Thumbprint -eq $thumb | Remove-Item
Remove-Item -Path "Cert:\CurrentUser\My\$thumb" -DeleteKey
Remove-Item -LiteralPath "Cert:\CurrentUser\CA\$thumb"   # seen 2026-11-30, not in the runs of this section
```

- The package family name came out as `WakeshotMsixTest_ct5hw8sg3sqqm`; the suffix is a hash of the Publisher.
- `Get-AppxPackage` showed `SignatureKind : Developer` for the self-signed install.

### Quirks and errors

- Run `Remove-AppxPackage` and `Add-AppxPackage` in Windows PowerShell 5.1 (`powershell.exe`), where the Appx module
  is native. In PowerShell 7, `Add-AppxPackage` also worked from the elevated shell.
- To run something unelevated from an elevated shell: `Start-Process explorer.exe "<path>.cmd"`. Explorer runs the
  `.cmd` at Medium (`whoami /groups` shows Medium); a console window pops up.
- PowerShell P/Invoke: passing `$null` to a `string` parameter sends an empty string, not NULL, so
  `FindWindowW('Class', $null)` finds nothing. Pass the real title or `[NullString]::Value`.
- `schtasks /Create ... /SC ONLOGON` fails with Access is denied at Medium, packaged or not.
- Settings > Apps > Installed apps can be driven by UI Automation without the mouse (Windows PowerShell 5.1,
  `UIAutomationClient`; open the page with `Start-Process ms-settings:appsfeatures`): the search box has AutomationId
  `SystemSettings_StorageSense_AppSizesListFilter_DisplayStringValue` (ValuePattern, set it to the display name); the
  app row's group has AutomationId `<PackageFullName>_ListItem`, and its parent ListItem holds the button with
  AutomationId `AppOptionsButton` ("More options", Invoke); then the MenuItem "Uninstall" (Invoke), then the Button
  "Uninstall" (Invoke).
- makeappx 10.0.26100 refuses `Application Id="Con"`: "The Application/@Id attribute value "Con" must not contain the
  reserved name "Con"" (0x80080204). `ConProbe` passed.
- `cargo build` cannot replace an exe in its build folder while a process runs it ("failed to remove file"), and the
  package then quietly gets the old exe. Run long-lived helpers, like the watcher, from a copy.

### Children, named objects, LocalState and reset (2026-11-21, 10:43 to 10:54 UTC)

A third live test with the same test identity (`WakeshotMsixTest`, family `WakeshotMsixTest_ct5hw8sg3sqqm`, a new
self-signed certificate), for the Store build's processes and files. Same machine and tools. The short version is in
`docs/research.md`, "MSIX: children, named objects, LocalState and reset (2026-11-21)". Times are UTC.

**The probe package.** Two exes, both Rust with `windows` 0.62.2 (new features: `Storage`, `Storage_Search`,
`Win32_System_Com`, `Win32_System_Console`, `Win32_System_IO`, `Win32_System_Ole`, `Win32_System_Variant`; the power
feature and probe were removed).

- `msixtest.exe`, the GUI app of "The test app" above, with these additions: at start it makes and holds
  `Local\WakeshotMsixTest.Pkg` and `Global\WakeshotMsixTest.PkgG` (owned), logs the LocalState path from
  `Windows.Storage.ApplicationData.Current().LocalFolder().Path()` and watches that folder with a synchronous
  `ReadDirectoryChangesW` on its own thread (file name, folder name and last write changes). New command-file probes:
  `spawn <method>`, `spawn-raw <exe> <args>`, `objects`, `localstate`, `localstate-read`, `profile`, `realfolder`.
- `msixcon.exe`, a console exe in the same package, as a second application with an alias:
  `<Application Id="ConProbe" Executable="msixcon.exe" EntryPoint="Windows.FullTrustApplication">` with
  `AppListEntry="none"` and `uap3:Extension Category="windows.appExecutionAlias"` holding `desktop:ExecutionAlias
  Alias="msixtestcon.exe"`, as App Installer declares `winget.exe`. Roles: `con-parent <method> --ctrlc` (the
  packaged console parent, started through the alias), `helper <tag> -- <exe> <args>` (the second hop), `pchild <tag>
  [--grand <method>] [--wait-ctrlc] [--linger <ms>]` (the child), and the unpackaged checks `objects-outside`,
  `localstate-outside`, `hold`, `realfolder-setup`, `detect` and `detect-loop`.
- A copy of `msixcon.exe` in `%USERPROFILE%\wakeshot-msix-test\bin\` is the child exe outside the package, and the
  exe of every unpackaged check.
- **Methods.** `plain`: `CreateProcessW` with no attribute. `p1`, `p2`, `p4`: `PROC_THREAD_ATTRIBUTE_DESKTOP_APP_POLICY`
  (0x20012) with a `DWORD` 0x1, 0x2 or 0x4 on the child. `hop`: the package's own `msixcon.exe helper` started with
  0x1, which starts the outside child plainly, ignores Ctrl+C after that, waits, and exits with the child's code.
  `shell`: `CoCreateInstance(ShellWindows, CLSCTX_LOCAL_SERVER)`, `FindWindowSW(CSIDL_DESKTOP, SWC_DESKTOP,
  SWFO_NEEDDISPATCH)`, `IServiceProvider::QueryService(SID_STopLevelBrowser)` for `IShellBrowser`,
  `QueryActiveShellView`, `GetItemObject(SVGIO_BACKGROUND)` as `IShellFolderViewDual`, `Application` as
  `IShellDispatch2`, `ShellExecute(file, args, dir, "", 0)`, on its own STA thread.
- **The child (`pchild`)** logs its parent, integrity and `GetCurrentPackageFullName`, its console window and
  `GetConsoleProcessList`, and whether stdout is a console. It writes `HKCU\Software\WakeshotMsixTest\<tag>` value
  `pid` and a new folder and file `%LOCALAPPDATA%\WakeshotMsixTest-<tag>\probe.txt` and logs the file's
  `GetFinalPathNameByHandleW`, prints one stdout line, optionally starts a grandchild (`<tag>-g`) and waits for it,
  writes a ready file with its pid, then either waits up to 20 s for Ctrl+C (exit 77 if it came, 55 if not) or exits
  33. The runner, unpackaged, then read the HKCU value, the real file and the private copy under
  `Packages\<family>\LocalCache\Local\`.
- **The console parent** gives the child an inheritable file as stdout and stderr (`STARTF_USESTDHANDLES`,
  `bInheritHandles` TRUE) and its stdin, waits for the ready file, checks that only its own processes share the console,
  calls `SetConsoleCtrlHandler(NULL, TRUE)` for itself and `GenerateConsoleCtrlEvent(CTRL_C_EVENT, 0)`, then waits on
  the child's handle and logs the exit code. The runner started it from a Medium `.cmd` as
  `start "" /wait msixtestcon.exe con-parent <method> --ctrlc`, so each run had its own console with no `cmd.exe` in it.
- **The GUI parent** started the same child with `CREATE_NO_WINDOW` and waited on its handle in a thread.

**How it ran.** Install with `Add-AppxPackage` from the elevated runner, launch through `shell:AppsFolder`, probes by
command file, every unpackaged check from a Medium `.cmd` through `explorer.exe` with `whoami /groups` first (all logs
show Medium Mandatory Level), reset, update and removal through Windows PowerShell 5.1 in such a `.cmd`.

**Children** (identity: `GetCurrentPackageFullName`; writes: what the unpackaged runner saw):

| Method | Child: identity, HKCU, file | Grandchild (plain): identity, HKCU, file |
| --- | --- | --- |
| plain | none, real, real | none, real, real |
| p1 (0x1) | none, real, real | none, real, real |
| p2 (0x2) | package, private, private (`LocalCache\Local`) | package, private, private |
| p4 (0x4) | package, private, private | none, real, real |
| hop | helper: package, private, private; child: none, real, real | none, real, real |
| shell | none, real, real (parent `explorer.exe`) | none, real, real |

The GUI parent (launched from Start) and the alias-launched console parent gave the same rows. `cmd.exe /d /c "mkdir
... & echo ...> ..."` started plainly by the GUI parent made a real folder and file. The kit's own children (the
package's `msixtest.exe`, plain and Explorer-parented) had identity, as in the earlier tests.

**Console parent results**, one line per method:

| Method | Shares the parent's console | Inherited stdout reached the file | Handle wait and exit code | Ctrl+C reached the child |
| --- | --- | --- | --- | --- |
| plain | yes | yes (child and grandchild lines) | yes, 77 | yes |
| p1 | yes | yes | yes, 77 | yes |
| p2 | yes | yes | yes, 77 | yes |
| p4 | yes | yes | yes, 77 | yes |
| hop | yes (parent, helper, child) | yes | yes, 77 through the helper | yes; the helper ignored it |
| shell | no, its own console | no handle given | no handle; by pid from the ready file: 55 | no (timed out, 55) |

The `GetProcessId` of each returned handle matched the child's own pid (for hop, the helper's).

**A policy above the alias process** (extra run, 10:59 to 11:00, new certificate, 1.0.0.0 reinstalled). A new role
of the outside exe, `launch-policy <tag> <policy> <exe> <args>`, started the next process with that policy (0: none);
then the alias process ran `con-parent plain` or `con-parent hop` (no Ctrl+C), all from one Medium `.cmd`:

| Launcher starts, with policy | Alias process's method | Child (identity, HKCU, file) | Grandchild |
| --- | --- | --- | --- |
| `cmd.exe /d /c msixtestcon.exe ...`, none | plain | none, real, real | none, real, real |
| `cmd.exe /d /c msixtestcon.exe ...`, 0x2 | plain | none, real, real | none, real, real |
| `cmd.exe /d /c msixtestcon.exe ...`, 0x2 | hop | none, real, real (helper inside) | none, real, real |
| the alias file `%LOCALAPPDATA%\Microsoft\WindowsApps\msixtestcon.exe`, 0x2 | plain | package, private, private | package, private, private |
| the alias file, 0x2 | hop | none, real, real (helper inside) | none, real, real |
| the alias file, 0x1 | plain | none, real, real | none, real, real |
| the alias file, 0x4 | plain | none, real, real | none, real, real |

`CreateProcessW` on the alias file with the attribute list worked from the unpackaged launcher, and the process it
made had the package identity.

**Named objects and windows** (10:45:52): the unpackaged Medium process opened `Local\WakeshotMsixTest.Pkg` and
`Global\WakeshotMsixTest.PkgG`, `WaitForSingleObject(h, 0)` gave `WAIT_TIMEOUT` (0x102), `CreateMutexW` gave last error
183; `FindWindowW("MsixTest.Loop", "MsixTest")` found the packaged window, and `GetPackageFamilyName` on its process
gave `WakeshotMsixTest_ct5hw8sg3sqqm`; a posted `WM_APP+8` arrived. The other way, the packaged app got the same
results on `Local\WakeshotMsixTest.Out` and `Global\WakeshotMsixTest.OutG`, found `MsixTest.Outside`, got 15700 from
`GetPackageFamilyName` on its process, and its posted `WM_APP+7` and `WM_CLOSE` arrived (the unpackaged window quit).

**LocalState** (10:46:03 to 10:46:04): the API path and the path built from `%LOCALAPPDATA%` and
`GetCurrentPackageFamilyName` were equal. Final paths of the app's files there (`fs::write` and the `write_atomic`
pattern) were the LocalState paths. Its ACL: full control for the user, an `S-1-15-3-...` capability SID, SYSTEM and
Administrators. The
unpackaged Medium process read the app's file, made `outside-new.txt` with `CREATE_NEW`, ran the `write_atomic`
pattern twice on `outside-replace.txt` and once over the app's `pkg-written.txt` (`MoveFileExW` with
`MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH`, OK), and deleted its own file and the app's `pkg-delete.txt`
(OK). The app's watch logged every action within 1 ms (1 added, 3 modified, 2 removed, 4 and 5 the rename pair) and
then read the new contents.

**Profile folder and an existing real AppData folder** (10:46:14): the app made `%USERPROFILE%\.wakeshot-msix-test\`
and `journal.json` there with the `write_atomic` pattern; final path real. In `%LOCALAPPDATA%\WakeshotMsixTestReal\`,
made by an unpackaged Medium process with four files and the HKCU value `Software\WakeshotMsixTestReal`
`UninstallString`: the app's read, `new.txt`, an append to an existing file, the `write_atomic` replace (temp file
final path real too) and `DeleteFileW` all hit the real folder, the runner saw each, and no
`LocalCache\Local\WakeshotMsixTestReal` was made. The HKCU read returned the real value.

**Reset** (`Reset-AppxPackage -Package <full name>`, Windows PowerShell 5.1, Medium, three runs):

| Run | Children | What happened |
| --- | --- | --- |
| 10:46:43 | wait on the main process | Main got `WM_QUERYENDSESSION` (`ENDSESSION_CLOSEAPP`) on menu, tray, loop, then `WM_ENDSESSION` and `WM_CLOSE`, and quit 0.18 s after the call; the children saw it and exited 102. The cmdlet returned OK after 0.63 s |
| 10:48:11 | stay (do not wait) | Main quit 0.24 s after the call. The plain windowless child was ended with exit code 1 at 33.9 s. The Explorer-parented child kept running (ended by the tester by PID). The cmdlet returned after 34.3 s |
| 10:49:15 | wait on the main process | Returned after 0.49 s. A 20 ms poll of `GetPackagesByPackageFamily` read 0 from 10:49:16.319 to 10:49:16.708, 1 before and after |

After each reset: LocalState, `LocalCache\Local` and `SystemAppData\Helium` empty (the private hive files gone),
the package folder's subfolders still there, the package registered, `journal.json` in the profile still there.
`Get-AppxPackage` run right after the cmdlet returned listed nothing; a second later the package was back.

**Deferred update and detection** (a 20 ms poll from 10:50:00 to 10:52:00, plus single reads):

| Moment | `GetPackagesByPackageFamily` |
| --- | --- |
| Before install (10:43:21) | rc 0, count 0 |
| Running 1.0.0.0 (10:43:43) | count 1, 1.0.0.0 (first call rc 122, `ERROR_INSUFFICIENT_BUFFER`) |
| `-DeferRegistrationWhenPackagesAreInUse` 1.0.1.0 returned OK in 0.49 s (10:50:02), app running | count 1, 1.0.0.0; `Get-AppxPackage -AllUsers` listed both |
| 5 s and 40 s after Quit | count 1, 1.0.0.0 |
| Next launch from Start (10:51:01) | it ran 1.0.1.0; count 1, 1.0.1.0 |
| Poll over all of the above | 1 the whole time |
| Removal of 1.0.1.0 at Medium (call 10:52:41.53, OK 10:52:42.17) | 0 from 10:52:42.12 on, single read 0 |

**Removal with files held open** (10:52:41): an unpackaged Medium process held `held-share.txt` (Rust's default share
mode: read, write, delete) and `held-noshare.txt` (`share_mode(1)`, read only) open in LocalState. The app quit on the
first messages and removal returned OK in 0.64 s. Right after: `Packages\<family>\` held only `LocalState\` with
`held-noshare.txt`; `held-share.txt` was gone. The holder closed both 42 s later; the folder and the file were still
there 7 s after. `Add-AppxPackage` of 1.0.0.0 recreated the package folders and LocalState still held
`held-noshare.txt`. `Remove-AppxPackage` with no holder then deleted `Packages\<family>` completely.

**Cleanup** (after the main run, and again after the extra run with its own certificate): certificate removed from
both stores by thumbprint, HKCU keys and every test folder deleted, no package
for any user, no test process, no task, alias file gone with the package. `WindowsApps\Deleted\` held no test entry
this time (no package process outlived a removal), and the earlier test's entry there was already gone when this
test started.

### Startup task, alias, deferred updates, restart, bundle and tray icon (2026-11-21, 17:57 to 18:09 UTC)

A fourth live test with the same test identity (`WakeshotMsixTest`, family `WakeshotMsixTest_ct5hw8sg3sqqm`, a new
self-signed certificate), for the Store package's manifest. Same machine and tools (build 26300, makeappx
10.0.26100.9457). The short version is in `docs/research.md`, "MSIX: startup task, alias, deferred updates, restart,
bundle and tray icon (2026-11-21)". Times are UTC.

**The probe package.** Two exes, Rust with `windows` 0.62.2 (features `ApplicationModel`, `Foundation`,
`Foundation_Collections` and the usual `Win32_*` ones), built for `x86_64-pc-windows-msvc` and
`aarch64-pc-windows-msvc` with the repo's static CRT flags. No `ring`, so the ARM64 build needed no LLVM on `PATH`.

- `msixtest.exe`, GUI, three hidden windows like the tray (`loop`, `tray`, `menu`). A config file names the icons:
  each test GUID becomes a `NIF_GUID` icon on `tray`, and `plain_icon=1` adds a window-and-id icon on `menu` (uID 7).
  Each icon is added the way the Wakeshot tray does it: `NIM_ADD`, on failure `NIM_DELETE` and one more `NIM_ADD`, then
  `NIM_SETVERSION` with `NOTIFYICON_VERSION_4`. `restart_flags=<n>` calls `RegisterApplicationRestart(L"--restarted",
  n)` at start. At start it logs `StartupTask.GetAsync("TestStartup")` and `GetForCurrentPackageAsync`. Commands by
  file: `startup`, `balloon <i|plain>` (`NIM_MODIFY` with `NIF_INFO`, `NIIF_INFO`), `quit`. It logs every window
  message and tray callback.
- `msixcli.exe`, console: `facts`, `exit <n>`, `startup` (the same two startup task calls), `detect` and `detect-loop`
  (`GetPackagesByPackageFamily`, every 20 ms, logging changes), `dump-console <file>` (reads `CONOUT$` with
  `ReadConsoleOutputCharacterW`, so a test sees what an earlier process printed in that console).
- Copies of both exes in `%USERPROFILE%\wakeshot-msix-test\bin\` were the unpackaged runs.
- From 1.0.1.0 on, both exes had a version resource (FileDescription "MsixTest FileDesc", ProductName "MsixTest
  Product"); 1.0.0.0 had none.
- Test GUIDs, fresh: G1 `cc8261e8-9e52-4d83-8cc6-fac4b582f324` (first used by the unpackaged copy) and G2
  `8a94e3ce-b155-42fc-8f5b-1ef15606ee05` (first used by the package).

**The manifest** (versions 1.0.x; 1.1.x is the same without the `uap17` line). makeappx packed it with no warning.

```xml
<?xml version="1.0" encoding="utf-8"?>
<Package
  xmlns="http://schemas.microsoft.com/appx/manifest/foundation/windows10"
  xmlns:uap="http://schemas.microsoft.com/appx/manifest/uap/windows10"
  xmlns:uap3="http://schemas.microsoft.com/appx/manifest/uap/windows10/3"
  xmlns:uap5="http://schemas.microsoft.com/appx/manifest/uap/windows10/5"
  xmlns:uap10="http://schemas.microsoft.com/appx/manifest/uap/windows10/10"
  xmlns:uap17="http://schemas.microsoft.com/appx/manifest/uap/windows10/17"
  xmlns:desktop="http://schemas.microsoft.com/appx/manifest/desktop/windows10"
  xmlns:rescap="http://schemas.microsoft.com/appx/manifest/foundation/windows10/restrictedcapabilities"
  IgnorableNamespaces="uap uap3 uap5 uap10 uap17 desktop rescap">
  <Identity Name="WakeshotMsixTest" Publisher="CN=WakeshotMsixTest" Version="1.0.0.0" ProcessorArchitecture="x64" />
  <Properties>
    <DisplayName>Wakeshot MSIX Test</DisplayName>
    <PublisherDisplayName>Wakeshot MSIX Test</PublisherDisplayName>
    <Logo>Assets\StoreLogo.png</Logo>
    <uap17:UpdateWhileInUse>defer</uap17:UpdateWhileInUse>
  </Properties>
  <Dependencies>
    <TargetDeviceFamily Name="Windows.Desktop" MinVersion="10.0.26100.0" MaxVersionTested="10.0.26100.0" />
  </Dependencies>
  <Resources>
    <Resource Language="en-us" />
  </Resources>
  <Applications>
    <Application Id="App" Executable="msixtest.exe" uap10:RuntimeBehavior="packagedClassicApp" uap10:TrustLevel="mediumIL">
      <uap:VisualElements DisplayName="Wakeshot MSIX Test" Description="Wakeshot MSIX manifest test"
        BackgroundColor="transparent" Square150x150Logo="Assets\Square150x150Logo.png" Square44x44Logo="Assets\Square44x44Logo.png" />
      <Extensions>
        <uap5:Extension Category="windows.startupTask" Executable="msixtest.exe" EntryPoint="Windows.FullTrustApplication">
          <uap5:StartupTask TaskId="TestStartup" Enabled="true" DisplayName="Wakeshot MSIX Test" />
        </uap5:Extension>
      </Extensions>
    </Application>
    <Application Id="Cli" Executable="msixcli.exe" EntryPoint="Windows.FullTrustApplication">
      <uap:VisualElements DisplayName="Wakeshot MSIX Test CLI" Description="Wakeshot MSIX alias test"
        BackgroundColor="transparent" Square150x150Logo="Assets\Square150x150Logo.png" Square44x44Logo="Assets\Square44x44Logo.png" AppListEntry="none" />
      <Extensions>
        <uap3:Extension Category="windows.appExecutionAlias">
          <uap3:AppExecutionAlias>
            <desktop:ExecutionAlias Alias="msixtestcli.exe" />
          </uap3:AppExecutionAlias>
        </uap3:Extension>
      </Extensions>
    </Application>
  </Applications>
  <Capabilities>
    <rescap:Capability Name="runFullTrust" />
  </Capabilities>
</Package>
```

The startup task extension names `Executable` and `EntryPoint="Windows.FullTrustApplication"` inside an
`<Application>` that uses `uap10:RuntimeBehavior`; makeappx accepted the mix and the task worked.

**makeappx and `uap17`.** `<uap17:UpdateWhileInUse>bogus</uap17:UpdateWhileInUse>` failed: "App manifest validation
error ... 'bogus' violates enumeration constraint of 'allow defer'" (0x80080204). `allow` packed. The element as the
first child of `<Properties>` also packed.

**Bundle commands** (`$sdk` = `C:\Program Files (x86)\Windows Kits\10\bin\10.0.26100.0\x64`; one layout folder per CPU
with the same manifest but `ProcessorArchitecture`):

```powershell
cargo build --release --target x86_64-pc-windows-msvc
cargo build --release --target aarch64-pc-windows-msvc
& "$sdk\makeappx.exe" pack /d layout-x64 /p inner\WakeshotMsixTest_1.0.0.0_x64.msix /o
& "$sdk\makeappx.exe" pack /d layout-arm64 /p inner\WakeshotMsixTest_1.0.0.0_arm64.msix /o
& "$sdk\makeappx.exe" bundle /d inner /p WakeshotMsixTest_1.0.0.0.msixbundle /bv 1.0.0.0 /o
& "$sdk\signtool.exe" sign /fd SHA256 /sha1 <thumbprint> /s My WakeshotMsixTest_1.0.0.0.msixbundle
Add-AppxPackage -Path WakeshotMsixTest_1.0.0.0.msixbundle
```

The inner packages were not signed; only the bundle was. The install registered
`WakeshotMsixTest_1.0.0.0_x64__ct5hw8sg3sqqm` (`Architecture` X64, PE machine 0x8664 in both exes, `SignatureKind`
Developer). Later, `Get-AppxPackage -PackageTypeFilter Bundle` listed `WakeshotMsixTest_1.1.1.0_neutral_~_ct5hw8sg3sqqm`
(`IsBundle` True); the plain listing and `GetPackagesByPackageFamily` listed only the x64 package (count 1). The exes
inside the package have no Authenticode signature (`Get-AuthenticodeSignature`: NotSigned).

**Runs.**

| Time | Step | Seen |
| --- | --- | --- |
| 17:57 | Unpackaged copy, G1 | `NIM_ADD` true; new entry `NotifyIconSettings\17642039266021525833` (`IconGuid` G1, profile path). Balloon filed under `NotifyIconGeneratedAumid_17642039266021525833` |
| 17:58 | Install bundle 1.0.0.0 (`defer`) | OK in 0.5 s. No `SystemAppData\<family>\TestStartup` key |
| 17:58 | Alias at Medium (`cmd`) | `where`: `%LOCALAPPDATA%\Microsoft\WindowsApps\msixtestcli.exe`. `msixtestcli.exe startup`: package identity; `GetAsync` E_INVALIDARG (0x80070057), `GetForCurrentPackageAsync` empty. `msixtestcli.exe facts`: parent `cmd.exe`, Medium, exe in `WindowsApps\...\msixcli.exe`, stdout a console; its line was in the console buffer. Still no startup key |
| 17:58 | Exit codes at Medium | `cmd`: `%ERRORLEVEL%` 300, 70000, -2, 0. Windows PowerShell 5.1 and PowerShell 7: `$LASTEXITCODE` 300, 70000, -2; `Get-Command` gives the WindowsApps path; captured output had the printed line |
| 17:59 | First launch of the GUI app from `shell:AppsFolder` | Its `GetAsync` at +40 ms: Enabled (2); `GetForCurrentPackageAsync`: `[TestStartup=Enabled]`. Key `State=2`, `UserEnabledStartupOnce=0`. `Windows.SystemToast.StartupApp` last-added time unchanged (no toast). The console app's `GetAsync` still E_INVALIDARG |
| 17:59 | Icons from the package | G1 (owned by the profile path) `NIM_ADD` true at once; entry `17642039266021525833` now holds the package path. G2 true, new entry `4651355208582044117`. Plain icon true, new entry `13505427542332933698` (path plus uID 7) |
| 17:59 | Balloons from G2 and the plain icon | Both filed under `WakeshotMsixTest_ct5hw8sg3sqqm!App` (no new `NotifyIconGeneratedAumid_*` key). Header "msixtest.exe", the info icon, body "msixtest.exe / Private" |
| 18:00 | `IsPromoted=1` on the G1, G2 and plain entries | A DWORD, as Windows stores it for OneDrive and Telegram on this laptop; still there after the app quit |
| 18:00 | Unpackaged copy again, G1 and a plain icon | G1 `NIM_ADD` true; the same G1 entry took the profile path back and kept `IsPromoted=1`. The plain icon made entry `11385551795291859332`. Balloons: the same "msixtest.exe / Private" toast, filed under `NotifyIconGeneratedAumid_<entry>` |
| 18:02 | 1.0.0.0 running; `Add-AppxPackage` 1.0.1.0 plain, Medium | Failed after 5.3 s: 0x80073D02 "Unable to install because the following apps need to be closed WakeshotMsixTest_1.0.0.0_x64__ct5hw8sg3sqqm" |
| 18:03 | `Add-AppxPackage` 1.0.2.0 `-ForceApplicationShutdown`, Medium | The same failure after 5.3 s. No window message at all during either call; the app kept running |
| 18:03 | Quit, then 40 s of polls, then launch | Only 1.0.0.0 registered the whole time (`Get-AppxPackage -AllUsers` and a 20 ms detection loop); the next launch ran 1.0.0.0 |
| 18:05 | 1.0.0.0 running; `-DeferRegistrationWhenPackagesAreInUse` 1.0.1.0 | OK in 0.4 s, no message. `Get-AppxPackage -AllUsers` listed both; detection 1.0.0.0 |
| 18:05 | Quit, 40 s of polls | Both still listed, detection 1.0.0.0 |
| 18:06 | Launch from Start (18:06:04.7) | Ran 1.0.1.0; detection changed to 1.0.1.0 at 18:06:05.3; 1.0.0.0 gone from the list. Startup task Enabled (API and key) |
| 18:06 | Icons on the new path | G1, G2 `NIM_ADD` true at once; both entries kept their key and `IsPromoted=1`, path now 1.0.1.0. Plain icon true; new entry `11710084734985870080` without `IsPromoted` |
| 18:06 | Balloon from G2 (exe with version resource) | Same header "msixtest.exe", body "Private"; filed under the package app ID |
| 18:07 | Install 1.1.0.0 (no `defer`), app not running | OK in 0.7 s |
| 18:07 | Launch with `restart_flags=11` | `RegisterApplicationRestart` returned OK |
| 18:08 | After 68.6 s: `-ForceApplicationShutdown` 1.1.1.0, Medium | OK in 0.7 s. `WM_QUERYENDSESSION` (lParam `ENDSESSION_CLOSEAPP`) on menu, tray, loop; `WM_ENDSESSION` (wParam 1) on menu; `WM_CLOSE`; quit at 18:08:32.392 |
| 18:08 | Restart | 1.1.1.0 started at 18:08:32.868, parent `sihost.exe`, arguments `--restarted`. Icons `NIM_ADD` true; G1 and G2 entries moved to 1.1.1.0 with `IsPromoted=1`; plain entries `2756760382579510801` (1.1.0.0) and `18046159575580215010` (1.1.1.0) |

**What the screenshots showed.** Each toast was captured from the bottom right of the primary screen 1.2 s after the
balloon call (screen unlocked, no LogonUI). All five looked the same: header icon and text "msixtest.exe", a large
info icon, then "msixtest.exe" and "Private". The balloon's title and text never showed. A web search found reports of
the same "Private" toasts on recent Windows 11 builds (Microsoft Q&A, Windows Report, 2026) and no Microsoft
explanation, so the cause here is not known.

**Cleanup.** Package removed, certificate out of both stores by thumbprint, the three `IsPromoted` values this test
wrote removed, `%USERPROFILE%\wakeshot-msix-test` deleted. Windows removed `SystemAppData\<family>` with the package.
Left as Windows keeps them: the `NotifyIconSettings` entries above and the notification keys
`WakeshotMsixTest_ct5hw8sg3sqqm!App`, `NotifyIconGeneratedAumid_17642039266021525833` and
`NotifyIconGeneratedAumid_11385551795291859332`. No package process outlived a removal; nothing in
`WindowsApps\Deleted`.

## 7. Microsoft Store (2026-11-21)

Docs read 2026-11-21, plus read-only commands on the test laptop where marked; nothing was signed in to or submitted.
The short version is in `docs/research.md`, "Microsoft Store build: rules, account, updates (2026-11-21)". The
earlier research on the EXE path (signing, listing sizes, winget-cli #4347) is in `docs/research/launch.md`,
section 3.

Short answer for Wakeshot (inference from the facts below): a free Store build of a full-trust app is allowed and
costs nothing, but two things Wakeshot's crash safety leans on today, a RunOnce entry in the real HKCU and state files
that outlive the app, need `unvirtualizedResources`, which the docs reserve for games by Microsoft and partners. So a
Store build has to work without them (state outside AppData or in existing files, restore at the next start instead
of RunOnce), or ask and expect a likely refusal.

### Store policies (version 7.20)

Read in https://learn.microsoft.com/en-us/windows/apps/publish/store-policies, 2026-11-21: document version 7.20,
published September 15, 2026, effective October 22, 2026.

- No section names power settings, the lid action or sleep timers; the page has no hit for "power", "sleep" or
  "battery". The closest:
  - 10.2 Security: the product "must not jeopardize or compromise user security, or the security or functionality of
    the device", and "You will not disable any platform safety or comfort features".
  - 10.2.2: no changing the product "through any form of dynamic inclusion of code".
  - 10.2.7: the product "must clearly communicate and enable a user's ability to cleanly uninstall and remove your
    product from their device".
  - 10.2.8: "You are required to use supported methods and must obtain user consent to change any user's Windows
    settings, preferences, settings UI, or modify the user's Windows experience in any way. Unsupported methods
    include but are not limited to use of accessibility APIs or undocumented or unsupported APIs in unsupported ways."
    Wakeshot's power writes use the documented `PowerWrite*ValueIndex` API. Whether a hold an agent starts (not a
    click) counts as user consent is a reviewer's call; the docs do not say. Our reading, not verified: the first-run
    choice to keep a closed laptop working is the consent to show.
  - 10.4.2: products "must shut down gracefully and not close unexpectedly".
  - 10.5.1: a privacy policy URL is needed if the product handles Personal Information "or if otherwise required by
    law", and "Product types that inherently have access to Personal Information must always have privacy policies.
    These include, but are not limited to, Desktop Bridge and Win32 products." So a full-trust MSIX needs a privacy
    policy URL even though Wakeshot sends nothing.
  - 10.6: declared capabilities "must legitimately relate to the functions of your product".
  - 10.14: "Company accounts must be used for organizations, businesses, and any person acting in relation to their
    trade or profession. Individual accounts are usually appropriate for a single developer working on their own."
  - 11.11: an IARC questionnaire during submission gives the age rating; it is free.
  - 10.2.9: the other Store path (an .exe or .msi by download URL) needs every PE file signed with a certificate from
    a CA in the Microsoft Trusted Root Program. That costs money, so MSIX, signed by the Store, is the only free path.

### Partner Center account

- No registration fee for either account type in the new onboarding flow, which must start at
  https://storedeveloper.microsoft.com ("This is the only supported entry point for the new flow. Other paths (e.g.
  direct via Partner Center, Xbox, or Visual Studio) will show the legacy flow"). Read in
  https://learn.microsoft.com/en-us/windows/apps/publish/partner-center/open-a-developer-account (ms.date
  2026-10-29), 2026-11-21.
- Individual account: a personal Microsoft account (MSA) only, not Entra ID; identity check with "a government-issued
  ID and selfie", captured on a phone. Individual is for "Independent developers whose distribution of apps through
  the Store is not in relation to their business, trade, or profession", hobby or personal projects; Company also
  covers freelancers whose apps relate to their trade. Individual cannot be changed to Company later; that needs a new
  account. Same page. Wakeshot is a free personal MIT project, so Individual fits on its face; which type fits is the
  account holder's call (not a legal opinion).
- Armenia: the current docs list no registration countries. The page "Account types, locations, and fees" was removed
  on 2026-04-17 (commit `1bae4b69`, "Remove account types fees", in `MicrosoftDocs/windows-dev-docs`; its URL now
  redirects to the page above). Its last version (ms.date 2024-01-15) said "You can register for your developer
  account and submit apps if you live or operate a business in a country or region listed below. Individual accounts
  are free worldwide", and listed "Armenia | 99 USD" (the Company fee then). Read in
  https://github.com/MicrosoftDocs/windows-dev-docs/blob/1bae4b69f55c63494989706b0b38df1d6b671b73%5E/hub/apps/publish/partner-center/account-types-locations-and-fees.md
  (fetched with `gh api` at the parent of that commit), 2026-11-21. `launch.md` section 3 dates the last published
  list 2025-10-01; the two dates were not reconciled. Whether the new flow accepts Armenia today: not verified (the
  site shows no text without script; only the sign-up form will tell).
- Armenia is a Store consumer market, so users there can get the app. Read in
  https://github.com/MicrosoftDocs/windows-dev-docs/blob/main/hub/apps/publish/publish-your-app/msix/market-selection.md
  (ms.date 2024-11-04), 2026-11-21.
- A free app needs no payout or tax profile in the docs read; not checked further.

### Certification and publishing options

- "This process can take up to three business days. After your submission passes certification, on average,
  customers will be able to see the app's listing within 15 minutes". Steps: preprocessing, security scan, technical
  compliance (Windows App Certification Kit), content compliance (a person). One figure for all submissions; the page
  does not split first submission and updates. Read in
  https://learn.microsoft.com/en-us/windows/apps/publish/publish-your-app/msix/app-certification-process (ms.date
  2022-10-30, updated 2026-08-24), 2026-11-21. Run the kit locally first.
- Store signing: "The Microsoft Store automatically signs all MSIX/AppX packages with a Microsoft certificate ... You
  don't need to provide your own code signing certificate for Store distribution". Same page. Spot checks continue
  after publishing.
- Publishing: as soon as certified (default), a manual "Publish now", or a date at least 24 hours ahead. Restricted
  capabilities are justified on the same page ("For each capability, tell us why your app needs to declare the
  capability and how it is used"), which warns "there are some restricted capabilities which will very rarely be
  approved". Notes for certification is a separate free-text field for testers (no length limit given). Read in
  https://learn.microsoft.com/en-us/windows/apps/publish/publish-your-app/msix/manage-submission-options (ms.date
  2022-10-30, updated 2026-08-17), 2026-11-21.

### Publishing from GitHub Actions (msstore CLI, submission API)

- The first publication is by hand in Partner Center (reserve the name, first submission with the age rating
  questionnaire). The `msstore` CLI "can't create an app"; its update operations are "currently supported for free
  products only"; it signs in with Entra ID credentials, "don't use your MSA". Read in
  https://learn.microsoft.com/en-us/windows/apps/publish/msstore-dev-cli/overview (ms.date 2026-10-01), 2026-11-21.
- GitHub Actions needs a Microsoft Entra tenant tied to the Partner Center account, an app registration in it added in
  Partner Center (Account settings > User management > Microsoft Entra applications) with the Manager role, and four
  repo secrets: `AZURE_AD_TENANT_ID`, `AZURE_AD_APPLICATION_CLIENT_ID`, `AZURE_AD_APPLICATION_SECRET`, `SELLER_ID`.
  The steps: `microsoft/microsoft-store-apppublisher@v1.1`, then `msstore reconfigure --tenantId ... --sellerId ...
  --clientId ... --clientSecret ...` and `msstore publish <path>.msix -id <Store product ID>`. Read in
  https://learn.microsoft.com/en-us/windows/apps/publish/msstore-dev-cli/github-actions (ms.date 2026-08-30),
  2026-11-21. The client secret expires and needs renewing; that page gives no expiry (`launch.md` section 3: at most
  24 months). `launch.md` also lists the action at v1.4 (2026-07-21); the docs example pins v1.1.
- A new Entra tenant can be created from Partner Center "at no additional charge". Read in
  https://learn.microsoft.com/en-us/windows/apps/publish/partner-center/associate-existing-azure-ad-tenant-with-partner-center-account
  (updated 2026-08-24) and https://learn.microsoft.com/en-us/uwp/monetize/create-and-manage-submissions-using-windows-store-services
  (ms.date 2024-07-22, updated 2026-03-09), 2026-11-21.
- Individual account plus Entra tenant: no doc says an Individual (MSA) account can or cannot tie a tenant and add an
  Entra app; the docs speak of "your organization's Partner Center account". Not verified; the Account settings >
  Tenants page after sign-up will show it. If it is not allowed, updates stay manual uploads in Partner Center (still
  free).
- Submission API: the access token lasts 60 minutes; the API "cannot be used with apps or add-ons that use mandatory
  app updates" (409 error); a submission made by the API must only be changed by the API. Submission API page above.
  So updates must not be marked mandatory if CI publishes.

### Capabilities: `runFullTrust` and `unvirtualizedResources`

- Restricted capabilities need approval only for the Store, not for sideloading. At upload, Partner Center detects
  them and asks on the Submission options page how the product uses each one; testers review that in certification,
  which "may add some additional time". Approval is generally not repeated on updates unless new capabilities are
  added. A refusal fails certification with feedback; you may resubmit without the capability. Read in
  https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/app-capability-declarations (ms.date 2026-10-02,
  updated 2026-11-12), 2026-11-21.
- `runFullTrust`: "a Medium IL app needs to declare the runFullTrust restricted capability." Its table row sets no
  limit on who may get it (unlike `allowElevation`, "subject to approval under strict criteria"), and no doc ties it
  to the account type. Same page. Full-trust desktop apps are common in the Store, so approval for a normal app is
  expected (not verified for Wakeshot). Old forum threads (2018 to 2021, not Microsoft) say a one-line note that it is
  a packaged Win32 app was enough, and that Partner Center sometimes stopped asking; reported.
- `unvirtualizedResources`, from the same table: "This capability is designed for certain types of desktop PC games
  that are published by Microsoft and our partners. It's also needed for apps packaged with external location ... It
  is not intended to be used for other scenarios, because it could compromise the system's ability to uninstall
  cleanly." So asking for it for Wakeshot will likely be refused (inference from that text; no approval or refusal
  case for a non-game app was found, search not exhaustive). Ask on the Submission options page, or ask support in
  advance.
- `desktop6:RegistryWriteVirtualization` "is currently intended to be used only by certain types of desktop PC games
  that are published by Microsoft and our partners. It requires the unvirtualizedResources restricted capability."
  Value `enabled` (default) or `disabled`, a child of `<Properties>`, namespace
  `http://schemas.microsoft.com/appx/manifest/desktop/windows10/6`, Windows 10 1903 or later. Read in
  https://learn.microsoft.com/en-us/uwp/schemas/appxpackage/uapmanifestschema/element-desktop6-registrywritevirtualization
  (ms.date 2026-06-05), 2026-11-21. `FileSystemWriteVirtualization` is its twin (its own page not read).
- The syntax, from the flexible virtualization page. Windows 11 adds per-folder and per-key exclusions, still behind
  the same capability, and there the per-path form wins over the old all-or-nothing one. Only folders under
  `%USERPROFILE%\AppData` and keys under HKCU can be excluded. Read in
  https://learn.microsoft.com/en-us/windows/msix/desktop/flexible-virtualization (ms.date 2021-10-20, updated
  2026-01-28), 2026-11-21:

  ```xml
  <Package ... xmlns:desktop6="http://schemas.microsoft.com/appx/manifest/desktop/windows10/6"
    xmlns:rescap="http://schemas.microsoft.com/appx/manifest/foundation/windows10/restrictedcapabilities"
    xmlns:virtualization="http://schemas.microsoft.com/appx/manifest/virtualization/windows10"
    IgnorableNamespaces="rescap desktop6 virtualization">
    <Properties>
      <desktop6:RegistryWriteVirtualization>disabled</desktop6:RegistryWriteVirtualization>
      <desktop6:FileSystemWriteVirtualization>disabled</desktop6:FileSystemWriteVirtualization>
      <virtualization:FileSystemWriteVirtualization>
        <virtualization:ExcludedDirectories>
          <virtualization:ExcludedDirectory>$(KnownFolder:LocalAppData)\Fabrikam\Widgets</virtualization:ExcludedDirectory>
        </virtualization:ExcludedDirectories>
      </virtualization:FileSystemWriteVirtualization>
      <virtualization:RegistryWriteVirtualization>
        <virtualization:ExcludedKeys>
          <virtualization:ExcludedKey>HKEY_CURRENT_USER\Software\Fabrikam\Widgets</virtualization:ExcludedKey>
        </virtualization:ExcludedKeys>
      </virtualization:RegistryWriteVirtualization>
    </Properties>
    <Capabilities><rescap:Capability Name="unvirtualizedResources"/></Capabilities>
  </Package>
  ```

- Ways around the capability in the docs (design options, not tested):
  - "Modifications to existing files under the user's AppData folder is allowed"; only new files and folders are
    redirected. Read in https://learn.microsoft.com/en-us/windows/msix/desktop/desktop-to-uwp-behind-the-scenes
    (ms.date 2026-09-30), 2026-11-21. Whether a new file inside an existing real folder (one the GitHub build made,
    say) is redirected is not clear; the page's table lists only the top folders (`Local`, `Roaming`, ...). Not
    verified.
  - "Apart from AppData, the app can write to any location where the user has write access, including other parts of
    %userprofile%". Flexible virtualization page. Matches section 6.
  - HKCU: "All writes under HKCU are copied on write to a private per-user, per-app location ... All writes are kept
    during package upgrade, and deleted only when the app is removed entirely." Behind-the-scenes page. No per-key
    escape without the capability, so a RunOnce restore entry cannot work from the packaged app. The startup task
    (below) could do the restore at the next sign-in instead (design idea, not tested).
- `uap10:RuntimeBehavior="win32App"` exists next to `packagedClassicApp`; the docs say the virtualization sections
  apply "only to virtualized apps" but not plainly which runtime behaviors are virtualized. Read in
  https://learn.microsoft.com/en-us/uwp/schemas/appxpackage/uapmanifestschema/element-application and the
  behind-the-scenes page, 2026-11-21. Not verified; since `unvirtualizedResources` is "also needed for apps packaged
  with external location", which use `win32App`, it is unlikely to be an escape (inference).

### Store updates of a running app

- Default MSIX rule: "Do not service a package while it's in use." A servicing request on a busy package fails with
  ERROR_PACKAGES_IN_USE (0x80073D02) unless the caller forces shutdown (processes are asked to close and "may be
  forcibly terminated via TerminateProcess()") or defers registration (finished "on the application's next
  activation"). Read in https://devblogs.microsoft.com/insidemsix/msix-servicing-while-in-use/ (an MSIX team post,
  2026-09-01), 2026-11-21. Matches section 6.
- Which of these the Store uses for its automatic updates: not documented. That post, the `StoreContext` pages and
  the Partner Center pages do not say. Not verified.
- `uap17:UpdateWhileInUse` in `<Properties>`, value `defer` (or `allow`): "Specifies whether the OS should close the
  app for app updates, or if the update should be deferred until the next time the app is restarted by the user or a
  system reboot. The OS will still force-close the app for required OS updates and system reboots." With `defer`,
  `ForceTargetAppShutdown` and `ForceApplicationShutdown` "will be ignored". Namespace
  `http://schemas.microsoft.com/appx/manifest/uap/windows10/17`, Windows 11 24H2 (build 26100) or later. Read in
  https://learn.microsoft.com/en-us/uwp/schemas/appxpackage/uapmanifestschema/element-uap17-updatewhileinuse
  (ms.date 2026-06-05), 2026-11-21. So with `defer` even a forcing Store would not close a holding Wakeshot on 24H2
  and later (inference; not tested with the Store). On older Windows 11 the element must sit in `IgnorableNamespaces`
  and does nothing (inference).
- Restart after a Store update: no doc found says the Store restarts the app. Section 6 saw a restart after a forced
  `Add-AppxPackage` with `RegisterApplicationRestart`. Not verified for the Store.
- Seen on build 26300 with `defer` (section 6, "Startup task, alias, deferred updates, restart, bundle and tray
  icon"): a plain and a forced `Add-AppxPackage` while the app ran both failed after about 5 s with 0x80073D02, sent
  the app nothing and queued nothing; `-DeferRegistrationWhenPackagesAreInUse` staged the update, and it registered
  at the next launch, not at Quit. So under `defer` a Store that forces gets the same refusal as one that does not,
  and must try again later or defer registration (inference; what the Store does is still not verified). Without
  `defer`, a forced update restarted an app that had called `RegisterApplicationRestart(L"--restarted", 11)` and run
  68 s, with `--restarted`.
- `StoreContext` update APIs (Windows 10 1607 and later): `GetAppAndOptionalStorePackageUpdatesAsync`, then
  `RequestDownloadAndInstallStorePackageUpdatesAsync` (asks the user) or, from 1803,
  `TrySilentDownloadAndInstallStorePackageUpdatesAsync` (no UI; works only if "Update apps automatically" is on and
  the network is not metered). The sample says "Under normal circumstances, app will terminate here" after the install
  call. A "mandatory" flag can be set per submission in Partner Center but "is not enforced by Microsoft". Read in
  https://learn.microsoft.com/en-us/windows/uwp/packaging/self-install-package-updates (ms.date 2018-04-04, updated
  2025-06-10) and https://learn.microsoft.com/en-us/windows/msix/store-developer-package-update (ms.date 2020-01-24),
  2026-11-21. So Wakeshot could check for an update itself and install it only when no hold is active (design idea).
  How a Rust full-trust app calls these (`IInitializeWithWindow` for the dialog) is not checked.

### Start at sign-in and the `wakeshot` command

- `windows.startupTask`: for packaged desktop apps, `Enabled="true"` in the manifest means no `RequestEnableAsync`
  call is needed and no consent dialog is shown. But "to enable startup functionality, the user must either launch the
  app at least once, or they must enable startup functionality for the app on the Startup page in Settings. Once
  enabled, the user is in control and can change the enabled state ... via the Startup page in Settings or the
  Startup tab in Task Manager." `RequestEnableAsync` "will not override" a user's disable. States: Disabled,
  DisabledByUser, DisabledByPolicy, Enabled. A packaged desktop app may have several startup tasks; `DisplayName` is
  the name in Task Manager. Read in https://learn.microsoft.com/en-us/uwp/api/windows.applicationmodel.startuptask
  (ms.date 2017-02-08, updated 2021-05-18), 2026-11-21. The manifest, after that page:

  ```xml
  <uap5:Extension Category="windows.startupTask" Executable="wakeshot-tray.exe" EntryPoint="Windows.FullTrustApplication">
    <uap5:StartupTask TaskId="WakeshotStartup" Enabled="true" DisplayName="Wakeshot" />
  </uap5:Extension>
  ```

  So a first Store install does not start Wakeshot at sign-in until the user opens it once (the Store's Open button
  counts as a launch; inference). Whether arguments can be passed to the startup exe is not stated there.
- Seen on build 26300 (section 6, "Startup task, alias, deferred updates, restart, bundle and tray icon"): after
  install, before any launch, Windows had no state for the task. The first launch of the app from Start enabled it:
  the app's own `GetAsync` said Enabled 40 ms after start, with no toast. It stayed Enabled through two updates. Only
  the app that declares the task can read it: the package's console app got E_INVALIDARG from `GetAsync` and an empty
  list, and launching only that app did not enable the task. The real sign-in start was not tested.
- Seen the same day: an alias for our own console exe (`desktop:ExecutionAlias` on a second `<Application>` with
  `AppListEntry="none"`, a shape Partner Center refused later, below) resolves through
  `%LOCALAPPDATA%\Microsoft\WindowsApps`, runs with package identity, prints to the console, and passes exit codes
  above 255 to `cmd` and both PowerShells.
- An app execution alias works for a console-subsystem full-trust exe. Seen on the test laptop, 2026-11-21: App
  Installer `1.29.380.0` declares `winget.exe` (PE subsystem 3, console) as its own `<Application Id="winget"
  Executable="winget.exe" EntryPoint="Windows.FullTrustApplication">` with `AppListEntry="none"` and:

  ```xml
  <uap3:Extension Category="windows.appExecutionAlias">
    <uap3:AppExecutionAlias>
      <desktop:ExecutionAlias Alias="winget.exe"/>
    </uap3:AppExecutionAlias>
  </uap3:Extension>
  ```

  `%LOCALAPPDATA%\Microsoft\WindowsApps\winget.exe` is a reparse point (more in `docs/research.md`, "`wakeshot run`:
  finding, quoting and stopping the child"). No `Subsystem` attribute is used; the PE header decides. The
  `desktop4:Subsystem="console"` attribute in the docs is for UWP console apps.
- Alias limits: `Alias` must end in `.exe`, 1 to 256 characters; up to 100 aliases per `uap3:AppExecutionAlias`. Read
  in https://learn.microsoft.com/en-us/uwp/schemas/appxpackage/uapmanifestschema/element-desktop-executionalias and
  https://learn.microsoft.com/en-us/uwp/schemas/appxpackage/uapmanifestschema/element-uap3-appexecutionalias (both
  ms.date 2026-06-05), 2026-11-21. Not in these docs, known from use and not verified here: the user can turn each
  alias off in Settings > Apps > Advanced app settings > App execution aliases, and the alias folder must be on `PATH`
  (it is by default).

### winget and the Store

- Default sources: `msstore` ("The Microsoft Store catalog", `https://storeedgefd.dsx.mp.microsoft.com/v9.0`),
  `winget` (the community repo), `winget-font`. Read in
  https://learn.microsoft.com/en-us/windows/package-manager/winget/source (ms.date 2026-07-19), 2026-11-21.
- IDs in the `msstore` source are the 12-character Store product ID. Seen on the test laptop, winget 1.29.380,
  2026-11-21: `winget search "Windows Terminal" --source msstore` gives `9N0DX20HK701`; PowerToys (a Store Win32 app)
  gives `XP89DCGQ3K6VLD`; the version shows `Unknown`. `winget show --id 9N0DX20HK701 --source msstore` prints
  `Installer Type: msstore`, `Store Product Id: 9N0DX20HK701` and the Store agreements.
- The community repo cannot point at the Store: its allowed installer types are MSIX, APPX, MSI, exe-based and fonts
  (read in https://github.com/microsoft/winget-pkgs/blob/master/doc/Policies.md, 2026-11-21), and the installer
  schema enum is `msix, msi, appx, exe, zip, inno, nullsoft, wix, burn, pwa, portable, font`, no `msstore` (read in
  https://github.com/microsoft/winget-cli/blob/master/schemas/JSON/manifests/v1.12.0/manifest.installer.1.12.0.json,
  2026-11-21). A code search in winget-pkgs for `InstallerType: msstore` and `MSStoreProductIdentifier`: 0 hits.
- winget ties an install to a community entry by "Package Correlation" on `AppsAndFeaturesEntries` data, including
  `PackageFamilyName`. Read in https://github.com/microsoft/winget-pkgs/blob/master/doc/Authoring.md, 2026-11-21.
- Seen on the test laptop, 2026-11-21: Windows Terminal is installed from the Store (`Get-AppxPackage` SignatureKind
  `Store`, family `Microsoft.WindowsTerminal_8wekyb3d8bbwe`). `winget list` shows it as `Microsoft.WindowsTerminal`,
  source `winget`, because the community manifest is `InstallerType: msix` with the same `PackageFamilyName` (a
  GitHub-hosted msixbundle signed by Microsoft). `winget list --id 9N0DX20HK701` finds nothing. Store apps with no
  community entry (Lenovo Vantage, AMD Radeon Software) show as `MSIX\<PackageFullName>` with no source, and
  `winget list --source msstore` and `winget upgrade --source msstore` found no installed package at all. So on this
  winget version a Store install is not tied to its `msstore` entry in `list` and `upgrade`. Why: not found in the
  docs (the `list` and `upgrade` pages say nothing about the Store). Not verified as a rule. Compare winget-cli #4347
  (`launch.md` section 3), where an ambiguous query in `upgrade` or `uninstall` went to the `msstore` match; the two
  were not tested together.
- For Wakeshot: one winget identity for both builds would need a community manifest of type `msix` with the Store
  package's family name and a public, trusted-signed MSIX. We cannot sign one (no certificate), and the docs offer no
  download of the Store-signed package for redistribution ("If you are distributing your MSIX package outside the
  Microsoft Store ... you will need to sign the package yourself"; read in
  https://learn.microsoft.com/en-us/windows/apps/publish/publish-your-app/msix/app-package-requirements, 2026-11-21).
  So the community entry `HaikAsatryan.Wakeshot` (the Velopack Setup.exe) and the Store entry (its product ID) stay
  two winget packages. Not tested: what `winget upgrade` does when both are on one PC.

### An install command for the Store build

For an `irm <url>/install.ps1 | iex` script:

- `winget install --id <StoreId> --source msstore --exact --accept-package-agreements --accept-source-agreements`.
  Needs winget: "WinGet will not be available until you have logged into Windows as a user for the first time";
  Windows Sandbox "does not include WinGet, nor the Microsoft Store app"; Windows 10 1809 or later. Read in
  https://learn.microsoft.com/en-us/windows/package-manager/winget/ (ms.date 2026-07-19), 2026-11-21.
- The Store web installer: a small stub exe "securely generated by the Microsoft Store online service" that installs
  "by using the same API as the Store application", for "Free packaged MSIX content", turned on by the badge from
  https://apps.microsoft.com/badge with Launch mode Direct. `RemoveWindowsStore` and `RequirePrivateStoreOnly`
  disable the Store app, but "This policy doesn't block installation or updates of apps available on the Store";
  blocking `get.microsoft.com` blocks the web installer. Read in
  https://learn.microsoft.com/en-us/windows/apps/distribute-through-store/how-to-use-store-web-installer-for-distribution
  (ms.date 2026-09-14), 2026-11-21. The download URL pattern for a script is not on that page (not verified).
- Open the Store page: `ms-windows-store://pdp/?ProductId=<StoreId>` or
  `https://apps.microsoft.com/store/detail/<StoreId>`. Same page.
- When the Store is blocked, winget returns `0x8A15001B` "The Microsoft Store client is blocked by policy" or
  `0x8A15001C` "The Microsoft Store app is blocked by policy". Read in
  https://github.com/microsoft/winget-cli/blob/master/doc/windows/package-manager/winget/returnCodes.md, 2026-11-21.
  The policy "Enable Windows Package Manager Microsoft Store Source" turns the `msstore` source off ("If you disable
  this setting the Microsoft Store source for the Windows Package Manager will not be available"). Read in
  https://github.com/microsoft/winget-cli/blob/master/doc/admx/en-US/DesktopAppInstaller.adml, 2026-11-21.
- A free Store app installs without a Store account: the Store team's sample asks for a free user entitlement and, on
  `NoStoreAccount`, a free device entitlement (`AppInstallManager.GetFreeDeviceEntitlementAsync`). Read in
  https://learn.microsoft.com/en-us/windows/apps/distribute-through-store/how-to-transition-users-from-your-web-unpackaged-app-to-store-packaged-app
  (ms.date 2024-02-15), 2026-11-21. That winget's `msstore` install does the same is not stated (not verified).
- A design idea, not tested: try winget with `--source msstore`; on a missing winget, a disabled source or a
  Store-blocked code, fall back to the GitHub Setup.exe and say why. Whether SmartScreen shows for that fallback: a
  script download carries no download mark (`docs/research.md`, "Distribution", tested 2026-11-19).

### GitHub Setup.exe and the Store build side by side

- Microsoft's guide for this case: "You can allow your users to use both versions of your application side-by-side,
  but you will have to manage conflicts between the application and will be responsible for syncing the data between
  the 2 versions." The recommended move: the unpackaged app installs the Store app silently (`AppInstallManager` with
  the 12-character Store ID, a free entitlement, `StartProductInstallAsync`), launches it through
  `shell:AppsFolder\<PackageFamilyName>!<AppId>`, and the Store app moves the data and runs the unpackaged uninstaller
  (`UninstallString` from the Uninstall registry key). The unpackaged side finds the Store build with
  `GetPackagesByPackageFamily`. Pins move with `rescap3:DesktopAppMigration` (`windows.desktopAppMigration`). Read in
  the transition guide above (ms.date 2024-02-15, updated 2026-03-10), 2026-11-21. The guide's Uninstall key is under
  HKLM; Velopack writes its own under HKCU (section 1, "Uninstall registry key").
- What each side sees (from the docs; not tested): the packaged app's HKCU reads are merged with the real HKCU ("For
  reading, this hive is merged with the unvirtualized HKCU", behind-the-scenes page), so it can read the Velopack
  Uninstall entry and the Run value; its HKCU writes stay private. The unpackaged app sees the package only through
  the package APIs. The two install folders are separate (`WindowsApps` and `%LOCALAPPDATA%\HaikAsatryan.Wakeshot`).
- Risk for Wakeshot (inference): both builds would start at sign-in (the Run value and the startup task) and both
  trays would write the same power settings, which is the "never run another keep-awake app" case in our own rules.
  So the Store build must find the GitHub build and stop or remove it, and the other way round.
- Velopack inside the Store build: package files are read-only ("Writes to files/folders in the app package aren't
  allowed"; behind-the-scenes page), so it cannot update itself in place; the Store build must turn Velopack's updater
  off and leave updates to the Store (inference). Policy 10.2.2 also forbids changing the product by dynamic inclusion
  of code.

### Partner Center refused the hidden second application (2026-12-01)

- **The refusal.** Package validation of the 1.0.0.0 bundle (SHA-256 `c5f45031...`, the one the tag's Release run
  made; file hash read here) in Partner Center, seen 2026-12-01: "specifies a headless app. You
  don't have permission to create a headless app. Please update AppListEntry="none" in the AppxManifest file and also
  ensure you have the waiver "HeadlessAppBypass" associated to this app." The manifest had two applications: `App`,
  the tray, and `Cli`, `wakeshot.exe`, with `AppListEntry="none"` and the alias. That the second one caused it is
  **inferred**: the next bundle, with the one application, passed (last bullet). `makeappx` packed that manifest
  without a warning, and WACK only failed its optional "Application count" on that shape (`docs/research.md`, "WACK on
  the Store bundle (2026-11-27)"), so neither tells what the Store's upload check refuses.
- Others ship hidden applications in Store packages (App Installer's `winget`, the Store's own `store.exe`,
  `OpenAI.Codex`: `Get-AppxPackage` says SignatureKind `Store` and the manifests say `AppListEntry="none"`, read on the
  test laptop, 2026-12-01). Whether they hold that waiver is **not verified**.
- **The alias can sit on the visible application.** An extension may name its own `Executable`, "The relative path to
  the executable to start when the alias is invoked"; the example is `uap3:Extension
  Category="windows.appExecutionAlias" Executable="exes\launcher.exe" EntryPoint="Windows.FullTrustApplication"` around
  `desktop:ExecutionAlias`, and "You can only specify a single app execution alias for each application in the package".
  Read in https://learn.microsoft.com/en-us/windows/apps/desktop/modernize/desktop-to-uwp-extensions (ms.date
  2026-09-27), 2026-12-01.
- **`EntryPoint` beside `uap10` attributes.** "If they're not specified on Extension, then they're inherited from the
  parent Application"; `EntryPoint="windows.fullTrustApplication"` is "equivalent to
  uap10:RuntimeBehavior="packagedClassicApp", uap10:TrustLevel="mediumIL""; both together are redundant and "it's an
  error if they contradict". Read in
  https://learn.microsoft.com/en-us/uwp/schemas/appxpackage/uapmanifestschema/element-f-application (ms.date
  2026-06-05), 2026-12-01. `uap3:Extension` takes `Executable`, `EntryPoint`, `uap10:RuntimeBehavior`,
  `uap10:TrustLevel` and `uap11:Subsystem` ("In most cases this should be left as the default"):
  https://learn.microsoft.com/en-us/uwp/schemas/appxpackage/uapmanifestschema/element-uap3-extension (ms.date
  2026-06-05), same day. `uap3:AppExecutionAlias` lists no attributes there.
- **Seen in Store packages** on the test laptop, 2026-12-01 (their `AppxManifest.xml`): Windows Terminal 1.25.3131.0
  has one application, `App` (`WindowsTerminal.exe`), with the alias extension `Executable="wt.exe"
  EntryPoint="Windows.FullTrustApplication"`; AMD Radeon Software 10.26.10208.0 has the same shape with
  `launcherrsxruntime.exe`. Both alias exes are GUI exes (PE subsystem 2). Among the current user's packages, no alias
  starts a console exe from an application whose own exe is a GUI one, so that mix had no example. It works in our own
  install (`docs/research.md`, "The alias on the one app, sideloaded (2026-12-01)"). `wakeshot.exe` is a console exe
  (subsystem 3), `wakeshot-tray.exe` a GUI one (2); both read from the CI exes.
- **Wakeshot's manifest since**: one application, `App`, with the startup task and that alias extension. Packed with
  `pack-msix.ps1 -Version 1.0.0` from the exes of the tag's Release run (46516031097), 2026-12-01: makepri and
  makeappx 10.0.26100.9457 gave exit 0 and no warning for x64, ARM64 and the bundle (3,565,703 bytes, SHA-256
  `a75a908301e1dfb3bbcc16182f2a173785a37141934626f57f138367a3aa577f`). Against the refused bundle, compared file by
  file for each CPU: only `AppxManifest.xml` and `AppxBlockMap.xml` differ; both exes and `resources.pri` are the same
  bytes. The two new manifests differ only in `ProcessorArchitecture`. Nothing was installed for that. The Store took
  the bundle (draft upload, package validation: only the expected approval warning for `runFullTrust`, seen in
  Partner Center, 2026-12-01). How the alias behaves in an install (console output, exit codes, the startup task's state
  after a `wakeshot` call): `docs/research.md`, "The alias on the one app, sideloaded (2026-12-01)".

### Other things that could block a Store build

- Version numbers: "the last (fourth) section of the version number is reserved for Store use and must be left as 0
  ... The other sections must be set to an integer between 0 and 65535 (except for the first section, which cannot be
  0)." Read in https://learn.microsoft.com/en-us/windows/apps/publish/publish-your-app/msix/app-package-requirements
  (ms.date 2022-10-30, updated 2026-08-24), 2026-11-21. Wakeshot is `0.1.0` today, so the Store package needs a
  different scheme (for example 1.x) or a mapping.
- x64 and ARM64: an `.msixbundle` (or `.msixupload`) holds one package per architecture; every package in a bundle
  must have the same manifest except `ProcessorArchitecture`. Package limit 25 GB. Same page. Building it takes
  `makeappx bundle`: tried since, it works (`makeappx bundle /bv`, signed and installed in a test package, section 6;
  and the real x64 and ARM64 packages, `packaging/msix/pack-msix.ps1`, `docs/research.md`, "MSIX package logos,
  listing images and the pack script").
- Identity: `Identity Name`, `Publisher` and `PublisherDisplayName` must match "View app identity details" in Partner
  Center, case-sensitive. Same page. So Partner Center, not we, fixes the family name and its hash suffix.
- Listing: at least one screenshot (desktop: PNG, 1366 x 768 or larger); a 300 x 300 tile icon is strongly
  recommended, else the package logo is used. Read in
  https://learn.microsoft.com/en-us/windows/apps/publish/publish-your-app/msix/screenshots-and-images (ms.date
  2025-01-24), 2026-11-21. More listing sizes are in `launch.md` section 3. Armenian (`hy`, `hy-am`), Russian and
  English are Store listing languages (package requirements page).
- Age rating: a free IARC questionnaire on the first submission; "we share your publisher display name and email
  address with IARC". Read in https://learn.microsoft.com/en-us/windows/apps/publish/publish-your-app/msix/age-ratings
  (ms.date 2026-08-21), 2026-11-21.
- Privacy policy URL: required (policy 10.5.1 above). A page on the GitHub Pages site would do; it should say
  Wakeshot reads local files (agent status files, its own state) and sends nothing (suggestion).
- Clean uninstall (policy 10.2.7) against the guard: section 6 showed the Explorer-parented guard keeps running after
  removal, from `WindowsApps\Deleted`. A reviewer may not see it, but it does not fit "cleanly uninstall"; the guard
  should notice the removal and exit after its restore (inference, design point).
- No NT service or driver (policy 10.2.4) and no `allowElevation`, so those rules do not apply.

## Sources

Sections 1 to 5, all read 2026-11-03. The URLs of sections 6 and 7 (read 2026-11-21) sit next to each fact.

- Velopack docs: https://docs.velopack.io/getting-started/rust, https://docs.velopack.io/integrating/hooks,
  https://docs.velopack.io/packaging/installer, https://docs.velopack.io/packaging/channels,
  https://docs.velopack.io/reference/cli/content/vpk-windows, https://docs.velopack.io/reference/cli/content/setup-windows,
  https://docs.velopack.io/reference/cli/content/update-windows
- Velopack source (branch `develop`): https://github.com/velopack/velopack, files `src/lib-rust/src/app.rs`,
  `src/lib-rust/src/constants.rs`, `src/lib-rust/src/sources/github.rs`, `src/bins/src/commands/install.rs`,
  `uninstall.rs`, `apply_windows_impl.rs`, `src/bins/src/windows/registry.rs`, `src/bins/src/windows/util.rs`,
  `src/bins/src/shared/util_windows.rs`
- Crate docs: https://docs.rs/velopack/1.2.161/velopack/
- winget: https://learn.microsoft.com/en-us/windows/package-manager/package/windows-package-manager-policies,
  https://github.com/microsoft/winget-pkgs/blob/master/doc/Validation.md,
  https://github.com/microsoft/winget-pkgs/blob/master/doc/ValidationFailureGuide.md,
  manifests `manifests/f/Flowersauce/FSClicker/1.4.0` and `manifests/p/ptmrio/phrasevault/4.0.0`,
  https://github.com/microsoft/winget-pkgs/issues/323262, https://github.com/microsoft/winget-cli/issues/6527
- SignPath: https://signpath.org/terms, https://docs.signpath.io/trusted-build-systems/github,
  https://docs.signpath.io/artifact-configuration/reference
- SignPath applicant reports: https://github.com/JUhalt/PaperRoute-Tracker/issues/216,
  https://github.com/wslkit/skrog/issues/358, https://github.com/geevensingh/DiffViewer/issues/17,
  https://zenn.dev/shm_7ec/articles/signpath-oss-code-signing
- GitHub: https://docs.github.com/en/actions/reference/runners/github-hosted-runners,
  https://docs.github.com/en/actions/reference/limits,
  https://docs.github.com/en/billing/concepts/product-billing/github-actions
- Scoop: https://github.com/ScoopInstaller/Scoop/wiki/App-Manifests,
  https://github.com/ScoopInstaller/.github/blob/main/.github/CONTRIBUTING.md,
  `ScoopInstaller/Extras/.github/ISSUE_TEMPLATE/package-request.yml`, `ScoopInstaller/Extras/bucket/stranslate.json`
