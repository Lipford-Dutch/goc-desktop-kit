# goc-desktop-kit

One desktop shell (a Rust crate on Tauri v2) and one desktop release workflow
for the six Lipford-Dutch apps. Before this, each app had its own copy and
fixes reached some copies and not others. "Done" is all six apps pinned to a
tag of this repo with their own copies deleted.

## Status
Being built, last touched 2026-12-29. Penciled is the first app to move.

## Conventions & Gotchas
- **This repo handles every app's signing.** A change to the workflow or
  `scripts/` is a security change: a pull request, reviewed by someone who did
  not write it. Never commit to `main` directly.
- Jobs that hold a secret check out only this repo, at the pinned commit, and
  run only `scripts/`. App code and its dependencies build in jobs with no
  secrets.
- Name secrets, never print them. `PPLE_NOTARY_PASSWORD` is a misspelled secret
  the apps still have; the fallback to it stays.
- Every action is pinned to a 40-character commit, with its version in a
  comment. Every cargo build uses `--locked`.
- A published release's files are never replaced. A fix is a new version.
- An installed app must keep its bundle identifier, product name, binary name,
  data and config folders, port file, `server-profiles.json` and signing
  identity. A change here that would alter one of those is a bug.
- Release tags (`vX.Y.Z`) are never moved: apps pin them.

## Out of Scope
- What starts an app's server (Ruby, Go, Elixir), its entitlements, icons and
  `tauri.conf.json`. Those stay in the app.
- Each app's command-line or server release.
