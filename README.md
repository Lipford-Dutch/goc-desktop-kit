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
  Windows and Linux. Its smoke test (`example/smoke.sh`) needs a Mac to let the
  program that runs it, such as Terminal, control Finder: System Settings >
  Privacy & Security > Automation. macOS asks the first time.

The window only ever shows the launcher and the server in use. A link to another
site opens in the browser, unless the app narrows that to links that ask for a
new window; no setting lets the window load another site.

An app keeps its name, colours, logo, wording, icons, bundle identifier and the
command that starts its server.

## Status

Being built. Penciled is released with the workflow. No released app uses the
shell crate yet.

## Documentation

- [docs/SHELL.md](docs/SHELL.md): the crate, and what an app gives it.
- [docs/RELEASE.md](docs/RELEASE.md): the workflow, what an app calls it with, and what it guarantees.

## Checking the repository

```sh
bash scripts/accept.sh
```

## License

MIT. See [LICENSE](LICENSE).
