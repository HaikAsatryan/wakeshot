# Packaging

How Wakeshot becomes a Velopack release, and how to cut one.

| File | What it does |
|---|---|
| `pack.ps1` | Packs one CPU: copies `wakeshot-tray.exe`, `wakeshot.exe` and the notice icon `assets/wakeshot-notice.png` into a staging folder and runs `vpk pack`. Writes `Setup.exe`, the full package, a delta when an earlier release is given, the portable zip and the release index. |
| `smoke-test.ps1` | Installs a `Setup.exe` silently, checks what it left, uninstalls silently and checks that it is all gone. |
| `e2e.ps1` | Installs, updates and uninstalls for real on a PC, with a journaled hold on a throwaway plan copy at each step, and checks that the PC is left as it was. Run it unelevated; `Get-Help ./packaging/e2e.ps1` says how. |
| `e2e-update.ps1` | Runs the update path on a real install of debug builds: an update in a local feed waits while Keep awake holds and applies once it ends; Setup over the install and an uninstall, each during a hold, put the power values back. Run it unelevated; `Get-Help ./packaging/e2e-update.ps1` says how. |
| `store-e2e.ps1` | Installs the Store build from a locally signed package and checks it with real power writes on a throwaway plan copy: holds, `wakeshot run` through the alias, a removal, a reset and an update during a hold, and the guard when the tray or the restore fails. Run it elevated; `Get-Help ./packaging/store-e2e.ps1` says how. |
| `install-script-test.ps1` | Runs the install command's script, `site/install.ps1`, as `irm \| iex` does, against a fake release on a local server, in the PowerShell that runs it. It starts nothing and installs nothing. CI runs it in Windows PowerShell 5.1 and PowerShell 7 on both CPUs. |
| `../.github/workflows/release.yml` | On a `v*` tag: build, test, pack and smoke-test both CPUs, then publish one GitHub release. The `bundle` job packs the Store bundle and keeps it as the run artifact `store-bundle`; for a stable tag with `STORE_SUBMIT` on, the `store` job sends it to the Microsoft Store (`store/README.md`). By hand: the same as a dry run that uploads and publishes nothing. |
| `winget/` | The winget manifest templates and the script that fills them from a release (`winget/README.md`). |
| `msix/` | The Microsoft Store package: the manifest template, the logos and `pack-msix.ps1` ("Store package" below). |
| `store/` | How a release reaches the Microsoft Store, turning that on, and the manual upload (`store/README.md`); and what goes into Partner Center by hand: the listing text, the certification notes, the screenshots, and `images/` (the listing's 300 x 300 tile). |

Release values: pack id `HaikAsatryan.Wakeshot`, title `Wakeshot`, authors `Haik Asatryan`, main exe
`wakeshot-tray.exe`, channels `win-x64` and `win-arm64`, a Start menu shortcut only. Release files per CPU, with
`<cpu>` `x64` or `arm64`:

- `HaikAsatryan.Wakeshot-win-<cpu>-Setup.exe` (no version in the name)
- `HaikAsatryan.Wakeshot-<version>-win-<cpu>-full.nupkg`, and `-delta.nupkg` from the second release on
- `HaikAsatryan.Wakeshot-win-<cpu>-Portable.zip`
- `releases.win-<cpu>.json`, the index the installed app reads to find updates

And one for both CPUs: `SHA256SUMS.txt`, the SHA-256 of each Setup, portable zip and package in `sha256sum`'s format.
The install command (`site/install.ps1`) installs nothing without it. Each build job writes its CPU's part,
`SHA256SUMS-<cpu>.txt`, so a dry run checks it too; the upload job joins the two.

## Pack on this PC

Needs `vpk` 1.2.161 (`dotnet tool install -g vpk --version 1.2.161`), the same version as the `velopack` crate.

```powershell
cargo build --release --locked --target x86_64-pc-windows-msvc -p wakeshot-tray -p wakeshot-cli
./packaging/pack.ps1 -Version 1.0.0 -Cpu x64 -ExeDir target/x86_64-pc-windows-msvc/release -OutDir <new folder> -Icon assets/wakeshot.ico
```

- `-OutDir` must be new or empty, so an old file never passes for a new one.
- `-PreviousDir <folder>` takes earlier full packages for the delta (`vpk download github` writes such a folder).
- The script checks each exe is built for `-Cpu`, refuses a version with build metadata (`+...`), and refuses to run
  while any `VPK_*` variable is set: `vpk` reads every one as a pack option.
- It refuses to pack without the notice icon: the install and updated hooks point the notice header at it, and
  without it every notice header shows a plain square. `-NoticeIcon <file>` takes another file; it still ships as
  `wakeshot-notice.png`.
- Never set `RUSTFLAGS` for the build: it drops the static CRT.

`smoke-test.ps1` runs only where it finds no trace of Wakeshot (the install folder, the data folder, the uninstall
key, the Run or RunOnce value, the Path entry, the notice app id key, the shortcut), and refuses otherwise (exit 2):
the uninstall deletes the data folder, and a journal in it would make the hooks restore power settings.
CI runners are clean. Where Wakeshot is not installed but its data folder is there, `e2e.ps1` covers the same ground:
it moves that folder aside first.

## Cut a release

1. Pick the version. `X.Y.Z` is a normal release. `X.Y.Z-rc.N` (any SemVer pre-release part) becomes a GitHub
   pre-release: Velopack's GitHub feed skips it unless the app asks for pre-releases, and it never goes to winget.
   Velopack writes only `X.Y.Z` to Apps and Features, so an installed `0.1.0-rc.1` shows there as `0.1.0`.
2. Set `[workspace.package] version` in the root `Cargo.toml`, then run `cargo update --workspace` so `Cargo.lock`
   follows (every build uses `--locked` and fails on a stale lock). Commit both and push to `main`. Wait for CI.
3. Optional dry run: GitHub, Actions, Release, Run workflow, on `main`. It builds, packs and smoke-tests both CPUs and
   uploads nothing. The packs are kept 7 days as run artifacts. It packs against the last release for the delta, so
   it fails at Pack while the `Cargo.toml` version is not above the last release's.
4. Tag that commit and push the tag:

   ```powershell
   git tag v1.0.0
   git push origin v1.0.0
   ```

   The run fails at once when the tag is not `v` plus the `Cargo.toml` version.
5. After the run:
   - The release page shows both `Setup.exe` files, both portable zips, both full packages (and deltas),
     `releases.win-x64.json`, `releases.win-arm64.json` and `SHA256SUMS.txt`. It is published, not a draft, and
     marked pre-release only for an `-rc` version.
   - The release text is empty: write the notes on GitHub, or add `--releaseNotes` to `pack.ps1` once there is a
     notes file per version.
   - For a normal release with `WINGET_SUBMIT` on, the winget job opens the winget-pkgs pull request
     (`winget/README.md`).
   - Every run keeps the Store bundle as the run artifact `store-bundle`; for a normal release with `STORE_SUBMIT` on,
     the store job sends it to the Microsoft Store (`store/README.md`, which also has the manual upload).

If the run fails after the x64 upload, a draft release with that tag is left. Delete the draft (not the tag) on the
releases page, then re-run the failed jobs: an upload without `--merge` refuses a release that already exists.

## What the smoke test checks

After `Setup.exe --silent` (what winget runs): exit 0; `Update.exe`, `Wakeshot.exe`, `current\wakeshot-tray.exe`,
`current\wakeshot.exe`, `current\sq.version`; the Start menu shortcut points at `current\wakeshot-tray.exe`; the
uninstall key has `DisplayName` `Wakeshot`, `Publisher` `Haik Asatryan`, `DisplayVersion` equal to the version's three
numbers (winget compares it with the manifest), and a `QuietUninstallString`; the Run value `Wakeshot` is the quoted
tray exe and `--signin`; the user Path has the `current` folder; the notice app id key
`HKCU\Software\Classes\AppUserModelId\velopack.HaikAsatryan.Wakeshot` has `DisplayName` `Wakeshot` and `IconUri`
naming `current\wakeshot-notice.png`, both `REG_EXPAND_SZ`, and that file is `assets/wakeshot-notice.png`; the install
hook's start line is in `%LocalAppData%\Wakeshot\logs\wakeshot.log`; `wakeshot.exe` with no arguments exits 0 (the
winget pipeline runs installed exes that way).

After the `QuietUninstallString` (what Apps and Features and winget run): exit 0; the install folder, the uninstall
key, the Run and RunOnce values, the notice app id key, the Path entry, the shortcut and the data folder are gone, and
the user Path has its old type and bytes.

The notice app id checks catch an installed package whose hook no longer writes that key, which nothing else would
show: every notice still comes, with a plain white square in its header.

The install hook's log line is the only proof that the tray runs Velopack's hooks: `vpk pack` does not check it. So a
dry run fails if the tray stops calling `VelopackApp`.

## Store package

The Store build is an MSIX bundle: one `.msix` per CPU, both in one `.msixbundle`, which Partner Center takes and the
Store signs. The design: `docs/architecture.md` section 6, "The Store build's package".

| File | What it is |
|---|---|
| `msix/AppxManifest.template.xml` | The manifest. Identity `Haik.Wakeshot`, Publisher `CN=FB1CFE2F-1735-4355-ACAD-29AD439EAEE3` and publisher name `Haik Asatryan`, exactly as Partner Center shows them. Windows 11 24H2 (`10.0.26100.0`) or later. The tray (`App`) with the startup task `WakeshotStartup`, the command (`Cli`) hidden from Start behind the alias `wakeshot.exe`, Store updates deferred while it runs, and `runFullTrust` as the only capability. The script fills `{{VERSION}}` and `{{ARCH}}`. |
| `msix/Assets/` | The logos: `Square44x44Logo` at the 14 target sizes, each plain, `altform-unplated` and `altform-lightunplated`, and `Square44x44Logo`, `Square150x150Logo` and `StoreLogo` at scales 100, 125, 150, 200 and 400. |
| `msix/priconfig.xml` | makepri's settings for `resources.pri`, which maps each logo name in the manifest to those files. |
| `msix/pack-msix.ps1` | Packs one CPU, or bundles two packages. |
| `store/images/app-tile-300.png` | The listing's 300 x 300 app tile icon, uploaded in Partner Center. |

The logos and the tile are the app icon, written by the art code, never by hand. After an art change:
`cargo test --locked -p wakeshot-windows tray::art::write_art_files -- --ignored`. Golden tests fail while a file
differs from the art, and while `msix/Assets/` holds a file the art does not write: the script packs that folder whole.

### Pack on this PC

Needs the Windows SDK (makeappx and makepri; the script takes the newest SDK that has both).

```powershell
cargo build --release --locked --target x86_64-pc-windows-msvc --target-dir target/store -p wakeshot-tray -p wakeshot-cli --no-default-features --features wakeshot-tray/store
cargo build --release --locked --target aarch64-pc-windows-msvc --target-dir target/store -p wakeshot-tray -p wakeshot-cli --no-default-features --features wakeshot-tray/store
./packaging/msix/pack-msix.ps1 -Version 1.0.0 -Cpu x64 -ExeDir target/store/x86_64-pc-windows-msvc/release -OutDir <new folder x64>
./packaging/msix/pack-msix.ps1 -Version 1.0.0 -Cpu arm64 -ExeDir target/store/aarch64-pc-windows-msvc/release -OutDir <new folder arm64>
./packaging/msix/pack-msix.ps1 -Version 1.0.0 -Bundle <x64>/Wakeshot_1.0.0.0_x64.msix, <arm64>/Wakeshot_1.0.0.0_arm64.msix -OutDir <new folder>
```

- The builds are the Store flavor: the tray without Velopack (`docs/architecture.md` section 2), in a folder of their
  own, `target/store`, so they never replace the GitHub build's exes. Both flavors at once fail on purpose, so never
  `--all-features`. The Store flavor needs no clang for ARM64: only Velopack's tree builds `ring`.
- `X.Y.Z` packs as `X.Y.Z.0`: the Store keeps the fourth number. A pre-release such as `1.0.0-rc.1` packs as
  `1.0.0.0` too, and a version that starts with `0` packs as it is; both print a warning and must never go to the
  Store.
- Like `pack.ps1`, it checks each exe is built for `-Cpu`, refuses build metadata (`+...`) and wants a new or empty
  `-OutDir`. Any error or warning from makepri or makeappx stops it.
- Bundle mode checks the two packages hold the same manifest but for the CPU, one x64 and one ARM64, at `-Version`.
  Run it from a PowerShell 7 prompt or script: `pwsh -File` does not read `-Bundle a, b` as two files.
- To read what a bundle holds: `makeappx unbundle /p <bundle> /d <new folder>`, then `makeappx unpack` each `.msix`.
- `-Sign <thumbprint>` signs the output with a certificate from `Cert:\CurrentUser\My` whose subject is the
  manifest's Publisher, for a local sideload test only (`docs/research/distribution.md`, section 6, has the
  self-signed certificate commands). For a sideload of the bundle, sign only the bundle. It refuses to run in CI.

CI checks the Store flavor on both CPUs (`.github/workflows/ci.yml`: clippy, tests, no `velopack` in its tree). Every
Release run builds it, packs and bundles it the same way, and keeps the bundle as the run artifact `store-bundle`
(`store/README.md`).

## Signing

None in v1: no paid certificate (`docs/architecture.md`, decision 44). `release.yml` marks the two places SignPath
goes later: the exes before `vpk pack` (the release feed records each package's hash), and `Setup.exe` after it.
