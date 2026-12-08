use std::fmt;

use cosmic::iced::{widget::pick_list, Alignment, Background, Length};
use cosmic::widget::{self, settings};
use cosmic::{theme, Element, Theme};
use jmail_core::Account;

use super::{icon_action, labeled_action, mail_icon, primary_action};
use crate::{prefs, Jmail, Message};

#[derive(Clone, Copy, PartialEq, Eq)]
struct Interval(u64, &'static str);

impl fmt::Display for Interval {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.1)
    }
}

const INTERVALS: [Interval; 4] = [
    Interval(30, "30 seconds"),
    Interval(60, "1 minute"),
    Interval(120, "2 minutes"),
    Interval(300, "5 minutes"),
];

impl Jmail {
    pub(crate) fn settings_view(&self) -> Element<'_, Message> {
        let frosted = self.main_is_frosted();
        let accounts_header = widget::Row::new()
            .align_y(Alignment::Center)
            .spacing(12)
            .push(widget::text::heading("Accounts").width(Length::Fill))
            .push(primary_action(
                "list-add-symbolic",
                "Add account",
                Message::EditAccount(None),
            ));
        let mut accounts = preference_section(frosted)
            .header(accounts_header)
            .extend(self.accounts.iter().map(account_row));
        if self.accounts.is_empty() {
            accounts = accounts.add(widget::text::body("No accounts added"));
        }

        let reading = preference_section(frosted).title("Reading").add(
            settings::item::builder("Larger message text")
                .description("Increase the text size in the message reader.")
                .toggler(self.readable, Message::Readable),
        );
        let composing = cfg!(target_os = "linux").then(|| {
            preference_section(frosted).title("Composing").add(
                settings::item::builder("Suggest GNOME address book contacts")
                    .toggler(self.use_contacts, Message::UseContacts),
            )
        });

        let notifications = prefs::get_bool(&self.db, prefs::NOTIFICATIONS_ENABLED, false);
        let notifications_section = preference_section(frosted)
            .title("Notifications")
            .add(
                settings::item::builder("Notify me about new inbox mail")
                    .toggler(notifications, Message::Notifications),
            )
            .add_maybe((notifications && cfg!(target_os = "linux")).then(|| {
                settings::item::builder("Group notifications by account").toggler(
                    prefs::get_bool(&self.db, prefs::NOTIFICATIONS_GROUP, true),
                    Message::GroupNotifications,
                )
            }));

        let current = prefs::get_u64(&self.db, prefs::POLL_INTERVAL, 60);
        let interval = pick_list(
            INTERVALS,
            INTERVALS.into_iter().find(|option| option.0 == current),
            |option| Message::PollInterval(option.0),
        )
        .placeholder(format!("{current} seconds"))
        .width(132);
        let sync = preference_section(frosted)
            .title("Sync")
            .add(
                settings::item::builder("Mail polling interval")
                    .description("Applies after restarting Jmail.")
                    .control(interval),
            )
            .add(
                settings::item::builder("Local mail cache")
                    .description("Download a fresh copy of your mail from the server.")
                    .control(labeled_action(
                        "view-refresh-symbolic",
                        "Rebuild cache",
                        Message::Rebuild,
                    )),
            );
        let help = preference_section(frosted)
            .title("Help")
            .add(settings_link("Keyboard shortcuts", Message::Shortcuts))
            .add(settings_link("About Jmail", Message::About));

        let content = widget::Column::new()
            .width(Length::Fill)
            .spacing(22)
            .push(page_heading("Settings", "Back to mail", Message::Return));
        #[cfg(windows)]
        let content = content.push(
            preference_section(frosted).title("Appearance").add(
                settings::item::builder("Glassy windows")
                    .description("Use a see-through, blurred background when Windows supports it.")
                    .toggler(self.frost_windows, Message::FrostWindows),
            ),
        );
        content
            .push(accounts)
            .push(reading)
            .push_maybe(composing)
            .push(notifications_section)
            .push(sync)
            .push(help)
            .into()
    }

    pub(crate) fn info(&self, title: &'static str, value: &'static str) -> Element<'_, Message> {
        widget::Column::new()
            .spacing(22)
            .push(page_heading(title, "Back to settings", Message::Settings))
            .push(preference_section(self.main_is_frosted()).add(widget::text::body(value)))
            .into()
    }
}

fn preference_section<'a>(frosted: bool) -> settings::Section<'a, Message> {
    if !frosted {
        return settings::section();
    }
    let style = theme::Container::custom(|theme| {
        let mut style = <Theme as cosmic::iced::widget::container::Catalog>::style(
            theme,
            &theme::Container::List,
        );
        if let Some(Background::Color(color)) = &mut style.background {
            color.a = 0.29;
        }
        style
    });
    settings::section::with_column(widget::list_column().style(style))
}

fn account_row(account: &Account) -> impl widget::list_column::IntoListItem<'_, Message> {
    let id = account.id;
    let name = account.name.trim();
    let mut item = settings::item::builder(account.email.as_str());
    if !name.is_empty() && name != account.email {
        item = settings::item::builder(name).description(account.email.as_str());
    }
    item.control(
        widget::Row::new()
            .align_y(Alignment::Center)
            .spacing(6)
            .push(
                widget::toggler(account.enabled)
                    .width(Length::Shrink)
                    .on_toggle(move |enabled| Message::EnableAccount(id, enabled)),
            )
            .push(icon_action(
                "edit-symbolic",
                "Edit account",
                Message::EditAccount(Some(id)),
            ))
            .push(icon_action(
                "user-trash-symbolic",
                "Remove account",
                Message::ConfirmRemove(id),
            )),
    )
}

fn page_heading(
    title: &'static str,
    back: &'static str,
    message: Message,
) -> Element<'static, Message> {
    widget::Column::new()
        .align_x(Alignment::Start)
        .spacing(8)
        .push(labeled_action("go-previous-symbolic", back, message))
        .push(widget::text::title1(title))
        .into()
}

fn settings_link<'a>(label: &'a str, message: Message) -> widget::list::ListButton<'a, Message> {
    widget::list::button(settings::item(label, mail_icon("go-next-symbolic", 14))).on_press(message)
}
