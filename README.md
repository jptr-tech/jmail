# Jmail

Jmail is a keyboard-driven email client built with libcosmic and Iced. It has a
joined inbox, threaded conversations, an offline SQLite cache, and IMAP IDLE
with polling as a fallback.

## Run on Windows

Install Rust and the Visual Studio C++ build tools with a Windows SDK. Build
and run from the repository root.

~~~powershell
make run
~~~

Without Make, run `cargo run --locked --release -p jmail-ui`. Use `make run-debug`
when you need debug assertions and symbols.
For a release executable, run `cargo build --locked --release -p jmail-ui`.
The binary is `target/release/jmail.exe` when using the default target directory.
`make install` builds and installs Jmail under `%LOCALAPPDATA%\Jmail` and adds
Jmail to the current user's Start menu. Run it again to update that installation.
Windows builds use the native windowing and credential APIs. The mail reader
converts HTML to formatted COSMIC content, including links and quote blocks.
Sender CSS, scripts, and remote images are excluded.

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
libxkbcommon. The Flatpak build prepares its locked Cargo dependencies with
`make flatpak-sources` and then builds offline in the SDK. Existing GNOME
Online Accounts in the Jmail cache and recipient suggestions from GNOME address
books are supported on Linux.

## Add an email account

The first launch opens the account wizard. To add another account, choose
**Settings → Add account**. Enter your email and choose **Find settings**.

Jmail checks the domain's HTTPS autoconfig, Thunderbird's ISP database
(ISPDB), and its DNS MX and SRV records. If those checks yield incomplete
settings, Jmail probes common encrypted IMAP and SMTP endpoints under the
email domain and domains inferred from its MX records without authenticating.
When the system's MX lookup fails, Jmail can retry that domain lookup with
Google Public DNS over HTTPS.

Review the proposed settings and sign in or enter your mail password.
Choose **Set up manually** for a local server or when discovery cannot find
settings. Jmail verifies IMAP and any configured SMTP server before saving
the account.

### Google and Microsoft browser sign-in

For a local OAuth setup, register a client under your own developer account
and give Jmail the registration via environment variables. A distributed
build can supply the same variables at build time.

| Provider | Registration and settings |
| --- | --- |
| Google | Create a **Desktop app** OAuth client. Set `JMAIL_GOOGLE_CLIENT_ID` and `JMAIL_GOOGLE_CLIENT_SECRET` to the values in its downloaded client configuration. Enable the Gmail mail scope and add your login as a test user if your consent screen is in testing. |
| Microsoft | Register a public mobile/desktop application. Set `JMAIL_MICROSOFT_CLIENT_ID` to its Application (client) ID. Register `http://localhost` as a desktop redirect URI and select the supported account types you want to sign in with. Enable the delegated Exchange Online IMAP and SMTP permissions. |

On Windows, build in a fresh PowerShell session and then load your Google
Desktop app JSON for the current session. Keep the JSON outside the repository.

```powershell
cargo build --locked --release -p jmail-ui
.\setup-oauth.ps1 'C:\path\to\google-oauth.json'
& .\target\release\jmail.exe
```

If PowerShell reports that script execution is disabled, run
`Set-ExecutionPolicy -Scope Process RemoteSigned` in that terminal and retry.

The system browser handles consent. Jmail uses PKCE with a loopback callback,
then stores the refresh token in the operating system's credential store.
Gmail uses the `https://mail.google.com/` scope. Microsoft uses
`IMAP.AccessAsUser.All`, `SMTP.Send`, and `offline_access`. Public Gmail
distribution with full mailbox access requires Google's verification. For an
External app in Testing, Google's Gmail refresh tokens expire after seven days.
On Microsoft 365 accounts, SMTP AUTH must be enabled for the mailbox.

[Google desktop app OAuth documentation](https://developers.google.com/identity/protocols/oauth2/native-app)
· [Gmail XOAUTH2 documentation](https://developers.google.com/workspace/gmail/imap/xoauth2-protocol)
· [Microsoft mail OAuth documentation](https://learn.microsoft.com/en-us/exchange/client-developer/legacy-protocols/how-to-authenticate-an-imap-pop-smtp-application-by-using-oauth)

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
| `JMAIL_SEED=1` | Seeds demo accounts and messages. |
| `RUST_LOG=debug` | Enables verbose logging. |

Run the workspace tests with `cargo test --locked --workspace`. Set
`JMAIL_DEV_PLAINTEXT=1` for the mock tests in a headless session.

The standalone libcosmic Windows smoke app is available for testing the toolkit.

~~~powershell
cargo build --locked --manifest-path tools/libcosmic-smoke/Cargo.toml --target x86_64-pc-windows-msvc
~~~

## Keyboard shortcuts

| Key | Action |
| --- | --- |
| `j` / `k` | Next / previous conversation |
| `o` / `Enter` | Open a conversation in a new window |
| `c` | Compose in Markdown |
| `r` / `a` / `f` | Reply / reply all / forward |
| `e` / `#` / `s` / `v` | Archive / trash / star / move |
| `Shift+I` / `Shift+U` | Mark read / unread |
| `/` | Search |
| `g`, then `i` / `t` / `d` / `a` | Joined Inbox / Sent / Drafts / All Mail |
| `Shift+,` / `?` | Settings / shortcut help |
