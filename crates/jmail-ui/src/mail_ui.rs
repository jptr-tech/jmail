mod settings;

use cosmic::iced::advanced::text::Wrapping;
use cosmic::iced::font::{Style as FontStyle, Weight};
use cosmic::iced::widget::{rule, tooltip::Position};
use cosmic::iced::{self, Alignment, Color, Length};
use cosmic::{theme, widget, Element, Theme};
use jmail_core::{
    Account, Block, Flags, Folder, Inline, InlineStyle, Message as Mail, MessageId, MessageView,
    SpecialUse, ThreadFilter, ThreadSummary,
};

use crate::composer::ComposeMode;
use crate::mail_scroller::{MessageScroller, MESSAGE_ROW_HEIGHT, OVERSCAN_ROWS};
use crate::mailbox::{is_previewable, subject};
use crate::selectable_rich_text::SelectableRichText;
use crate::{input, Jmail, Message};

#[derive(Clone, Copy)]
enum Surface {
    Sidebar,
    MessageList,
    Reader,
}

#[derive(Clone, Copy)]
enum Control {
    Row { surface: Surface, selected: bool },
    Tool,
    Primary,
}

impl Jmail {
    pub(super) fn move_view(&self) -> Element<'_, Message> {
        let mut folders = widget::Column::new().width(Length::Fill);
        if let Some(mail) = &self.selected {
            for folder in self.folders.iter().filter(|folder| {
                folder.account_id == mail.account_id && folder.id != mail.folder_id
            }) {
                let label = widget::Row::new()
                    .align_y(Alignment::Center)
                    .spacing(10)
                    .push(mail_icon(folder_icon(folder.special_use), 16))
                    .push(clipped(widget::text::body(folder.path.as_str())));
                folders = folders.push(flat_row(
                    widget::container(label).padding([8, 12]),
                    Surface::Reader,
                    false,
                    Message::MoveFolder(folder.id),
                ));
            }
        }
        widget::Column::new()
            .max_width(460)
            .spacing(14)
            .push(widget::text::title3("Move conversation"))
            .push(folders)
            .push(labeled_action(
                "go-previous-symbolic",
                "Cancel",
                Message::Return,
            ))
            .into()
    }

    pub(super) fn mail_view(&self) -> Element<'_, Message> {
        let composing = self.composer.is_some();
        let reading = self.focus_reading || composing;
        let show_list = !self.narrow || !reading;
        let mut layout = widget::Row::new().height(Length::Fill).width(Length::Fill);

        if self.show_folders && show_list {
            layout = layout
                .push(self.folder_sidebar(if self.narrow { 164.0 } else { 210.0 }))
                .push(pane_separator());
        }
        if show_list {
            layout = layout.push(self.message_list(if self.narrow {
                Length::Fill
            } else {
                Length::Fixed(352.0)
            }));
        }
        if !self.narrow || reading {
            if show_list {
                layout = layout.push(pane_separator());
            }
            layout = layout.push(self.reading_pane());
        }
        layout.into()
    }

    fn folder_sidebar(&self, width: f32) -> Element<'_, Message> {
        let unread = self
            .folders
            .iter()
            .filter(|folder| folder.special_use == SpecialUse::Inbox)
            .map(|folder| u64::from(folder.unread))
            .sum();
        let mut folders = widget::Column::new()
            .width(Length::Fill)
            .push(sidebar_heading("Mailboxes"))
            .push(folder_row(
                "Joined Inbox",
                "mail-folder-inbox-symbolic",
                unread,
                ThreadFilter::Unified,
                self.filter,
            ))
            .push(folder_row(
                "All Mail",
                "mail-archive-symbolic",
                0,
                ThreadFilter::All,
                self.filter,
            ));

        for account in self.accounts.iter().filter(|account| account.enabled) {
            let account_folders = self
                .folders
                .iter()
                .filter(|folder| folder.account_id == account.id);
            let collapsed = self.collapsed_accounts.contains(&account.id);
            let (unread, selected) = if collapsed {
                account_folders
                    .clone()
                    .fold((0, false), |(unread, selected), folder| {
                        let inbox_unread = if folder.special_use == SpecialUse::Inbox {
                            u64::from(folder.unread)
                        } else {
                            0
                        };
                        (
                            unread + inbox_unread,
                            selected || self.filter == ThreadFilter::Folder(folder.id),
                        )
                    })
            } else {
                (0, false)
            };
            folders = folders
                .push(widget::Space::new().height(18))
                .push(account_heading(account, collapsed, unread, selected));
            if collapsed {
                continue;
            }
            for folder in account_folders {
                folders = folders.push(folder_row(
                    folder_label(folder),
                    folder_icon(folder.special_use),
                    u64::from(folder.unread),
                    ThreadFilter::Folder(folder.id),
                    self.filter,
                ));
            }
        }

        panel(
            widget::scrollable(folders.padding([16, 0])).height(Length::Fill),
            Surface::Sidebar,
            self.main_is_frosted(),
        )
        .width(width)
        .into()
    }

    fn message_list(&self, width: Length) -> Element<'_, Message> {
        let searching = !self.search.trim().is_empty();
        let title = if searching {
            "Search results"
        } else {
            match self.filter {
                ThreadFilter::Unified => "Joined Inbox",
                ThreadFilter::All => "All Mail",
                ThreadFilter::Folder(id) => self
                    .folders
                    .iter()
                    .find(|folder| folder.id == id)
                    .map_or("Mail", folder_label),
            }
        };

        let find = input("Search mail", &self.search, Message::Search)
            .id(iced::id::Id::new("mail-search"))
            .leading_icon(
                widget::container(mail_icon("system-search-symbolic", 15))
                    .padding([0, 7])
                    .into(),
            );
        let heading = widget::Column::new()
            .spacing(9)
            .push(widget::text::title3(title))
            .push(find);
        let list_header = widget::container(heading)
            .padding([15, 18])
            .width(Length::Fill);

        let rows: Element<'_, Message> = if self.list.is_empty() {
            widget::container(quiet(widget::text::body(if self.list_loading {
                "Loading conversations…"
            } else if searching {
                "No matching conversations"
            } else {
                "No conversations in this folder"
            })))
            .center(Length::Fill)
            .padding(18)
            .into()
        } else {
            // Keep the full scroll range without laying out hundreds of hidden rows.
            let viewport_rows = (self.window_height / MESSAGE_ROW_HEIGHT).ceil() as usize;
            let start = self
                .list_scroll_row
                .saturating_sub(OVERSCAN_ROWS)
                .min(self.list.len().saturating_sub(viewport_rows));
            let end = (start + viewport_rows + 2 * OVERSCAN_ROWS + 1).min(self.list.len());
            let mut rows = widget::Column::new()
                .width(Length::Fill)
                .push(widget::Space::new().height(start as f32 * MESSAGE_ROW_HEIGHT));
            for thread in &self.list[start..end] {
                let selected = self
                    .selected
                    .as_ref()
                    .is_some_and(|mail| mail.id == thread.message.id);
                rows = rows.push(
                    widget::Column::new()
                        .height(MESSAGE_ROW_HEIGHT)
                        .push(message_row(thread, selected))
                        .push(widget::Space::new().height(Length::Fill))
                        .push(row_separator(Surface::MessageList)),
                );
            }
            rows = rows.push(
                widget::Space::new().height((self.list.len() - end) as f32 * MESSAGE_ROW_HEIGHT),
            );
            Element::new(MessageScroller::new(rows.into(), self.list_scroll_row))
        };

        panel(
            widget::Column::new()
                .push(list_header)
                .push(row_separator(Surface::MessageList))
                .push(rows),
            Surface::MessageList,
            self.main_is_frosted(),
        )
        .width(width)
        .into()
    }

    fn reading_pane(&self) -> Element<'_, Message> {
        let mut pane = widget::Column::new()
            .width(Length::Fill)
            .height(Length::Fill);
        let mut toolbar = widget::Row::new().align_y(Alignment::Center).spacing(2);
        if self.narrow && self.composer.is_none() {
            toolbar = toolbar.push(labeled_action(
                "go-previous-symbolic",
                "Back to mail",
                Message::BackToList,
            ));
        }

        let show_thread = self.composer.as_ref().is_none_or(|composer| {
            matches!(
                composer.mode,
                ComposeMode::Reply | ComposeMode::ReplyAll | ComposeMode::Forward
            )
        });
        if let Some(mail) = self.selected.as_ref().filter(|_| show_thread) {
            if self.narrow && self.composer.is_none() {
                toolbar = toolbar.push(widget::Space::new().width(Length::Fill));
            }
            let is_starred = self.starred();
            toolbar = toolbar
                .push(icon_action(
                    "mail-archive-symbolic",
                    "Archive",
                    Message::Move(SpecialUse::Archive),
                ))
                .push(icon_action(
                    "user-trash-symbolic",
                    "Move to Trash",
                    Message::Move(SpecialUse::Trash),
                ))
                .push(icon_action(
                    "folder-symbolic",
                    "Move to folder",
                    Message::MovePicker,
                ))
                .push(icon_action(
                    "mail-mark-unread-symbolic",
                    "Mark as unread",
                    Message::SetFlag(Flags::SEEN, false),
                ))
                .push(toolbar_icon(
                    "insert-star-symbolic",
                    if is_starred {
                        "Remove star"
                    } else {
                        "Star conversation"
                    },
                    Message::SetFlag(Flags::FLAGGED, !is_starred),
                    is_starred,
                ));
            if !self.narrow {
                toolbar = toolbar.push(widget::Space::new().width(Length::Fill));
            }
            toolbar = toolbar.push(icon_action(
                "window-new-symbolic",
                "Open conversation in a new window",
                Message::Detached,
            ));
            pane = pane
                .push(
                    widget::container(toolbar)
                        .padding([7, 16])
                        .width(Length::Fill),
                )
                .push(row_separator(Surface::Reader));

            let mut content = widget::Column::new()
                .width(Length::Fill)
                .spacing(20)
                .push(self.reading(mail, &self.conversation, true));
            if let Some(composer) = &self.composer {
                content = content.push(
                    widget::container(composer.view(&self.accounts, &self.contacts))
                        .id(iced::id::Id::new(COMPOSER_ID)),
                );
            }
            pane = pane.push(reader_scroll(content));
        } else if let Some(composer) = &self.composer {
            pane = pane.push(reader_scroll(composer.view(&self.accounts, &self.contacts)));
        } else {
            let empty = widget::Column::new()
                .align_x(Alignment::Center)
                .spacing(12)
                .push(
                    widget::container(mail_icon("mail-folder-inbox-symbolic", 28))
                        .padding(16)
                        .class(theme::Container::custom(|theme| widget::container::Style {
                            background: Some(
                                blend(surface_color(theme, Surface::Reader), ink(theme), 0.07)
                                    .into(),
                            ),
                            border: iced::Border {
                                radius: 9.0.into(),
                                ..Default::default()
                            },
                            ..Default::default()
                        })),
                )
                .push(quiet(widget::text::body("Select a conversation")));
            pane = pane.push(widget::container(empty).center(Length::Fill).padding(20));
        }
        panel(pane, Surface::Reader, self.main_is_frosted()).into()
    }

    pub(super) fn reading<'a>(
        &'a self,
        selected: &Mail,
        messages: &[Mail],
        actions: bool,
    ) -> Element<'a, Message> {
        let mut details = widget::Column::new()
            .spacing(14)
            .width(Length::Fill)
            .push(widget::selectable_text::title2(
                subject(selected).to_owned(),
            ));

        for mail in messages {
            let collapsed = self.collapsed.contains(&mail.id);
            details = details
                .push(row_separator(Surface::Reader))
                .push(sender_row(mail, collapsed));
            if collapsed {
                continue;
            }
            if let Some(view) = self.bodies.get(&mail.id) {
                let show_quotes = self.show_quotes.contains(&mail.id);
                let has_quotes = view.has_quotes();
                details = details.push(message_view(view, self.readable, show_quotes));
                if has_quotes {
                    details = details.push(quote_action(mail.id, show_quotes));
                }
            } else {
                details = details.push(widget::selectable_text::body(if mail.snippet.is_empty() {
                    "Loading message…".to_owned()
                } else {
                    mail.snippet.clone()
                }));
            }

            for (index, attachment) in self
                .attachments
                .get(&mail.id)
                .into_iter()
                .flatten()
                .enumerate()
            {
                let index = index as u32;
                let mut row = widget::Row::new()
                    .align_y(Alignment::Center)
                    .spacing(10)
                    .push(mail_icon("mail-attachment-symbolic", 16))
                    .push(clipped(widget::text::body(attachment.filename.clone())))
                    .push(quiet(widget::text::caption(format!(
                        "{} KB",
                        attachment.size.div_ceil(1024)
                    ))));
                if is_previewable(&attachment.filename) {
                    row = row.push(icon_action(
                        "document-open-symbolic",
                        "Open attachment",
                        Message::Attachment(mail.id, index, attachment.filename.clone(), true),
                    ));
                }
                row = row.push(icon_action(
                    "document-save-symbolic",
                    "Save attachment",
                    Message::Attachment(mail.id, index, attachment.filename.clone(), false),
                ));
                details = details
                    .push(row_separator(Surface::Reader))
                    .push(widget::container(row).padding([1, 4]).width(Length::Fill));
            }
        }

        if actions {
            let mut reply = widget::Row::new().align_y(Alignment::Center).spacing(8);
            if selected.flags.draft {
                reply = reply.push(primary_action(
                    "edit-symbolic",
                    "Edit draft",
                    Message::Compose(ComposeMode::Draft),
                ));
            } else {
                for (name, label, mode) in [
                    ("mail-replied-symbolic", "Reply", ComposeMode::Reply),
                    (
                        "mail-reply-all-symbolic",
                        "Reply all",
                        ComposeMode::ReplyAll,
                    ),
                    ("mail-forward-symbolic", "Forward", ComposeMode::Forward),
                ] {
                    reply = reply.push(labeled_action(name, label, Message::Compose(mode)));
                }
            }
            details = details.push(row_separator(Surface::Reader)).push(reply);
        }
        details.into()
    }
}

fn folder_label(folder: &Folder) -> &str {
    if folder.special_use == SpecialUse::None {
        &folder.name
    } else {
        folder.special_use.label()
    }
}

fn folder_icon(kind: SpecialUse) -> &'static str {
    match kind {
        SpecialUse::Inbox => "mail-folder-inbox-symbolic",
        SpecialUse::Sent => "mail-send-symbolic",
        SpecialUse::Drafts => "edit-symbolic",
        SpecialUse::Trash => "user-trash-symbolic",
        SpecialUse::Archive | SpecialUse::All => "mail-archive-symbolic",
        SpecialUse::Spam => "mail-mark-junk-symbolic",
        SpecialUse::None => "folder-symbolic",
    }
}

fn folder_row<'a>(
    label: &'a str,
    icon: &'static str,
    count: u64,
    filter: ThreadFilter,
    active: ThreadFilter,
) -> Element<'a, Message> {
    let selected = filter == active;
    let text = if selected || count > 0 {
        widget::text::heading(label)
    } else {
        widget::text::body(label)
    };
    let content = widget::Row::new()
        .align_y(Alignment::Center)
        .spacing(11)
        .width(Length::Fill)
        .push(mail_icon(icon, 16))
        .push(clipped(text));
    let content = if count == 0 {
        content
    } else {
        content.push(quiet(widget::text::caption(count.to_string())))
    };

    flat_row(
        widget::container(content).padding([7, 15]),
        Surface::Sidebar,
        selected,
        Message::Filter(filter),
    )
}

fn message_row(thread: &ThreadSummary, selected: bool) -> Element<'_, Message> {
    let mail = &thread.message;
    let unread = thread.unread > 0;
    let sender = if unread {
        widget::text::heading(mail.from.display())
    } else {
        widget::text::body(mail.from.display())
    };
    let sender_line = widget::Row::new()
        .align_y(Alignment::Center)
        .spacing(8)
        .push(clipped(sender))
        .push(quiet(widget::text::caption(short_date(mail))));
    let mut subject_line = widget::Row::new()
        .align_y(Alignment::Center)
        .spacing(7)
        .push(clipped(if unread {
            widget::text::heading(subject(mail))
        } else {
            widget::text::body(subject(mail))
        }));
    if thread.count > 1 {
        subject_line = subject_line.push(quiet(widget::text::caption(thread.count.to_string())));
    }
    if mail.has_attachments {
        subject_line = subject_line.push(mail_icon("mail-attachment-symbolic", 13));
    }
    if thread.starred > 0 {
        subject_line = subject_line.push(accent_icon("insert-star-symbolic", 13));
    }
    let snippet = mail
        .snippet
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let body = widget::Column::new()
        .width(Length::Fill)
        .spacing(1)
        .push(sender_line)
        .push(subject_line)
        .push(clipped(quiet(widget::text::caption(snippet))));
    let dot = if unread {
        accent_mark(6.0, 6.0, 3.0)
    } else {
        widget::Space::new().width(6).into()
    };
    let content = widget::Row::new()
        .spacing(10)
        .align_y(Alignment::Start)
        .push(widget::container(dot).padding([7, 0]))
        .push(body);
    flat_row(
        widget::container(content).padding([10, 14]),
        Surface::MessageList,
        selected,
        Message::Select(mail.id),
    )
}

fn sender_row(mail: &Mail, collapsed: bool) -> Element<'static, Message> {
    let name = mail.from.display().to_owned();
    let initials = name
        .split_whitespace()
        .take(2)
        .filter_map(|word| word.chars().next())
        .flat_map(char::to_uppercase)
        .collect::<String>();
    let avatar =
        widget::container(widget::text::caption_heading(initials).class(theme::Text::Accent))
            .center_x(36)
            .center_y(36)
            .class(theme::Container::custom(|theme| widget::container::Style {
                background: Some(
                    blend(surface_color(theme, Surface::Reader), accent(theme), 0.14).into(),
                ),
                border: iced::Border {
                    radius: 6.0.into(),
                    ..Default::default()
                },
                ..Default::default()
            }));
    let contact = if collapsed || mail.from.name.is_empty() {
        name.clone()
    } else {
        format!("{name}  <{}>", mail.from.email)
    };
    let mut labels = widget::Column::new()
        .width(Length::Fill)
        .push(clipped(widget::text::heading(contact)));
    if !collapsed && !mail.to.is_empty() {
        let to = mail
            .to
            .iter()
            .map(|address| address.display())
            .collect::<Vec<_>>()
            .join(", ");
        labels = labels.push(clipped(quiet(widget::text::caption(format!("To {to}")))));
    }
    let date = if collapsed {
        short_date(mail)
    } else {
        format!(
            "{}, {} · {:02}:{:02} UTC",
            short_date(mail),
            mail.date.year(),
            mail.date.hour(),
            mail.date.minute()
        )
    };
    let row = widget::Row::new()
        .align_y(Alignment::Center)
        .spacing(10)
        .width(Length::Fill)
        .push(avatar)
        .push(labels)
        .push(quiet(widget::text::caption(date)))
        .push(mail_icon(
            if collapsed {
                "go-next-symbolic"
            } else {
                "pan-down-symbolic"
            },
            13,
        ));
    plain_control(
        widget::container(row).padding([3, 0]),
        Control::Tool,
        Message::ToggleBody(mail.id),
    )
    .width(Length::Fill)
    .into()
}

fn short_date(mail: &Mail) -> String {
    let month = mail.date.month().to_string();
    format!("{} {}", &month[..3], mail.date.day())
}

fn quote_action(id: MessageId, show_quotes: bool) -> Element<'static, Message> {
    labeled_action(
        if show_quotes {
            "pan-down-symbolic"
        } else {
            "go-next-symbolic"
        },
        if show_quotes {
            "Hide quoted text"
        } else {
            "Show quoted text"
        },
        Message::ToggleQuote(id),
    )
}

fn message_view(view: &MessageView, readable: bool, show_quotes: bool) -> Element<'static, Message> {
    let base_size = if readable { 16.0 } else { 14.0 };
    let link_color = accent(&theme::active());
    if view.blocks.is_empty() {
        return widget::selectable_text::body("No readable content.").into();
    }
    render_blocks(&view.blocks, base_size, link_color, show_quotes)
}

fn render_blocks(
    blocks: &[Block],
    base_size: f32,
    link_color: Color,
    show_quotes: bool,
) -> Element<'static, Message> {
    let mut column = widget::Column::new()
        .width(Length::Fill)
        .spacing((base_size * 0.45).max(6.0));
    for block in blocks {
        if !show_quotes && matches!(block, Block::Quote(_)) {
            continue;
        }
        column = match block {
            Block::Paragraph(inlines) => {
                column.push(rich_body(inlines, base_size, link_color, false))
            }
            Block::Heading { level, content } => {
                let size = base_size
                    * match level {
                        1 => 1.55,
                        2 => 1.35,
                        3 => 1.2,
                        4 => 1.1,
                        _ => 1.05,
                    };
                column.push(rich_body(content, size, link_color, true))
            }
            Block::ListItem { marker, content } => {
                let marker = widget::container(
                    widget::text::body(marker.clone()).size(base_size),
                )
                .width(Length::Fixed(22.0));
                let row = widget::Row::new()
                    .align_y(Alignment::Start)
                    .spacing(6)
                    .width(Length::Fill)
                    .push(marker)
                    .push(rich_body(content, base_size, link_color, false));
                column.push(row)
            }
            Block::Quote(blocks) => {
                let inner = render_blocks(blocks, base_size, link_color, true);
                column.push(
                    widget::container(inner)
                        .width(Length::Fill)
                        .padding([6, 12])
                        .class(theme::Container::custom(|theme| {
                            widget::container::Style {
                                background: Some(
                                    blend(
                                        surface_color(theme, Surface::Reader),
                                        ink(theme),
                                        0.045,
                                    )
                                    .into(),
                                ),
                                border: iced::Border {
                                    radius: 6.0.into(),
                                    ..Default::default()
                                },
                                ..Default::default()
                            }
                        })),
                )
            }
            Block::Rule => column.push(row_separator(Surface::Reader)),
            Block::Button { label, url } => {
                let button = widget::button::standard(label.clone())
                    .on_press(Message::OpenLink(url.clone()));
                column.push(widget::Row::new().push(button))
            }
        };
    }
    column.into()
}

fn rich_body(
    inlines: &[Inline],
    size: f32,
    link_color: Color,
    bold_default: bool,
) -> Element<'static, Message> {
    let spans = inline_spans(inlines, link_color, bold_default);
    if spans.is_empty() {
        return widget::Space::new().width(Length::Fill).into();
    }
    SelectableRichText::new(spans)
        .size(size)
        .width(Length::Fill)
        .on_link_click(Message::OpenLink)
        .into()
}

type StyledSpan = cosmic::iced::widget::text::Span<'static, String, cosmic::iced::Font>;

fn inline_spans(
    inlines: &[Inline],
    link_color: Color,
    bold_default: bool,
) -> Vec<StyledSpan> {
    let mut spans = Vec::new();
    for inline in inlines {
        match inline {
            Inline::Text { text, style } => {
                spans.push(styled_span(
                    text.clone(),
                    *style,
                    bold_default,
                    None,
                    link_color,
                ));
            }
            Inline::Link {
                text,
                url,
                style,
                ..
            } => {
                spans.push(styled_span(
                    text.clone(),
                    *style,
                    bold_default,
                    Some(url.as_str()),
                    link_color,
                ));
            }
            Inline::Break => {
                spans.push(cosmic::iced::widget::span::<String, cosmic::iced::Font>("\n"));
            }
        }
    }
    spans
}

fn styled_span(
    text: String,
    style: InlineStyle,
    bold_default: bool,
    link: Option<&str>,
    link_color: Color,
) -> StyledSpan {
    let mut font = if style.code {
        cosmic::font::mono()
    } else {
        cosmic::font::default()
    };
    font.weight = if style.bold || bold_default {
        Weight::Bold
    } else {
        Weight::Normal
    };
    font.style = if style.italic {
        FontStyle::Italic
    } else {
        FontStyle::Normal
    };
    let mut span = cosmic::iced::widget::span::<String, cosmic::iced::Font>(text).font(font);
    if style.strike {
        span = span.strikethrough(true);
    }
    if let Some(url) = link {
        span = span.color(link_color).link(url.to_string());
    }
    span
}

pub(super) const READER_SCROLL_ID: &str = "jmail-reader-scroll";
pub(super) const COMPOSER_ID: &str = "jmail-composer";

fn reader_scroll<'a>(content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    let page = widget::container(content)
        .width(Length::Fill)
        .max_width(780);
    widget::scrollable(widget::container(page).center_x(Length::Fill).padding(24))
        .height(Length::Fill)
        .id(iced::id::Id::new(READER_SCROLL_ID))
        .into()
}

fn sidebar_heading(label: &str) -> Element<'_, Message> {
    widget::container(clipped(quiet(widget::text::caption_heading(label))))
        .padding([5, 17])
        .width(Length::Fill)
        .into()
}

fn account_heading(
    account: &Account,
    collapsed: bool,
    unread: u64,
    selected: bool,
) -> Element<'_, Message> {
    let mut heading = widget::Row::new()
        .align_y(Alignment::Center)
        .spacing(10)
        .push(mail_icon(
            if collapsed {
                "go-next-symbolic"
            } else {
                "pan-down-symbolic"
            },
            13,
        ))
        .push(clipped(quiet(widget::text::caption_heading(&account.name))));
    if unread > 0 {
        heading = heading.push(quiet(widget::text::caption(unread.to_string())));
    }
    flat_row(
        widget::container(heading).padding([6, 15]),
        Surface::Sidebar,
        selected,
        Message::ToggleAccountFolders(account.id),
    )
}

pub(super) fn settings_page(content: Element<'_, Message>, frosted: bool) -> Element<'_, Message> {
    let page = widget::container(content)
        .max_width(720)
        .width(Length::Fill);
    panel(
        widget::scrollable(
            widget::container(page)
                .center_x(Length::Fill)
                .padding([20, 24]),
        )
        .height(Length::Fill),
        Surface::Reader,
        frosted,
    )
    .into()
}

#[cfg(windows)]
pub(super) fn glass_window(content: Element<'_, Message>) -> Element<'_, Message> {
    widget::container(content)
        .width(Length::Fill)
        .height(Length::Fill)
        .class(theme::Container::custom(|theme| widget::container::Style {
            background: Some(
                Color {
                    a: 0.26,
                    ..surface_color(theme, Surface::Reader)
                }
                .into(),
            ),
            ..Default::default()
        }))
        .into()
}

#[cfg(windows)]
pub(super) fn detached_page(content: Element<'_, Message>, frosted: bool) -> Element<'_, Message> {
    if frosted {
        glass_window(content)
    } else {
        panel(content, Surface::Reader, false).into()
    }
}

fn panel<'a>(
    content: impl Into<Element<'a, Message>>,
    surface: Surface,
    frosted: bool,
) -> widget::Container<'a, Message, Theme, cosmic::Renderer> {
    widget::container(content)
        .width(Length::Fill)
        .height(Length::Fill)
        .clip(true)
        .class(theme::Container::custom(move |theme| {
            widget::container::Style {
                background: Some(panel_color(theme, surface, frosted).into()),
                ..Default::default()
            }
        }))
}

fn panel_color(theme: &Theme, surface: Surface, frosted: bool) -> Color {
    let alpha = if frosted {
        match surface {
            Surface::Sidebar => 0.22,
            Surface::MessageList => 0.14,
            Surface::Reader => 0.08,
        }
    } else if theme.transparent {
        theme.cosmic().background(true).base.alpha
    } else {
        1.0
    };
    Color {
        a: alpha,
        ..surface_color(theme, surface)
    }
}

fn clipped<'a>(text: widget::Text<'a, Theme, cosmic::Renderer>) -> Element<'a, Message> {
    widget::container(text.wrapping(Wrapping::None))
        .width(Length::Fill)
        .clip(true)
        .into()
}

fn quiet(
    text: widget::Text<'_, Theme, cosmic::Renderer>,
) -> widget::Text<'_, Theme, cosmic::Renderer> {
    let theme = theme::active();
    text.class(theme::Text::Color(blend(
        surface_color(&theme, Surface::Reader),
        ink(&theme),
        0.70,
    )))
}

fn flat_row<'a>(
    content: impl Into<Element<'a, Message>>,
    surface: Surface,
    selected: bool,
    message: Message,
) -> Element<'a, Message> {
    let marker: Element<'_, Message> = if selected {
        accent_mark(3.0, Length::Fill, 0.0)
    } else {
        widget::Space::new().width(3).into()
    };
    let row = widget::Row::new()
        .width(Length::Fill)
        .push(marker)
        .push(content);
    plain_control(row, Control::Row { surface, selected }, message)
        .width(Length::Fill)
        .into()
}

fn accent_mark(width: f32, height: impl Into<Length>, radius: f32) -> Element<'static, Message> {
    widget::container(widget::Space::new())
        .width(width)
        .height(height)
        .class(theme::Container::custom(move |theme| {
            widget::container::Style {
                background: Some(accent(theme).into()),
                border: iced::Border {
                    radius: radius.into(),
                    ..Default::default()
                },
                ..Default::default()
            }
        }))
        .into()
}

pub(super) fn icon_action(
    name: &'static str,
    label: &'static str,
    message: Message,
) -> Element<'static, Message> {
    toolbar_icon(name, label, message, false)
}

fn toolbar_icon(
    name: &'static str,
    label: &'static str,
    message: Message,
    accented: bool,
) -> Element<'static, Message> {
    let icon = if accented {
        accent_icon(name, 17)
    } else {
        mail_icon(name, 17)
    };
    widget::tooltip(
        plain_control(
            widget::container(icon).center_x(34).center_y(34),
            Control::Tool,
            message,
        ),
        widget::text::caption(label),
        Position::Bottom,
    )
    .into()
}

pub(super) fn primary_action(
    name: &'static str,
    label: &'static str,
    message: Message,
) -> Element<'static, Message> {
    action_label(name, label, Control::Primary, message)
}

/// A disabled primary action with an animated spinner, used while a message is
/// being sent or a draft is being saved.
pub(super) fn busy_primary_action(label: &'static str) -> Element<'static, Message> {
    let theme = theme::active();
    let on = Color::from(theme.cosmic().accent_button.on);
    let spinner = widget::progress_bar::indeterminate_circular()
        .size(16.0)
        .bar_height(2.0)
        .bar_color(Color { a: 0.65, ..on })
        .track_color(Color { a: 0.18, ..on });
    let row = widget::Row::new()
        .align_y(Alignment::Center)
        .spacing(7)
        .push(spinner)
        .push(widget::text::body(label));
    widget::button::custom(widget::container(row).padding([7, 9]))
        .padding(0)
        .class(theme::Button::Custom {
            active: Box::new(|focused, theme| busy_control_style(theme, focused)),
            hovered: Box::new(|focused, theme| busy_control_style(theme, focused)),
            pressed: Box::new(|focused, theme| busy_control_style(theme, focused)),
            disabled: Box::new(|theme| busy_control_style(theme, false)),
        })
        .on_press_maybe(None)
        .into()
}

fn busy_control_style(theme: &Theme, focused: bool) -> widget::button::Style {
    let mut style = widget::button::Style::default();
    let colors = &theme.cosmic().accent_button;
    let background = Color::from(colors.base);
    let on = Color::from(colors.on);
    style.background = Some(
        Color {
            a: background.a * 0.45,
            ..background
        }
        .into(),
    );
    style.border_radius = 5.0.into();
    style.text_color = Some(Color { a: 0.65, ..on }.into());
    style.icon_color = Some(Color { a: 0.65, ..on }.into());
    if focused {
        style.border_color = accent(theme);
        style.border_width = 1.0;
    }
    style
}

pub(super) fn labeled_action(
    name: &'static str,
    label: &'static str,
    message: Message,
) -> Element<'static, Message> {
    action_label(name, label, Control::Tool, message)
}

fn action_label(
    name: &'static str,
    label: &'static str,
    control: Control,
    message: Message,
) -> Element<'static, Message> {
    let row = widget::Row::new()
        .align_y(Alignment::Center)
        .spacing(7)
        .push(mail_icon(name, 16))
        .push(widget::text::caption_heading(label));
    plain_control(widget::container(row).padding([7, 9]), control, message).into()
}

fn mail_icon(name: &'static str, size: u16) -> widget::icon::Icon {
    widget::icon::from_name(name).size(size).icon()
}

fn accent_icon(name: &'static str, size: u16) -> widget::icon::Icon {
    mail_icon(name, size).class(theme::Svg::custom(|theme| widget::svg::Style {
        color: Some(accent(theme)),
        ..Default::default()
    }))
}

fn plain_control<'a>(
    content: impl Into<Element<'a, Message>>,
    kind: Control,
    message: Message,
) -> widget::button::Button<'a, Message> {
    widget::button::custom(content)
        .padding(0)
        .class(theme::Button::Custom {
            active: Box::new(move |focused, theme| control_style(theme, kind, focused, false)),
            hovered: Box::new(move |focused, theme| control_style(theme, kind, focused, true)),
            pressed: Box::new(move |focused, theme| control_style(theme, kind, focused, true)),
            disabled: Box::new(move |theme| control_style(theme, kind, false, false)),
        })
        .on_press(message)
}

fn control_style(
    theme: &Theme,
    kind: Control,
    focused: bool,
    hovered: bool,
) -> widget::button::Style {
    let mut style = widget::button::Style::default();
    let on = ink(theme);
    let highlight = accent(theme);
    match kind {
        Control::Row { surface, selected } => {
            let base = surface_color(theme, surface);
            style.background = if selected {
                Some(blend(base, highlight, if hovered { 0.20 } else { 0.14 }).into())
            } else if hovered {
                Some(blend(base, on, 0.07).into())
            } else {
                None
            };
        }
        Control::Tool => {
            style.border_radius = 5.0.into();
            if hovered {
                style.background = Some(Color { a: 0.095, ..on }.into());
            }
        }
        Control::Primary => {
            style.border_radius = 5.0.into();
            let colors = &theme.cosmic().accent_button;
            style.background =
                Some(Color::from(if hovered { colors.hover } else { colors.base }).into());
            style.icon_color = Some(colors.on.into());
            style.text_color = Some(colors.on.into());
        }
    }
    if focused {
        style.border_color = highlight;
        style.border_width = 1.0;
    }
    style
}

fn pane_separator() -> Element<'static, Message> {
    rule::vertical(1)
        .class(theme::Rule::custom(|theme| rule::Style {
            color: blend(surface_color(theme, Surface::Reader), ink(theme), 0.15),
            radius: 0.0.into(),
            fill_mode: rule::FillMode::Full,
            snap: true,
        }))
        .into()
}

fn row_separator(surface: Surface) -> Element<'static, Message> {
    rule::horizontal(1)
        .class(theme::Rule::custom(move |theme| rule::Style {
            color: blend(surface_color(theme, surface), ink(theme), 0.09),
            radius: 0.0.into(),
            fill_mode: rule::FillMode::Full,
            snap: true,
        }))
        .into()
}

fn surface_color(theme: &Theme, surface: Surface) -> Color {
    let base = Color::from(theme.cosmic().background(theme.transparent).base);
    match surface {
        Surface::Sidebar => blend(
            base,
            ink(theme),
            if theme.theme_type.is_dark() {
                0.045
            } else {
                0.035
            },
        ),
        Surface::MessageList => blend(base, ink(theme), 0.015),
        Surface::Reader => base,
    }
}

fn ink(theme: &Theme) -> Color {
    theme.cosmic().background(theme.transparent).on.into()
}

fn accent(theme: &Theme) -> Color {
    theme.cosmic().accent.base.into()
}

fn blend(a: Color, b: Color, amount: f32) -> Color {
    let rest = 1.0 - amount;
    Color::from_rgb(
        a.r * rest + b.r * amount,
        a.g * rest + b.g * amount,
        a.b * rest + b.b * amount,
    )
}
