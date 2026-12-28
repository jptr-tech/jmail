use cosmic::iced::{
    keyboard,
    widget::{pick_list, text_editor},
    Alignment, Length,
};
use cosmic::{widget, Element};
use jmail_core::{
    accept_suggestion, insertable_address, parse_address_list, prefixed_subject, recipient_token,
    reply_recipients, Account, AccountId, Address, ContactIndex, Db, DraftRef, Message as Mail,
    OutgoingAttachment, OutgoingMessage, Result,
};

use crate::mail_ui::{icon_action, labeled_action, primary_action};
use crate::{button, input, markdown, Message};

#[derive(Clone, Copy, PartialEq, Eq)]
struct FromAddress<'a> {
    id: AccountId,
    email: &'a str,
}

impl std::fmt::Display for FromAddress<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.email)
    }
}

pub const BODY_EDITOR_ID: &str = "jmail-composer-body";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComposeMode {
    New,
    Reply,
    ReplyAll,
    Forward,
    Draft,
}

pub struct Composer {
    pub account: Account,
    pub mode: ComposeMode,
    pub target: Option<Mail>,
    pub recipients: [String; 3],
    pub subject: String,
    pub content: text_editor::Content<cosmic::Renderer>,
    pub attachments: Vec<OutgoingAttachment>,
    pub draft: Option<DraftRef>,
    pub busy: Option<u64>,
    pub saving_draft: bool,
    pub preview: bool,
    preview_items: Vec<widget::markdown::Item>,
    pub active_recipient: Option<usize>,
    pub message_id: String,
}

impl Composer {
    pub fn new(
        db: &Db,
        account: Account,
        mode: ComposeMode,
        target: Option<Mail>,
        own: &[String],
    ) -> Self {
        let mut recipients = [String::new(), String::new(), String::new()];
        let mut subject = String::new();
        let mut body = String::new();
        let mut draft = None;
        let mut message_id = OutgoingMessage::generate_message_id(&account.email);
        if let Some(mail) = &target {
            let original = db
                .message_body(mail.id)
                .ok()
                .flatten()
                .map(|body| crate::body_text(&body))
                .unwrap_or_else(|| mail.snippet.clone());
            match mode {
                ComposeMode::Reply | ComposeMode::ReplyAll => {
                    let (to, cc) =
                        reply_recipients(mail, own, matches!(mode, ComposeMode::ReplyAll));
                    recipients[0] = display(&to);
                    recipients[1] = display(&cc);
                    subject = prefixed_subject(&mail.subject, "Re: ");
                    let quote = original
                        .lines()
                        .map(|line| format!("> {line}"))
                        .collect::<Vec<_>>()
                        .join("\n");
                    body = format!(
                        "\n\nOn {}, {} wrote:\n{quote}",
                        mail.date.date(),
                        mail.from.display()
                    );
                }
                ComposeMode::Forward => {
                    subject = prefixed_subject(&mail.subject, "Fwd: ");
                    body = format!("\n\n---------- Forwarded message ----------\nFrom: {}\nDate: {}\nSubject: {}\nTo: {}\n\n{}",
                        insertable_address(&mail.from), mail.date.date(), mail.subject, display(&mail.to), original);
                }
                ComposeMode::Draft => {
                    recipients[0] = display(&mail.to);
                    recipients[1] = display(&mail.cc);
                    subject.clone_from(&mail.subject);
                    body = original;
                    if !mail.message_id.is_empty() {
                        message_id.clone_from(&mail.message_id);
                    }
                    draft = db
                        .folder(mail.folder_id)
                        .ok()
                        .flatten()
                        .map(|folder| DraftRef {
                            folder: folder.path,
                            uid: mail.uid,
                            message_id: message_id.clone(),
                        });
                }
                ComposeMode::New => {}
            }
        }
        let mut content = text_editor::Content::with_text(&body);
        content.move_to(text_editor::Cursor {
            position: text_editor::Position { line: 0, column: 0 },
            selection: None,
        });
        Self {
            account,
            mode,
            target,
            recipients,
            subject,
            content,
            attachments: Vec::new(),
            draft,
            busy: None,
            saving_draft: false,
            preview: false,
            preview_items: Vec::new(),
            active_recipient: None,
            message_id,
        }
    }

    pub fn outgoing(&self, draft: bool) -> Result<OutgoingMessage> {
        let [to, cc, bcc] = self
            .recipients
            .each_ref()
            .map(|recipients| parse_address_list(recipients));
        if !draft && to.is_empty() && cc.is_empty() && bcc.is_empty() {
            return Err(jmail_core::Error::Config(
                "Add at least one recipient.".into(),
            ));
        }
        let mut in_reply_to = String::new();
        let mut references = Vec::new();
        if let Some(target) = &self.target {
            references.clone_from(&target.references);
            if matches!(self.mode, ComposeMode::Reply | ComposeMode::ReplyAll) {
                in_reply_to.clone_from(&target.message_id);
                if !in_reply_to.is_empty() && !references.contains(&in_reply_to) {
                    references.push(in_reply_to.clone());
                }
            } else if matches!(self.mode, ComposeMode::Draft) {
                in_reply_to.clone_from(&target.in_reply_to);
            } else {
                references.clear();
            }
        }
        Ok(OutgoingMessage {
            message_id: self.message_id.clone(),
            from: Address::new(&self.account.display_name, &self.account.email),
            to,
            cc,
            bcc,
            subject: self.subject.clone(),
            markdown: self.content.text(),
            in_reply_to,
            references,
            attachments: self.attachments.clone(),
            forward_of: self
                .target
                .as_ref()
                .filter(|_| matches!(self.mode, ComposeMode::Forward))
                .map(|mail| mail.id),
        })
    }

    pub fn accept(&mut self, index: usize, address: &Address) {
        let value = &self.recipients[index];
        self.recipients[index] =
            accept_suggestion(value, value.len(), &insertable_address(address)).0;
        self.active_recipient = None;
    }

    pub fn toggle_preview(&mut self) {
        self.preview = !self.preview;
        if self.preview {
            self.preview_items = widget::markdown::parse(&self.content.text()).collect();
        }
    }

    pub fn view<'a>(
        &'a self,
        accounts: &'a [Account],
        contacts: &ContactIndex,
    ) -> Element<'a, Message> {
        let mut form =
            widget::Column::new()
                .spacing(10)
                .push(widget::text::title3(match self.mode {
                    ComposeMode::New => "New message",
                    ComposeMode::Reply => "Reply",
                    ComposeMode::ReplyAll => "Reply all",
                    ComposeMode::Forward => "Forward",
                    ComposeMode::Draft => "Edit draft",
                }));
        let addresses: Vec<_> = accounts
            .iter()
            .filter(|account| account.enabled && !account.smtp_host.is_empty())
            .map(|account| FromAddress {
                id: account.id,
                email: &account.email,
            })
            .collect();
        let mut from = widget::Row::new()
            .align_y(Alignment::Center)
            .spacing(10)
            .push(widget::text::caption_heading("From"));
        if addresses.len() > 1 && self.draft.is_none() {
            let selected = addresses
                .iter()
                .find(|address| address.id == self.account.id)
                .copied();
            from = from.push(pick_list(addresses, selected, |address| {
                Message::ComposeAccount(address.id)
            }));
        } else {
            from = from.push(widget::text::body(self.account.email.as_str()));
        }
        form = form.push(from);
        for (index, title) in ["To", "Cc", "Bcc"].into_iter().enumerate() {
            let value = &self.recipients[index];
            form = form.push(input(title, value, move |value| {
                Message::Recipient(index, value)
            }));
            if self.active_recipient == Some(index) {
                let token = recipient_token(value, value.len());
                let exclude = parse_address_list(value)
                    .into_iter()
                    .filter(|address| !address.email.eq_ignore_ascii_case(&token.text))
                    .map(|address| address.email)
                    .collect::<Vec<_>>();
                for address in contacts.suggest(&token.text, &exclude, 4) {
                    form = form.push(button(
                        insertable_address(&address),
                        Message::AcceptRecipient(index, address),
                    ));
                }
            }
        }
        form = form.push(input("Subject", &self.subject, Message::Subject));
        if self.preview {
            form = form.push(markdown(&self.preview_items, true));
        } else {
            let mut editor = text_editor::TextEditor::new(&self.content)
                .id(cosmic::iced::id::Id::new(BODY_EDITOR_ID))
                .placeholder("Write your message in Markdown")
                .height(Length::Fixed(210.0));
            if self.busy.is_none() {
                editor = editor
                    .key_binding(|press| {
                        let control = press.modifiers.control();
                        let enter = matches!(
                            press.key.as_ref(),
                            keyboard::Key::Named(keyboard::key::Named::Enter)
                        ) || matches!(
                            press.modified_key.as_ref(),
                            keyboard::Key::Named(keyboard::key::Named::Enter)
                        );
                        if control && enter {
                            Some(text_editor::Binding::Custom(Message::Submit(false)))
                        } else {
                            text_editor::Binding::from_key_press(press)
                        }
                    })
                    .on_action(Message::EditBody);
            }
            form = form.push(editor);
        }
        for (index, attachment) in self.attachments.iter().enumerate() {
            form = form.push(
                widget::Row::new()
                    .align_y(Alignment::Center)
                    .spacing(6)
                    .push(widget::text(attachment.filename.as_str()))
                    .push(icon_action(
                        "window-close-symbolic",
                        "Remove attachment",
                        Message::RemoveAttachment(index),
                    )),
            );
        }
        let controls = if self.busy.is_some() {
            let label = if self.saving_draft {
                "Saving…"
            } else {
                "Sending…"
            };
            widget::Row::new()
                .align_y(Alignment::Center)
                .spacing(6)
                .push(crate::mail_ui::busy_primary_action(label))
        } else {
            let controls = widget::Row::new()
                .align_y(Alignment::Center)
                .spacing(6)
                .push(primary_action(
                    "mail-send-symbolic",
                    "Send",
                    Message::Submit(false),
                ))
                .push(labeled_action(
                    "document-save-symbolic",
                    "Save draft",
                    Message::Submit(true),
                ))
                .push(icon_action(
                    "mail-attachment-symbolic",
                    "Attach files",
                    Message::PickAttachments,
                ))
                .push(icon_action(
                    if self.preview {
                        "edit-symbolic"
                    } else {
                        "document-print-preview-symbolic"
                    },
                    if self.preview {
                        "Edit message"
                    } else {
                        "Preview message"
                    },
                    Message::TogglePreview,
                ))
                .push(widget::Space::new().width(Length::Fill))
                .push(icon_action(
                    "window-close-symbolic",
                    "Close composer",
                    Message::CloseCompose,
                ));
            if matches!(self.mode, ComposeMode::New | ComposeMode::Draft) {
                controls.push(icon_action(
                    "user-trash-symbolic",
                    "Discard message",
                    Message::DiscardCompose,
                ))
            } else {
                controls
            }
        };
        form.push(controls).into()
    }
}

fn display(addresses: &[Address]) -> String {
    addresses
        .iter()
        .map(insertable_address)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Fields parsed from a `mailto:` URI (RFC 6068).
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Mailto {
    pub to: String,
    pub cc: String,
    pub bcc: String,
    pub subject: String,
    pub body: String,
}

pub fn parse_mailto(uri: &str) -> Option<Mailto> {
    let lower = uri.to_ascii_lowercase();
    if !lower.starts_with("mailto:") {
        return None;
    }
    let rest = &uri["mailto:".len()..];
    let (recipients, query) = rest.split_once('?').unwrap_or((rest, ""));
    let mut mailto = Mailto::default();
    append_addresses(&mut mailto.to, &decode_component(recipients));
    for pair in query.split('&').filter(|pair| !pair.is_empty()) {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        let key = decode_component(key).to_ascii_lowercase();
        let value = decode_component(value);
        match key.as_str() {
            "to" => append_addresses(&mut mailto.to, &value),
            "cc" => append_addresses(&mut mailto.cc, &value),
            "bcc" => append_addresses(&mut mailto.bcc, &value),
            "subject" => mailto.subject = value,
            "body" => {
                mailto.body = value.replace("\r\n", "\n").replace('\r', "\n");
            }
            _ => {}
        }
    }
    Some(mailto)
}

fn append_addresses(target: &mut String, value: &str) {
    let value = value.trim();
    if value.is_empty() {
        return;
    }
    if !target.is_empty() {
        target.push_str(", ");
    }
    target.push_str(value);
}

fn decode_component(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            if let (Some(high), Some(low)) = (hex(bytes[index + 1]), hex(bytes[index + 2])) {
                out.push((high << 4) | low);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_mailto_recipients_subject_and_body() {
        let mailto = parse_mailto(
            "mailto:ada@example.org?cc=grace%40example.org&bcc=ops@example.org&subject=Hello%20there&body=Line%201%0D%0ALine%202",
        )
        .unwrap();
        assert_eq!(mailto.to, "ada@example.org");
        assert_eq!(mailto.cc, "grace@example.org");
        assert_eq!(mailto.bcc, "ops@example.org");
        assert_eq!(mailto.subject, "Hello there");
        assert_eq!(mailto.body, "Line 1\nLine 2");
    }

    #[test]
    fn rejects_non_mailto_uris() {
        assert!(parse_mailto("https://example.org").is_none());
    }
}
