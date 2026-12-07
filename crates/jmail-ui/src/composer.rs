use cosmic::iced::{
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

#[derive(Debug, Clone, Copy)]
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
        Self {
            account,
            mode,
            target,
            recipients,
            subject,
            content: text_editor::Content::with_text(&body),
            attachments: Vec::new(),
            draft,
            busy: None,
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
            form = form.push(
                text_editor::TextEditor::new(&self.content)
                    .placeholder("Write your message in Markdown")
                    .height(Length::Fixed(210.0))
                    .on_action(Message::EditBody),
            );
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
            widget::Row::new().push(widget::text("Working…"))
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
