# AGENTS.md

Guidance for AI agents working in the **jmail** repository.

## Mandatory workflow

> Use the executor subagent for all commands and tests.

This applies to every shell command, build, test run, lint, smoke test, or
anything that executes in a shell. Do not run commands directly from the main
agent; delegate them to the **executor** subagent and read back its summary.

## Project

Jmail is a fast, keyboard-driven GTK4 + libadwaita email client for GNOME,
written in Rust (gtk-rs / libadwaita / WebKitGTK 6.0). Flatpak app id
`tech.jptr.jmail`.

## Repository layout

- `crates/jmail-core` — engine, **no GTK**: models, SQLite cache, IMAP, sync,
  secrets, outgoing/`lettre`.
- `crates/jmail-ui` — GTK4/libadwaita app (binary `jmail`).
- `crates/jmail-mock-imap` — mock IMAP + SMTP server for tests and local use.
- `data/` — desktop entry, AppStream metadata, icon.
- `tech.jptr.jmail.yaml` — Flatpak manifest.
- `README.md` — features, account setup, keyboard shortcuts.
- `TODO.md` — roadmap and status.

## Build, run, test

Run all of these through the **executor** subagent.

```sh
cargo build --workspace          # build everything
cargo test --workspace           # full suite (preferred)
cargo run -p jmail-ui            # run the app locally
cargo run -p jmail-mock-imap     # mock IMAP :1143, SMTP :2525
make flatpak                     # sandboxed build + install
```

Useful env vars:

| Variable                | Effect                                                        |
|-------------------------|---------------------------------------------------------------|
| `JMAIL_DEV_PLAINTEXT=1` | Store passwords in the DB instead of the system keyring (dev). |
| `JMAIL_SEED=1`          | Insert demo accounts/messages on first launch.                 |
| `RUST_LOG=debug`        | Verbose sync-engine and IMAP connect/auth logging.             |

Test suites and their approximate sizes:

- `jmail-core` lib/tests: cache, threading, parsing, outgoing, etc.
- `crates/jmail-core/tests/imap_sync.rs` — end-to-end against the mock server.
- `crates/jmail-ui` — pure-function/UI unit tests (binary crate; run via
  `cargo test -p jmail-ui`).
- GOA mock (ignored by default):
  `dbus-run-session -- cargo test -p jmail-core --test goa_mock -- --ignored`.
- Live EDS address-book read (ignored by default, needs a GNOME session):
  `cargo test -p jmail-core contacts::tests::reads_the_live_address_books -- --ignored`.

## Conventions

- Keep `jmail-core` free of GTK/GUI dependencies.
- Do **not** commit changes unless the user explicitly asks.
- Match the surrounding style; prefer dedicated tools over ad-hoc shell.
- Cache schema changes require a new `SCHEMA_Vn` migration and a version bump.

## Architecture notes / gotchas

- **Local-first:** the SQLite cache is the UI's source of truth. Moves, flags,
  and archive/delete apply to the cache immediately and are queued in the
  `pending_ops` outbox, then confirmed (or rolled back) by the sync engine.
- **One engine task per account** shares a single IMAP connection (IDLE loop)
  with background prefetch. Queued operations take priority over prefetch.
- **Reading pane:** the whole conversation is one `WebKitWebView` per pane
  (shared by the main pane and detached windows) that is sized to the pane and
  scrolls its own content. Message headers, bodies and attachment chips are
  assembled into a single HTML document by `conversation_html`; the reply bar
  and inline composer are pinned below the view.
  - Never size a WebView to its full content height. A very long email would
    exceed the GPU texture/GBM limit and WebKit fails with
    `Failed to create GBM buffer of size ...` (white body). Keep the view
    viewport-sized and let it scroll internally.
  - `STYLE` neutralises viewport-bound email CSS
    (`html body { height: auto !important; ... }`) so a message cannot pin the
    document and stop it scrolling.
  - The "Force readable message colors" reading preference (default on) appends
    `READABLE_OVERRIDES` to the body stylesheet: it pins `html, body` to the theme
    colours, flattens sender backgrounds and forces `color: inherit !important`,
    so hardcoded black/white text never vanishes against the theme. An author
    `!important` beats the sender's inline `style`, and the `#jmail-thread` id
    outranks message `<style>` blocks. Sender `<html>/<head>/<body>` tags are
    dropped by `sanitize_html` (content kept) so their attributes are never
    merged onto our own document body.
  - Attachment chips are `<a href="jmail-attachment:open|save/{message}/{part}">`
    links intercepted in `install_webview_policy`, which calls back into
    `open_attachment` / `save_attachment`.
- **Remote content** (images/other) is allowed by default via
  `reading.load_remote_images`; the Reading preferences page toggles it.
- **Attachments** open in the system default viewer on click (fetched to a
  per-message cache file); the trailing chip button is "Save As…". Opening uses
  `gtk::FileLauncher` so it works through the Flatpak OpenURI/document portal.
- **Flatpak:** `finish-args` in `tech.jptr.jmail.yaml`; opening files must go
  through the portal rather than `gio::AppInfo::launch_default_for_uri`.
- **Recipient autocomplete:** `jmail-core/src/contacts.rs` merges two sources:
  recipients of messages in Sent folders (`Db::sent_recipients`, SQLite JSON1
  over `to_json`/`cc_json`) and GNOME address books read read-only from
  Evolution Data Server (`Sources5` → `AddressBook10`). Address-book names win;
  results are deduped by lower-cased email. `Ui.contacts` is the in-memory
  index; contacts are never written to the database or logs.
  - GTK4 has no entry completion, so `jmail-ui/src/address_entry.rs` implements
    a `gtk::Popover` + `gtk::ListBox` with ↑/↓/Enter/Tab/Escape handling.
  - A composer open calls `Ui::prepare_contacts()`, which reloads Sent history
    and sends `SyncCommand::SyncSpecial { folder: SpecialUse::Sent }` at most
    every ~2 minutes (new headers only). The regular Inbox poll does not fetch
    non-Inbox headers, so this is what catches mail sent from other devices.
    The worker re-selects the Inbox afterwards so IDLE keeps watching it.
  - `Event::MessagesChanged` for a Sent folder and successful `SendResult`s
    rebuild the history index; GNOME contacts are refreshed lazily (10 min) and
    can be disabled in **Settings → Composing** (`compose.gnome_address_book`).
  - The Flatpak needs `--talk-name=org.gnome.evolution.dataserver.Sources5`,
    `...AddressBook10`, and `...Subprocess.Backend.*`.
