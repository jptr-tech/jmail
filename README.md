# JMail

JMail is a keyboard-driven email client built with libcosmic. Experience the joy of using a mail client designed to fit in with your desktop.

## Run on Windows

Install Rust and the Visual Studio C++ build tools with a Windows SDK. Build
and run from the repository root.

~~~powershell
make run
~~~

## Run on Linux

~~~sh
make run
# Or install a native build under ~/.local:
make install
# Or build and install the Flatpak:
make flatpak
flatpak run tech.jptr.jmail
~~~

A local Linux build needs the X11/Wayland development libraries and
libxkbcommon. The Flatpak uses the Freedesktop runtime with the COSMIC BaseApp,
prepares its locked Cargo dependencies with `make flatpak-sources`, and then
builds offline in the SDK. Recipient suggestions from GNOME address books are
supported on Linux when Evolution Data Server is running.

## Develop with a mock mailbox

~~~sh
cargo run --locked -p jmail-mock-imap -- --push-after 15
~~~

Use **Configure manually** in the wizard. Enter `you@example.com` for the
email and username, `hunter2` for the password, and the following servers.

| | Host | Port | Security |
| --- | --- | --- | --- |
| IMAP | `127.0.0.1` | `1143` | None |
| SMTP | `127.0.0.1` | `2525` | None |

The mock supports `--port`, `--smtp-port`, `--tls`, and `--push-after`.
It captures outgoing messages and provides Inbox, Sent, Drafts, and other
folders for testing.

| Variable | Effect |
| --- | --- |
| `JMAIL_DATA_DIR` | Overrides the data directory for a local run. Windows defaults to `%APPDATA%\jmail` and Linux to `$XDG_DATA_HOME/jmail` or `~/.local/share/jmail`. |
| `JMAIL_DEV_PLAINTEXT=1` | Stores mock passwords in the local database for development and tests without an OS credential store. OAuth tokens still use the credential store. |
| `JMAIL_GOOGLE_CLIENT_ID` / `JMAIL_GOOGLE_CLIENT_SECRET` | OAuth client used for Google sign-in. Overrides the built-in client and the user-supplied JSON file. |
| `JMAIL_GOOGLE_OAUTH_JSON` | Path to a Google desktop OAuth client JSON. Overrides the built-in client; defaults to `$XDG_CONFIG_HOME/jmail/google-oauth.json` (or `~/.config/jmail/google-oauth.json`). |
| `JMAIL_MICROSOFT_CLIENT_ID` | OAuth client used for Microsoft sign-in. Overrides the built-in public client. |
| `JMAIL_SEED=1` | Seeds demo accounts and messages. |
| `RUST_LOG=debug` | Enables verbose logging. |

JMail embeds its own Google desktop OAuth client and Microsoft public client
so Gmail and Microsoft sign-in work out of the box. The environment variables
or a user-supplied `google-oauth.json` can override them for development or a
self-hosted client.

Run the workspace tests with `cargo test --locked --workspace`. Set
`JMAIL_DEV_PLAINTEXT=1` for the mock tests in a headless session.
