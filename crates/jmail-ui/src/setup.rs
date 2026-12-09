use crate::{branding, input, Message};
use cosmic::iced::{Alignment, Length};
use cosmic::{widget, Element};
use jmail_core::{Account, AccountId, AuthKind, Credential, Db, Error, Provider, Result, Security};

pub struct Setup {
    pub account: Account,
    pub details: bool,
    pub busy: bool,
    pub activity: &'static str,
    pub lookup_failed: bool,
    pub show_servers: bool,
    pub error: String,
    pub password: String,
    ports: [String; 2],
}

impl Setup {
    pub fn new(account: Option<Account>) -> Self {
        let details = account.is_some();
        let account = account.unwrap_or_else(|| Account::generic(""));
        let ports = [account.imap_port.to_string(), account.smtp_port.to_string()];
        Self {
            account,
            details,
            ports,
            busy: false,
            activity: "",
            lookup_failed: false,
            show_servers: details,
            error: String::new(),
            password: String::new(),
        }
    }

    pub fn change(&mut self, index: usize, value: String) {
        if self.busy {
            return;
        }
        let account = &mut self.account;
        *match index {
            0 => &mut account.email,
            1 => &mut account.name,
            2 => &mut account.display_name,
            3 => &mut account.username,
            4 => &mut account.imap_host,
            5 => &mut self.ports[0],
            6 => &mut account.smtp_host,
            7 => &mut self.ports[1],
            _ => &mut self.password,
        } = value;
    }

    pub fn apply_settings(&mut self, mut account: Account) {
        account.id = self.account.id;
        account.enabled = self.account.enabled;
        account.display_name.clone_from(&self.account.display_name);
        let incomplete = account.imap_host.is_empty() || account.smtp_host.is_empty();
        *self = Self::new(Some(account));
        self.show_servers = incomplete;
        if incomplete {
            self.error =
                "Only one mail server was found. Review the settings and fill in the missing server."
                    .into();
        }
    }

    pub fn manual(&mut self) {
        self.details = true;
        self.show_servers = true;
        self.error.clear();
    }

    pub fn validated(&self) -> Result<Account> {
        let mut account = self.account.clone();
        account.email = account.email.trim().into();
        let valid = account
            .email
            .split_once('@')
            .is_some_and(|(local, domain)| {
                !local.is_empty()
                    && !domain.is_empty()
                    && !domain.contains('@')
                    && !account.email.chars().any(char::is_whitespace)
            });
        if !valid {
            return Err(Error::Config("Enter a valid email address.".into()));
        }
        account.username = account.username.trim().into();
        if account.username.is_empty() {
            account.username.clone_from(&account.email);
        }
        if account.name.trim().is_empty() {
            account.name.clone_from(&account.email);
        }
        account.imap_host = account.imap_host.trim().to_ascii_lowercase();
        account.smtp_host = account.smtp_host.trim().to_ascii_lowercase();
        if account.imap_host.is_empty() {
            return Err(Error::Config("Enter an IMAP hostname.".into()));
        }
        account.imap_port = port(&self.ports[0])?;
        if !account.smtp_host.is_empty() {
            account.smtp_port = port(&self.ports[1])?;
        }
        account.goa_object_path = None;
        Ok(account)
    }

    pub fn use_provider(&mut self, provider: Provider) {
        if provider == Provider::Generic {
            self.account.provider = provider;
            self.account.auth = AuthKind::Password;
        } else {
            let email = self.account.email.trim();
            let account = match provider {
                Provider::Google => Account::google(email),
                Provider::Microsoft => jmail_core::discovery::microsoft_account(
                    email,
                    email.rsplit_once('@').is_some_and(|(_, domain)| {
                        ["outlook.com", "hotmail.com", "live.com", "msn.com"]
                            .iter()
                            .any(|personal| domain.eq_ignore_ascii_case(personal))
                    }),
                ),
                Provider::Generic => unreachable!(),
            };
            self.apply_settings(account);
        }
    }

    pub fn view(&self, first_account: bool, window_height: f32) -> Element<'_, Message> {
        let account = &self.account;
        let mut heading = widget::Column::new()
            .align_x(Alignment::Center)
            .width(Length::Fill)
            .spacing(8)
            .push(branding::logo(52))
            .push(
                widget::text::title2(match (account.id.0 == 0, self.details, first_account) {
                    (false, _, _) => "Edit email account",
                    (true, true, _) => "Connect your account",
                    (true, false, true) => "Welcome to Jmail",
                    _ => "Add an email account",
                })
                .align_x(Alignment::Center),
            );
        let description = if !self.details {
            "Enter your email address to find your provider’s settings and bring your mail into Jmail."
        } else if account.auth == AuthKind::OAuth2 {
            "Review your mail servers, then finish signing in in your browser."
        } else {
            "Review your mail servers and enter your password or app password."
        };
        heading = heading.push(widget::text::body(description).align_x(Alignment::Center));

        let mut form = widget::Column::new().spacing(14).width(Length::Fill);
        if !self.details || self.show_servers {
            let mut email = input("you@example.com", &account.email, |value| {
                Message::SetupField(0, value)
            });
            if !self.busy && !self.details {
                email = email.on_submit(Message::Discover);
            }
            form = form.push(labeled("Email address", email));
        }
        if self.details {
            if !self.show_servers {
                form = form.push(self.server_summary());
            } else {
                form = form.push(self.server_fields());
            }
            if account.auth == AuthKind::Password {
                form = form.push(labeled(
                    "Password",
                    widget::secure_input("Password or app password", &self.password, None, true)
                        .on_input(|value| Message::SetupField(8, value)),
                ));
            }
        }
        if !self.error.is_empty() {
            form = form.push(
                widget::container(widget::text::body(&self.error))
                    .class(cosmic::theme::Container::Card)
                    .width(Length::Fill)
                    .padding(12),
            );
        }
        if self.busy {
            form = form.push(widget::text::caption(self.activity));
        }

        let control: Element<'_, Message> = if self.show_servers {
            widget::scrollable(form)
                .height((window_height - 290.0).clamp(125.0, 410.0))
                .into()
        } else {
            form.into()
        };
        let mut dialog = widget::dialog()
            .width(540.0)
            .control(heading)
            .control(control);
        if self.busy {
            return dialog.into();
        }
        let primary = if self.details {
            widget::button::suggested(if account.auth == AuthKind::OAuth2 {
                "Sign in with browser"
            } else {
                "Connect account"
            })
            .on_press(Message::VerifySetup(true))
        } else {
            widget::button::suggested(if self.lookup_failed {
                "Try again"
            } else {
                "Find settings"
            })
            .on_press_maybe(
                (!account.email.trim().is_empty())
                    .then(|| Message::Discover(account.email.clone())),
            )
        };
        dialog = dialog.primary_action(primary).secondary_action(
            widget::button::text(if first_account { "Not now" } else { "Cancel" })
                .on_press(Message::CloseSetup),
        );
        if self.details {
            dialog = dialog.tertiary_action(
                widget::button::text(if self.show_servers {
                    "Hide server settings"
                } else {
                    "Edit server settings"
                })
                .on_press(Message::ToggleSetupDetails),
            );
        } else {
            dialog = dialog.tertiary_action(
                widget::button::text("Set up manually").on_press(Message::ManualSetup),
            );
        }
        dialog.into()
    }

    fn server_summary(&self) -> Element<'_, Message> {
        let account = &self.account;
        let server = |hostname: &str, port| {
            if hostname.is_empty() {
                "Enter server details".into()
            } else {
                format!("{hostname}:{port}")
            }
        };
        let mut rows = widget::Column::new()
            .width(Length::Fill)
            .spacing(9)
            .push(widget::text::heading(account.email.as_str()))
            .push(summary_row(
                "Incoming IMAP",
                server(&account.imap_host, account.imap_port),
            ))
            .push(summary_row(
                "Outgoing SMTP",
                server(&account.smtp_host, account.smtp_port),
            ));
        if !account.name.is_empty() && account.name != account.email {
            rows = rows.push(widget::text::caption(account.name.as_str()));
        }
        widget::container(rows)
            .class(cosmic::theme::Container::Card)
            .padding(16)
            .into()
    }

    fn server_fields(&self) -> Element<'_, Message> {
        let account = &self.account;
        let field = |label, value, index| {
            labeled(
                label,
                input("", value, move |value| Message::SetupField(index, value)),
            )
        };
        let mut fields = widget::Column::new()
            .spacing(12)
            .push(
                widget::Row::new()
                    .spacing(12)
                    .push(field("Account name", &account.name, 1))
                    .push(field("Your display name", &account.display_name, 2)),
            )
            .push(field("Username", &account.username, 3))
            .push(
                widget::Row::new()
                    .spacing(12)
                    .push(field("IMAP server", &account.imap_host, 4))
                    .push(widget::container(field("Port", &self.ports[0], 5)).width(94)),
            )
            .push(security_choices(false, account.imap_security))
            .push(
                widget::Row::new()
                    .spacing(12)
                    .push(field("SMTP server", &account.smtp_host, 6))
                    .push(widget::container(field("Port", &self.ports[1], 7)).width(94)),
            )
            .push(security_choices(true, account.smtp_security))
            .push(widget::text::heading("Authentication"))
            .push(
                widget::Row::new()
                    .spacing(8)
                    .push(provider_choice(
                        "Password",
                        Provider::Generic,
                        account.provider,
                    ))
                    .push(provider_choice(
                        "Google",
                        Provider::Google,
                        account.provider,
                    ))
                    .push(provider_choice(
                        "Microsoft",
                        Provider::Microsoft,
                        account.provider,
                    )),
            )
            .push(
                widget::button::text("Find settings again")
                    .on_press(Message::Discover(account.email.clone())),
            );
        if account.auth == AuthKind::Password {
            fields = fields
                .push(
                    widget::checkbox(account.accept_invalid_certs)
                        .label("Accept untrusted server certificates")
                        .on_toggle(Message::SetupTrust),
                )
                .push(
                    widget::button::standard("Test connection")
                        .on_press(Message::VerifySetup(false)),
                );
        }
        fields.into()
    }
}

pub(crate) fn empty_mailbox(show_actions: bool) -> Element<'static, Message> {
    let mut content = widget::Column::new()
        .align_x(Alignment::Center)
        .spacing(14)
        .push(branding::logo(56))
        .push(widget::text::title2("Your inbox starts here"))
        .push(
            widget::text::body("Connect an email account to see your mail.")
                .align_x(Alignment::Center),
        );
    if show_actions {
        content = content
            .push(widget::button::suggested("Add an account").on_press(Message::EditAccount(None)));
    }
    widget::container(content)
        .center(Length::Fill)
        .padding(24)
        .into()
}

fn labeled<'a>(
    label: &'static str,
    field: impl Into<Element<'a, Message>>,
) -> Element<'a, Message> {
    widget::Column::new()
        .spacing(5)
        .width(Length::Fill)
        .push(widget::text::caption_heading(label))
        .push(field)
        .into()
}

fn summary_row(label: &'static str, value: String) -> Element<'static, Message> {
    widget::Row::new()
        .spacing(12)
        .push(widget::text::caption(label).width(Length::Fill))
        .push(widget::text::body(value))
        .into()
}

fn port(value: &str) -> Result<u16> {
    value
        .trim()
        .parse()
        .ok()
        .filter(|port| *port != 0)
        .ok_or_else(|| Error::Config("Enter a port between 1 and 65535.".into()))
}

fn security_choices(smtp: bool, selected: Security) -> Element<'static, Message> {
    let mut choices = widget::Row::new().spacing(8);
    for (label, security) in [
        ("TLS", Security::Tls),
        ("STARTTLS", Security::StartTls),
        ("None", Security::None),
    ] {
        let choice = if security == selected {
            widget::button::suggested(label)
        } else {
            widget::button::standard(label)
        };
        choices = choices.push(choice.on_press(Message::SetupSecurity(smtp, security)));
    }
    choices.into()
}

fn provider_choice(
    label: &'static str,
    provider: Provider,
    selected: Provider,
) -> Element<'static, Message> {
    let choice = if provider == selected {
        widget::button::suggested(label)
    } else {
        widget::button::standard(label)
    };
    choice.on_press(Message::SetupProvider(provider)).into()
}

pub async fn verify_and_save(
    db: Db,
    account: Account,
    password: String,
    save: bool,
) -> Result<Option<AccountId>> {
    let (credential, secret) = match account.auth {
        AuthKind::Password => {
            let value = if password.is_empty() && account.id.0 != 0 {
                jmail_core::secrets::load_password(&db, account.id)
                    .await?
                    .unwrap_or_default()
            } else {
                password
            };
            if value.is_empty() {
                return Err(Error::Config("Enter your password or app password.".into()));
            }
            (Credential::Password(value.clone()), value)
        }
        AuthKind::OAuth2 => jmail_core::oauth::sign_in(&account).await?,
    };
    jmail_core::verify::account(&account, &credential).await?;
    if !save {
        return Ok(None);
    }
    let is_new = account.id.0 == 0;
    let id = if is_new {
        db.insert_account(&account)?
    } else {
        account.id
    };
    let stored = match account.auth {
        AuthKind::Password => jmail_core::secrets::store_password(&db, id, &secret).await,
        AuthKind::OAuth2 => jmail_core::secrets::store_refresh_token(id, &secret).await,
    };
    if let Err(error) = stored {
        if is_new {
            db.remove_account(id)?;
        }
        return Err(error);
    }
    if !is_new {
        db.update_account_config(&account)?;
    }
    Ok(Some(id))
}
