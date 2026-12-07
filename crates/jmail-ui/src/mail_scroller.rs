use cosmic::iced::advanced::{
    layout, mouse, overlay, renderer, widget, Clipboard, Layout, Shell, Widget,
};
use cosmic::iced::{Event, Length, Rectangle, Size, Vector};
use cosmic::{Element, Renderer, Theme};

use crate::Message;

pub(super) const MESSAGE_ROW_HEIGHT: f32 = 82.0;
pub(super) const OVERSCAN_ROWS: usize = 6;

pub(super) struct MessageScroller<'a> {
    native: cosmic::iced::widget::Scrollable<'a, Message, Theme, Renderer>,
    scroll_row: usize,
}

impl<'a> MessageScroller<'a> {
    pub(super) fn new(rows: Element<'a, Message>, scroll_row: usize) -> Self {
        let native = cosmic::iced::widget::scrollable(rows)
            .height(Length::Fill)
            .on_scroll(|viewport| {
                let visible_row = (viewport.absolute_offset().y / MESSAGE_ROW_HEIGHT) as usize;
                Message::ListScrolled(visible_row / OVERSCAN_ROWS * OVERSCAN_ROWS)
            });
        Self { native, scroll_row }
    }
}

impl Widget<Message, Theme, Renderer> for MessageScroller<'_> {
    fn size(&self) -> Size<Length> {
        self.native.size()
    }

    fn tag(&self) -> widget::tree::Tag {
        self.native.tag()
    }

    fn state(&self) -> widget::tree::State {
        self.native.state()
    }

    fn children(&self) -> Vec<widget::Tree> {
        self.native.children()
    }

    fn diff(&mut self, tree: &mut widget::Tree) {
        self.native.diff(tree);
    }

    fn layout(
        &mut self,
        tree: &mut widget::Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        self.native.layout(tree, renderer, limits)
    }

    fn operate(
        &mut self,
        tree: &mut widget::Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn widget::Operation,
    ) {
        self.native.operate(tree, layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut widget::Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        let mut messages = Vec::new();
        let mut native = Shell::new(&mut messages);
        if shell.is_event_captured() {
            native.capture_event();
        }
        self.native.update(
            tree,
            event,
            layout,
            cursor,
            renderer,
            clipboard,
            &mut native,
            viewport,
        );

        shell.request_redraw_at(native.redraw_request());
        shell.request_input_method(native.input_method());
        if native.is_event_captured() {
            shell.capture_event();
        }
        if native.is_layout_invalid() {
            shell.invalidate_layout();
        }
        if native.are_widgets_invalid() {
            shell.invalidate_widgets();
        }

        // The overscan covers a group of scroll positions. Let the native
        // scroller handle movement within that group without an app update.
        for message in messages {
            if !matches!(message, Message::ListScrolled(row) if row == self.scroll_row) {
                shell.publish(message);
            }
        }
    }

    fn draw(
        &self,
        tree: &widget::Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        self.native
            .draw(tree, renderer, theme, style, layout, cursor, viewport);
    }

    fn mouse_interaction(
        &self,
        tree: &widget::Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        self.native
            .mouse_interaction(tree, layout, cursor, viewport, renderer)
    }

    fn overlay<'a>(
        &'a mut self,
        tree: &'a mut widget::Tree,
        layout: Layout<'a>,
        renderer: &Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'a, Message, Theme, Renderer>> {
        self.native
            .overlay(tree, layout, renderer, viewport, translation)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cosmic::iced::{self, Font, Pixels, Point};

    #[tokio::test]
    async fn scrolling_requests_a_redraw_without_rebuilding_each_position() {
        let renderer =
            <Renderer as renderer::Headless>::new(Font::DEFAULT, Pixels(16.0), Some("tiny-skia"))
                .await
                .unwrap();
        let rows = iced::widget::Space::new().width(Length::Fill).height(6_000);
        let mut scroller = MessageScroller::new(rows.into(), 0);
        let mut tree = widget::Tree::new(&scroller as &dyn Widget<Message, Theme, Renderer>);
        let size = Size::new(352.0, 560.0);
        let node = scroller.layout(&mut tree, &renderer, &layout::Limits::new(Size::ZERO, size));
        let viewport = Rectangle::with_size(size);
        let mut scroll = |y| {
            let mut messages = Vec::new();
            let mut shell = Shell::new(&mut messages);
            let event = Event::Mouse(mouse::Event::WheelScrolled {
                delta: mouse::ScrollDelta::Pixels { x: 0.0, y },
            });
            scroller.update(
                &mut tree,
                &event,
                Layout::new(&node),
                mouse::Cursor::Available(Point::new(20.0, 20.0)),
                &renderer,
                &mut iced::advanced::clipboard::Null,
                &mut shell,
                &viewport,
            );
            assert!(shell.is_event_captured());
            assert_eq!(
                shell.redraw_request(),
                iced::window::RedrawRequest::NextFrame
            );
            messages
        };

        assert!(scroll(-20.0).is_empty());
        assert!(matches!(
            scroll(-500.0).as_slice(),
            [Message::ListScrolled(OVERSCAN_ROWS)]
        ));
    }
}
