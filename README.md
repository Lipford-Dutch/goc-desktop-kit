# goc-desktop-kit

The shared desktop shell and desktop release workflow for the Lipford-Dutch
apps: Cairn, Datum, Rapport, OnQ, Penciled and techat.

Each app is a web server you run yourself. Its desktop app starts that server
on your computer, or connects to one you already run elsewhere, and shows it in
a window. That part is the same in all six, so it lives here once:

- **`crates/goc-desktop`**: a Rust crate with the window, the server list, the
  page you see while a server starts, and starting and stopping the server.
- **`.github/workflows/release-desktop.yml`**: a reusable workflow that builds,
  signs, notarizes, checks and publishes an app's installers.
- **`example/`**: a small app that uses both. CI builds and runs it on macOS,
  Windows and Linux.

The window only ever shows the launcher and the server in use. A link to another
site opens in the browser, unless the app narrows that to links that ask for a
new window; no setting lets the window load another site.

An app keeps its name, colours, logo, wording, icons, bundle identifier and the
command that starts its server.

## Who uses which part

[Penciled's release workflow](https://github.com/Lipford-Dutch/penciled/blob/616309e976f7f3b655547617a62999122fdfdf8e/.github/workflows/release-desktop.yml#L44)
calls the kit at `1f90207128bab96a4fef7d5b37b1b22a9c41b594` (v0.1.0).
Penciled still has its own shell. No released app uses the shell crate yet.

## Move an existing app

1. **Choose a kit version**: Find the latest stable tag on the
   [tags page](https://github.com/Lipford-Dutch/goc-desktop-kit/tags).
   Open that tag's tree and read its README, guides and example together.
   The copy on `main` can describe work the tag does not include.
2. **Move the release workflow first**: Follow the [release guide](docs/RELEASE.md).
   Pin the workflow to the full commit SHA for the tag. Keep the app's own
   server staging action, boot check, icons and entitlements. Check the
   installers with the existing shell before changing the window.
3. **Try the example**: [Run the smoke test](#run-the-example), then read
   [the example's main.rs](example/src-tauri/src/main.rs) alongside the
   [shell guide](docs/SHELL.md). The example uses a local path. In an app,
   use the release tag for the crate and commit `Cargo.lock`.
4. **Move the shell**: Keep the app's server preparation, start command,
   readiness check, shutdown method and app-specific menu items and commands.
   [Check an upgrade](docs/SHELL.md#check-an-upgrade) before deleting the old
   implementation. Keep the same bundle identifier, product and binary names,
   signing identity, data and config folders, port file and saved profiles.
5. **Compare the installers**: Run the app's workflow by hand with
   `release_tag` empty and `compare_with` set to the app's last published tag.
   Review all four installers as described in [Proving a change](docs/RELEASE.md#proving-a-change).

## Checking the repository

On Linux or macOS, with Rust, Python 3 and ShellCheck installed, run
`bash scripts/accept.sh` from the kit root. This checks the scripts,
formatting, lints and crate tests. The example runs separately.

## Run the example

Use Bash (Git Bash on Windows), rustup with the toolchain in
[rust-toolchain.toml](rust-toolchain.toml) and the platform's Tauri build
tools. On macOS use Xcode Command Line Tools. On Windows use the MSVC
toolchain and WebView2. On Ubuntu, [CI](.github/workflows/ci.yml) installs
`libwebkit2gtk-4.1-dev`, `libayatana-appindicator3-dev`, `librsvg2-dev`,
`xvfb`, `dbus-x11` and `imagemagick`.

From the kit root, stage the server before building the window. Stop if
a command fails.

```bash
bash example/stage.sh
(cd example/src-tauri && cargo build --release --locked --features tauri/custom-protocol)
app=example/src-tauri/target/release/goc-example-desktop
```

In the same terminal on Linux, run:

```bash
dbus-run-session -- xvfb-run -a bash example/smoke.sh "$app"
```

On macOS or Windows, run:

```bash
bash example/smoke.sh "$app"
```

Look for `smoke.sh: passed`. The test opens the example, switches servers
and checks that the server stops on quit. It stops before touching an
existing example workspace. Use a fresh OS account if you have one to keep.

## License

MIT. See [LICENSE](LICENSE).
