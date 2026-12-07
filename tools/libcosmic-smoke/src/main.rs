use cosmic::app::{Settings, Task};
use cosmic::iced::Size;
use cosmic::{Application, Core, Element, executor, widget};

fn main() -> cosmic::iced::Result {
    cosmic::app::run::<SmokeTest>(Settings::default().size(Size::new(420.0, 180.0)), ())
}

struct SmokeTest {
    core: Core,
    clicked: bool,
}

#[derive(Clone, Debug)]
enum Message {
    TestButton,
}

impl Application for SmokeTest {
    type Executor = executor::Default;
    type Flags = ();
    type Message = Message;

    const APP_ID: &'static str = "com.jptr.Jmail.SmokeTest";

    fn core(&self) -> &Core {
        &self.core
    }

    fn core_mut(&mut self) -> &mut Core {
        &mut self.core
    }

    fn init(core: Core, (): ()) -> (Self, Task<Message>) {
        (
            Self {
                core,
                clicked: false,
            },
            Task::none(),
        )
    }

    fn update(&mut self, Message::TestButton: Message) -> Task<Message> {
        self.clicked = true;
        Task::none()
    }

    fn view(&self) -> Element<'_, Message> {
        let status = if self.clicked {
            "COSMIC input and rendering work."
        } else {
            "Test native COSMIC input and rendering."
        };

        widget::Column::new()
            .push(widget::text(status))
            .push(widget::button::standard("Test button").on_press(Message::TestButton))
            .padding(24)
            .spacing(12)
            .into()
    }
}
