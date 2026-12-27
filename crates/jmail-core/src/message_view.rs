//! Turn a message body into a clean, link-aware reading view.
//!
//! HTML emails are parsed into a small block/inline document instead of being
//! rendered as a web page. This keeps links clickable inline (anchor text, not
//! a duplicated raw URL), hides layout/script/style noise, and detects
//! button-styled links such as newsletter CTAs and unsubscribe buttons.

use html5ever::tendril::TendrilSink;
use html5ever::{parse_document, ParseOpts};
use markup5ever_rcdom::{Handle, NodeData, RcDom};

use crate::message::MessageBody;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MessageView {
    pub blocks: Vec<Block>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    Paragraph(Vec<Inline>),
    Heading { level: u8, content: Vec<Inline> },
    ListItem { marker: String, content: Vec<Inline> },
    Quote(Vec<Block>),
    Rule,
    Button { label: String, url: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Inline {
    Text { text: String, style: InlineStyle },
    Link {
        text: String,
        url: String,
        style: InlineStyle,
        button: bool,
    },
    Break,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct InlineStyle {
    pub bold: bool,
    pub italic: bool,
    pub code: bool,
    pub strike: bool,
}

impl MessageView {
    pub fn has_quotes(&self) -> bool {
        self.blocks.iter().any(block_has_quotes)
    }

    pub fn has_content(&self) -> bool {
        !self.blocks.is_empty()
    }
}

fn block_has_quotes(block: &Block) -> bool {
    matches!(block, Block::Quote(_))
}

impl MessageBody {
    /// Build the reading view from the HTML part when available, falling back
    /// to a link-aware plain-text view.
    pub fn reading_view(&self) -> MessageView {
        if let Some(html) = self.html.as_deref().filter(|html| !html.trim().is_empty()) {
            let view = parse_html(html);
            if view.has_content() {
                return view;
            }
        }
        if let Some(text) = self.text.as_deref().filter(|text| !text.trim().is_empty()) {
            let view = parse_plain_text(text);
            if view.has_content() {
                return view;
            }
        }
        MessageView::default()
    }
}

// ---- HTML parsing ---------------------------------------------------------

struct Sink {
    blocks: Vec<Block>,
    inline: Vec<Inline>,
    pending_marker: Option<String>,
}

impl Sink {
    fn new() -> Self {
        Self {
            blocks: Vec::new(),
            inline: Vec::new(),
            pending_marker: None,
        }
    }

    fn inline_ends_with_space(&self) -> bool {
        match self.inline.last() {
            Some(Inline::Text { text, .. }) | Some(Inline::Link { text, .. }) => {
                text.ends_with(' ')
            }
            _ => false,
        }
    }

    fn push_text(&mut self, raw: &str, style: InlineStyle) {
        let mut cleaned = String::new();
        for ch in raw.chars() {
            if is_invisible(ch) {
                continue;
            }
            if ch.is_whitespace() {
                if !cleaned.ends_with(' ') {
                    cleaned.push(' ');
                }
            } else {
                cleaned.push(ch);
            }
        }
        if cleaned.is_empty() {
            return;
        }
        if self.inline_ends_with_space() && cleaned.starts_with(' ') {
            cleaned.remove(0);
        }
        if cleaned.is_empty() {
            return;
        }
        if let Some(Inline::Text { text, style: last }) = self.inline.last_mut() {
            if *last == style {
                if text.ends_with(' ') && cleaned.starts_with(' ') {
                    cleaned.remove(0);
                }
                text.push_str(&cleaned);
                return;
            }
        }
        self.inline.push(Inline::Text {
            text: cleaned,
            style,
        });
    }

    fn push_link(&mut self, label: &str, url: &str, style: InlineStyle, button: bool) -> bool {
        let raw = label.trim();
        if raw.is_empty() {
            return false;
        }
        let text = if looks_like_url(raw) {
            short_url(raw)
        } else {
            collapse_whitespace(raw)
        };
        if text.is_empty() {
            return false;
        }
        if self.inline_ends_with_space() {
            // No extra work: the link label is already trimmed; keep the
            // separating space in the previous text span.
        }
        self.inline.push(Inline::Link {
            text,
            url: url.to_string(),
            style,
            button,
        });
        true
    }

    fn push_break(&mut self) {
        if let Some(Inline::Text { text, .. }) = self.inline.last_mut() {
            while text.ends_with(' ') {
                text.pop();
            }
        }
        if !matches!(self.inline.last(), Some(Inline::Break)) {
            self.inline.push(Inline::Break);
        }
    }

    fn push_rule(&mut self) {
        self.flush();
        if !matches!(self.blocks.last(), Some(Block::Rule)) {
            self.blocks.push(Block::Rule);
        }
    }

    fn flush(&mut self) {
        let content = trim_inlines(std::mem::take(&mut self.inline));
        if content.is_empty() {
            return;
        }
        if content.len() == 1 {
            if let Inline::Link {
                text,
                url,
                button: true,
                ..
            } = &content[0]
            {
                self.pending_marker = None;
                self.blocks.push(Block::Button {
                    label: text.clone(),
                    url: url.clone(),
                });
                return;
            }
        }
        if let Some(marker) = self.pending_marker.take() {
            self.blocks.push(Block::ListItem { marker, content });
        } else {
            self.blocks.push(Block::Paragraph(content));
        }
    }

    fn finish(mut self) -> Vec<Block> {
        self.flush();
        self.blocks
    }
}

#[derive(Default)]
struct ParseCtx {
    lists: Vec<ListState>,
}

struct ListState {
    ordered: bool,
    next: u64,
}

impl ParseCtx {
    fn push_list(&mut self, ordered: bool, start: u64) {
        self.lists.push(ListState { ordered, next: start });
    }

    fn next_marker(&mut self) -> String {
        match self.lists.last_mut() {
            Some(list) if list.ordered => {
                let number = list.next;
                list.next += 1;
                format!("{number}.")
            }
            Some(_) => "•".to_string(),
            None => "•".to_string(),
        }
    }
}

fn parse_html(html: &str) -> MessageView {
    let dom = parse_document(RcDom::default(), ParseOpts::default()).one(html);
    let mut sink = Sink::new();
    let mut ctx = ParseCtx::default();
    walk(&dom.document, &mut sink, InlineStyle::default(), &mut ctx);
    MessageView {
        blocks: sink.finish(),
    }
}

fn children(node: &Handle) -> Vec<Handle> {
    node.children.borrow().iter().cloned().collect()
}

fn tag_name(node: &Handle) -> Option<String> {
    match &node.data {
        NodeData::Element { name, .. } => Some(name.local.as_ref().to_ascii_lowercase()),
        _ => None,
    }
}

fn attr(node: &Handle, wanted: &str) -> Option<String> {
    let NodeData::Element { attrs, .. } = &node.data else {
        return None;
    };
    attrs
        .borrow()
        .iter()
        .find(|attr| attr.name.local.as_ref().eq_ignore_ascii_case(wanted))
        .map(|attr| attr.value.to_string())
}

fn style_attr(node: &Handle) -> String {
    attr(node, "style").unwrap_or_default().to_ascii_lowercase()
}

fn has_attr(node: &Handle, wanted: &str) -> bool {
    let NodeData::Element { attrs, .. } = &node.data else {
        return false;
    };
    attrs
        .borrow()
        .iter()
        .any(|attr| attr.name.local.as_ref().eq_ignore_ascii_case(wanted))
}

fn is_hidden(node: &Handle) -> bool {
    if has_attr(node, "hidden") {
        return true;
    }
    if attr(node, "aria-hidden").is_some_and(|value| value.eq_ignore_ascii_case("true")) {
        return true;
    }
    let style = style_attr(node).replace(' ', "");
    style.contains("display:none")
        || style.contains("visibility:hidden")
        || style.contains("mso-hide:all")
}

fn is_skipped_tag(tag: &str) -> bool {
    matches!(
        tag,
        "script"
            | "style"
            | "head"
            | "title"
            | "meta"
            | "link"
            | "noscript"
            | "iframe"
            | "object"
            | "embed"
            | "svg"
            | "template"
            | "canvas"
    )
}

fn is_block_container(tag: &str) -> bool {
    matches!(
        tag,
        "html"
            | "body"
            | "p"
            | "div"
            | "section"
            | "article"
            | "header"
            | "footer"
            | "main"
            | "aside"
            | "center"
            | "table"
            | "thead"
            | "tbody"
            | "tfoot"
            | "tr"
            | "td"
            | "th"
            | "dl"
            | "dt"
            | "dd"
            | "figure"
            | "figcaption"
            | "address"
            | "form"
            | "fieldset"
            | "nav"
    )
}

fn style_with_tag(mut style: InlineStyle, tag: &str) -> InlineStyle {
    match tag {
        "b" | "strong" => style.bold = true,
        "i" | "em" | "cite" | "var" => style.italic = true,
        "code" | "tt" | "kbd" | "samp" => style.code = true,
        "s" | "strike" | "del" => style.strike = true,
        _ => {}
    }
    style
}

fn style_with_attr(mut style: InlineStyle, node: &Handle) -> InlineStyle {
    let style_attr = style_attr(node).replace(' ', "");
    if style_attr.contains("font-weight:bold")
        || style_attr.contains("font-weight:600")
        || style_attr.contains("font-weight:700")
        || style_attr.contains("font-weight:800")
        || style_attr.contains("font-weight:900")
    {
        style.bold = true;
    }
    if style_attr.contains("font-style:italic") {
        style.italic = true;
    }
    if style_attr.contains("text-decoration:line-through") {
        style.strike = true;
    }
    style
}

fn walk(node: &Handle, sink: &mut Sink, style: InlineStyle, ctx: &mut ParseCtx) {
    match &node.data {
        NodeData::Document => {
            for child in children(node) {
                walk(&child, sink, style, ctx);
            }
        }
        NodeData::Text { contents } => {
            let text = contents.borrow();
            sink.push_text(&text, style);
        }
        NodeData::Element { .. } => {
            let Some(tag) = tag_name(node) else {
                return;
            };
            if is_skipped_tag(&tag) || is_hidden(node) {
                return;
            }
            let style = style_with_attr(style_with_tag(style, &tag), node);
            match tag.as_str() {
                "br" => sink.push_break(),
                "hr" => sink.push_rule(),
                "img" => {}
                "a" => handle_anchor(node, sink, style),
                "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                    sink.flush();
                    let level = tag[1..].parse::<u8>().unwrap_or(1);
                    let content = collect_inlines(node, style, ctx);
                    if !content.is_empty() {
                        sink.blocks.push(Block::Heading { level, content });
                    }
                }
                "ul" | "ol" => {
                    sink.flush();
                    let ordered = tag == "ol";
                    let start = if ordered {
                        attr(node, "start")
                            .and_then(|value| value.trim().parse::<u64>().ok())
                            .unwrap_or(1)
                    } else {
                        1
                    };
                    ctx.push_list(ordered, start);
                    for child in children(node) {
                        walk(&child, sink, style, ctx);
                    }
                    sink.flush();
                    ctx.lists.pop();
                }
                "li" => {
                    sink.flush();
                    sink.pending_marker = Some(ctx.next_marker());
                    for child in children(node) {
                        walk(&child, sink, style, ctx);
                    }
                    sink.flush();
                }
                "blockquote" => {
                    sink.flush();
                    let mut inner = Sink::new();
                    for child in children(node) {
                        walk(&child, &mut inner, style, ctx);
                    }
                    let blocks = inner.finish();
                    if !blocks.is_empty() {
                        sink.blocks.push(Block::Quote(blocks));
                    }
                }
                "pre" => {
                    sink.flush();
                    let text = collect_text(node);
                    if !text.trim().is_empty() {
                        let mut code_style = style;
                        code_style.code = true;
                        sink.push_text(&text, code_style);
                        sink.flush();
                    }
                }
                _ if is_block_container(&tag) => {
                    sink.flush();
                    for child in children(node) {
                        walk(&child, sink, style, ctx);
                    }
                    sink.flush();
                }
                _ => {
                    for child in children(node) {
                        walk(&child, sink, style, ctx);
                    }
                }
            }
        }
        _ => {}
    }
}

fn handle_anchor(node: &Handle, sink: &mut Sink, style: InlineStyle) {
    let Some(href) = attr(node, "href") else {
        for child in children(node) {
            walk(&child, sink, style, &mut ParseCtx::default());
        }
        return;
    };
    let href = href.trim();
    if !is_safe_url(href) {
        let mut ctx = ParseCtx::default();
        for child in children(node) {
            walk(&child, sink, style, &mut ctx);
        }
        return;
    }
    let raw_label = collect_text(node);
    let mut label = raw_label.trim().to_string();
    if label.is_empty() {
        label = attr(node, "aria-label")
            .or_else(|| attr(node, "title"))
            .unwrap_or_default()
            .trim()
            .to_string();
    }
    if label.is_empty() {
        label = short_url(href);
    }
    let leading_space = raw_label.starts_with(' ');
    let trailing_space = raw_label.ends_with(' ');
    if leading_space {
        sink.push_text(" ", style);
    }
    let button = is_button_anchor(node);
    sink.push_link(&label, href, style, button);
    if trailing_space {
        sink.push_text(" ", style);
    }
}

fn collect_inlines(node: &Handle, style: InlineStyle, ctx: &mut ParseCtx) -> Vec<Inline> {
    let mut inner = Sink::new();
    for child in children(node) {
        walk(&child, &mut inner, style, ctx);
    }
    let blocks = inner.finish();
    let mut content = Vec::new();
    for block in blocks {
        let inlines = match block {
            Block::Paragraph(inlines)
            | Block::Heading { content: inlines, .. }
            | Block::ListItem { content: inlines, .. } => inlines,
            Block::Button { label, url } => vec![Inline::Link {
                text: label,
                url,
                style,
                button: false,
            }],
            Block::Quote(blocks) => blocks
                .into_iter()
                .flat_map(|block| match block {
                    Block::Paragraph(inlines) => inlines,
                    _ => Vec::new(),
                })
                .collect(),
            Block::Rule => Vec::new(),
        };
        if inlines.is_empty() {
            continue;
        }
        if !content.is_empty() {
            content.push(Inline::Break);
        }
        content.extend(inlines);
    }
    trim_inlines(content)
}

fn collect_text(node: &Handle) -> String {
    let mut out = String::new();
    collect_text_into(node, &mut out);
    out
}

fn collect_text_into(node: &Handle, out: &mut String) {
    for child in children(node) {
        match &child.data {
            NodeData::Text { contents } => {
                let text = contents.borrow();
                append_visible_text(&text, out);
            }
            NodeData::Element { .. } => {
                let Some(tag) = tag_name(&child) else {
                    continue;
                };
                if is_skipped_tag(&tag) || is_hidden(&child) {
                    continue;
                }
                if tag == "img" {
                    let alt = attr(&child, "alt")
                        .or_else(|| attr(&child, "aria-label"))
                        .or_else(|| attr(&child, "title"))
                        .unwrap_or_default();
                    if !alt.trim().is_empty() {
                        append_visible_text(&alt, out);
                    }
                    continue;
                }
                if tag == "br" {
                    append_space(out);
                    continue;
                }
                collect_text_into(&child, out);
            }
            _ => {}
        }
    }
}

fn append_visible_text(raw: &str, out: &mut String) {
    for ch in raw.chars() {
        if is_invisible(ch) {
            continue;
        }
        if ch.is_whitespace() {
            append_space(out);
        } else {
            out.push(ch);
        }
    }
}

fn append_space(out: &mut String) {
    if !out.is_empty() && !out.ends_with(' ') {
        out.push(' ');
    }
}

fn is_button_anchor(node: &Handle) -> bool {
    if attr(node, "role").is_some_and(|role| role.eq_ignore_ascii_case("button")) {
        return true;
    }
    let class = format!(
        "{} {}",
        attr(node, "class").unwrap_or_default(),
        attr(node, "id").unwrap_or_default()
    )
    .to_ascii_lowercase();
    if class
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .any(|token| matches!(token, "button" | "btn" | "cta"))
    {
        return true;
    }
    let style = style_attr(node).replace(' ', "");
    style.contains("background") && (style.contains("padding") || style.contains("border-radius"))
}

fn is_safe_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.starts_with("https://") || lower.starts_with("http://") || lower.starts_with("mailto:")
}

fn trim_inlines(inlines: Vec<Inline>) -> Vec<Inline> {
    let mut out: Vec<Inline> = Vec::with_capacity(inlines.len());
    for inline in inlines {
        match inline {
            Inline::Text { mut text, style } => {
                if out.is_empty() {
                    text = text.trim_start().to_string();
                }
                if text.is_empty() {
                    continue;
                }
                if let Some(Inline::Text {
                    text: previous,
                    style: previous_style,
                }) = out.last_mut()
                {
                    if *previous_style == style {
                        previous.push_str(&text);
                        continue;
                    }
                }
                out.push(Inline::Text { text, style });
            }
            Inline::Link {
                text,
                url,
                style,
                button,
            } => {
                let text = text.trim().to_string();
                if text.is_empty() {
                    continue;
                }
                out.push(Inline::Link {
                    text,
                    url,
                    style,
                    button,
                });
            }
            Inline::Break => {
                if let Some(Inline::Text { text, .. }) = out.last_mut() {
                    *text = text.trim_end().to_string();
                    if text.is_empty() {
                        out.pop();
                    }
                }
                if !out.is_empty() && !matches!(out.last(), Some(Inline::Break)) {
                    out.push(Inline::Break);
                }
            }
        }
    }
    while matches!(out.last(), Some(Inline::Break)) {
        out.pop();
    }
    if let Some(Inline::Text { text, .. }) = out.last_mut() {
        *text = text.trim_end().to_string();
        if text.is_empty() {
            out.pop();
        }
    }
    out
}

// ---- Plain-text parsing ---------------------------------------------------

fn parse_plain_text(text: &str) -> MessageView {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = normalized.lines().collect();
    let mut sink = Sink::new();
    let mut index = 0;
    while index < lines.len() {
        let line = lines[index];
        if line.trim_start().starts_with('>') {
            sink.flush();
            let mut quoted = Vec::new();
            while index < lines.len() && lines[index].trim_start().starts_with('>') {
                let stripped = lines[index].trim_start().trim_start_matches('>');
                quoted.push(stripped.strip_prefix(' ').unwrap_or(stripped));
                index += 1;
            }
            let inner = parse_plain_text(&quoted.join("\n"));
            if !inner.blocks.is_empty() {
                sink.blocks.push(Block::Quote(inner.blocks));
            }
            continue;
        }
        if line.trim().is_empty() {
            sink.flush();
            index += 1;
            continue;
        }
        push_plain_line(&mut sink, line, InlineStyle::default());
        sink.push_break();
        index += 1;
    }
    MessageView {
        blocks: sink.finish(),
    }
}

fn push_plain_line(sink: &mut Sink, line: &str, style: InlineStyle) {
    let mut rest = line;
    while let Some((offset, length, target)) = find_url(rest) {
        let mut before = &rest[..offset];
        let angle = before.ends_with('<');
        if angle {
            before = &before[..before.len() - 1];
        }
        if !before.is_empty() {
            sink.push_text(before, style);
        }
        let after = &rest[offset + length..];
        let after = if angle {
            after.strip_prefix('>').unwrap_or(after)
        } else {
            after
        };
        let label = short_url(&target);
        sink.push_link(&label, &target, style, false);
        rest = after;
    }
    if !rest.is_empty() {
        sink.push_text(rest, style);
    }
}

fn find_url(text: &str) -> Option<(usize, usize, String)> {
    let lower = text.to_ascii_lowercase();
    let candidates = [
        lower.find("https://").map(|index| (index, "https://")),
        lower.find("http://").map(|index| (index, "http://")),
        lower.find("www.").map(|index| (index, "www.")),
    ];
    let (offset, scheme) = candidates
        .into_iter()
        .flatten()
        .min_by_key(|(index, _)| *index)?;
    let mut end = text.len();
    for (position, ch) in text[offset..].char_indices() {
        if ch.is_whitespace() || matches!(ch, '<' | '>' | '"' | '\'' | '(' | ')' | '[' | ']') {
            end = offset + position;
            break;
        }
    }
    if end <= offset + scheme.len() {
        return None;
    }
    let mut url = &text[offset..end];
    while let Some(last) = url.chars().last() {
        if matches!(last, '.' | ',' | ';' | ':' | '!' | '?' | ')' | ']' | '}' | '>') {
            url = &url[..url.len() - last.len_utf8()];
        } else {
            break;
        }
    }
    if url.len() <= scheme.len() {
        return None;
    }
    let target = if scheme == "www." {
        format!("https://{url}")
    } else {
        url.to_string()
    };
    let mut length = offset + url.len() - offset;
    // Include the angle brackets in the consumed span only when they will be
    // handled by the caller; otherwise stop at the URL itself.
    if text[offset + length..].starts_with('>') && offset > 0 && text[..offset].ends_with('<') {
        length += 1;
    }
    Some((offset, length, target))
}

fn short_url(url: &str) -> String {
    let mut text = url.trim();
    if let Some(rest) = text.strip_prefix("https://") {
        text = rest;
    } else if let Some(rest) = text.strip_prefix("http://") {
        text = rest;
    } else if let Some(rest) = text.strip_prefix("mailto:") {
        text = rest;
    }
    let text = text.strip_prefix("www.").unwrap_or(text).trim_end_matches('/');
    if text.chars().count() <= 52 {
        return text.to_string();
    }
    let mut shortened: String = text.chars().take(51).collect();
    shortened.push('…');
    shortened
}

fn looks_like_url(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.starts_with("https://")
        || lower.starts_with("http://")
        || lower.starts_with("www.")
        || lower.starts_with("mailto:")
}

fn collapse_whitespace(text: &str) -> String {
    let mut out = String::new();
    for ch in text.chars() {
        if is_invisible(ch) {
            continue;
        }
        if ch.is_whitespace() {
            if !out.ends_with(' ') {
                out.push(' ');
            }
        } else {
            out.push(ch);
        }
    }
    out.trim().to_string()
}

fn is_invisible(ch: char) -> bool {
    if ch.is_whitespace() {
        return false;
    }
    matches!(
        ch,
        '\u{00ad}'
            | '\u{034f}'
            | '\u{061c}'
            | '\u{180e}'
            | '\u{200b}'
            | '\u{200c}'
            | '\u{200d}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{206f}'
            | '\u{feff}'
    ) || ch.is_control()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_of(inlines: &[Inline]) -> String {
        inlines
            .iter()
            .map(|inline| match inline {
                Inline::Text { text, .. } | Inline::Link { text, .. } => text.as_str(),
                Inline::Break => "\n",
            })
            .collect::<String>()
    }

    #[test]
    fn html_links_keep_anchor_text_and_hide_raw_urls() {
        let html = r#"
            <html><head><style>p { color: red; }</style></head>
            <body>
              <div style="display:none">Preheader&#8203;</div>
              <h1>Today's Headlines</h1>
              <p>Read the story:
                <a href="https://click.email.example.com/a/very/long/tracking/link?token=1234567890">
                  Continue reading &rarr;
                </a>
              </p>
              <p><a style="display:inline-block;background-color:#eee;padding:8px"
                    href="https://example.com/unsubscribe">Unsubscribe</a></p>
            </body></html>
        "#;
        let view = parse_html(html);
        assert!(view.has_content());
        let visible = view
            .blocks
            .iter()
            .filter_map(|block| match block {
                Block::Heading { content, .. }
                | Block::Paragraph(content)
                | Block::ListItem { content, .. } => Some(text_of(content)),
                Block::Button { label, .. } => Some(label.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(visible.contains("Today's Headlines"), "{visible}");
        assert!(visible.contains("Continue reading →"), "{visible}");
        assert!(visible.contains("Unsubscribe"), "{visible}");
        assert!(!visible.contains("very/long/tracking"), "{visible}");
        assert!(!visible.contains("Preheader"), "{visible}");
        let blocks = &view.blocks;
        assert!(blocks.iter().any(|block| matches!(block, Block::Heading { .. })));
        assert!(blocks.iter().any(|block| matches!(block, Block::Button { label, .. } if label == "Unsubscribe")));
        let paragraph = blocks
            .iter()
            .find_map(|block| match block {
                Block::Paragraph(inlines) if text_of(inlines).contains("Continue reading") => {
                    Some(inlines)
                }
                _ => None,
            })
            .unwrap();
        assert!(paragraph.iter().any(|inline| matches!(
            inline,
            Inline::Link { text, url, .. }
                if text == "Continue reading →" && url.contains("click.email.example.com")
        )));
    }

    #[test]
    fn html_uses_image_alt_as_link_label() {
        let html = r#"<a href="https://example.com/cta"><img alt="Open the app" src="x"></a>"#;
        let view = parse_html(html);
        assert_eq!(
            view.blocks,
            vec![Block::Paragraph(vec![Inline::Link {
                text: "Open the app".into(),
                url: "https://example.com/cta".into(),
                style: InlineStyle::default(),
                button: false,
            }])]
        );
    }

    #[test]
    fn plain_text_makes_urls_clickable_with_short_labels() {
        let view = parse_plain_text(
            "Read this <https://example.com/a/very/long/path/that/does/not/need/to/show/in/full>.\n\nThanks",
        );
        let visible = view
            .blocks
            .iter()
            .filter_map(|block| match block {
                Block::Paragraph(inlines) => Some(text_of(inlines)),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(visible.contains("example.com/a/very/long/path"), "{visible}");
        assert!(!visible.contains("to/show/in/full"), "{visible}");
        assert!(visible.contains('…'), "{visible}");
        assert!(visible.contains("Thanks"), "{visible}");
        let link = view
            .blocks
            .iter()
            .find_map(|block| match block {
                Block::Paragraph(inlines) => inlines.iter().find_map(|inline| match inline {
                    Inline::Link { text, url, .. } => Some((text, url)),
                    _ => None,
                }),
                _ => None,
            })
            .unwrap();
        assert!(link.0.starts_with("example.com/a/very/long/path"), "{:?}", link.0);
        assert!(link.0.ends_with('…'), "{:?}", link.0);
        assert!(link.1.ends_with("/full"), "{:?}", link.1);
    }

    #[test]
    fn prefers_html_over_text_with_raw_tracking_urls() {
        let body = MessageBody {
            text: Some(
                "View in browser\nhttps://click.email.example.com/very/long/tracking\n\nHello"
                    .into(),
            ),
            html: Some(
                r#"<p><a href="https://click.email.example.com/very/long/tracking">View in browser</a></p><p>Hello</p>"#.into(),
            ),
        };
        let view = body.reading_view();
        let visible = view
            .blocks
            .iter()
            .filter_map(|block| match block {
                Block::Paragraph(inlines) => Some(text_of(inlines)),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(visible.contains("View in browser"), "{visible}");
        assert!(!visible.contains("very/long/tracking"), "{visible}");
        assert!(visible.contains("Hello"), "{visible}");
    }

    #[test]
    fn html_quotes_and_lists_are_structured() {
        let view = parse_html(
            "<p>Introduction</p><ul><li>One</li><li>Two</li></ul><blockquote>Old message</blockquote>",
        );
        assert!(view.has_quotes());
        assert!(view
            .blocks
            .iter()
            .any(|block| matches!(block, Block::ListItem { marker, .. } if marker == "•")));
        assert!(view
            .blocks
            .iter()
            .any(|block| matches!(block, Block::Quote(_))));
    }

    #[test]
    fn plain_text_quotes_toggle_as_quote_blocks() {
        let view = parse_plain_text("New reply\n\n> quoted line\n> second line");
        assert!(view.has_quotes());
        assert!(matches!(view.blocks.iter().last(), Some(Block::Quote(_))));
    }

    #[test]
    fn parses_full_html_document_with_conditional_comments() {
        let html = r#"<!DOCTYPE html PUBLIC "-//W3C//DTD XHTML 1.0 Transitional//EN"
            "http://www.w3.org/TR/xhtml1/DTD/xhtml1-transitional.dtd">
            <html xmlns="http://www.w3.org/1999/xhtml">
            <head>
            <!--[if gte mso 9]><xml><o:PixelsPerInch>96</o:PixelsPerInch></xml><![endif]-->
            <title>Email Template</title>
            <style>body { display: block !important; }</style>
            </head>
            <body class="body" style="padding:0 !important; display:block !important;">
              <center><table><tr><td>
                <p><a href="https://click.redditmail.com/very/long/tracking/link">
                  <span>Take part in Reddit research</span></a></p>
                <p>Thanks for your time!</p>
              </td></tr></table></center>
            </body></html>"#;
        let view = parse_html(html);
        assert!(view.has_content());
        assert!(view.blocks.iter().any(|block| matches!(
            block,
            Block::Paragraph(inlines)
                if text_of(inlines).contains("Take part in Reddit research")
        )));
        assert!(view.blocks.iter().any(|block| matches!(
            block,
            Block::Paragraph(inlines) if text_of(inlines).contains("Thanks for your time!")
        )));
    }

    #[test]
    fn parses_table_fragment_without_html_or_body_wrapper() {
        let html = r#"<table style="width:100% !important;"><tbody><tr><td>
            <div style="padding:12px">To: you@example.com</div>
            <table><tr><td class="header">
              <a href="https://click.email.example.com/track">Today's Headlines</a>
            </td></tr></table>
            <table><tr><td class="text">
              <p class="headline"><a href="https://click.email.example.com/story">
                Democrats are taking control of Congress
              </a></p>
              <p class="copy">A short summary of the story.</p>
            </td></tr></table>
        </td></tr></tbody></table>"#;
        let view = parse_html(html);
        assert!(view.has_content());
        let visible = view
            .blocks
            .iter()
            .filter_map(|block| match block {
                Block::Paragraph(inlines) | Block::Heading { content: inlines, .. } => {
                    Some(text_of(inlines))
                }
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(visible.contains("Today's Headlines"), "{visible}");
        assert!(
            visible.contains("Democrats are taking control of Congress"),
            "{visible}"
        );
        assert!(visible.contains("A short summary of the story."), "{visible}");
        assert!(!visible.contains("click.email.example.com"), "{visible}");
    }
}
