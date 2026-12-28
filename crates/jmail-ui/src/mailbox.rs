use super::*;

impl Jmail {
    pub(super) fn start(&self, id: AccountId) -> Task<Message> {
        let engine = self.engine.clone();
        action(
            async move {
                engine
                    .start_account(id)
                    .await
                    .map_err(|error| error.to_string())
            },
            |result| {
                result
                    .err()
                    .map(Message::WorkerError)
                    .unwrap_or(Message::Ignore)
            },
        )
    }

    pub(super) fn reload_accounts(&mut self) -> Task<Message> {
        self.accounts = self.db.accounts().unwrap_or_default();
        self.list.retain(|row| {
            self.accounts
                .iter()
                .any(|account| account.enabled && account.id == row.message.account_id)
        });
        self.folders = self
            .accounts
            .iter()
            .filter(|account| account.enabled)
            .flat_map(|account| self.db.folders(account.id).unwrap_or_default())
            .collect();
        if self.selected.as_ref().is_some_and(|mail| {
            !self
                .accounts
                .iter()
                .any(|a| a.id == mail.account_id && a.enabled)
        }) {
            self.clear_selection();
        }
        if matches!(self.filter, ThreadFilter::Folder(id) if !self.folders.iter().any(|folder| folder.id == id))
        {
            self.filter = ThreadFilter::Unified;
            return self.reset_list();
        }
        self.reload_list()
    }

    pub(super) fn reset_list(&mut self) -> Task<Message> {
        self.list_generation += 1;
        self.list_scroll_row = 0;
        self.list.clear();
        self.reload_list()
    }

    pub(super) fn reload_list(&mut self) -> Task<Message> {
        self.list_dirty = true;
        if self.list_loading {
            return Task::none();
        }
        self.list_dirty = false;
        self.list_loading = true;
        let db = self.list_reader.clone();
        let filter = self.filter;
        let search = self.search.trim().to_owned();
        let generation = self.list_generation;
        action(
            async move {
                tokio::task::spawn_blocking(move || {
                    if search.is_empty() {
                        db.threads(filter, LIMIT)
                    } else {
                        db.search_threads(&search, LIMIT)
                    }
                    .map_err(|error| error.to_string())
                })
                .await
                .unwrap_or_else(|error| Err(error.to_string()))
            },
            move |result| Message::ListLoaded(generation, result),
        )
    }

    pub(super) fn list_loaded(
        &mut self,
        generation: u64,
        result: Result<Vec<ThreadSummary>, String>,
    ) -> Task<Message> {
        self.list_loading = false;
        if generation == self.list_generation {
            match result {
                Ok(mut rows) => {
                    rows.retain(|row| {
                        self.accounts
                            .iter()
                            .any(|account| account.enabled && account.id == row.message.account_id)
                    });
                    self.list = rows;
                    if self.list.is_empty() {
                        self.list_scroll_row = 0;
                    }
                }
                Err(error) => self.status = error,
            }
        }
        if self.list_dirty {
            return self.reload_list();
        }
        Task::none()
    }

    pub(super) fn set_filter(&mut self, filter: ThreadFilter) -> Task<Message> {
        self.page = Page::Mail;
        self.filter = filter;
        self.search.clear();
        self.clear_selection();
        if let ThreadFilter::Folder(id) = filter {
            if let Some(folder) = self.folders.iter().find(|folder| folder.id == id) {
                self.engine
                    .send(folder.account_id, SyncCommand::RefreshFolder { folder: id });
            }
        }
        self.reset_list()
    }

    fn clear_selection(&mut self) {
        self.selected = None;
        self.conversation.clear();
        self.focus_reading = false;
    }

    pub(super) fn select(&mut self, id: MessageId) -> Task<Message> {
        let Some(mail) = self.db.get_message(id).ok().flatten() else {
            return Task::none();
        };
        let mut fresh_inline = false;
        if let Some(composer) = self.composer.take() {
            if composer_matches_mail(&composer, &mail) {
                self.composer = Some(composer);
            } else {
                match composer.mode {
                    ComposeMode::Reply | ComposeMode::ReplyAll | ComposeMode::Forward => {
                        if let Some(busy) = composer.busy {
                            fresh_inline = true;
                            self.background_composers.insert(busy, composer);
                        } else if let Some(target) = &composer.target {
                            // Keep unsent inline replies attached to their own
                            // conversation; don't drag them onto the next mail.
                            if !composer.content.text().trim().is_empty() {
                                self.draft_composers.insert(
                                    (target.account_id, target.thread_id.clone()),
                                    composer,
                                );
                            }
                        }
                    }
                    ComposeMode::New | ComposeMode::Draft => {
                        if let Some(busy) = composer.busy {
                            self.background_composers.insert(busy, composer);
                        } else {
                            self.composer = Some(composer);
                        }
                    }
                }
            }
        }
        self.page = Page::Mail;
        self.focus_reading = true;
        self.selected = Some(mail.clone());
        self.reload_conversation();
        if self.composer.is_none() {
            if let Some(composer) = self
                .draft_composers
                .remove(&(mail.account_id, mail.thread_id.clone()))
            {
                self.composer = Some(composer);
            }
        }
        self.collapsed.clear();
        self.collapsed
            .extend(self.conversation.iter().rev().skip(1).map(|mail| mail.id));
        let pending = self
            .conversation
            .iter()
            .filter(|mail| !self.db.body_loaded(mail.id).unwrap_or(false))
            .map(|mail| mail.id)
            .collect::<Vec<_>>();
        if !pending.is_empty() && self.engine.is_running(mail.account_id) {
            self.engine.send(
                mail.account_id,
                SyncCommand::FetchBodies { messages: pending },
            );
        }
        let mut task = if self
            .list
            .iter()
            .any(|row| row.message.id == id && row.unread > 0)
        {
            self.queue_change(None, Some((Flags::SEEN, true)))
        } else {
            Task::none()
        };
        if fresh_inline && self.composer.is_none() && !mail.flags.draft {
            task = Task::batch([task, self.compose(ComposeMode::Reply)]);
        }
        task
    }

    fn reload_conversation(&mut self) {
        if let Some(mail) = &self.selected {
            self.conversation = self
                .db
                .thread_messages(mail.account_id, &mail.thread_id, LIMIT)
                .unwrap_or_default();
            if self.conversation.is_empty() {
                self.conversation.push(mail.clone());
            }
            self.cache_reader_content();
        }
    }

    fn cache_reader_content(&mut self) {
        let messages = self
            .conversation
            .iter()
            .chain(self.detached.values().flat_map(|thread| &thread.messages));
        for mail in messages {
            if let std::collections::hash_map::Entry::Vacant(entry) = self.bodies.entry(mail.id) {
                if let Some(body) = self.db.message_body(mail.id).ok().flatten() {
                    entry.insert(body.reading_view());
                }
            }
            if mail.has_attachments && !self.attachments.contains_key(&mail.id) {
                if let Ok(attachments) = self.db.attachments(mail.id) {
                    self.attachments.insert(mail.id, attachments);
                }
            }
        }
    }

    pub(super) fn queue_change(
        &mut self,
        folder: Option<FolderId>,
        flag: Option<(i64, bool)>,
    ) -> Task<Message> {
        let Some(mail) = &self.selected else {
            return Task::none();
        };
        if flag.is_none() && folder == Some(mail.folder_id) {
            return Task::none();
        }
        let advance = flag.is_none()
            && folder.is_none_or(|id| {
                self.folders.iter().any(|target| {
                    target.id == id
                        && matches!(target.special_use, SpecialUse::Archive | SpecialUse::Trash)
                })
            });
        let account = mail.account_id;
        let locations = self
            .db
            .thread_locations(account, &mail.thread_id)
            .unwrap_or_default();
        let messages: Vec<_> = locations
            .into_iter()
            .filter(|(_, id, _, _, flags)| match flag {
                Some((bit, value)) if bit == Flags::SEEN => flags.seen != value,
                Some((bit, value)) if bit == Flags::FLAGGED => flags.flagged != value,
                Some(_) => true,
                None => *id == mail.folder_id,
            })
            .map(|(message, folder, path, uid, flags)| QueuedMessage {
                message_id: message.0,
                folder_id: folder.0,
                path,
                uid,
                flags: flags.to_i64(),
            })
            .collect();
        if messages.is_empty() {
            return Task::none();
        }
        let payload = match flag {
            Some((bit, value)) => OpPayload::Flags {
                bit,
                value,
                messages,
            },
            None => OpPayload::Move {
                target: folder.map(|id| id.0),
                messages,
            },
        };
        match self.db.enqueue_op(account, &payload) {
            Ok(_) => {
                if self.engine.is_running(account) {
                    self.engine.send(account, SyncCommand::FlushOutbox);
                }
                if advance {
                    return self.advance_after_move(folder.is_some());
                }
                if flag.is_none() {
                    self.clear_selection();
                }
                self.reload_list()
            }
            Err(error) => {
                self.status = error.to_string();
                Task::none()
            }
        }
    }

    fn advance_after_move(&mut self, moved_to_folder: bool) -> Task<Message> {
        let next = self.selected.as_ref().and_then(|mail| {
            let index = self.list.iter().position(|row| {
                row.message.account_id == mail.account_id && row.message.thread_id == mail.thread_id
            })?;
            let next = self
                .list
                .get(index + 1)
                .or_else(|| index.checked_sub(1).and_then(|index| self.list.get(index)))
                .map(|row| row.message.id);
            if moved_to_folder
                && self.search.trim().is_empty()
                && (self.filter == ThreadFilter::Unified
                    || self.filter == ThreadFilter::Folder(mail.folder_id))
            {
                self.list.remove(index);
            }
            next
        });

        // Discard any in-flight list result from before the optimistic move.
        self.list_generation += 1;
        self.list_dirty = true;
        self.clear_selection();
        if let Some(id) = next {
            let selection = self.select(id);
            if self.list_loading {
                return selection;
            }
        }
        self.reload_list()
    }

    pub(super) fn handle_events(&mut self, events: Vec<Event>) -> Task<Message> {
        let mut accounts = false;
        let mut list = false;
        let mut conversation = false;
        let mut contact_history = false;
        let mut updated_accounts = HashSet::new();
        let mut scroll_after_send = false;
        let mut tasks = Vec::new();
        for event in events {
            match event {
                Event::AccountsChanged | Event::FoldersChanged { .. } => accounts = true,
                Event::MessagesChanged { account, .. } => {
                    accounts = true;
                    conversation |= self
                        .selected
                        .as_ref()
                        .is_some_and(|mail| mail.account_id == account);
                    contact_history |= self.composer.is_some();
                    if !self.detached.is_empty() {
                        updated_accounts.insert(account);
                    }
                }
                Event::BodyLoaded { message, .. } => {
                    let affects_selected = self.conversation.iter().any(|mail| mail.id == message)
                        || self
                            .detached
                            .values()
                            .any(|thread| thread.messages.iter().any(|mail| mail.id == message))
                        || self
                            .selected
                            .as_ref()
                            .is_some_and(|selected| {
                                self.db.get_message(message).ok().flatten().is_some_and(|mail| {
                                    mail.account_id == selected.account_id
                                        && mail.thread_id == selected.thread_id
                                })
                            });
                    if affects_selected {
                        if let Some(body) = self.db.message_body(message).ok().flatten() {
                            self.bodies.insert(message, body.reading_view());
                        }
                        if let Ok(attachments) = self.db.attachments(message) {
                            self.attachments.insert(message, attachments);
                        }
                    }
                }
                Event::SyncStarted { account } => {
                    self.syncing.insert(account);
                }
                Event::SyncFinished { account } => {
                    self.syncing.remove(&account);
                    if self.syncing.is_empty()
                        && (self.status.starts_with("Refreshing")
                            || self.status.starts_with("Rebuilding"))
                    {
                        self.status = "Mail is up to date.".into();
                    }
                }
                Event::NewInboxMessage {
                    account, message, ..
                } => {
                    if let Ok(Some(mail)) = self.db.get_message(message) {
                        self.status = format!("New mail from {}", mail.from.display());
                        if prefs::get_bool(&self.db, prefs::NOTIFICATIONS_ENABLED, false) {
                            let group = prefs::get_bool(&self.db, prefs::NOTIFICATIONS_GROUP, true);
                            tasks.push(notification(account, mail, group));
                        }
                    }
                }
                Event::Error { message, .. } => self.status = message,
                Event::OpFailed { error, .. } => {
                    self.status = error;
                    list = true;
                }
                Event::AttachmentSaved {
                    path, open, error, ..
                } => {
                    self.status = if let Some(error) = error {
                        error
                    } else if open {
                        open::that_detached(&path)
                            .err()
                            .map(|error| error.to_string())
                            .unwrap_or_default()
                    } else {
                        format!("Saved {}", path.display())
                    };
                }
                Event::SendResult { id, ref error, .. }
                | Event::DraftSaved { id, ref error, .. } => {
                    let is_draft = matches!(event, Event::DraftSaved { .. });
                    let mut handled_active = false;
                    if let Some(composer) = self
                        .composer
                        .as_mut()
                        .filter(|composer| composer.busy == Some(id))
                    {
                        handled_active = true;
                        if let Some(error) = error {
                            self.status.clone_from(error);
                            composer.busy = None;
                        } else {
                            let inline = matches!(
                                composer.mode,
                                ComposeMode::Reply | ComposeMode::ReplyAll | ComposeMode::Forward
                            );
                            self.composer = None;
                            self.status = if is_draft {
                                "Draft saved."
                            } else {
                                "Message sent."
                            }
                            .into();
                            if !is_draft && inline {
                                scroll_after_send = true;
                            }
                        }
                    }
                    if !handled_active {
                        if let Some(mut composer) = self.background_composers.remove(&id) {
                            if let Some(error) = error {
                                self.status.clone_from(error);
                                composer.busy = None;
                                if self.composer.is_none() {
                                    self.composer = Some(composer);
                                } else if let Some(target) = &composer.target {
                                    self.draft_composers.insert(
                                        (target.account_id, target.thread_id.clone()),
                                        composer,
                                    );
                                }
                            } else {
                                self.status = if is_draft {
                                    "Draft saved."
                                } else {
                                    "Message sent."
                                }
                                .into();
                            }
                        }
                    }
                }
            }
        }
        if accounts {
            tasks.push(self.reload_accounts());
        } else if list {
            tasks.push(self.reload_list());
        }
        for thread in self
            .detached
            .values_mut()
            .filter(|thread| updated_accounts.contains(&thread.selected.account_id))
        {
            if let Ok(messages) = self.db.thread_messages(
                thread.selected.account_id,
                &thread.selected.thread_id,
                LIMIT,
            ) {
                thread.messages = messages;
            }
        }
        if conversation {
            self.reload_conversation();
        } else if !updated_accounts.is_empty() {
            self.cache_reader_content();
        }
        if scroll_after_send {
            tasks.push(scroll_reader_to_bottom());
        }
        if contact_history {
            self.contacts.history = ContactIndex::load_history(&self.db).unwrap_or_default();
        }
        Task::batch(tasks)
    }

    pub(super) fn auto_preview(&mut self) -> Task<Message> {
        if self.auto_preview < 2
            && self.startup.elapsed().as_secs() >= 3 * (u64::from(self.auto_preview) + 1)
        {
            if let Some(row) = self.list.get(self.auto_preview as usize) {
                self.auto_preview += 1;
                return self.select(row.message.id);
            }
        }
        Task::none()
    }

    pub(super) fn editing(&mut self) -> Option<&mut Composer> {
        self.composer
            .as_mut()
            .filter(|composer| composer.busy.is_none())
    }

    pub(super) fn open_mailto(&mut self, uri: &str) -> Task<Message> {
        let Some(mailto) = crate::composer::parse_mailto(uri) else {
            return Task::none();
        };
        let task = self.compose(ComposeMode::New);
        if let Some(composer) = &mut self.composer {
            if !mailto.to.is_empty() {
                composer.recipients[0] = mailto.to;
            }
            if !mailto.cc.is_empty() {
                composer.recipients[1] = mailto.cc;
            }
            if !mailto.bcc.is_empty() {
                composer.recipients[2] = mailto.bcc;
            }
            composer.subject = mailto.subject;
            if !mailto.body.is_empty() {
                let mut content =
                    cosmic::iced::widget::text_editor::Content::with_text(&mailto.body);
                content.move_to(cosmic::iced::widget::text_editor::Cursor {
                    position: cosmic::iced::widget::text_editor::Position { line: 0, column: 0 },
                    selection: None,
                });
                composer.content = content;
            }
        }
        task
    }

    pub(super) fn compose(&mut self, mode: ComposeMode) -> Task<Message> {
        if self.composer.is_some() {
            self.status = "Finish or close the current message first.".into();
            return Task::none();
        }
        let target = match mode {
            ComposeMode::New => None,
            ComposeMode::Draft => self.selected.clone(),
            _ => self
                .conversation
                .last()
                .cloned()
                .or_else(|| self.selected.clone()),
        };
        if !matches!(mode, ComposeMode::New) && target.is_none() {
            return Task::none();
        }
        let can_send = |account: &&Account| account.enabled && !account.smtp_host.is_empty();
        let account = self
            .accounts
            .iter()
            .filter(can_send)
            .find(|account| {
                target
                    .as_ref()
                    .is_some_and(|mail| mail.account_id == account.id)
            })
            .or_else(|| self.accounts.iter().find(can_send));
        let Some(account) = account.cloned() else {
            self.status = "Configure an outgoing mail server to compose.".into();
            return Task::none();
        };
        let own: Vec<_> = self
            .accounts
            .iter()
            .map(|account| account.email.clone())
            .collect();
        self.composer = Some(Composer::new(&self.db, account, mode, target, &own));
        self.contacts.history = ContactIndex::load_history(&self.db).unwrap_or_default();
        self.page = Page::Mail;
        let mut task = Task::batch([
            focus_composer_editor(),
            if matches!(
                mode,
                ComposeMode::Reply | ComposeMode::ReplyAll | ComposeMode::Forward
            ) {
                scroll_reader_to_composer()
            } else {
                Task::none()
            },
        ]);
        if self
            .contact_refresh
            .is_none_or(|when| when.elapsed() > Duration::from_secs(120))
        {
            self.contact_refresh = Some(Instant::now());
            self.engine.send_all(SyncCommand::SyncSpecial {
                folder: SpecialUse::Sent,
            });
            if self.use_contacts {
                task = Task::batch([task, refresh_contacts()]);
            }
        }
        task
    }

    pub(super) fn submit(&mut self, draft: bool) -> bool {
        let Some(composer) = &mut self.composer else {
            return false;
        };
        if composer.busy.is_some() {
            return false;
        }
        let account = composer.account.id;
        if !self.engine.is_running(account) {
            self.status = "This account is not connected.".into();
            return false;
        }
        match composer.outgoing(draft) {
            Ok(message) => {
                let inline_send = !draft
                    && matches!(
                        composer.mode,
                        ComposeMode::Reply | ComposeMode::ReplyAll | ComposeMode::Forward
                    );
                self.serial += 1;
                let id = self.serial;
                let message = Box::new(message);
                let previous = composer.draft.clone();
                composer.busy = Some(id);
                composer.saving_draft = draft;
                self.engine.send(
                    account,
                    if draft {
                        SyncCommand::SaveDraft {
                            id,
                            message,
                            replace: previous,
                        }
                    } else {
                        SyncCommand::Send {
                            id,
                            message,
                            delete_draft: previous,
                        }
                    },
                );
                inline_send
            }
            Err(error) => {
                self.status = error.to_string();
                false
            }
        }
    }

    pub(super) fn choose_attachment(
        &self,
        id: MessageId,
        part: u32,
        name: String,
        open: bool,
    ) -> Task<Message> {
        let name = safe_filename(&name);
        if open {
            let directory = data_dir()
                .join("attachments")
                .join(format!("{}-{part}", id.0));
            if let Err(error) = std::fs::create_dir_all(&directory) {
                return Task::done(Action::App(Message::WorkerError(error.to_string())));
            }
            return Task::done(Action::App(Message::AttachmentPath(
                id,
                part,
                Some(directory.join(name)),
                true,
            )));
        }
        action(
            async move {
                rfd::AsyncFileDialog::new()
                    .set_file_name(&name)
                    .save_file()
                    .await
                    .map(|file| file.path().to_path_buf())
            },
            move |path| Message::AttachmentPath(id, part, path, false),
        )
    }

    pub(super) fn key(&mut self, event: keyboard::Event) -> Task<Message> {
        use keyboard::{key::Named, Key};
        let keyboard::Event::KeyPressed {
            key,
            modified_key,
            modifiers,
            text,
            repeat,
            ..
        } = event
        else {
            return Task::none();
        };
        if self.setup.is_some() {
            return if key.as_ref() == Key::Named(Named::Escape) {
                self.update(Message::CloseSetup)
            } else {
                Task::none()
            };
        }
        let message = match key.as_ref() {
            Key::Named(Named::Escape) => {
                if self.page != Page::Mail {
                    Message::Return
                } else if self.composer.is_some() {
                    Message::CloseCompose
                } else {
                    self.focus_reading = false;
                    return Task::none();
                }
            }
            Key::Named(Named::Enter) if modifiers.control() => {
                if self.composer.is_some() {
                    Message::Submit(false)
                } else {
                    return Task::none();
                }
            }
            Key::Named(Named::Enter)
                if !modifiers.control()
                    && !modifiers.shift()
                    && self.page == Page::Mail
                    && self.composer.is_none() =>
            {
                if self.selected.as_ref().is_some_and(|mail| mail.flags.draft) {
                    Message::Compose(ComposeMode::Draft)
                } else {
                    Message::Detached
                }
            }
            Key::Character("<") => Message::Settings,
            _ if self.page != Page::Mail || self.composer.is_some() => return Task::none(),
            _ if text.as_deref() == Some("#")
                || (!modifiers.control()
                    && !modifiers.logo()
                    && (key.as_ref() == Key::Character("#")
                        || modified_key.as_ref() == Key::Character("#"))) =>
            {
                if repeat {
                    return Task::none();
                }
                self.pending_g = None;
                Message::Move(SpecialUse::Trash)
            }
            Key::Character(ch)
                if self
                    .pending_g
                    .take()
                    .is_some_and(|when| when.elapsed() < Duration::from_secs(1)) =>
            {
                let special = match ch {
                    "i" => return self.update(Message::Filter(ThreadFilter::Unified)),
                    "a" => return self.update(Message::Filter(ThreadFilter::All)),
                    "t" => SpecialUse::Sent,
                    "d" => SpecialUse::Drafts,
                    _ => return Task::none(),
                };
                let Some(folder) = self
                    .folders
                    .iter()
                    .find(|folder| folder.special_use == special)
                else {
                    return Task::none();
                };
                Message::Filter(ThreadFilter::Folder(folder.id))
            }
            Key::Character("g") => {
                self.pending_g = Some(Instant::now());
                return Task::none();
            }
            Key::Character("j" | "k") => {
                let Some(first) = self.list.first() else {
                    return Task::none();
                };
                let next = self
                    .selected
                    .as_ref()
                    .and_then(|mail| self.list.iter().position(|row| row.message.id == mail.id))
                    .map(|index| {
                        if key.as_ref() == Key::Character("j") {
                            (index + 1).min(self.list.len() - 1)
                        } else {
                            index.saturating_sub(1)
                        }
                    });
                Message::Select(next.map_or(first.message.id, |index| self.list[index].message.id))
            }
            Key::Character("/") => {
                return widget::text_input::focus(iced::id::Id::new("mail-search"))
            }
            Key::Character("c") => Message::Compose(ComposeMode::New),
            Key::Character("r") => Message::Compose(ComposeMode::Reply),
            Key::Character("a") => Message::Compose(ComposeMode::ReplyAll),
            Key::Character("f") => Message::Compose(ComposeMode::Forward),
            Key::Character("o") => Message::Detached,
            Key::Character("e") if !repeat => Message::Move(SpecialUse::Archive),
            Key::Character("v") => Message::MovePicker,
            Key::Character("I") => Message::SetFlag(Flags::SEEN, true),
            Key::Character("U") => Message::SetFlag(Flags::SEEN, false),
            Key::Character("s") => Message::SetFlag(Flags::FLAGGED, !self.starred()),
            Key::Character("?") => Message::Shortcuts,
            _ => return Task::none(),
        };
        self.update(message)
    }

    pub(super) fn starred(&self) -> bool {
        self.selected.as_ref().is_some_and(|mail| {
            self.list
                .iter()
                .find(|row| {
                    row.message.thread_id == mail.thread_id
                        && row.message.account_id == mail.account_id
                })
                .map_or(mail.flags.flagged, |row| row.starred > 0)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced::futures::StreamExt;

    #[tokio::test]
    async fn archive_shortcut_and_toolbar_advance_in_list_order() {
        let db = Db::open_in_memory().unwrap();
        db.seed_demo().unwrap();
        let (mut app, _startup) = Jmail::init(Core::default(), db.clone());
        app.list = db.threads(ThreadFilter::Unified, LIMIT).unwrap();
        let [_, first, second, next, ..] = app.list.as_slice() else {
            panic!("Expected at least four demo conversations");
        };
        let (first, second, next) = (first.message.id, second.message.id, next.message.id);
        let _ = app.update(Message::Select(first));

        let shortcut = |repeat| {
            Message::Key(keyboard::Event::KeyPressed {
                key: keyboard::Key::Character("e".into()),
                modified_key: keyboard::Key::Character("e".into()),
                physical_key: keyboard::key::Physical::Code(keyboard::key::Code::KeyE),
                location: keyboard::Location::Standard,
                modifiers: keyboard::Modifiers::empty(),
                text: None,
                repeat,
            })
        };
        let _ = app.update(shortcut(false));
        assert_eq!(app.selected.as_ref().unwrap().id, second);
        let _ = app.update(shortcut(true));
        assert_eq!(app.selected.as_ref().unwrap().id, second);

        let _ = app.update(Message::Move(SpecialUse::Archive));
        assert_eq!(app.selected.as_ref().unwrap().id, next);
        assert_eq!(app.conversation.last().unwrap().id, next);
        for id in [first, second] {
            let folder = db.get_message(id).unwrap().unwrap().folder_id;
            assert_eq!(
                db.folder(folder).unwrap().unwrap().special_use,
                SpecialUse::Archive
            );
            assert!(app.list.iter().all(|row| row.message.id != id));
        }
    }

    #[tokio::test]
    async fn trash_shortcut_and_toolbar_follow_inbox_order() {
        let db = Db::open_in_memory().unwrap();
        db.seed_demo().unwrap();
        let (mut app, _startup) = Jmail::init(Core::default(), db.clone());
        app.list = db.threads(ThreadFilter::Unified, LIMIT).unwrap();
        let last_three = &app.list[app.list.len() - 3..];
        let older = last_three[2].message.id;
        let selected = last_three[1].message.id;
        let newer = last_three[0].message.id;
        let _ = app.update(Message::Select(selected));

        let shift_three = |repeat| {
            Message::Key(keyboard::Event::KeyPressed {
                key: keyboard::Key::Character("3".into()),
                modified_key: keyboard::Key::Character("#".into()),
                physical_key: keyboard::key::Physical::Code(keyboard::key::Code::Digit3),
                location: keyboard::Location::Standard,
                modifiers: keyboard::Modifiers::SHIFT,
                text: None,
                repeat,
            })
        };
        let _ = app.update(shift_three(false));
        assert_eq!(app.selected.as_ref().unwrap().id, older);
        let _ = app.update(shift_three(true));
        assert_eq!(app.selected.as_ref().unwrap().id, older);

        let _ = app.update(Message::Move(SpecialUse::Trash));
        assert_eq!(app.selected.as_ref().unwrap().id, newer);
        assert_eq!(app.conversation.last().unwrap().id, newer);
        for id in [selected, older] {
            let folder = db.get_message(id).unwrap().unwrap().folder_id;
            assert_eq!(
                db.folder(folder).unwrap().unwrap().special_use,
                SpecialUse::Trash
            );
            assert!(app.list.iter().all(|row| row.message.id != id));
        }
    }

    #[tokio::test]
    async fn selecting_another_thread_parks_a_sending_composer_and_opens_fresh_one() {
        let db = Db::open_in_memory().unwrap();
        db.seed_demo().unwrap();
        let (mut app, _startup) = Jmail::init(Core::default(), db.clone());
        app.list = db.threads(ThreadFilter::Unified, LIMIT).unwrap();
        let first = app.list[0].message.clone();
        let second = app.list[1].message.clone();
        assert_ne!(first.thread_id, second.thread_id);
        let _ = app.update(Message::Select(first.id));
        let _ = app.update(Message::Compose(ComposeMode::Reply));
        let busy_id = 99;
        app.composer.as_mut().unwrap().busy = Some(busy_id);

        let _ = app.update(Message::Select(second.id));
        assert!(app.background_composers.contains_key(&busy_id));
        let fresh = app.composer.as_ref().expect("fresh inline composer");
        assert_eq!(fresh.mode, ComposeMode::Reply);
        assert_eq!(
            fresh.target.as_ref().unwrap().thread_id,
            second.thread_id
        );
        assert_eq!(fresh.busy, None);
    }

    #[tokio::test]
    async fn changing_search_discards_an_in_flight_inbox_result() {
        let db = Db::open_in_memory().unwrap();
        db.seed_demo().unwrap();
        let old_rows = db.threads(ThreadFilter::Unified, LIMIT).unwrap();
        assert!(!old_rows.is_empty());
        let (mut app, _startup) = Jmail::init(Core::default(), db);

        let _ = app.update(Message::Search("no-such-test-conversation".into()));
        let next = app.update(Message::ListLoaded(0, Ok(old_rows)));
        assert!(app.list.is_empty());

        let mut results = iced::runtime::task::into_stream(next).unwrap();
        let Some(iced::runtime::Action::Output(Action::App(result))) = results.next().await else {
            panic!("Expected pending search results");
        };
        let _ = app.update(result);
        assert!(!app.list_loading);
        assert!(app.list.is_empty());
    }
}

fn composer_matches_mail(composer: &Composer, mail: &Mail) -> bool {
    matches!(
        composer.mode,
        ComposeMode::Reply | ComposeMode::ReplyAll | ComposeMode::Forward
    ) && composer
        .target
        .as_ref()
        .is_some_and(|target| target.account_id == mail.account_id && target.thread_id == mail.thread_id)
}

pub(super) fn subject(mail: &Mail) -> &str {
    if mail.subject.is_empty() {
        "(No subject)"
    } else {
        &mail.subject
    }
}

fn safe_filename(name: &str) -> String {
    let suffix = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let safe: String = suffix
        .chars()
        .filter(|ch| !ch.is_control() && !r#"<>:"/\|?*"#.contains(*ch))
        .collect();
    let safe = safe.trim_matches([' ', '.']);
    if safe.is_empty() {
        "attachment".into()
    } else {
        format!("file-{safe}")
    }
}

pub(super) fn is_previewable(name: &str) -> bool {
    let extension = std::path::Path::new(name)
        .extension()
        .and_then(|extension| extension.to_str());
    extension.is_some_and(|extension| {
        matches!(
            extension.to_ascii_lowercase().as_str(),
            "pdf" | "txt" | "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "wav" | "mp3" | "mp4"
        )
    })
}

pub(super) async fn pick_attachments() -> Result<Vec<OutgoingAttachment>, String> {
    let handles = rfd::AsyncFileDialog::new()
        .pick_files()
        .await
        .unwrap_or_default();
    let mut files = Vec::new();
    for handle in handles {
        let filename = handle.file_name();
        let mime = mime_guess::from_path(&filename)
            .first_or_octet_stream()
            .essence_str()
            .to_owned();
        let data = tokio::fs::read(handle.path())
            .await
            .map_err(|error| format!("{filename}: {error}"))?;
        files.push(OutgoingAttachment {
            filename,
            mime,
            data,
            inline: false,
            content_id: None,
        });
    }
    Ok(files)
}

fn notification(account: AccountId, mail: Mail, group: bool) -> Task<Message> {
    action(
        async move {
            let _ = tokio::task::spawn_blocking(move || {
                let mut toast = notify_rust::Notification::new();
                toast
                    .appname("JMail")
                    .summary(subject(&mail))
                    .body(mail.from.display());
                #[cfg(target_os = "linux")]
                if group {
                    toast.id(account.0 as u32);
                }
                #[cfg(not(target_os = "linux"))]
                let _ = (account, group);
                if let Err(error) = toast.show() {
                    tracing::debug!(%error, "Desktop notification failed");
                }
            })
            .await;
        },
        |_| Message::Ignore,
    )
}
