# Microsoft Store releases

How a release reaches the Microsoft Store, how to turn the automatic path on, how to renew its key, and the manual
upload for when the automatic path cannot be used. The Store build's design: `docs/architecture.md` section 6, "The
Store build's package", and section 10 for the release job.

| File | What it is |
|---|---|
| `../msix/` | The package: manifest template, logos, `pack-msix.ps1` (`../README.md`, "Store package") |
| `listing/en.md` | The listing text, pasted into Partner Center by hand |
| `certification.md` | The `runFullTrust` justification and the notes for testers |
| `screenshots/`, `images/` | The listing's screenshots and its 300 x 300 tile |

Store ID `9P150C6R0511`, package `Haik.Wakeshot`. The listing text is not automated: it changes rarely, and Partner
Center takes it by hand.

## How a Store release happens

1. A pushed `v*` tag runs the Release workflow (`.github/workflows/release.yml`). Each build job also builds the Store
   flavor of both exes for its CPU: `-p wakeshot-tray -p wakeshot-cli --no-default-features --features
   wakeshot-tray/store`, so the tray links no Velopack.
2. The `bundle` job packs one `.msix` per CPU with `../msix/pack-msix.ps1`, bundles them into
   `Wakeshot_<X.Y.Z.0>_x64_arm64.msixbundle`, and keeps it as the run artifact `store-bundle` for 90 days. Every run
   does this, a manual dry run too. It is never a release asset: it is unsigned until the Store signs it, so no user
   could install it.
3. The `store` job runs after the GitHub release is published, for a stable version only (no `-` in it), and only
   while the repository variable `STORE_SUBMIT` is `true`. Otherwise it is skipped and the run stays green. A Store
   failure never holds back or undoes the GitHub release.
4. The job installs the Microsoft Store CLI (`msstore` 0.4.4, through `microsoft/microsoft-store-apppublisher` pinned
   to the commit of v1.4), turns its telemetry off and signs in with the four secrets below.
5. `msstore publish <the bundle> -id 9P150C6R0511 --noCommit` makes a draft submission from the last published one,
   with the new bundle in place of the old one. The rest is copied as it is: listing, What's new, screenshots, price,
   markets, and the publish mode.
6. The job sets the draft to go live as soon as it passes certification (`TargetPublishMode` `Immediate`), the way
   Learn shows for changing a draft: `msstore submission get`, then `msstore submission update` with that one value
   changed. Only the first submission, made by hand, waits for your **Publish now** click.
7. `msstore submission publish` sends the draft in, `msstore submission poll` waits until the Store has taken it, and
   `msstore submission status` goes into the log. Then certification, up to three business days, and the release goes
   live by itself.

Things to know:

- What's new stays the text of the last submission; the job does not change it. When it matters, change it in a
  submission made in Partner Center.
- `msstore publish` deletes a pending draft and starts again from the last published submission. Do not leave a draft
  in Partner Center when a stable tag goes out.
- Never submit a pre-release or a `0.x` bundle: `pack-msix.ps1` warns about both, and the Store refuses a version that
  starts with 0. The `store` job never runs for a pre-release.

When the `store` job fails:

| What the log says | What happened | What you do |
|---|---|---|
| "one retry with --priceId Free" | The Store sent back a base price of `Base` or none, which the CLI refuses to send back. Wakeshot is free, so the job retried once with `Free` | Nothing, if the retry passed |
| "An earlier Store submission is still in certification or waiting to go live" | The Store takes one submission at a time | Wait until Partner Center shows it published (or select **Publish now**), then rerun the job |
| "these secrets are not set" | `STORE_SUBMIT` is `true` but a secret is missing | Set it ("Turn it on", step 6), then rerun the job |
| "The draft with the new bundle stays in Partner Center" | Reading, changing or sending the draft failed; the draft is not in certification | Rerun the job (its upload deletes that draft and starts again), or finish the draft in Partner Center: publish date as soon as it passes certification, then **Submit** |
| "msstore submission poll exited" | The Store did not take the submission in | Partner Center shows why on the submission's page |
| anything else | The CLI's own lines above it say why | Fix it and rerun, or use the manual upload below |

To rerun: GitHub > Actions > Release > the run > **Re-run jobs** > **Re-run failed jobs**. Only the failed jobs run
again; the GitHub release is left as it is. The rerun takes `store-bundle` from the first attempt (GitHub keeps a
run's artifacts across attempts; not tried on this repo yet).

## Turn it on

Once. The tenant and the app registration can be made any time; `STORE_SUBMIT` waits until the first submission is
live, because Microsoft requires the first submission, with the age rating, in Partner Center, and the app "must
already be published and live in Microsoft Store" before the CLI can update it (Learn, read 2026-11-21). Exact labels
come from Learn pages read 2026-11-21; where a label was not seen, the step says so. "Seen 2026-11-30" is what the repo
owner saw in Partner Center that day.

1. Open https://partner.microsoft.com/dashboard, select the gear icon (top right), then **Account settings**, then
   **Tenants**.
2. Select **Create Microsoft Entra ID**. In the wizard, pick a free directory name (for example `wakeshot`, which
   gives `wakeshot.onmicrosoft.com`) and a global admin user name and password for the new directory. This is a new
   account, not your Microsoft account; keep it in your password manager. The form also asks for a business name, an
   address and a card; an individual can fill it in (seen 2026-11-30). Finish the wizard and wait for the confirmation.
   It costs nothing (Learn); whether the card is charged was not seen. The new directory did not show in **Tenants** at
   first (seen 2026-11-30).
3. Go to **Account settings** > **User management** > the **Microsoft Entra applications** tab > **Add Microsoft Entra
   application** > **Create Microsoft Entra application**. Display name: `Wakeshot release`. Reply URL:
   `https://haikasatryan.github.io/wakeshot/`. **Next**. Role: **Manager**. **Create**. If Partner Center asks you to
   sign in to the new directory, use the account from step 2.
4. Select the application's name. Copy the **Tenant ID** and the **Client ID**. Select **Add new key**: it makes the key
   at once (seen 2026-11-30). Copy the **Key** then (it is shown only once); note its expiry date.
5. Find the **Seller ID**. Learn says the "Developer settings or Identifiers" page of **Account settings**, but
   **Identifiers** shows only the Windows publisher ID and the phone publisher ID, not the Seller ID (seen 2026-11-30).
   The owner found it after being sent to **Legal info**; the page that shows it was not seen by us, so its place is not
   verified.
6. In a terminal, set the four secrets; paste each value when asked:

   ```powershell
   gh secret set STORE_TENANT_ID -R HaikAsatryan/wakeshot
   gh secret set STORE_CLIENT_ID -R HaikAsatryan/wakeshot
   gh secret set STORE_CLIENT_SECRET -R HaikAsatryan/wakeshot
   gh secret set STORE_SELLER_ID -R HaikAsatryan/wakeshot
   ```

7. If step 3 refuses (for example, it says you need global administrator rights): sign in to
   https://entra.microsoft.com with the account from step 2, go to **App registrations** > **New registration**
   (name `Wakeshot release`, this directory only), then **Certificates & secrets** > **New client secret** (the
   longest lifetime offered) and copy its **Value**; the tenant ID is on **Overview**, the client ID on the app's
   page. Then in Partner Center **User management** > **Microsoft Entra applications** > **Add Microsoft Entra
   application** > select `Wakeshot release` > **Manager** > **Add**. Then step 6. If neither way works, releases use
   the manual upload below.
8. After the first submission is live in the Store:

   ```powershell
   gh variable set STORE_SUBMIT --body true -R HaikAsatryan/wakeshot
   ```

| Secret | What it is | Where it comes from |
|---|---|---|
| `STORE_TENANT_ID` | The Microsoft Entra tenant (directory) ID | The application's page in Partner Center (step 4), or **Overview** in the Entra admin center |
| `STORE_CLIENT_ID` | The application (client) ID of `Wakeshot release` | The application's page (step 4) |
| `STORE_CLIENT_SECRET` | The application's key | **Add new key** (step 4) or **New client secret** (step 7); shown once |
| `STORE_SELLER_ID` | The Partner Center account's Seller ID | Found by way of **Legal info**, not on **Identifiers** (step 5; the exact page is not verified) |

Only the job's sign-in step reads the secrets, from the environment; no step prints them, and GitHub masks them in
the log. To turn the automatic path off: `gh variable delete STORE_SUBMIT -R HaikAsatryan/wakeshot`.

## Renew the client secret

The key expires; its expiry date shows next to it. Before that date:

1. Partner Center > gear > **Account settings** > **User management** > **Microsoft Entra applications** > `Wakeshot
   release` > **Add new key**; copy the key. If the application was made in the Entra admin center (step 7 above):
   https://entra.microsoft.com > **App registrations** > `Wakeshot release` > **Certificates & secrets** > **New
   client secret**; copy its **Value**.
2. `gh secret set STORE_CLIENT_SECRET -R HaikAsatryan/wakeshot` and paste it.
3. Remove the old key on the same page.

With an expired key the job fails at sign-in or at publish (the exact message was not seen). Renew the key, then
rerun the job.

## Manual upload (the fallback)

For a release the job cannot send: no tenant or app registration, a key problem, the CLI broken, or a release from
before `STORE_SUBMIT` was on. The first submission is not this list: it is made by hand in Partner Center, with every
page and the age rating (`listing/en.md` and `certification.md` hold what to paste).

1. GitHub > **Actions** > **Release** > the run of the tag > **Artifacts** > `store-bundle`. Download and unzip it: it
   holds `Wakeshot_<X.Y.Z.0>_x64_arm64.msixbundle`. GitHub keeps it 90 days; after that, a manual run of Release on
   the tag packs it again (a dry run, it publishes nothing).
2. Partner Center (https://partner.microsoft.com/dashboard) > **Apps and games** > Wakeshot > start a new submission.
   It copies the last published one.
3. **Packages**: upload the `.msixbundle` and wait until it is validated.
4. Remove the old package (the earlier version's bundle) from the list, so only the new bundle is left.
5. **Store listings** > English > **What's new in this version**: the release notes from the release's GitHub page
   (https://github.com/HaikAsatryan/wakeshot/releases), at most 1500 characters.
6. **Pricing and availability**: set the publish date so the submission goes live as soon as it passes certification
   (the copy may carry the first submission's manual publish; the exact label was not seen by us).
7. Leave the rest as copied. **Submit**. Certification takes up to three business days; then it goes live by itself.
