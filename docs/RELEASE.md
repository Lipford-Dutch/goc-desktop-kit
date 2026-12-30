# The release workflow

`.github/workflows/release-desktop.yml` turns one commit of an app into four
installers and, for a tag, attaches them to its GitHub release.

## Choose the workflow commit

You can use this workflow while keeping your existing shell. Choose the
latest stable tag from the [kit tags](https://github.com/Lipford-Dutch/goc-desktop-kit/tags).
Read this guide at that tag. In a clone of the kit, fetch the tags and
replace `<tag>` with the one you chose, including the leading `v`.

```bash
git fetch --tags
git rev-parse 'refs/tags/<tag>^{commit}'
```

Use the full 40-character result for `<commit>` in the app's caller below.
The command follows an annotated tag to its commit. If you also use the
[shell crate](SHELL.md), its Cargo dependency takes the tag itself.

## What an app has

A caller, `.github/workflows/release-desktop.yml`:

```yaml
name: Release Desktop

on:
  push:
    tags: ['v*']
  workflow_dispatch:
    inputs:
      release_tag:
        description: 'Existing tag to build and publish (empty: a dry run of this branch)'
        default: ''
        type: string
      compare_with:
        description: 'Published tag to compare the installers with'
        default: ''
        type: string

permissions:
  contents: read

concurrency:
  group: release-desktop-${{ inputs.release_tag || github.ref_name }}
  cancel-in-progress: false

jobs:
  checks:
    uses: ./.github/workflows/ci.yml # The app's tests: nothing is built before they pass.

  desktop:
    needs: checks
    permissions: # For the publish job only. The others can read and no more.
      contents: write
      actions: read
    uses: Lipford-Dutch/goc-desktop-kit/.github/workflows/release-desktop.yml@<commit>
    with:
      product: Penciled
      artifact_prefix: Penciled
      release_tag: ${{ inputs.release_tag }}
      compare_with: ${{ inputs.compare_with }}
      wait_for_release: true
    secrets:
      APPLE_CERT_P12: ${{ secrets.APPLE_CERT_P12 }}
      APPLE_CERT_PASSWORD: ${{ secrets.APPLE_CERT_PASSWORD }}
      APPLE_SIGN_IDENTITY: ${{ secrets.APPLE_SIGN_IDENTITY }}
      APPLE_ID: ${{ secrets.APPLE_ID }}
      APPLE_TEAM_ID: ${{ secrets.APPLE_TEAM_ID }}
      APPLE_NOTARY_PASSWORD: ${{ secrets.APPLE_NOTARY_PASSWORD || secrets.PPLE_NOTARY_PASSWORD }}
      AZURE_CLIENT_ID: ${{ secrets.AZURE_CLIENT_ID }}
      AZURE_CLIENT_SECRET: ${{ secrets.AZURE_CLIENT_SECRET }}
      AZURE_TENANT_ID: ${{ secrets.AZURE_TENANT_ID }}
```

And a composite action, `.github/actions/desktop-stage/action.yml`, that puts
the app's server in `desktop/src-tauri/resources` on each system. It gets one
input, `label`: the tag, or `dev-<commit>`.

And `desktop/boot-check.sh`, which gets the folder that holds `resources/` in an
installed copy, starts the server from it on a data folder of its own, checks
that it answers, stops it and starts it again. An app with background jobs stops
the server in the middle of one and checks that the next start finishes it.
`example/boot-check.sh` does. It must not write to the folder it is given.

An app whose server compiles code as it runs, or loads extensions, as Ruby and
Elixir do, also passes `entitlements`: the path of a plist in the app. Every
program in the Mac app is signed with it, and no library. The kit accepts
`allow-jit`, `allow-unsigned-executable-memory` and `disable-library-validation`
and refuses the rest. The check job fails if a program has any other set.

The kit signs what it is given and removes nothing. An app that bundles `.gem`
archives or `.dSYM` folders deletes them in its stage action, or Apple refuses
the unsigned programs inside them.

`wait_for_release` is for an app whose release is made by another of its
workflows. Without it the kit makes the release itself.

## What it does

| Job | Runs | Has |
|---|---|---|
| Decide what to build | Kit scripts | Nothing |
| Build (macOS, Windows, Linux) | The app's code and its dependencies | Nothing |
| Sign (macOS, Windows) | Kit scripts at the pinned commit | The signing secrets |
| Check (macOS, Windows, Linux) | Kit scripts, the installers, and the app's boot check | Nothing |
| Publish | Kit scripts at the pinned commit | Write access to the app's releases |

- **A tag is what gets built**, whether it was pushed or named by hand. A run
  by hand that publishes must be started from the default branch.
- **No tag is a dry run**: the same jobs, with nothing published. It signs if
  the caller passed the secrets, and otherwise puts "unsigned" in the names.
- **The version** in `tauri.conf.json`, `Cargo.toml` and `Cargo.lock` must be
  the same, and must be the tag's.
- **A release is all four files and their checksums, or none.** A file on a
  published release is never replaced: the run fails and uploads nothing. A run
  that broke off can be run again; what it had uploaded is recognised.
- **The checks** open each installer, fail if a program in it links to a library
  that is neither in it nor part of the system, and run the app's boot check
  from it. On macOS that runs with Homebrew's folders unreadable, because a
  library the server opens by its path is not in any list of links. On Windows a
  library opened that way is found only if the boot check makes the server use
  it.

## Proving a change

In the app's Actions tab, choose **Release Desktop**, then **Run workflow**.
Select the branch to test. Leave `release_tag` empty and set `compare_with`
to the app's last published tag. Run the workflow and review the Mac,
Windows and both Linux installers before publishing. Each check job's
summary shows every file, name, signature, entitlement and setting that differs
from that release. The older release is only described: it may be from before a
rule the new one must meet. Signed files and compiled programs always differ in their hashes;
names, identifiers, publisher and the list of files should not.
