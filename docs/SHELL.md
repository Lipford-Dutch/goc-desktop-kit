# The shell crate

`crates/goc-desktop` is everything about a desktop app that is not about one
app. `example/` is the smallest app that uses it.

## What an app has

- `Cargo.toml`: `goc-desktop = { git = "https://github.com/Lipford-Dutch/goc-desktop-kit", tag = "v0.1.0" }`.
  `Cargo.lock` holds the commit, and builds use `--locked`.
- `src/main.rs`: a `Shell` (name, logo, colours, wording, http policy, port
  file, log file) and a `LocalServer` (the command that starts its server, how
  to tell it is ready, how to stop it).
- `tauri.conf.json`: its own identifier, product name, icons and window. The
  window is labelled `main` with `"create": false`; `withGlobalTauri` is true;
  there is no `frontendDist`, because the page is in the crate.
- `capabilities/default.json`: `core:default` and `goc-desktop:default`, local
  only. An entry under `remote` would let a server's pages use the shell.

Plugins and commands only one app has go in through `Shell::extend`.

## What the shell does

- **Addresses.** A saved server is an `https://` origin written plainly, or
  `http://` where the app's policy allows it. One an older version accepted and
  this one refuses is listed, to edit or remove, and never opened.
- **The window** shows the launcher and the server in use, nothing else. A link
  that asks for a new window opens in the browser if it is a web address on
  another site, while the window is in front, at most one in 2 seconds and 5 a
  minute. Downloads come only from the server in use.
- **The bundled server** gets the port it had last time, is asked to stop when
  the app quits or moves to a remote server, and is killed if it does not. One
  left by a crash is stopped at the next start, if it is shown to be the same
  process. If it stops by itself the window says so, and Retry goes back to the
  page that was open.
- **One copy** runs at a time; a second launch shows the first one's window.
- **Files.** `server-profiles.json` keeps its format and any field the shell
  does not know. It is saved in one step before a change takes effect. A
  damaged file is copied to `server-profiles.json.bad`; one that cannot be read
  is never written over.
