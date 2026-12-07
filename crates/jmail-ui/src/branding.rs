use cosmic::app::Task;
use cosmic::iced::window;
use cosmic::widget::icon::{self, Icon};

use crate::Message;

const LOGO: &[u8] = include_bytes!("../../../data/icons/hicolor/scalable/apps/tech.jptr.jmail.svg");

pub fn logo(size: u16) -> Icon {
    icon::icon(icon::from_svg_bytes(LOGO)).size(size)
}

#[cfg(windows)]
static WINDOW_ICON: std::sync::OnceLock<Option<isize>> = std::sync::OnceLock::new();

#[cfg(windows)]
pub fn window_icon(id: window::Id) -> Task<Message> {
    use window::raw_window_handle::RawWindowHandle;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SendMessageW, ICON_BIG, ICON_SMALL, WM_SETICON,
    };

    window::run_with_handle(id, |window| {
        let RawWindowHandle::Win32(window) = window.as_raw() else {
            return;
        };
        let Some(icon) = *WINDOW_ICON.get_or_init(|| match create_window_icon() {
            Ok(icon) => Some(icon),
            Err(error) => {
                tracing::warn!(%error, "Could not load the Jmail window icon");
                None
            }
        }) else {
            return;
        };
        // The window handle is valid for this callback and the icon stays
        // alive until the application event loop has closed.
        unsafe {
            let hwnd = window.hwnd.get() as _;
            SendMessageW(hwnd, WM_SETICON, ICON_SMALL as usize, icon);
            SendMessageW(hwnd, WM_SETICON, ICON_BIG as usize, icon);
        }
    })
    .map(|()| cosmic::Action::App(Message::Ignore))
}

#[cfg(windows)]
fn create_window_icon() -> Result<isize, Box<dyn std::error::Error>> {
    use windows_sys::Win32::UI::WindowsAndMessaging::CreateIconFromResourceEx;

    let tree = resvg::usvg::Tree::from_data(LOGO, &resvg::usvg::Options::default())?;
    let size = tree.size().to_int_size();
    let mut image = resvg::tiny_skia::Pixmap::new(size.width(), size.height())
        .ok_or("Could not allocate the Jmail icon")?;
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::identity(),
        &mut image.as_mut(),
    );
    let png = image.encode_png()?;
    let length = u32::try_from(png.len())?;
    let mut resource = vec![0_u32; png.len().div_ceil(4)];
    // Win32 accepts a PNG as raw icon data and requires a DWORD-aligned buffer.
    let icon = unsafe {
        std::ptr::copy_nonoverlapping(png.as_ptr(), resource.as_mut_ptr().cast(), png.len());
        CreateIconFromResourceEx(resource.as_ptr().cast(), length, 1, 0x0003_0000, 0, 0, 0)
    };
    if icon.is_null() {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(icon as isize)
}

#[cfg(windows)]
pub fn release_window_icon() {
    use windows_sys::Win32::UI::WindowsAndMessaging::DestroyIcon;

    if let Some(Some(icon)) = WINDOW_ICON.get() {
        // The application event loop has finished and no window uses this icon.
        unsafe { DestroyIcon(*icon as _) };
    }
}

#[cfg(not(windows))]
pub fn window_icon(_id: window::Id) -> Task<Message> {
    Task::none()
}
