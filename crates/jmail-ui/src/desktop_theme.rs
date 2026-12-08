use std::sync::Arc;

use cosmic::cosmic_theme::{palette::Srgb, ThemeBuilder};
use cosmic::iced::{
    futures::{SinkExt, Stream},
    stream, Subscription,
};
use tokio::sync::watch;
use windows::core::IInspectable;
use windows::Foundation::TypedEventHandler;
use windows::UI::ViewManagement::{UIColorType, UISettings};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct DesktopTheme {
    pub dark: bool,
    accent: [u8; 3],
}

impl DesktopTheme {
    fn read(settings: &UISettings) -> windows::core::Result<Self> {
        let foreground = settings.GetColorValue(UIColorType::Foreground)?;
        let accent = settings.GetColorValue(UIColorType::Accent)?;
        // Windows recommends using a light foreground to identify dark mode.
        let dark =
            5 * u16::from(foreground.G) + 2 * u16::from(foreground.R) + u16::from(foreground.B)
                > 8 * 128;
        Ok(Self {
            dark,
            accent: [accent.R, accent.G, accent.B],
        })
    }

    pub(super) fn cosmic(self) -> cosmic::Theme {
        let builder = if self.dark {
            ThemeBuilder::dark()
        } else {
            ThemeBuilder::light()
        };
        let [r, g, b] = self.accent;
        cosmic::Theme::custom(Arc::new(
            builder.accent(Srgb::new(r, g, b).into_format()).build(),
        ))
    }
}

pub(super) fn current() -> Option<DesktopTheme> {
    DesktopTheme::read(&UISettings::new().ok()?).ok()
}

pub(super) fn changes() -> Subscription<DesktopTheme> {
    Subscription::run(watch_colors)
}

fn watch_colors() -> impl Stream<Item = DesktopTheme> {
    stream::channel::<DesktopTheme>(1, async |mut output| {
        let Ok(settings) = UISettings::new() else {
            return;
        };
        let (notify, mut changes) = watch::channel(());
        let registration = {
            let handler = TypedEventHandler::<UISettings, IInspectable>::new(move |_, _| {
                let _ = notify.send(());
                Ok(())
            });
            settings.ColorValuesChanged(&handler)
        };
        let Ok(cookie) = registration else {
            return;
        };
        let watch = ColorWatch { settings, cookie };
        let mut previous = None;
        loop {
            if let Ok(theme) = DesktopTheme::read(&watch.settings) {
                if previous != Some(theme) {
                    if output.send(theme).await.is_err() {
                        break;
                    }
                    previous = Some(theme);
                }
            }
            if changes.changed().await.is_err() {
                break;
            }
        }
    })
}

struct ColorWatch {
    settings: UISettings,
    cookie: i64,
}

impl Drop for ColorWatch {
    fn drop(&mut self) {
        let _ = self.settings.RemoveColorValuesChanged(self.cookie);
    }
}
