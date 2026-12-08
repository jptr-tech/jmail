use cosmic::app::Task;
use cosmic::iced::window::{self, raw_window_handle::RawWindowHandle};
use cosmic::Action;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::{
    DwmExtendFrameIntoClientArea, DwmSetWindowAttribute, DWMNCRP_DISABLED, DWMNCRP_USEWINDOWSTYLE,
    DWMSBT_NONE, DWMSBT_TRANSIENTWINDOW, DWMWA_NCRENDERING_POLICY, DWMWA_SYSTEMBACKDROP_TYPE,
    DWMWA_USE_IMMERSIVE_DARK_MODE,
};
use windows_sys::Win32::UI::Controls::MARGINS;
use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetPropW, GetWindowLongW, RemovePropW, SetPropW, SetWindowLongW, SetWindowPos, GWL_STYLE,
    STYLESTRUCT, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
    WM_NCACTIVATE, WM_NCDESTROY, WM_NCPAINT, WM_STYLECHANGING, WS_CAPTION,
};

use crate::Message;

const GLASS_FRAME_SUBCLASS: usize = 0;
const GLASS_FRAME_CAPTION: windows_sys::core::PCWSTR = windows_sys::w!("Jmail.GlassFrame.Caption");
const SHELL_NORMAL_WINDOW: windows_sys::core::PCWSTR = windows_sys::w!("NonRudeHWND");

impl crate::Jmail {
    pub(super) fn frosted_header(&self) -> cosmic::Element<'_, Message> {
        use cosmic::app::Action as WindowAction;
        use cosmic::Application;

        let window = &self.core.window;
        let mut header = cosmic::widget::header_bar()
            .focused(
                self.core
                    .main_window_id()
                    .is_some_and(|id| self.core.focus_chain().contains(&id)),
            )
            .maximized(window.is_maximized)
            .sharp_corners(window.sharp_corners)
            .title(&window.header_title)
            .on_drag(Message::WindowAction(WindowAction::Drag))
            .on_right_click(Message::WindowAction(WindowAction::ShowWindowMenu))
            .on_double_click(Message::WindowAction(WindowAction::Maximize))
            .on_close(Message::WindowAction(WindowAction::Close));
        if window.show_maximize && cosmic::config::show_maximize() {
            header = header.on_maximize(Message::WindowAction(WindowAction::Maximize));
        }
        if window.show_minimize && cosmic::config::show_minimize() {
            header = header.on_minimize(Message::WindowAction(WindowAction::Minimize));
        }
        for element in self.header_start() {
            header = header.start(element);
        }
        for element in self.header_center() {
            header = header.center(element);
        }
        for element in self.header_end() {
            header = header.end(element);
        }
        header.into()
    }
}

pub fn set(id: window::Id, enabled: bool) -> Task<Message> {
    let dark = i32::from(cosmic::theme::is_dark());
    window::run_with_handle(id, move |window| {
        let RawWindowHandle::Win32(window) = window.as_raw() else {
            return false;
        };
        apply(window.hwnd.get() as HWND, enabled, dark)
    })
    .map(move |applied| Action::App(Message::FrostApplied(id, enabled, applied)))
}

pub(super) fn set_dark(id: window::Id, dark: bool) -> Task<Message> {
    window::run_with_handle(id, move |window| {
        if let RawWindowHandle::Win32(window) = window.as_raw() {
            set_attribute(
                window.hwnd.get() as HWND,
                DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
                i32::from(dark),
            );
        }
    })
    .discard()
}

fn set_attribute(hwnd: HWND, name: u32, value: i32) -> bool {
    // The event loop owns this handle for the duration of the callback.
    unsafe {
        DwmSetWindowAttribute(
            hwnd,
            name,
            (&raw const value).cast(),
            size_of::<i32>() as u32,
        ) >= 0
    }
}

fn apply(hwnd: HWND, enabled: bool, dark: i32) -> bool {
    set_attribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE as u32, dark);
    let extend = |margin| {
        let margins = MARGINS {
            cxLeftWidth: margin,
            cxRightWidth: margin,
            cyTopHeight: margin,
            cyBottomHeight: margin,
        };
        unsafe { DwmExtendFrameIntoClientArea(hwnd, &margins) >= 0 }
    };

    if enabled && iced_wgpu::window::compositor::supports_window_alpha() {
        if install_glass_frame(hwnd)
            && set_attribute(hwnd, DWMWA_NCRENDERING_POLICY as u32, DWMNCRP_DISABLED)
            && extend(-1)
            && set_attribute(
                hwnd,
                DWMWA_SYSTEMBACKDROP_TYPE as u32,
                DWMSBT_TRANSIENTWINDOW,
            )
        {
            return true;
        }
    }
    set_attribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE as u32, DWMSBT_NONE);
    extend(0);
    set_attribute(
        hwnd,
        DWMWA_NCRENDERING_POLICY as u32,
        DWMNCRP_USEWINDOWSTYLE,
    );
    restore_native_frame(hwnd);
    false
}

fn install_glass_frame(hwnd: HWND) -> bool {
    // run_with_handle owns the window on this thread. Save the original
    // caption once, using an offset so even a zero style has a non-null value.
    unsafe {
        if GetPropW(hwnd, GLASS_FRAME_CAPTION).is_null() {
            let caption = (GetWindowLongW(hwnd, GWL_STYLE) as u32 & WS_CAPTION) as usize;
            if SetPropW(hwnd, GLASS_FRAME_CAPTION, (caption + 1) as *mut _) == 0 {
                return false;
            }
            if SetWindowSubclass(hwnd, Some(glass_frame), GLASS_FRAME_SUBCLASS, 0) == 0 {
                RemovePropW(hwnd, GLASS_FRAME_CAPTION);
                return false;
            }
        }
        // A maximized borderless window can be mistaken for fullscreen by the
        // shell. Mark it as a normal window before removing the native caption.
        if SetPropW(hwnd, SHELL_NORMAL_WINDOW, 1 as *mut _) == 0 {
            return false;
        }
    }
    set_native_caption(hwnd, 0)
}

fn restore_native_frame(hwnd: HWND) {
    let caption = unsafe {
        if RemoveWindowSubclass(hwnd, Some(glass_frame), GLASS_FRAME_SUBCLASS) == 0 {
            return;
        }
        RemovePropW(hwnd, SHELL_NORMAL_WINDOW);
        RemovePropW(hwnd, GLASS_FRAME_CAPTION) as usize
    };
    if caption != 0 {
        set_native_caption(hwnd, (caption - 1) as u32);
    }
}

fn set_native_caption(hwnd: HWND, caption: u32) -> bool {
    unsafe {
        let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
        let updated = (style & !WS_CAPTION) | caption;
        if style == updated {
            return true;
        }
        SetWindowLongW(hwnd, GWL_STYLE, updated as i32);
        (GetWindowLongW(hwnd, GWL_STYLE) as u32 & WS_CAPTION) == caption
            && SetWindowPos(
                hwnd,
                std::ptr::null_mut(),
                0,
                0,
                0,
                0,
                SWP_FRAMECHANGED | SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER,
            ) != 0
    }
}

unsafe extern "system" fn glass_frame(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    subclass: usize,
    _data: usize,
) -> LRESULT {
    match message {
        // DWM caption rendering is disabled, so Windows can otherwise fall
        // back to painting a classic border on top of the glass.
        WM_NCPAINT => return 0,
        // Let winit handle the focus change, and tell DefWindowProc to skip
        // the legacy frame repaint that activation can trigger directly.
        WM_NCACTIVATE => return unsafe { DefSubclassProc(hwnd, message, wparam, -1) },
        WM_STYLECHANGING if wparam as i32 == GWL_STYLE => {
            // Win32 provides a writable STYLESTRUCT for this message. Keep
            // winit's window style changes from reintroducing the caption.
            let style = lparam as *mut STYLESTRUCT;
            if !style.is_null() {
                unsafe { (*style).styleNew &= !WS_CAPTION };
            }
        }
        WM_NCDESTROY => unsafe {
            RemovePropW(hwnd, SHELL_NORMAL_WINDOW);
            RemovePropW(hwnd, GLASS_FRAME_CAPTION);
            RemoveWindowSubclass(hwnd, Some(glass_frame), subclass);
        },
        _ => {}
    }
    unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
}
