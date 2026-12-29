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

An app keeps its name, colours, logo, wording, icons, bundle identifier and the
command that starts its server.

## Status

Being built. No app uses it yet.

## License

MIT. See [LICENSE](LICENSE).
