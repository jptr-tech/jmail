use cosmic::iced::advanced::text::{
    self as core_text, paragraph::Paragraph, Affinity, Hit, Renderer as TextRenderer, Span,
};
use cosmic::iced::advanced::widget::tree::{self, Tree};
use cosmic::iced::advanced::Renderer as _;
use cosmic::iced::advanced::{layout, mouse, renderer, Clipboard, Layout, Shell, Widget};
use cosmic::iced::keyboard::{self, key::Named, Key};
use cosmic::iced::widget::text::{
    self as widget_text, Alignment, Catalog, Ellipsize, LineHeight, Wrapping,
};
use cosmic::iced::{alignment, touch, Event, Font, Length, Pixels, Point, Rectangle, Size, Vector};
use cosmic::{Element, Renderer, Theme};

use crate::Message;

/// Rich text with clickable links and mouse/keyboard text selection.
///
/// This mirrors iced's `Rich` text widget, but adds drag selection and
/// Ctrl+C/Ctrl+A copying like the plain selectable text widget.
pub(super) struct SelectableRichText<'a> {
    spans: Vec<Span<'a, String, Font>>,
    size: Option<Pixels>,
    line_height: LineHeight,
    width: Length,
    height: Length,
    font: Option<Font>,
    align_x: Alignment,
    align_y: alignment::Vertical,
    wrapping: Wrapping,
    ellipsize: Ellipsize,
    class: cosmic::theme::Text,
    hovered_link: Option<usize>,
    on_link_click: Option<Box<dyn Fn(String) -> Message + 'a>>,
}

impl<'a> SelectableRichText<'a> {
    pub(super) fn new(spans: Vec<Span<'a, String, Font>>) -> Self {
        Self {
            spans,
            size: None,
            line_height: LineHeight::default(),
            width: Length::Shrink,
            height: Length::Shrink,
            font: None,
            align_x: Alignment::Default,
            align_y: alignment::Vertical::Top,
            wrapping: Wrapping::default(),
            ellipsize: Ellipsize::default(),
            class: cosmic::theme::Text::Default,
            hovered_link: None,
            on_link_click: None,
        }
    }

    pub(super) fn size(mut self, size: impl Into<Pixels>) -> Self {
        self.size = Some(size.into());
        self
    }

    pub(super) fn width(mut self, width: impl Into<Length>) -> Self {
        self.width = width.into();
        self
    }

    pub(super) fn on_link_click(mut self, on_link_click: impl Fn(String) -> Message + 'a) -> Self {
        self.on_link_click = Some(Box::new(on_link_click));
        self
    }
}

#[derive(Debug, Clone, Default)]
struct SelectionState {
    anchor: usize,
    end: usize,
    dragging: bool,
    modifiers: keyboard::Modifiers,
    last_click: Option<mouse::Click>,
}

impl SelectionState {
    fn clear(&mut self) {
        self.anchor = 0;
        self.end = 0;
        self.dragging = false;
    }
}

struct State {
    spans: Vec<Span<'static, String, Font>>,
    content: String,
    span_pressed: Option<usize>,
    paragraph: <Renderer as TextRenderer>::Paragraph,
    selection: Option<Box<SelectionState>>,
    focused: bool,
}

impl Default for State {
    fn default() -> Self {
        Self {
            spans: Vec::new(),
            content: String::new(),
            span_pressed: None,
            paragraph: <Renderer as TextRenderer>::Paragraph::default(),
            selection: None,
            focused: false,
        }
    }
}

impl SelectableRichText<'_> {
    fn selected_text(&self, state: &State) -> Option<String> {
        let selection = state.selection.as_ref()?;
        let lo = selection.anchor.min(selection.end);
        let hi = selection.anchor.max(selection.end);
        if lo == hi {
            return None;
        }
        state.content.get(lo..hi).map(str::to_owned)
    }
}

impl Widget<Message, Theme, Renderer> for SelectableRichText<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State::default())
    }

    fn size(&self) -> Size<Length> {
        Size {
            width: self.width,
            height: self.height,
        }
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let state = tree.state.downcast_mut::<State>();
        layout_rich(
            state,
            renderer,
            limits,
            &self.spans,
            self.width,
            self.height,
            self.size,
            self.font,
            self.line_height,
            self.align_x,
            self.align_y,
            self.wrapping,
            self.ellipsize,
        )
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        defaults: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        if !layout.bounds().intersects(viewport) {
            return;
        }

        let state = tree.state.downcast_ref::<State>();
        let style = Catalog::style(theme, &self.class);
        let paragraph = &state.paragraph;

        let selection_rects = state
            .selection
            .as_ref()
            .filter(|sel| sel.anchor != sel.end)
            .map(|sel| highlight_rects(state, sel, layout.bounds()))
            .unwrap_or_default();

        let mut selection_fill = style.selected_fill;
        selection_fill.a *= 0.35;
        for rect in &selection_rects {
            renderer.fill_quad(
                renderer::Quad {
                    bounds: *rect,
                    ..renderer::Quad::default()
                },
                selection_fill,
            );
        }

        for (index, span) in self.spans.iter().enumerate() {
            let is_hovered_link = self.on_link_click.is_some() && Some(index) == self.hovered_link;

            if span.highlight.is_some() || span.underline || span.strikethrough || is_hovered_link {
                let translation = layout.position() - Point::ORIGIN;
                let regions = paragraph.span_bounds(index);

                if let Some(highlight) = span.highlight {
                    for bounds in &regions {
                        let bounds = Rectangle::new(
                            bounds.position() - Vector::new(span.padding.left, span.padding.top),
                            bounds.size() + Size::new(span.padding.x(), span.padding.y()),
                        );

                        renderer.fill_quad(
                            renderer::Quad {
                                bounds: bounds + translation,
                                border: highlight.border,
                                ..Default::default()
                            },
                            highlight.background,
                        );
                    }
                }

                if span.underline || span.strikethrough || is_hovered_link {
                    let size = span.size.or(self.size).unwrap_or(renderer.default_size());
                    let line_height = span
                        .line_height
                        .unwrap_or(self.line_height)
                        .to_absolute(size);
                    let color = span.color.or(style.color).unwrap_or(defaults.text_color);
                    let baseline =
                        translation + Vector::new(0.0, size.0 + (line_height.0 - size.0) / 2.0);

                    if span.underline || is_hovered_link {
                        for bounds in &regions {
                            renderer.fill_quad(
                                renderer::Quad {
                                    bounds: Rectangle::new(
                                        bounds.position() + baseline
                                            - Vector::new(0.0, size.0 * 0.08),
                                        Size::new(bounds.width, 1.0),
                                    ),
                                    ..Default::default()
                                },
                                color,
                            );
                        }
                    }

                    if span.strikethrough {
                        for bounds in &regions {
                            renderer.fill_quad(
                                renderer::Quad {
                                    bounds: Rectangle::new(
                                        bounds.position() + baseline
                                            - Vector::new(0.0, size.0 / 2.0),
                                        Size::new(bounds.width, 1.0),
                                    ),
                                    ..Default::default()
                                },
                                color,
                            );
                        }
                    }
                }
            }
        }

        widget_text::draw(
            renderer,
            defaults,
            layout.bounds(),
            paragraph,
            style,
            viewport,
        );
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        _viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<State>();
        let bounds = layout.bounds();
        let content_len = state.content.len();

        if matches!(
            event,
            Event::Mouse(mouse::Event::ButtonPressed(_))
                | Event::Touch(touch::Event::FingerPressed { .. })
        ) {
            if cursor.position_over(bounds).is_none() {
                let was_visible = state.focused
                    || state
                        .selection
                        .as_ref()
                        .is_some_and(|sel| sel.anchor != sel.end);
                state.focused = false;
                if let Some(sel) = state.selection.as_mut() {
                    sel.clear();
                }
                if was_visible {
                    shell.request_redraw();
                }
            }
        }

        let was_hovered = self.hovered_link.is_some();
        if let Some(position) = cursor.position_in(bounds) {
            self.hovered_link = state.paragraph.hit_span(position).and_then(|index| {
                self.spans
                    .get(index)
                    .and_then(|span| span.link.as_ref().map(|_| index))
            });
        } else {
            self.hovered_link = None;
        }
        if was_hovered != self.hovered_link.is_some() {
            shell.request_redraw();
        }

        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
            | Event::Touch(touch::Event::FingerPressed { .. }) => {
                if let Some(position) = cursor.position_over(bounds) {
                    let offset = point_to_byte(state, bounds, position, content_len);
                    let previous = state.selection.as_ref().and_then(|sel| sel.last_click);
                    let new_click = mouse::Click::new(position, mouse::Button::Left, previous);
                    let sel = state
                        .selection
                        .get_or_insert_with(|| Box::new(SelectionState::default()));
                    match new_click.kind() {
                        mouse::click::Kind::Single => {
                            if sel.modifiers.shift() {
                                sel.end = offset;
                            } else {
                                sel.anchor = offset;
                                sel.end = offset;
                            }
                            sel.dragging = true;
                        }
                        mouse::click::Kind::Double => {
                            let (start, end) = word_bounds(&state.content, offset);
                            sel.anchor = start;
                            sel.end = end;
                            sel.dragging = true;
                        }
                        mouse::click::Kind::Triple => {
                            sel.anchor = 0;
                            sel.end = content_len;
                            sel.dragging = true;
                        }
                    }
                    sel.last_click = Some(new_click);
                    state.focused = true;
                    state.span_pressed = self.hovered_link;
                    shell.capture_event();
                    shell.request_redraw();
                }
            }

            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
            | Event::Touch(touch::Event::FingerLifted { .. }) => {
                let dragged = state
                    .selection
                    .as_ref()
                    .is_some_and(|sel| sel.anchor != sel.end);
                if let Some(sel) = state.selection.as_mut() {
                    sel.dragging = false;
                }
                let pressed = state.span_pressed.take();
                if !dragged {
                    if let (Some(span), Some(hovered)) = (pressed, self.hovered_link) {
                        if span == hovered {
                            if let Some(link) =
                                self.spans.get(span).and_then(|span| span.link.clone())
                            {
                                if let Some(on_link_click) = &self.on_link_click {
                                    shell.publish(on_link_click(link));
                                    shell.capture_event();
                                }
                            }
                        }
                    }
                }
            }

            Event::Touch(touch::Event::FingerLost { .. }) => {
                state.span_pressed = None;
                if let Some(sel) = state.selection.as_mut() {
                    sel.dragging = false;
                }
            }

            Event::Mouse(mouse::Event::CursorMoved { position })
            | Event::Touch(touch::Event::FingerMoved { position, .. }) => {
                let dragging = state.selection.as_ref().is_some_and(|sel| sel.dragging);
                if dragging {
                    let end = point_to_byte(state, bounds, *position, content_len);
                    if let Some(sel) = state.selection.as_mut() {
                        if sel.end != end {
                            sel.end = end;
                            shell.request_redraw();
                        }
                    }
                    shell.capture_event();
                }
            }

            Event::Keyboard(keyboard::Event::KeyPressed {
                key,
                modifiers,
                physical_key,
                ..
            }) => {
                if !state.focused {
                    return;
                }

                if modifiers.command() {
                    match key.to_latin(*physical_key) {
                        Some('c') => {
                            if let Some(text) = self.selected_text(state) {
                                clipboard
                                    .write(cosmic::iced::advanced::clipboard::Kind::Standard, text);
                            }
                            shell.capture_event();
                            return;
                        }
                        Some('a') => {
                            let sel = state
                                .selection
                                .get_or_insert_with(|| Box::new(SelectionState::default()));
                            sel.anchor = 0;
                            sel.end = content_len;
                            shell.capture_event();
                            shell.request_redraw();
                            return;
                        }
                        _ => {}
                    }
                }

                let content = &state.content;
                let sel = state
                    .selection
                    .get_or_insert_with(|| Box::new(SelectionState::default()));
                match key {
                    Key::Named(Named::ArrowLeft) => {
                        let by_word = is_jump_modifier(*modifiers);
                        if modifiers.shift() {
                            sel.end = if by_word {
                                previous_word_boundary(content, sel.end)
                            } else {
                                previous_char_boundary(content, sel.end)
                            };
                        } else {
                            let left = sel.anchor.min(sel.end);
                            let pos = if by_word {
                                previous_word_boundary(content, left)
                            } else {
                                previous_char_boundary(content, left)
                            };
                            sel.anchor = pos;
                            sel.end = pos;
                        }
                        shell.capture_event();
                        shell.request_redraw();
                    }
                    Key::Named(Named::ArrowRight) => {
                        let by_word = is_jump_modifier(*modifiers);
                        if modifiers.shift() {
                            sel.end = if by_word {
                                next_word_boundary(content, sel.end)
                            } else {
                                next_char_boundary(content, sel.end)
                            };
                        } else {
                            let right = sel.anchor.max(sel.end);
                            let pos = if by_word {
                                next_word_boundary(content, right)
                            } else {
                                next_char_boundary(content, right)
                            };
                            sel.anchor = pos;
                            sel.end = pos;
                        }
                        shell.capture_event();
                        shell.request_redraw();
                    }
                    Key::Named(Named::Home) => {
                        if modifiers.shift() {
                            sel.end = 0;
                        } else {
                            sel.anchor = 0;
                            sel.end = 0;
                        }
                        shell.capture_event();
                        shell.request_redraw();
                    }
                    Key::Named(Named::End) => {
                        if modifiers.shift() {
                            sel.end = content_len;
                        } else {
                            sel.anchor = content_len;
                            sel.end = content_len;
                        }
                        shell.capture_event();
                        shell.request_redraw();
                    }
                    _ => {}
                }
            }

            Event::Keyboard(keyboard::Event::ModifiersChanged(modifiers)) => {
                if let Some(sel) = state.selection.as_mut() {
                    sel.modifiers = *modifiers;
                }
            }

            _ => {}
        }
    }

    fn mouse_interaction(
        &self,
        _tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &Renderer,
    ) -> mouse::Interaction {
        if self.hovered_link.is_some() {
            mouse::Interaction::Pointer
        } else if cursor.is_over(layout.bounds()) {
            mouse::Interaction::Text
        } else {
            mouse::Interaction::None
        }
    }
}

impl<'a> From<SelectableRichText<'a>> for Element<'a, Message> {
    fn from(text: SelectableRichText<'a>) -> Self {
        Element::new(text)
    }
}

fn layout_rich(
    state: &mut State,
    renderer: &Renderer,
    limits: &layout::Limits,
    spans: &[Span<'_, String, Font>],
    width: Length,
    height: Length,
    size: Option<Pixels>,
    font: Option<Font>,
    line_height: LineHeight,
    align_x: Alignment,
    align_y: alignment::Vertical,
    wrapping: Wrapping,
    ellipsize: Ellipsize,
) -> layout::Node {
    layout::sized(limits, width, height, |limits| {
        let bounds = limits.max();
        let size = size.unwrap_or_else(|| renderer.default_size());
        let font = font.unwrap_or_else(|| renderer.default_font());

        let text_with_spans = || core_text::Text {
            content: spans,
            bounds,
            size,
            line_height,
            font,
            align_x,
            align_y,
            shaping: core_text::Shaping::Advanced,
            wrapping,
            ellipsize,
        };

        if state.spans != spans {
            state.paragraph = <Renderer as TextRenderer>::Paragraph::with_spans(text_with_spans());
            state.spans = spans.iter().cloned().map(Span::to_static).collect();
            state.content = spans
                .iter()
                .map(|span| span.text.as_ref())
                .collect::<String>();
            if let Some(selection) = state.selection.as_mut() {
                selection.clear();
            }
        } else {
            match state.paragraph.compare(core_text::Text {
                content: (),
                bounds,
                size,
                line_height,
                font,
                align_x,
                align_y,
                shaping: core_text::Shaping::Advanced,
                wrapping,
                ellipsize,
            }) {
                core_text::Difference::None => {}
                core_text::Difference::Bounds => {
                    state.paragraph.resize(bounds);
                }
                core_text::Difference::Shape => {
                    state.paragraph =
                        <Renderer as TextRenderer>::Paragraph::with_spans(text_with_spans());
                }
            }
        }

        state.paragraph.min_bounds()
    })
}

fn highlight_rects(state: &State, selection: &SelectionState, bounds: Rectangle) -> Vec<Rectangle> {
    let lo = selection.anchor.min(selection.end).min(state.content.len());
    let hi = selection.anchor.max(selection.end).min(state.content.len());
    if lo >= hi {
        return Vec::new();
    }

    let paragraph = &state.paragraph;
    let anchor = bounds.anchor(
        paragraph.min_bounds(),
        paragraph.align_x(),
        paragraph.align_y(),
    );

    let mut rects = Vec::new();
    let mut line_start = 0;
    for (line_index, line) in state.content.split('\n').enumerate() {
        let line_end = line_start + line.len();
        if lo < line_end && hi > line_start {
            let start = lo.max(line_start) - line_start;
            let end = hi.min(line_end) - line_start;
            if start < end {
                for rect in paragraph.highlight(
                    line_index,
                    (start, Affinity::After),
                    (end, Affinity::Before),
                ) {
                    rects.push(Rectangle {
                        x: anchor.x + rect.x,
                        y: anchor.y + rect.y,
                        width: rect.width,
                        height: rect.height,
                    });
                }
            }
        }
        line_start = line_end + 1;
    }
    rects
}

fn point_to_byte(state: &State, bounds: Rectangle, position: Point, content_len: usize) -> usize {
    let paragraph = &state.paragraph;
    let anchor = bounds.anchor(
        paragraph.min_bounds(),
        paragraph.align_x(),
        paragraph.align_y(),
    );
    let relative = Point::new(position.x - anchor.x, position.y - anchor.y);
    hit_to_byte(paragraph, relative, content_len)
}

fn hit_to_byte<P: Paragraph>(paragraph: &P, point: Point, content_len: usize) -> usize {
    match paragraph.hit_test(point) {
        Some(Hit::CharOffset(offset, _)) => offset.min(content_len),
        None => content_len,
    }
}

fn previous_char_boundary(content: &str, offset: usize) -> usize {
    let mut offset = offset.min(content.len());
    while offset > 0 && !content.is_char_boundary(offset) {
        offset -= 1;
    }
    content[..offset]
        .char_indices()
        .next_back()
        .map_or(0, |(index, _)| index)
}

fn next_char_boundary(content: &str, offset: usize) -> usize {
    let mut offset = offset.min(content.len());
    while offset < content.len() && !content.is_char_boundary(offset) {
        offset += 1;
    }
    content[offset..]
        .chars()
        .next()
        .map_or(content.len(), |ch| offset + ch.len_utf8())
}

fn previous_word_boundary(content: &str, offset: usize) -> usize {
    let mut offset = previous_char_boundary(content, offset);
    while offset > 0 {
        let previous = previous_char_boundary(content, offset);
        let ch = content[previous..offset].chars().next().unwrap_or_default();
        if !ch.is_whitespace() {
            break;
        }
        offset = previous;
    }
    while offset > 0 {
        let previous = previous_char_boundary(content, offset);
        let ch = content[previous..offset].chars().next().unwrap_or_default();
        if ch.is_whitespace() {
            break;
        }
        offset = previous;
    }
    offset
}

fn next_word_boundary(content: &str, offset: usize) -> usize {
    let mut offset = next_char_boundary(content, offset);
    while offset < content.len() {
        let ch = content[offset..].chars().next().unwrap_or_default();
        if !ch.is_whitespace() {
            break;
        }
        offset = next_char_boundary(content, offset);
    }
    while offset < content.len() {
        let ch = content[offset..].chars().next().unwrap_or_default();
        if ch.is_whitespace() {
            break;
        }
        offset = next_char_boundary(content, offset);
    }
    offset
}

fn word_bounds(content: &str, offset: usize) -> (usize, usize) {
    let offset = offset.min(content.len());
    let start = {
        let mut start = offset;
        while start > 0 {
            let previous = previous_char_boundary(content, start);
            let ch = content[previous..start].chars().next().unwrap_or_default();
            if ch.is_whitespace() {
                break;
            }
            start = previous;
        }
        start
    };
    let end = {
        let mut end = offset;
        while end < content.len() {
            let ch = content[end..].chars().next().unwrap_or_default();
            if ch.is_whitespace() {
                break;
            }
            end = next_char_boundary(content, end);
        }
        end
    };
    (start, end)
}

fn is_jump_modifier(modifiers: keyboard::Modifiers) -> bool {
    if cfg!(target_os = "macos") {
        modifiers.alt()
    } else {
        modifiers.control()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cosmic::iced::advanced::text::Span;
    use cosmic::iced::{keyboard, mouse};

    struct RecordingClipboard {
        text: Option<String>,
    }

    impl Clipboard for RecordingClipboard {
        fn read(&self, _kind: cosmic::iced::advanced::clipboard::Kind) -> Option<String> {
            self.text.clone()
        }

        fn write(&mut self, _kind: cosmic::iced::advanced::clipboard::Kind, contents: String) {
            self.text = Some(contents);
        }
    }

    #[tokio::test]
    async fn select_all_and_copy_rich_text() {
        let renderer =
            <Renderer as renderer::Headless>::new(Font::DEFAULT, Pixels(16.0), Some("tiny-skia"))
                .await
                .unwrap();
        let spans = vec![
            Span::<String, Font>::new("Hello "),
            Span::new("world").link("https://example.com".to_owned()),
        ];
        let mut widget = SelectableRichText::new(spans)
            .size(16.0)
            .width(Length::Fill)
            .on_link_click(Message::OpenLink);
        let mut tree = Tree::new(&widget as &dyn Widget<Message, Theme, Renderer>);
        let size = Size::new(320.0, 80.0);
        let node = widget.layout(&mut tree, &renderer, &layout::Limits::new(Size::ZERO, size));
        let layout = Layout::new(&node);
        let viewport = Rectangle::with_size(size);
        let mut clipboard = RecordingClipboard { text: None };

        let click = Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left));
        let mut messages = Vec::new();
        let mut shell = Shell::new(&mut messages);
        widget.update(
            &mut tree,
            &click,
            layout,
            mouse::Cursor::Available(Point::new(4.0, 4.0)),
            &renderer,
            &mut clipboard,
            &mut shell,
            &viewport,
        );

        let select_all = Event::Keyboard(keyboard::Event::KeyPressed {
            key: keyboard::Key::Character("a".into()),
            modified_key: keyboard::Key::Character("a".into()),
            physical_key: keyboard::key::Physical::Code(keyboard::key::Code::KeyA),
            location: keyboard::Location::Standard,
            modifiers: keyboard::Modifiers::COMMAND,
            text: None,
            repeat: false,
        });
        let mut shell = Shell::new(&mut messages);
        widget.update(
            &mut tree,
            &select_all,
            layout,
            mouse::Cursor::Available(Point::new(4.0, 4.0)),
            &renderer,
            &mut clipboard,
            &mut shell,
            &viewport,
        );

        let copy = Event::Keyboard(keyboard::Event::KeyPressed {
            key: keyboard::Key::Character("c".into()),
            modified_key: keyboard::Key::Character("c".into()),
            physical_key: keyboard::key::Physical::Code(keyboard::key::Code::KeyC),
            location: keyboard::Location::Standard,
            modifiers: keyboard::Modifiers::COMMAND,
            text: None,
            repeat: false,
        });
        let mut shell = Shell::new(&mut messages);
        widget.update(
            &mut tree,
            &copy,
            layout,
            mouse::Cursor::Available(Point::new(4.0, 4.0)),
            &renderer,
            &mut clipboard,
            &mut shell,
            &viewport,
        );

        assert_eq!(clipboard.text.as_deref(), Some("Hello world"));

        let state = tree.state.downcast_ref::<State>();
        let selection = state.selection.as_ref().unwrap();
        let bounds = layout.bounds();
        assert!(!highlight_rects(state, selection, bounds).is_empty());
    }
}
