# The release workflow

`.github/workflows/release-desktop.yml` turns one commit of an app into four
installers. By default it attaches them to a tagged release. It publishes a
release that it made itself, and never marks one Latest: a person does.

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
    uses: Lipford-Dutch/goc-desktop-kit/.github/workflows/release-desktop.yml@<commit> # v0.1.0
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

On macOS the whole boot check runs with Homebrew hidden. Even an allow-default
sandbox blocks the setuid `/bin/ps`. For checks that need it, set
`macos_lifecycle_check: true` under `with` and put `macos-lifecycle-check.sh`
beside `boot-check.sh` in `desktop_dir` (default `desktop`). Keep the full boot
check in place. After it passes, the same check job runs the second script with
`/bin/bash` outside the sandbox, without signing secrets or checkout credentials.
Its only argument is the same read-only `Contents/Resources` folder on the
mounted app. Use fresh data and stop what you start before returning. A missing
script or nonzero exit fails the check. The image is detached afterwards.
This is off by default and never runs on other systems or when describing an
older release.

And `desktop/server-version.sh`, which gets the same folder, asks the server in it
for its version and prints that and nothing else: one line, without the app's
name. `example/server-version.sh` does. It must ask the server, for the version
that the app itself shows. A file that only the stage action wrote proves nothing.
It gets no setting of the run, and must end without an error within a minute.
The caller says which line that is, and the kit compares it whole:

| `server_version` | For an app whose server | Dry run | Tag v0.4.0 |
|---|---|---|---|
| `label` (default) | is stamped with the label the stage action gets | `dev-1a2b3c4` | `v0.4.0` |
| `app` | has its version in its own code | `0.4.0` | `0.4.0` |
| `app-commit` | also knows its commit | `0.4.0 1a2b3c4` | `0.4.0 1a2b3c4` |

`0.4.0` is the version in `tauri.conf.json`, which must be the tag's. The commit
is its first seven characters: the script cuts the full id, because
`git rev-parse --short` can give more. A "v" in front may be left out.

- With `app` and `app-commit` a dry run proves what a tag will need: the line is
  the same.
- **`app` does not tell two commits of one version apart, and nothing else in the
  finished files does yet.** What speaks for the right commit then is only how
  they are made: from a checkout of that commit, with no older output there.
  Prefer `app-commit` once the server knows its commit.
- With `label` the server must hand the label on unread. One that treats a tag in
  a way of its own can be refused for the first time with the tag, after signing
  and before anything is published.

For example Rapport, whose server says `rapport 0.5.4 (commit 1a2b3c4)`, prints
`0.5.4 1a2b3c4`; and Penciled, whose server says `penciled v0.3.4`, prints
`v0.3.4`, and in a dry run `dev-1a2b3c4`.

And `own_shell: true` in the caller, if the desktop app does not use the
`goc-desktop` crate. Its program is then not asked for its version. The first job
fails if `Cargo.lock` says otherwise, in either case.

And `server_ends` in the caller: what becomes of the server if the app is killed.
`with-app`, the default, is for an app with `StopMethod::CloseInput`: the server
ends too. With the other ways it is `next-start`: the server runs on until the
app is started again, which stops it. This input came later than the others: a kit
whose `release-desktop.yml` does not have it refuses it.

**Add all this in the same pull request that pins a kit with this rule**
([#38](https://github.com/Lipford-Dutch/goc-desktop-kit/pull/38) or later), not
before and not after: with an older kit nothing runs the script and the inputs are
refused, and with this one the release stops in its first job without them.

**No cache may bring back an output folder:** not `target`, not the bundle folder
in it, not the app's `resources`. An installer of the last release would be there
beside the new one. The kit has no cache, and stops if `target` is there after
the stage action.

An app whose server compiles code as it runs, or loads extensions, as Ruby and
Elixir do, also passes `entitlements`: the path of a plist in the app. Every
program in the Mac app is signed with it, and no library. The kit accepts
`allow-jit`, `allow-unsigned-executable-memory` and `disable-library-validation`
and refuses the rest. The check job fails if a program has any other set.

The kit signs what it is given and removes nothing. An app that bundles `.gem`
archives or `.dSYM` folders deletes them in its stage action, or Apple refuses
the unsigned programs inside them.

**Who makes the release.** Set `publish: false` when the app publishes its own
files. The kit still builds, signs and checks them, even on a tag. It skips both
Publish and Rehearse publishing. Omit `release_notes`, `wait_for_release` and
`release_workflow` in this mode. The first job refuses notes, a request to wait
or a different release workflow.

In either mode a caller whose job is named `desktop` gets three upload IDs in
`needs.desktop.outputs.linux`, `needs.desktop.outputs.macos` and
`needs.desktop.outputs.windows`. Linux has both the AppImage and the deb.
The other two come from the signing jobs. These are the uploads the checks read.
A final job returns them together only after all four checks succeed, including
both Windows checks. A failed, cancelled or skipped check leaves all three empty.
The app's publish job must need `desktop`, require all three IDs and download
by `artifact-ids`. The app handles its own release notes and rehearsal.

With `publish: true` (the default) and `wait_for_release: true`, another workflow
of the app creates the release. The kit adds files once it is public.
With publishing enabled and no wait, the kit makes the release and needs
`release_notes` from the app's changelog. A job of the app writes that before the kit starts, which is also where
the app says that the tag is the version in its own code. The job stops if the
changelog has nothing about the version. In a dry run it gives the text of the
version it has:

```yaml
  preflight:
    runs-on: ubuntu-latest
    outputs:
      notes: ${{ steps.notes.outputs.text }}
    steps:
      # Check out the app, and check the tag.
      - id: notes
        run: |
          text="$(scripts/release-notes.sh)" # The app's own.
          end="$(openssl rand -hex 16)"
          printf 'text<<%s\n%s\n%s\n' "$end" "$text" "$end" >> "$GITHUB_OUTPUT"

  desktop:
    needs: [checks, preflight]
    with:
      release_notes: ${{ needs.preflight.outputs.notes }}
```

The first job stops without it, a dry run too. The text can have up to
100 kB.

**Keep publishing in the app until the following checks pass in a private
scratch repository.** Use `publish: false` to keep the entire upload in the app,
or `wait_for_release: true` if the kit only adds files to an existing public
release. These have never run against a real release, and a dry run
cannot prove them:

- `gh release create --draft`
- `gh release upload` to a draft
- `gh release edit --draft=false --latest=false`, and that GitHub then leaves the
  "Latest" mark where it was, also for an app's very first release
- that GitHub shows each change within half a minute
- that the notes come back as they were given

## What it does

| Job | Runs | Has |
|---|---|---|
| Decide what to build | Kit scripts | Nothing |
| Build (macOS, Windows, Linux) | The app's code and its dependencies | Nothing |
| Sign (macOS, Windows) | Kit scripts at the pinned commit | The signing secrets |
| Check (macOS, Windows, Linux) | Kit scripts, the installers, and the app's boot check | Nothing |
| Return checked uploads | After all four checks | No repository permissions |
| Rehearse publishing (dry run only) | Kit scripts at the pinned commit | Read access to the app's releases and runs |
| Publish | Kit scripts at the pinned commit | Write access to the app's releases |

- **A tag is what gets built**, whether it was pushed or named by hand. A run
  by hand that publishes must be started from the default branch.
- **No tag is a dry run**: the same jobs, with nothing published. It signs if
  the caller passed the secrets, and otherwise puts "unsigned" in the names. It
  also rehearses publishing when `publish` is true. It resolves the newest tag and
  runs the publish script, but notes what that would change and does not do it.
  That is played three times: as if the release were not out yet, so the kit makes
  it, or waits for it once if `wait_for_release` is set; with the release's own
  four installers, downloaded again, which must all be skipped; and with others
  under their names, which must be refused. The last two are skipped, and said to
  be, if that release does not have the four names. An app without a release, or
  with none that has a tag like v1.2.3 among its newest 100, is told that this was
  skipped. If `wait_for_release` is set and
  the workflow it names is not on the default branch yet, GitHub may answer with
  a 404, and the rehearsal fails until that workflow is merged.
- **The version** in `tauri.conf.json`, `Cargo.toml` and `Cargo.lock` must be
  the same, and must be the tag's.
- **A file on a release is never replaced or deleted,** on a draft too. The same
  file is skipped. If one is there and differs, the run fails and uploads nothing.
- **All files are read back.** The four installers go up first. GitHub must show
  each of them whole and with our SHA-256 before the checksums follow, so a release
  that has the checksums is finished. GitHub gets half a minute to show a change.
- **If a run breaks off,** use "Re-run failed jobs" on it: it has the same files,
  skips those that are up and adds the rest. A new run signs new files, and is
  refused if one of the names is taken. If an upload itself broke off, GitHub can
  keep a part of the file under its name. Then the log has the command that deletes
  that one, for a person to run first.
- **When it stops, it says what people can see:** no release, a draft, or a public
  one. If it stops after publishing was tried, it says that the release may be
  public, whatever a list shows, and which page to open without being signed in.
- **A release that was public before the run** gets a warning, except with
  `wait_for_release`: "Re-run failed jobs" ends well after an attempt that
  published and then stopped, but what that one said still holds. It also warns if
  the notes are not the ones it was given, or if the release is marked "Latest".
- **A release that the kit makes** is a draft until all five files are on it and
  read back. It is not published if any other file is on it. If the run breaks off
  before that, "Re-run failed jobs" finishes and publishes it. The kit knows its own draft by a hidden line in the notes that names the
  commit, and by who made it. The line is gone when the release is out. To hold
  the release back, take the line out of the draft's notes. Any other draft gets
  the files and stays a draft, and the run warns that a person has to publish it.
  If somebody changed the notes of the kit's draft, theirs are kept, and the run
  says so.
- **It is published without the "Latest" mark.** The run looks which release has it
  just before and after, and fails with the command that puts it back if it moved. Then
  a person downloads and opens the installers, reads the version inside, and only
  then runs the command in the run's summary. Until that, `releases/latest` leads
  to the older version on purpose. Make no other edit of the release before that:
  it can move the mark.
- **One publish job per tag runs at a time**; others wait their turn.
- **A tag that is moved during a run** ends it before anything is signed, or
  before anything is uploaded if it is moved after that. It is looked at once more
  just before the release is published.
- **A release that is there already** only gets these five files. Its own files,
  notes, title and "Latest" mark stay as they are.
- **The version inside** every installer must be the one being built, or the run
  fails, a dry run too: the installer's own, the desktop program's, and the
  bundled server's. A program made with the kit's shell crate is asked with
  `--version`, so the crate and the workflow must be from the same kit. An
  AppImage has no version of its own; its program must be the one in the `.deb`.
  Each is started with the libraries it has on a person's computer: the AppImage
  with those it brings, the `.deb` with what it depends on and nothing else. That does
  not prove what a program opens later, such as the library of the tray or the
  helper programs of WebKit; starting the whole app does, see below.
  The summary of each check job lists what was found.
- **The checks** open each installer, fail if a program in it links to a library
  that is neither in it nor part of the system, and run the app's boot check
  from it. On macOS that runs with Homebrew's folders unreadable, because a
  library the server opens by its path is not in any list of links. On Windows a
  library opened that way is found only if the boot check makes the server use
  it.

`actionlint` 1.7.12 does not know `queue` under `concurrency`, nor
`job.workflow_sha`, and complains about both. GitHub has them.

## The oldest systems

| | An app runs on | Built on | Started on |
|---|---|---|---|
| macOS | macOS 15 or newer, Apple silicon | `macos-15` | `macos-15` |
| Linux | Ubuntu 24.04 or newer, 64-bit Intel or AMD | `ubuntu-24.04` | Plain Ubuntu 24.04 and 26.04 |
| Windows | Windows 10 or newer, 64-bit | `windows-2025` | `windows-2022` and `windows-2025` |

GitHub has no Windows 10. Windows Server 2022, the oldest it has, is newer than
that, so nothing here proves that an app starts on Windows 10.

- **They are the same for all apps** and stand in one place, the outputs of the
  first job in `release-desktop.yml`. No input changes them.
- **The stage action** runs on those systems, on macOS with
  `MACOSX_DEPLOYMENT_TARGET` set. A library or a language it downloads must be
  made for that system too: "for macOS 14" is right, "for macOS 26" is not.
- **Every program and library in the finished files is checked.** On Ubuntu for
  each version of each system library. On macOS and Windows only the system
  version that the file itself declares is read.
- **Every package is installed and started** as a person does, and its server is
  asked for the first page. What `/` leads to, on the same address, must answer
  200 with something in its body, and every script, style and picture that the page
  names must answer 200 too. If it names none, the log says so in a line that
  begins with NOTE. Five seconds later all of it is asked again, for a server that
  ends after its first answers.
- **What ends that check at once,** with the end of the app's own log files: an
  answer of 500, an empty page, a file that is not there, and a page that is not
  there after `/` led to it. If `/` itself answers 404, that takes the full two
  minutes: it can be the port of something else in the app.
- **An empty page** is one with nothing in its `<body>`, whatever its `<head>` has.
  An app that draws all of it from a script needs one element there, like
  `<div id="root"></div>`.
- **The window** must have a page of some kind on Linux and Windows. On macOS the
  window is not checked, only that the app goes on running.
- **Every app is killed while it opens,** at five moments between its first process
  and its first page. With `with-app` nothing from its folder may be left 20
  seconds later; with `next-start` nothing of that may be left after the next
  start. The log has the moments. At best that finds most of the faults that show
  only sometimes. This does not replace an app's own test.
- **What runs from its folder** is known by the program's own path, whatever name
  a server gives itself. On Windows it is known by that alone, so a server that is
  a script for a program outside the folder is not seen there. On macOS and Linux
  a program counts too if the folder is in its command line. So one that has
  nothing to do with the app, but starts like that during the check, can fail it
  and be asked for a page. It is not ended.
- **By hand,** kill only a copy of the app that nobody uses, and never with two
  checks at once: each first ends everything that runs from the app's folder.
- **On Ubuntu** all that happens in a container with nothing but the package and
  what Ubuntu installs with it. For a `.deb` that is what it depends on, and what
  those packages recommend; on the oldest Ubuntu it is also started without the
  recommended ones. For an AppImage it is a short list of libraries that every
  desktop has, `scripts/desktop-libraries.txt`, plus `fonts-dejavu-core` and
  `tzdata` on both Ubuntu versions.
- **An app that needs time zones** lists `tzdata` in the `Depends` of its `.deb`
  (`bundle.linux.deb.depends` in `tauri.conf.json`). Ubuntu only recommends it.
- **What this does not show:** GitHub has no Windows 10, and its macOS 15 is the
  newest 15. A function that came with 15.4 is there, but not on a Mac with 15.0.

**For the release notes of an app:** the first version built with this kit needs
macOS 15, whatever `minimumSystemVersion` the app has set. The version before it
stays the last one for an older Mac.

## Proving a change

Start a dry run with `compare_with` set to the last release. Each check job's
summary shows every file, name, signature, entitlement and setting that differs
from that release. The older release is only described: it may be from before a
rule the new one must meet. Signed files and compiled programs always differ in their hashes;
names, identifiers, publisher and the list of files should not.
