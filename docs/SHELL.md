# The shell crate

`crates/goc-desktop` is everything about a desktop app that is not about one
app. `example/` is the smallest app that uses it.

## What an app has

- `Cargo.toml`: `goc-desktop = { git = "https://github.com/Lipford-Dutch/goc-desktop-kit", tag = "v0.1.0" }`.
  `Cargo.lock` holds the commit, and builds use `--locked`.
- `rust-toolchain.toml`: Rust 1.100 or later. The crate does not build for
  Windows with an older one.
- `src/main.rs`: a `Shell` (name, logo, colours, wording, http policy, which
  links reach the browser, port file, log file) and a `LocalServer` (the command
  that starts its server, what has to be done before it, how to tell it is
  ready, how to stop it).
- `tauri.conf.json`: its own identifier, product name, icons and window. The
  window is labelled `main` with `"create": false`; `withGlobalTauri` is true;
  there is no `frontendDist`, because the page is in the crate.
- `capabilities/default.json`: `core:default` and `goc-desktop:default`, local
  only. An entry under `remote` would let a server's pages use the shell.

`StartContext::resources` finds the server where the installer put it, also when
a Mac opens the app through a symlink. A build copies the same files next to the
program it makes, so there is nowhere else to look.

Started with `--version`, the program prints its version and ends without a
window, a server or a file. The release workflow asks every installer's program
that way. The crate does it for every app, as the first thing in `run`, so an
app's `main` must start nothing before it calls that.

A server is asked to stop in one of three ways, and killed if it has not stopped
in the time the app gives:

| `StopMethod` | How | If it cannot be asked |
|---|---|---|
| `Terminate` | SIGTERM | On Windows, always: ended at once |
| `CloseInput` | Its standard input closes | Cannot happen |
| `Request` | A GET on 127.0.0.1, at a port and with a secret made for this start | Killed at once |

A server with work to hand back on Windows needs one of the last two. Puma's
control server is a `Request` with the path `/stop?token=`.

**Only with `CloseInput` does the server end when the app does not end well,**
for example when it crashes or is killed: the system closes the input then. With
the other two nobody is left to ask, and the server goes on running until the app
is started again, which stops it first.

**After its input closes, a server ends itself within the time it has, also if one
of its own parts does not answer.** A part that is still starting may not hear that
it should stop, and there is no app any more to kill the server that waits for it.

Plugins and commands only one app has go in through `Shell::extend`.

### Before the server

An app whose server needs something done first, such as `db:prepare` or an Ecto
migration, returns it from `LocalServer::prepare`: a command that ends by itself
and how long it may take. At every start of the server the shell runs it to its
end, and only then asks for `launch`, which can look at what it made.
`launch` may get another port and control than `prepare` did, so the step must
not write either down for the server.

- It has its own time limit. The server's 60 seconds begin after it.
- It has the lock, the log and the process group of a server. Quitting, or
  moving to another server, stops it: with SIGTERM and then a kill, in the time
  the app gives its server. Windows cannot ask, so there it is ended at once,
  and has to be something that can be ended at any moment, as a migration in a
  transaction is.
- One that a crash left is stopped at the next start.
- What it leaves running is ended before the server starts.
- If it does not end with exit code 0, or not in time, the server does not start.
  The window says so, with the full path of the log, and Retry does it again.

**A step that fails can say why, in one sentence the window shows.** The
environment variable `GOC_STEP_SAYS` (`goc_desktop::STEP_SAYS`) has the path of
an empty file for it. Write the sentence into that file, then end with any exit
code but 0:

    The data is from a newer version. Install that one, then press Retry.

The window shows it as it is, followed by "See (the log)." It is in the log too,
with the exit code. End the sentence with a full stop, since another follows it.

- **These are the app's words, not the shell's.** The shell does not change,
  shorten or translate them, so the app answers for them. Keith reviews the
  wording for each app.
- It is one line of plain text in UTF-8, at most 300 characters, and may end in
  a line break. Markup is shown as typed. With anything else, or nothing, the
  window shows the shell's own sentence ("Could not get (name) ready") instead.
  Spaces and characters that draw nothing count as nothing.
- Write into the file that is there. The shell reads the one it made, once,
  after the step has ended. A link or another file put in its place, as a tool
  that saves by renaming does, is not read.
- It is not read if the step ends with exit code 0, takes too long, or is
  stopped by a quit or a move to another server. A step that something else
  kills, such as `kill` or the system when memory runs out, counts as one that
  failed, so what it wrote is shown.
- Only the step gets the variable, not the server. It may be missing, if the
  shell could not make the file; the step has to work without it.

### Items of the app's own in the menu

`Shell::menu` is a list of them. They are one group in the Workspace menu, below
Reload, in the app's order. The words are the app's, but for the shell's own
sentences below.

- `Action::Run` runs the app's own code on a thread of its own, once at a time.
- `Action::Form` asks for something first. The app gives the words, the fields
  and what to do with the answers, and the launcher draws it. Closing it goes
  back to the page it was opened from. A server that is still starting goes on
  behind it. One left with the browser's Back is over, as if it was closed.
- **An item's action runs whichever server is shown**, also a remote one, and
  while the bundled server is not running. An app whose action is about the
  local workspace checks that itself: `Desktop::local_port` is the bundled
  server's port while it is ready. `Desktop::active_remote_name` gives the
  selected remote server's name, or `None` for the local workspace or while
  the person has yet to choose a server.
- **Opening a form leaves the server's page, and closing it loads that page
  again.** The address is kept. How far the page was scrolled and anything typed
  on it and not saved are lost, as with "Switch server…".
- `Desktop::show_item` and `hide_item` add, change and take away an item while
  the app runs, always at the same place. `MenuItem::hidden` leaves it out until
  then, and `at_top` is for news about the app, such as an update: below About on
  a Mac, first in the Workspace menu elsewhere. `Desktop::of` gives an app's
  plugin what it needs for this.

What a person types in a form goes to the app's own code and nowhere else:

- The launcher's page says which opening of a form the answers are for, by a
  number, and the shell refuses any but the one that is open.
- Answers that are not for exactly the fields of that form are refused before
  the app sees them. So is one over 10,000 bytes, or all of them over 40,000.
- A password field is emptied as the form is sent, whatever comes of it, and
  every field when the page is left.
- A server's page is refused the command, as it is all of them.
- The page gets back only the text the app returns, and shows it as text.

These are the shell's own sentences, the same in every app. All are shown in the
form's error line:

| Sentence | When |
|---|---|
| The last one is still being worked on. Wait a moment and try again. | A form was closed while the app worked on it, opened again and sent |
| What you entered is too long. Shorten it and try again. | An answer, or all of them, is over the limit |
| Something went wrong, and this may not have been done. Check before you try again. | The app's code panicked, or the command failed in a way nobody meant |
| No form is open. | No normal way to it is known |
| This form is no longer the open one. Close it and open it again. | No normal way to it is known |
| These are not the fields of this form. | No normal way to it is known |
| This item has no form. | No normal way to it is known |
| The app is still starting. | No normal way to it is known |

The third is not shown if an app is built with `panic = "abort"`: a panic ends
that app at once.

### What a server must not do

The shell knows that a server is alive by a file the server inherits, and ends
what it leaves behind through its process group.

- **It must not close files it does not know**, and so must not restart itself:
  Puma's restart closes them all. A Rails app loads Puma's `tmp_restart` plugin
  only outside the desktop app. On macOS there is a second reason: the plugin
  writes `tmp/restart.txt` in the server's folder, which is inside the installed
  app, and that breaks the app's signature. Cairn, Rapport and Datum load it
  with no condition today, so each makes that line conditional when it moves
  here.

  If `config/puma.rb` loads it with no condition, the shell writes a warning in
  the log at every start. It reads lines, not Ruby: it knows a condition on the
  same line, an indented line, `=begin` and `=end`, and an `if` or `unless`
  around it whose `end` is not indented either.
- **A program meant to outlive it**, such as a browser, should not get its files,
  and on macOS and Linux needs a session of its own.
- **What Erlang or Elixir starts, through a port or `os:cmd`,** gets neither the
  file nor the group. Most such programs end when their input closes. The app
  itself must end any that does not, above all one that writes to its data.

## What the shell does

- **Addresses.** A saved server is an `https://` origin written plainly, or
  `http://` where the app's policy allows it: always `localhost`, `127.0.0.1`
  and `[::1]`, and private networks if the app says so. One an older version
  accepted and this one refuses is listed, to edit or remove, and never opened.
  A name typed with another full stop, such as `。`, is refused with a hint to
  use a period.
- **The window** shows the launcher and the server in use, nothing else. A link
  that asks for a new window opens in the browser if it is a web address on
  another site. So do an ordinary link and a redirect, such as one to sign in at
  Google, unless the app sets `OutsideLinks::NewWindow`; then they do nothing.
  Whatever the app says, the window never goes there. Opening the browser
  happens only while the window is in front, at most once in 2 seconds and 5
  times a minute.
- **Downloads** come only from the server in use and go to the Downloads folder.
  Finder or Explorer then shows the file; on Linux the folder opens. Where a
  Linux system has no such folder set, it is `~/Downloads`. A second file of the
  same name, also one that comes at the same time, is called "name (1).pdf".
- **A download that fails** is reported in the system's own message box on the
  window, with the file's name and what to check, and in the log, without the
  name. One box is open at a time, and three may come in any minute; past that a
  failure is not reported. Those that wait are dropped when the window moves to
  another server. A page cannot open or read these boxes. The shell does nothing
  to what arrived: the web view removes it or leaves it, and the box says if a
  part may be there, under the file's full name. A look at the folder that takes
  more than two seconds is not waited for. When the app quits, nobody is told.
  On Linux WebKit takes a file that was cut short on the way for a whole one, so
  nothing is said.
- **What a page asks.** `confirm` and `alert` of the server's pages work on
  every system. On Windows and Linux the web view draws them. On macOS it leaves
  them to the app and answers "no" if the app does nothing, so there the shell
  shows them as a message on the window. Its title is the app's name for the
  local workspace and the server's address for another. Only the page of the
  server in use may ask, not a frame in it. The text is plain, at most 600
  characters and 6 lines. The answer is "no" if the window leaves the page or
  the app quits, and a page that asks again while the next one is still loading
  is answered "no" for you for up to 10 seconds. After that, if the new view
  has still not arrived, the old page can ask again and its question waits for
  your answer. A page that goes on by itself, each time within half a second
  of the last answer, is stopped after three times "no" or ten messages. The
  person is told so, and that the page can ask again 30 seconds later; until
  then its questions are answered with "no" unseen. Another server's pages are
  not stopped with it. `prompt` gives nothing on macOS. An app must not add
  `tauri-plugin-dialog`: it replaces `confirm` in every page with a call that
  pages may not make.
- **The bundled server** gets the port it had last time, is asked to stop when
  the app quits or moves to a remote server, and is killed if it does not. If it
  stops by itself the window says so, and Retry goes back to the page that was
  open. What the server started and left running is ended after it, however it
  ended: asked with SIGTERM, then killed after 5 seconds. Windows cannot ask, so
  there it gets the 5 seconds to end by itself.
- **One server on the data.** The server is started with one more open file,
  `local-server.lock` in the data folder, that is locked for as long as the
  server or anything it started has it open. While it is, no other is started. A
  server a crash left is stopped at the next start if it is shown to be the same
  process, by when it started. That is noted before the server runs. If only
  something the server started is left, nothing is touched, and the window says
  that the server still runs, on which port, and which program to quit. If the app
  dies before it could note it, the server never runs. On macOS and Linux it is
  gone then. On Windows it stays, held and without the lock, until the computer is
  restarted: the next start works, but an update may find its file in use. If the
  note cannot be written, as on a full disk, the server runs all the same, nobody
  is told, and after a crash the next start says that it still runs.
  If the command is a script that becomes another program, `Launch::program` says
  what a person will find in the list of processes. On a file system without file
  locks, as some network folders are, the local workspace does not start and the
  window says which file could not be locked.
- **One copy** runs at a time; a second launch shows the first one's window. If
  the first is quitting, it starts again when it is done. Should two run after
  all, `app.lock` in the data folder lets only one use the local workspace.
- **Files.** `server-profiles.json` keeps its format and any field the shell
  does not know. It is saved in one step before a change takes effect. A
  damaged file is copied to `server-profiles.json.bad`; one that cannot be read
  is never written over.
