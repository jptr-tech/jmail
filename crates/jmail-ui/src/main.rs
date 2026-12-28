#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod branding;
mod composer;
#[cfg(windows)]
mod desktop_theme;
#[cfg(windows)]
mod frost;
mod mail_scroller;
mod mail_ui;
mod mailbox;
mod prefs;
mod selectable_rich_text;
mod setup;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::future::Future;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use cosmic::app::{Settings, Task};
use cosmic::iced::advanced::widget::{
    operation::{
        scrollable::{AbsoluteOffset, Scrollable},
        Outcome,
    },
    Operation,
};
use cosmic::iced::{self, keyboard, window, Length, Rectangle, Size, Subscription, Vector};
use cosmic::{executor, widget, Action, Application, ApplicationExt, Core, Element};
use jmail_core::{
    Account, AccountId, Address, Attachment, ContactIndex, Db, Event, Flags, Folder, FolderId,
    Message as Mail, MessageBody, MessageId, MessageView, OpPayload, OutgoingAttachment,
    QueuedMessage, Security, SpecialUse, SyncCommand, SyncEngine, ThreadFilter, ThreadSummary,
};

use composer::{ComposeMode, Composer};
use mailbox::pick_attachments;
use setup::Setup;

const APP_ID: &str = "tech.jptr.jmail";
const LIMIT: u32 = 500;

fn main() -> iced::Result {
    #[cfg(windows)]
    if std::env::var_os("WGPU_BACKEND").is_none() {
        // Prefer the native Windows backend. Vulkan can stall on older drivers.
        std::env::set_var("WGPU_BACKEND", "dx12");
    }
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    let settings = Settings::default()
        .size(Size::new(1200.0, 800.0))
        .size_limits(
            iced::advanced::layout::Limits::NONE
                .min_width(640.0)
                .min_height(440.0),
        )
        .transparent(cfg!(any(windows, target_os = "linux")));
    #[cfg(windows)]
    let settings = match desktop_theme::current() {
        Some(theme) => settings.theme(theme.cosmic()),
        None => settings,
    };
    #[cfg(target_os = "linux")]
    let settings = settings.theme(system_theme());
    let result = cosmic::app::run::<Jmail>(settings, open_db());
    #[cfg(windows)]
    branding::release_window_icon();
    result
}

/// Resolve the system theme used at startup.
///
/// `Settings::default()` asks cosmic-config for the system theme mode and, when
/// it cannot resolve it, falls back to a fixed `ThemeType::Dark`. A fixed theme
/// type ignores every later system-theme update. Start from the configured
/// system dark theme instead so the user's palette, accent and frosted setting
/// still apply. A user-selected mode is stored in `~/.config/cosmic` and is
/// picked up normally.
#[cfg(target_os = "linux")]
fn system_theme() -> cosmic::Theme {
    let theme = cosmic::theme::system_preference();
    let theme = if matches!(&theme.theme_type, cosmic::theme::ThemeType::System { .. }) {
        theme
    } else {
        cosmic::theme::system_dark()
    };
    let cosmic = theme.cosmic();
    tracing::debug!(
        name = %cosmic.name,
        frosted_windows = cosmic.frosted_windows,
        transparent = theme.transparent,
        "startup theme"
    );
    theme
}

fn data_dir() -> PathBuf {
    if let Some(path) = std::env::var_os("JMAIL_DATA_DIR").filter(|path| !path.is_empty()) {
        return PathBuf::from(path);
    }
    dirs::data_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("jmail")
}

fn open_db() -> Db {
    let path = data_dir();
    let db = std::fs::create_dir_all(&path)
        .map_err(|error| error.to_string())
        .and_then(|_| Db::open(path.join("cache.db")).map_err(|error| error.to_string()))
        .unwrap_or_else(|error| {
            tracing::error!(%error, "Could not open the mail cache");
            Db::open_in_memory().expect("in-memory mail cache")
        });
    if std::env::var("JMAIL_SEED").as_deref() == Ok("1") {
        if let Err(error) = db.seed_demo() {
            tracing::error!(%error, "Could not seed demo mail");
        }
    }
    // Conversations are derived from headers and can be left incomplete after
    // an interrupted sync or an older cache. Rebuilding is incremental (only
    // changed rows are written), so always heal on startup.
    match db.rethread_all() {
        Ok(changed) if changed > 0 => {
            tracing::info!(changed, "rebuilt conversation threads");
        }
        Ok(_) => {}
        Err(error) => tracing::warn!(%error, "could not rebuild conversation threads"),
    }
    db
}

#[derive(Debug, Clone)]
enum Message {
    Tick,
    EngineEvents(Vec<Event>),
    ListLoaded(u64, Result<Vec<ThreadSummary>, String>),
    ListScrolled(usize),
    Resize(window::Id, Size),
    #[cfg(windows)]
    WindowOpened(window::Id),
    #[cfg(windows)]
    DesktopThemeChanged(desktop_theme::DesktopTheme),
    Key(keyboard::Event),
    Return,
    BackToList,
    Settings,
    Shortcuts,
    About,
    Refresh,
    Rebuild,
    ToggleFolders,
    ToggleAccountFolders(AccountId),
    #[cfg(windows)]
    FrostWindows(bool),
    #[cfg(windows)]
    FrostApplied(window::Id, bool, bool),
    #[cfg(windows)]
    WindowAction(cosmic::app::Action),
    Filter(ThreadFilter),
    Search(String),
    Select(MessageId),
    ToggleBody(MessageId),
    ToggleQuote(MessageId),
    Detached,
    WindowClosed(window::Id),
    SetFlag(i64, bool),
    Move(SpecialUse),
    MoveFolder(FolderId),
    MovePicker,
    OpenLink(String),
    Attachment(MessageId, u32, String, bool),
    AttachmentPath(MessageId, u32, Option<PathBuf>, bool),
    EditAccount(Option<AccountId>),
    CloseSetup,
    EnableAccount(AccountId, bool),
    RemoveAccount(AccountId),
    ConfirmRemove(AccountId),
    SetupField(usize, String),
    SetupSecurity(bool, Security),
    SetupTrust(bool),
    SetupProvider(jmail_core::Provider),
    Discover(String),
    ToggleSetupDetails,
    ManualSetup,
    Discovered(Result<Option<Account>, String>),
    VerifySetup(bool),
    SetupComplete(Result<Option<AccountId>, String>),
    Compose(ComposeMode),
    ComposeAccount(AccountId),
    Recipient(usize, String),
    AcceptRecipient(usize, Address),
    Subject(String),
    EditBody(iced::widget::text_editor::Action),
    PickAttachments,
    AttachmentPicked(Result<Vec<OutgoingAttachment>, String>),
    RemoveAttachment(usize),
    TogglePreview,
    CloseCompose,
    DiscardCompose,
    Submit(bool),
    Readable(bool),
    UseContacts(bool),
    Contacts(Vec<Address>),
    WorkerError(String),
    Ignore,
    Notifications(bool),
    GroupNotifications(bool),
    PollInterval(u64),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Mail,
    Settings,
    Shortcuts,
    About,
    Move,
    Remove(AccountId),
}

struct DetachedThread {
    selected: Mail,
    messages: Vec<Mail>,
}

struct Jmail {
    core: Core,
    db: Db,
    list_reader: Db,
    engine: SyncEngine,
    page: Page,
    accounts: Vec<Account>,
    folders: Vec<Folder>,
    list: Vec<ThreadSummary>,
    list_generation: u64,
    list_dirty: bool,
    list_loading: bool,
    list_scroll_row: usize,
    filter: ThreadFilter,
    selected: Option<Mail>,
    conversation: Vec<Mail>,
    bodies: HashMap<MessageId, MessageView>,
    attachments: HashMap<MessageId, Vec<Attachment>>,
    collapsed: HashSet<MessageId>,
    show_quotes: HashSet<MessageId>,
    detached: HashMap<window::Id, DetachedThread>,
    syncing: HashSet<AccountId>,
    composer: Option<Composer>,
    background_composers: HashMap<u64, Composer>,
    draft_composers: HashMap<(AccountId, String), Composer>,
    contacts: ContactIndex,
    contact_refresh: Option<Instant>,
    setup: Option<Setup>,
    search: String,
    status: String,
    serial: u64,
    narrow: bool,
    window_height: f32,
    show_folders: bool,
    collapsed_accounts: BTreeSet<AccountId>,
    #[cfg(windows)]
    frost_windows: bool,
    #[cfg(windows)]
    frosted: HashSet<window::Id>,
    focus_reading: bool,
    pending_g: Option<Instant>,
    readable: bool,
    use_contacts: bool,
    startup: Instant,
    auto_preview: u8,
}

impl Jmail {
    fn main_is_frosted(&self) -> bool {
        #[cfg(windows)]
        return self
            .core
            .main_window_id()
            .is_some_and(|id| self.frosted.contains(&id));
        #[cfg(not(windows))]
        false
    }

    fn configure_window(&self, id: window::Id) -> Task<Message> {
        let icon = branding::window_icon(id);
        #[cfg(windows)]
        return Task::batch([icon, frost::set(id, self.frost_windows)]);
        #[cfg(not(windows))]
        icon
    }
}

impl Application for Jmail {
    type Flags = Db;
    type Executor = executor::Default;
    type Message = Message;
    const APP_ID: &'static str = APP_ID;

    fn core(&self) -> &Core {
        &self.core
    }
    fn core_mut(&mut self) -> &mut Core {
        &mut self.core
    }

    fn init(mut core: Core, db: Db) -> (Self, Task<Message>) {
        // The mail view provides its own folder sidebar.
        core.nav_bar_set_toggled(false);
        let (engine, events) = SyncEngine::start(db.clone());
        let readable = prefs::get_bool(&db, prefs::READABLE_COLORS, true);
        let use_contacts = prefs::get_bool(&db, prefs::GNOME_ADDRESS_BOOK, true);
        let collapsed_accounts = prefs::collapsed_accounts(&db);
        #[cfg(windows)]
        let frost_windows = prefs::get_bool(&db, prefs::FROST_WINDOWS, true);
        let list_reader = db.reader().unwrap_or_else(|error| {
            tracing::warn!(%error, "Could not open a separate mail cache reader");
            db.clone()
        });
        let mut app = Self {
            core,
            db,
            list_reader,
            engine,
            page: Page::Mail,
            accounts: Vec::new(),
            folders: Vec::new(),
            list: Vec::new(),
            list_generation: 0,
            list_dirty: false,
            list_loading: false,
            list_scroll_row: 0,
            filter: ThreadFilter::Unified,
            selected: None,
            conversation: Vec::new(),
            bodies: HashMap::new(),
            attachments: HashMap::new(),
            collapsed: HashSet::new(),
            show_quotes: HashSet::new(),
            detached: HashMap::new(),
            syncing: HashSet::new(),
            composer: None,
            background_composers: HashMap::new(),
            draft_composers: HashMap::new(),
            contacts: ContactIndex::default(),
            contact_refresh: None,
            setup: None,
            search: String::new(),
            status: String::new(),
            serial: 0,
            narrow: false,
            window_height: 800.0,
            show_folders: true,
            collapsed_accounts,
            #[cfg(windows)]
            frost_windows,
            #[cfg(windows)]
            frosted: HashSet::new(),
            focus_reading: false,
            pending_g: None,
            readable,
            use_contacts,
            startup: Instant::now(),
            auto_preview: if std::env::var("JMAIL_AUTOPREVIEW").as_deref() == Ok("1") {
                0
            } else {
                2
            },
        };
        let list = app.reload_accounts();
        if app.accounts.is_empty() {
            app.setup = Some(Setup::new(None));
        }
        let mailto = std::env::args()
            .skip(1)
            .find(|argument| argument.to_ascii_lowercase().starts_with("mailto:"));
        let mailto_task = mailto
            .map(|uri| app.open_mailto(&uri))
            .unwrap_or_else(Task::none);
        let workers = Task::batch(
            app.accounts
                .iter()
                .filter(|account| account.enabled)
                .map(|account| app.start(account.id))
                .collect::<Vec<_>>(),
        );
        let title = app
            .core
            .main_window_id()
            .map(|id| app.set_window_title("JMail".into(), id))
            .unwrap_or_else(Task::none);
        let events = iced::Task::run(
            iced::futures::stream::unfold(events, |mut receiver| async {
                let mut batch = vec![receiver.recv().await?];
                // Sync often emits folder, message, and body updates in quick succession.
                tokio::time::sleep(Duration::from_millis(32)).await;
                while batch.len() < 128 {
                    match receiver.try_recv() {
                        Ok(event) => batch.push(event),
                        Err(_) => break,
                    }
                }
                Some((batch, receiver))
            }),
            |events| Action::App(Message::EngineEvents(events)),
        );
        (
            app,
            Task::batch([workers, title, events, list, mailto_task]),
        )
    }

    fn header_start(&self) -> Vec<Element<'_, Message>> {
        if !self.accounts.iter().any(|account| account.enabled) {
            return Vec::new();
        }
        let mut buttons = vec![mail_ui::icon_action(
            "navbar-open-symbolic",
            "Toggle folder sidebar",
            Message::ToggleFolders,
        )];
        if self
            .accounts
            .iter()
            .any(|account| account.enabled && !account.smtp_host.is_empty())
        {
            buttons.push(mail_ui::primary_action(
                "mail-message-new-symbolic",
                "Compose",
                Message::Compose(ComposeMode::New),
            ));
        }
        buttons
    }

    fn header_end(&self) -> Vec<Element<'_, Message>> {
        let mut buttons = Vec::new();
        if self.accounts.iter().any(|account| account.enabled) {
            buttons.push(mail_ui::icon_action(
                "view-refresh-symbolic",
                "Refresh mail",
                Message::Refresh,
            ));
        }
        if self.setup.is_none() || !self.accounts.is_empty() {
            buttons.push(mail_ui::icon_action(
                "emblem-system-symbolic",
                "Settings",
                Message::Settings,
            ));
        }
        buttons
    }

    fn header_center(&self) -> Vec<Element<'_, Message>> {
        vec![widget::Row::new()
            .align_y(iced::Alignment::Center)
            .spacing(6)
            .push(branding::logo(20))
            .push(widget::text::heading("JMail"))
            .into()]
    }

    fn dialog(&self) -> Option<Element<'_, Message>> {
        self.setup
            .as_ref()
            .map(|setup| setup.view(self.accounts.is_empty(), self.window_height))
    }

    fn subscription(&self) -> Subscription<Message> {
        Subscription::batch([
            if self.auto_preview < 2 {
                iced::time::every(Duration::from_secs(1)).map(|_| Message::Tick)
            } else {
                Subscription::none()
            },
            window::resize_events().map(|(id, size)| Message::Resize(id, size)),
            #[cfg(windows)]
            window::open_events().map(Message::WindowOpened),
            #[cfg(windows)]
            desktop_theme::changes().map(Message::DesktopThemeChanged),
            window::close_events().map(Message::WindowClosed),
            iced::event::listen_with(|event, status, _| match event {
                iced::Event::Keyboard(
                    event @ keyboard::Event::KeyPressed {
                        key: keyboard::Key::Named(keyboard::key::Named::Enter),
                        modifiers,
                        ..
                    },
                ) if modifiers.control() => Some(Message::Key(event)),
                iced::Event::Keyboard(event) if status == iced::event::Status::Ignored => {
                    Some(Message::Key(event))
                }
                _ => None,
            }),
        ])
    }

    fn view(&self) -> Element<'_, Message> {
        let content = match self.page {
            Page::Mail if self.accounts.is_empty() => setup::empty_mailbox(self.setup.is_none()),
            Page::Mail => self.mail_view(),
            Page::Settings => self.settings_view(),
            Page::Shortcuts => self.info("Keyboard shortcuts", "j / k     Next / previous conversation\nEnter / o     Open in a new window\nc     Compose\nCtrl+Enter     Send (composer)\nr / a / f     Reply / reply all / forward\ne / # / s / v     Archive / trash / star / move\nShift+I / Shift+U     Read / unread\n/     Search\ng then i / t / d / a     Inbox / Sent / Drafts / All Mail\nShift+,     Settings"),
            Page::About => self.info("JMail", concat!("Mail for COSMIC\nVersion ", env!("CARGO_PKG_VERSION"), "\nGPL-3.0-or-later")),
            Page::Move => self.move_view(),
            Page::Remove(id) => widget::Column::new().spacing(12)
                .push(widget::text::title2("Remove this account?"))
                .push(widget::text("JMail will remove the account and its local cache. Mail on the server will stay available."))
                .push(widget::Row::new().spacing(8).push(button("Cancel", Message::Settings))
                    .push(widget::button::destructive("Remove account").on_press(Message::RemoveAccount(id)))).into(),
        };
        let body = match self.page {
            Page::Mail => content,
            Page::Move => {
                widget::scrollable(widget::container(content).padding(24).width(Length::Fill))
                    .into()
            }
            _ => mail_ui::settings_page(content, self.main_is_frosted()),
        };
        let layout = widget::Column::new();
        #[cfg(windows)]
        let layout = layout.push_maybe(self.main_is_frosted().then(|| self.frosted_header()));
        let mut layout = layout.push(
            widget::container(body)
                .width(Length::Fill)
                .height(Length::Fill),
        );
        if !self.syncing.is_empty() || !self.status.is_empty() {
            layout = layout.push(
                widget::container(widget::text::caption(if self.status.is_empty() {
                    "Syncing…"
                } else {
                    self.status.as_str()
                }))
                .padding([5, 16]),
            );
        }
        let content = layout.width(Length::Fill).height(Length::Fill).into();
        #[cfg(windows)]
        if self.main_is_frosted() {
            return mail_ui::glass_window(content);
        }
        content
    }

    #[cfg(windows)]
    fn style(&self) -> Option<iced::theme::Style> {
        self.main_is_frosted().then(|| {
            let theme = cosmic::theme::active();
            iced::theme::Style {
                background_color: iced::Color::TRANSPARENT,
                icon_color: theme.cosmic().on_bg_color().into(),
                text_color: theme.cosmic().on_bg_color().into(),
            }
        })
    }

    fn view_window(&self, id: window::Id) -> Element<'_, Message> {
        if let Some(thread) = self.detached.get(&id) {
            let reader = widget::scrollable(
                widget::container(self.reading(&thread.selected, &thread.messages, false))
                    .padding(18),
            );
            #[cfg(windows)]
            return mail_ui::detached_page(reader.into(), self.frosted.contains(&id));
            #[cfg(not(windows))]
            reader.into()
        } else {
            self.view()
        }
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Tick => return self.auto_preview(),
            Message::EngineEvents(events) => return self.handle_events(events),
            Message::ListLoaded(generation, result) => return self.list_loaded(generation, result),
            Message::ListScrolled(row) => self.list_scroll_row = row,
            Message::Resize(id, size) if Some(id) == self.core.main_window_id() => {
                self.narrow = size.width < 900.0;
                self.window_height = size.height;
            }
            Message::Resize(_, _) | Message::Ignore => {}
            #[cfg(windows)]
            Message::WindowOpened(id) => {
                if Some(id) == self.core.main_window_id() {
                    return self.configure_window(id);
                }
            }
            #[cfg(windows)]
            Message::DesktopThemeChanged(desktop) => {
                let theme = desktop.cosmic();
                if theme.theme_type == cosmic::theme::active_type() {
                    return Task::none();
                }
                let update = cosmic::command::set_theme(theme);
                if desktop.dark == cosmic::theme::is_dark() {
                    return update;
                }
                return Task::batch(std::iter::once(update).chain(
                    self.core
                        .main_window_id()
                        .into_iter()
                        .chain(self.detached.keys().copied())
                        .map(|id| frost::set_dark(id, desktop.dark)),
                ));
            }
            Message::Key(event) => return self.key(event),
            Message::Return => {
                if !self.setup.as_ref().is_some_and(|setup| setup.busy) {
                    self.page = Page::Mail;
                    self.setup = None;
                }
            }
            Message::BackToList => self.focus_reading = false,
            Message::Settings => {
                if !self.setup.as_ref().is_some_and(|setup| setup.busy) {
                    self.page = Page::Settings;
                    self.setup = None;
                }
            }
            Message::Shortcuts => self.page = Page::Shortcuts,
            Message::About => self.page = Page::About,
            Message::Refresh => {
                self.engine.send_all(SyncCommand::Resync);
                self.status = "Refreshing mail…".into();
            }
            Message::Rebuild => {
                self.bodies.clear();
                self.attachments.clear();
                self.engine.send_all(SyncCommand::Rebuild);
                self.status = "Rebuilding the local mail cache…".into();
            }
            Message::ToggleFolders => self.show_folders = !self.show_folders,
            #[cfg(windows)]
            Message::FrostWindows(enabled) => {
                self.frost_windows = enabled;
                prefs::set_bool(&self.db, prefs::FROST_WINDOWS, enabled);
                return Task::batch(
                    self.core
                        .main_window_id()
                        .into_iter()
                        .chain(self.detached.keys().copied())
                        .map(|id| frost::set(id, enabled)),
                );
            }
            #[cfg(windows)]
            Message::FrostApplied(id, requested, applied) => {
                if requested == self.frost_windows {
                    if applied {
                        self.frosted.insert(id);
                    } else {
                        self.frosted.remove(&id);
                    }
                    if Some(id) == self.core.main_window_id() {
                        self.core.window.show_headerbar = !applied;
                        self.core.window.content_container = !applied;
                    }
                }
            }
            #[cfg(windows)]
            Message::WindowAction(action) => return Task::done(Action::Cosmic(action)),
            Message::ToggleAccountFolders(id) => {
                if !self.collapsed_accounts.remove(&id) {
                    self.collapsed_accounts.insert(id);
                }
                prefs::save_collapsed_accounts(&self.db, &self.collapsed_accounts);
            }
            Message::Filter(filter) => return self.set_filter(filter),
            Message::Search(value) => {
                self.search = value;
                self.page = Page::Mail;
                return self.reset_list();
            }
            Message::Select(id) => return self.select(id),
            Message::ToggleBody(id) => {
                if !self.collapsed.remove(&id) {
                    self.collapsed.insert(id);
                }
            }
            Message::ToggleQuote(id) => {
                if !self.show_quotes.remove(&id) {
                    self.show_quotes.insert(id);
                }
            }
            Message::Detached => {
                if let Some(mail) = self.selected.clone() {
                    let (id, open) = window::open(window::Settings {
                        size: Size::new(800.0, 700.0),
                        transparent: cfg!(windows),
                        ..Default::default()
                    });
                    self.detached.insert(
                        id,
                        DetachedThread {
                            selected: mail,
                            messages: self.conversation.clone(),
                        },
                    );
                    return open
                        .map(|_| Action::App(Message::Ignore))
                        .chain(self.configure_window(id));
                }
            }
            Message::WindowClosed(id) => {
                self.detached.remove(&id);
                #[cfg(windows)]
                self.frosted.remove(&id);
            }
            Message::SetFlag(bit, value) => return self.queue_change(None, Some((bit, value))),
            Message::Move(special) => {
                if let Some(mail) = &self.selected {
                    let target = self.folders.iter().find(|folder| {
                        folder.account_id == mail.account_id && folder.special_use == special
                    });
                    if let Some(target) = target {
                        return self.queue_change(Some(target.id), None);
                    } else if special == SpecialUse::Archive {
                        return self.queue_change(None, None);
                    } else {
                        self.status = format!("No {} folder is configured.", special.label());
                    }
                }
            }
            Message::MoveFolder(id) => {
                self.page = Page::Mail;
                return self.queue_change(Some(id), None);
            }
            Message::MovePicker => {
                if self.selected.is_some() {
                    self.page = Page::Move;
                }
            }
            Message::OpenLink(link) => {
                if ["https://", "http://", "mailto:"]
                    .iter()
                    .any(|prefix| link.starts_with(prefix))
                {
                    if let Err(error) = open::that_detached(link) {
                        self.status = error.to_string();
                    }
                }
            }
            Message::Attachment(id, part, name, open) => {
                return self.choose_attachment(id, part, name, open)
            }
            Message::AttachmentPath(id, part, path, open) => {
                if let (Some(path), Ok(Some(mail))) = (path, self.db.get_message(id)) {
                    self.engine.send(
                        mail.account_id,
                        SyncCommand::FetchAttachment {
                            message: id,
                            part,
                            destination: path,
                            open,
                        },
                    );
                }
            }
            Message::EditAccount(id) => {
                if !self.setup.as_ref().is_some_and(|setup| setup.busy) {
                    self.setup = Some(Setup::new(
                        id.and_then(|id| self.db.account(id).ok().flatten()),
                    ));
                }
            }
            Message::CloseSetup => {
                if !self.setup.as_ref().is_some_and(|setup| setup.busy) {
                    self.setup = None;
                }
            }
            Message::EnableAccount(id, enabled) => match self.db.set_account_enabled(id, enabled) {
                Ok(()) => {
                    let list = self.reload_accounts();
                    if enabled {
                        return Task::batch([list, self.start(id)]);
                    }
                    self.engine.stop_account(id);
                    self.syncing.remove(&id);
                    return list;
                }
                Err(error) => self.status = error.to_string(),
            },
            Message::ConfirmRemove(id) => self.page = Page::Remove(id),
            Message::RemoveAccount(id) => {
                self.engine.stop_account(id);
                self.syncing.remove(&id);
                let result = self.db.remove_account(id);
                let mut cleanup = Task::none();
                if result.is_ok() {
                    if self.collapsed_accounts.remove(&id) {
                        prefs::save_collapsed_accounts(&self.db, &self.collapsed_accounts);
                    }
                    let db = self.db.clone();
                    cleanup = action(
                        async move {
                            let _ = jmail_core::secrets::delete_password(&db, id).await;
                            let _ = jmail_core::secrets::delete_refresh_token(id).await;
                        },
                        |_| Message::Ignore,
                    );
                }
                self.status = result
                    .err()
                    .map(|error| error.to_string())
                    .unwrap_or_else(|| "Account removed.".into());
                self.page = Page::Settings;
                return Task::batch([self.reload_accounts(), cleanup]);
            }
            Message::SetupField(index, value) => {
                if let Some(setup) = &mut self.setup {
                    setup.change(index, value);
                }
            }
            Message::SetupSecurity(smtp, security) => {
                if let Some(setup) = self.setup.as_mut().filter(|setup| !setup.busy) {
                    if smtp {
                        setup.account.smtp_security = security;
                    } else {
                        setup.account.imap_security = security;
                    }
                }
            }
            Message::SetupTrust(value) => {
                if let Some(setup) = self.setup.as_mut().filter(|setup| !setup.busy) {
                    setup.account.accept_invalid_certs = value;
                }
            }
            Message::SetupProvider(provider) => {
                if let Some(setup) = self.setup.as_mut().filter(|setup| !setup.busy) {
                    setup.use_provider(provider);
                }
            }
            Message::ManualSetup => {
                if let Some(setup) = self.setup.as_mut().filter(|setup| !setup.busy) {
                    setup.manual();
                }
            }
            Message::ToggleSetupDetails => {
                if let Some(setup) = self.setup.as_mut().filter(|setup| !setup.busy) {
                    setup.show_servers = !setup.show_servers;
                }
            }
            Message::Discover(email) => {
                if let Some(setup) = self.setup.as_mut().filter(|setup| !setup.busy) {
                    setup.change(0, email.trim().to_owned());
                    setup.busy = true;
                    setup.activity = "Finding your mail settings…";
                    setup.error.clear();
                    let email = setup.account.email.clone();
                    return action(
                        async move {
                            jmail_core::discovery::discover(&email)
                                .await
                                .map_err(|error| error.to_string())
                        },
                        Message::Discovered,
                    );
                }
            }
            Message::Discovered(result) => {
                if let Some(setup) = &mut self.setup {
                    setup.busy = false;
                    match result {
                        Ok(Some(account)) => setup.apply_settings(account),
                        Ok(None) => {
                            setup.error = "Automatic setup couldn’t find settings for this address. Try again or enter the server details manually.".into();
                            setup.lookup_failed = true;
                        }
                        Err(error) => setup.error = error,
                    }
                }
            }
            Message::VerifySetup(save) => {
                if let Some(setup) = self.setup.as_mut().filter(|setup| !setup.busy) {
                    match setup.validated() {
                        Ok(account) => {
                            setup.busy = true;
                            setup.activity = if account.auth == jmail_core::AuthKind::OAuth2 {
                                "Complete sign-in in your browser…"
                            } else {
                                "Checking your connection…"
                            };
                            setup.error.clear();
                            let db = self.db.clone();
                            let password = setup.password.clone();
                            return action(
                                async move {
                                    setup::verify_and_save(db, account, password, save)
                                        .await
                                        .map_err(|error| error.to_string())
                                },
                                Message::SetupComplete,
                            );
                        }
                        Err(error) => setup.error = error.to_string(),
                    }
                }
            }
            Message::SetupComplete(result) => {
                if let Some(setup) = &mut self.setup {
                    setup.busy = false;
                    match result {
                        Ok(Some(id)) => {
                            self.setup = None;
                            self.page = Page::Mail;
                            self.engine.stop_account(id);
                            let list = self.reload_accounts();
                            self.status = "Account saved.".into();
                            if self
                                .accounts
                                .iter()
                                .any(|account| account.id == id && account.enabled)
                            {
                                return Task::batch([list, self.start(id)]);
                            }
                            return list;
                        }
                        Ok(None) => {
                            setup.error = "IMAP and configured SMTP settings verified.".into()
                        }
                        Err(error) => setup.error = error,
                    }
                }
            }
            Message::Compose(mode) => {
                if self.page == Page::Mail {
                    return self.compose(mode);
                }
            }
            Message::ComposeAccount(id) => {
                if let (Some(composer), Some(account)) = (
                    &mut self.composer,
                    self.accounts.iter().find(|account| account.id == id),
                ) {
                    if composer.busy.is_none() && composer.draft.is_none() {
                        composer.account = account.clone();
                    }
                }
            }
            Message::Recipient(index, value) => {
                if let Some(composer) = self.editing() {
                    composer.recipients[index] = value;
                    composer.active_recipient = Some(index);
                }
            }
            Message::AcceptRecipient(index, address) => {
                if let Some(composer) = self.editing() {
                    composer.accept(index, &address);
                }
            }
            Message::Subject(value) => {
                if let Some(composer) = self.editing() {
                    composer.subject = value;
                }
            }
            Message::EditBody(edit) => {
                if let Some(composer) = self.editing() {
                    composer.content.perform(edit);
                }
            }
            Message::PickAttachments => {
                return action(pick_attachments(), Message::AttachmentPicked)
            }
            Message::AttachmentPicked(result) => match result {
                Ok(files) => {
                    if let Some(composer) = self.editing() {
                        composer.attachments.extend(files);
                    }
                }
                Err(error) => self.status = error,
            },
            Message::RemoveAttachment(index) => {
                if let Some(composer) = self.editing() {
                    if index < composer.attachments.len() {
                        composer.attachments.remove(index);
                    }
                }
            }
            Message::TogglePreview => {
                if let Some(composer) = self.editing() {
                    composer.toggle_preview();
                }
            }
            Message::CloseCompose => {
                if let Some(composer) = self.editing() {
                    if matches!(composer.mode, ComposeMode::New | ComposeMode::Draft)
                        && (!composer.content.text().trim().is_empty()
                            || !composer.subject.trim().is_empty())
                    {
                        let _ = self.submit(true);
                    } else {
                        self.composer = None;
                    }
                }
            }
            Message::DiscardCompose => {
                if self.editing().is_some() {
                    self.composer = None;
                }
            }
            Message::Submit(draft) => {
                if self.submit(draft) {
                    return scroll_reader_to_bottom();
                }
            }
            Message::Readable(value) => {
                self.readable = value;
                prefs::set_bool(&self.db, prefs::READABLE_COLORS, value);
            }
            Message::UseContacts(value) => {
                self.use_contacts = value;
                prefs::set_bool(&self.db, prefs::GNOME_ADDRESS_BOOK, value);
                if value {
                    return refresh_contacts();
                }
                self.contacts.book.clear();
            }
            Message::Contacts(book) => {
                if self.use_contacts {
                    self.contacts.book = book;
                }
            }
            Message::WorkerError(error) => self.status = error,
            Message::Notifications(value) => {
                prefs::set_bool(&self.db, prefs::NOTIFICATIONS_ENABLED, value)
            }
            Message::GroupNotifications(value) => {
                prefs::set_bool(&self.db, prefs::NOTIFICATIONS_GROUP, value)
            }
            Message::PollInterval(value) => {
                prefs::set_u64(&self.db, prefs::POLL_INTERVAL, value);
                self.status = "The new polling interval applies when JMail restarts.".into();
            }
        }
        Task::none()
    }
}

fn action<T: Send + 'static>(
    work: impl Future<Output = T> + Send + 'static,
    then: impl Fn(T) -> Message + Send + 'static,
) -> Task<Message> {
    iced::Task::perform(work, move |result| Action::App(then(result)))
}

fn scroll_reader_to_bottom() -> Task<Message> {
    iced::widget::scrollable::snap_to::<Message>(
        iced::id::Id::new(mail_ui::READER_SCROLL_ID),
        iced::widget::scrollable::RelativeOffset {
            x: Some(0.0),
            y: Some(1.0),
        },
    )
    .map(Action::App)
}

struct ScrollToComposer {
    scroller: iced::id::Id,
    composer: iced::id::Id,
    composer_top: Option<f32>,
}

impl Operation<()> for ScrollToComposer {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<()>)) {
        operate(self);
    }

    fn container(&mut self, id: Option<&iced::id::Id>, bounds: Rectangle) {
        if id == Some(&self.composer) {
            self.composer_top = Some(bounds.y);
        }
    }

    fn scrollable(
        &mut self,
        id: Option<&iced::id::Id>,
        bounds: Rectangle,
        content_bounds: Rectangle,
        _translation: Vector,
        state: &mut dyn Scrollable,
    ) {
        if id != Some(&self.scroller) {
            return;
        }
        let Some(composer_top) = self.composer_top else {
            return;
        };
        let top = (composer_top - content_bounds.y - 16.0).max(0.0);
        let max_scroll = (content_bounds.height - bounds.height).max(0.0);
        state.scroll_to(AbsoluteOffset {
            x: None,
            y: Some(top.min(max_scroll)),
        });
    }

    fn finish(&self) -> Outcome<()> {
        Outcome::Some(())
    }
}

fn focus_composer_editor() -> Task<Message> {
    iced::widget::operation::focus::<Message>(
        iced::id::Id::new(crate::composer::BODY_EDITOR_ID),
    )
    .map(Action::App)
}

fn scroll_reader_to_composer() -> Task<Message> {
    iced::advanced::widget::operate(ScrollToComposer {
        scroller: iced::id::Id::new(mail_ui::READER_SCROLL_ID),
        composer: iced::id::Id::new(mail_ui::COMPOSER_ID),
        composer_top: None,
    })
    .map(|()| Action::App(Message::Ignore))
}

fn button<'a>(
    label: impl Into<std::borrow::Cow<'a, str>>,
    message: Message,
) -> Element<'a, Message> {
    widget::button::standard(label).on_press(message).into()
}

fn input<'a>(
    label: &'a str,
    value: &'a str,
    change: impl Fn(String) -> Message + 'a,
) -> widget::TextInput<'a, Message> {
    widget::text_input(label, value).on_input(change)
}

fn markdown<'a>(
    items: impl IntoIterator<Item = &'a widget::markdown::Item>,
    readable: bool,
) -> Element<'a, Message> {
    let theme = if cosmic::theme::is_dark() {
        iced::Theme::Dark
    } else {
        iced::Theme::Light
    };
    let settings =
        widget::markdown::Settings::with_text_size(if readable { 16 } else { 14 }, &theme);
    widget::markdown::view(items, settings).map(|url| Message::OpenLink(url.to_string()))
}

fn body_text(body: &MessageBody) -> String {
    body.text
        .clone()
        .or_else(|| {
            body.html
                .as_deref()
                .and_then(|html| html_markdown(html).ok())
        })
        .unwrap_or_default()
}

fn html_markdown(html: &str) -> std::io::Result<String> {
    htmd::HtmlToMarkdown::builder()
        .skip_tags(vec!["script", "style", "img", "noscript", "iframe"])
        .build()
        .convert(html)
}

fn refresh_contacts() -> Task<Message> {
    action(
        async { jmail_core::gnome_contacts().await.unwrap_or_default() },
        Message::Contacts,
    )
}

#[cfg(test)]
mod onboarding_tests {
    use super::*;
    use iced::futures::StreamExt;

    #[tokio::test]
    #[ignore = "requires network access and JMAIL_TEST_PURELYMAIL_ADDRESS"]
    async fn first_run_shows_discovered_servers_in_the_modal() {
        let email = std::env::var("JMAIL_TEST_PURELYMAIL_ADDRESS").unwrap();
        let (mut app, _) = Jmail::init(Core::default(), Db::open_in_memory().unwrap());
        assert!(app.dialog().is_some());
        assert!(app.header_start().is_empty());
        assert!(app.header_end().is_empty());

        // Enter submits the current input value, even if a change event was still queued.
        let task = app.update(Message::Discover(email.clone()));
        let mut results = iced::runtime::task::into_stream(task).unwrap();
        let Some(iced::runtime::Action::Output(Action::App(result))) = results.next().await else {
            panic!("Expected discovery to return a setup message");
        };
        let _ = app.update(result);
        let setup = app.setup.as_ref().unwrap();
        assert!(setup.details && !setup.busy && !setup.show_servers);
        assert_eq!(setup.account.email, email);
        assert_eq!(setup.account.imap_host, "imap.purelymail.com");
        assert_eq!(setup.account.smtp_host, "smtp.purelymail.com");
        assert!(app.dialog().is_some());

        let _ = app.update(Message::CloseSetup);
        assert!(app.dialog().is_none());
        assert!(app.page == Page::Mail);
    }
}

#[cfg(test)]
mod scroll_tests {
    use super::*;
    use cosmic::iced::advanced::widget::Tree;
    use cosmic::iced::advanced::{layout, renderer, Layout};
    use cosmic::iced::{Font, Pixels};
    use cosmic::Renderer;

    struct MeasureScroll {
        scroller: iced::id::Id,
        composer: iced::id::Id,
        translation_y: Option<f32>,
        bounds: Option<Rectangle>,
        content_bounds: Option<Rectangle>,
        composer_bounds: Option<Rectangle>,
    }

    impl Operation<()> for MeasureScroll {
        fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<()>)) {
            operate(self);
        }

        fn container(&mut self, id: Option<&iced::id::Id>, bounds: Rectangle) {
            if id == Some(&self.composer) {
                self.composer_bounds = Some(bounds);
            }
        }

        fn scrollable(
            &mut self,
            id: Option<&iced::id::Id>,
            bounds: Rectangle,
            content_bounds: Rectangle,
            translation: Vector,
            _state: &mut dyn Scrollable,
        ) {
            if id == Some(&self.scroller) {
                self.translation_y = Some(translation.y);
                self.bounds = Some(bounds);
                self.content_bounds = Some(content_bounds);
            }
        }

        fn finish(&self) -> Outcome<()> {
            Outcome::Some(())
        }
    }

    #[tokio::test]
    async fn inline_reply_scrolls_the_composer_into_view() {
        let db = Db::open_in_memory().unwrap();
        db.seed_demo().unwrap();
        let (mut app, _startup) = Jmail::init(Core::default(), db.clone());
        app.list = db.threads(ThreadFilter::Unified, LIMIT).unwrap();
        let first = app.list[0].message.id;
        app.window_height = 800.0;
        app.narrow = false;
        let _ = app.update(Message::Select(first));
        let _ = app.update(Message::Compose(ComposeMode::Reply));
        let composer = app.composer.as_ref().expect("reply composer");
        let cursor = composer.content.cursor();
        assert_eq!(
            cursor.position,
            iced::widget::text_editor::Position { line: 0, column: 0 }
        );
        assert_eq!(cursor.selection, None);

        let renderer =
            <Renderer as renderer::Headless>::new(Font::DEFAULT, Pixels(16.0), Some("tiny-skia"))
                .await
                .unwrap();
        let mut view = app.view();
        let size = Size::new(1200.0, 800.0);
        let mut tree = Tree::new(view.as_widget());
        let node = view.as_widget_mut().layout(
            &mut tree,
            &renderer,
            &layout::Limits::new(Size::ZERO, size),
        );
        let root = Layout::new(&node);

        let scroller = iced::id::Id::new(mail_ui::READER_SCROLL_ID);
        let composer = iced::id::Id::new(mail_ui::COMPOSER_ID);
        let mut scroll = ScrollToComposer {
            scroller: scroller.clone(),
            composer: composer.clone(),
            composer_top: None,
        };
        view.as_widget_mut()
            .operate(&mut tree, root, &renderer, &mut scroll);
        assert!(scroll.composer_top.is_some());

        let mut measure = MeasureScroll {
            scroller,
            composer,
            translation_y: None,
            bounds: None,
            content_bounds: None,
            composer_bounds: None,
        };
        view.as_widget_mut()
            .operate(&mut tree, root, &renderer, &mut measure);

        let translation = measure.translation_y.expect("reader scroll offset");
        let bounds = measure.bounds.expect("reader viewport bounds");
        let composer_bounds = measure.composer_bounds.expect("composer bounds");
        assert!(translation > 0.0, "reply should scroll down");
        let visible_top = composer_bounds.y - translation;
        let visible_bottom = composer_bounds.y + composer_bounds.height - translation;
        assert!(
            visible_top >= bounds.y - 0.5,
            "composer top {visible_top} should be inside viewport from {}",
            bounds.y
        );
        if composer_bounds.height <= bounds.height {
            assert!(
                visible_bottom <= bounds.y + bounds.height + 0.5,
                "composer bottom {visible_bottom} should be inside viewport ending at {}",
                bounds.y + bounds.height
            );
        }
    }
}
