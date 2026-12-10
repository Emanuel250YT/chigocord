//! Discord's message markdown: bold, italics, underline, strikethrough, spoilers, inline code and
//! code blocks, quotes, headings, links, mentions, custom emojis and timestamps.

use egui::{Color32, FontId, RichText, Ui};

use crate::discord::model::{Emoji, Id};
use crate::theme;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub spoiler: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Inline {
    Text(String, Style),
    Code(String),
    Mention(String),
    Link { label: String, url: String },
    Emoji { url: String, name: String },
    Newline,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    Paragraph(Vec<Inline>),
    Quote(Vec<Inline>),
    Heading(u8, Vec<Inline>),
    Code(String),
}

/// What `<@id>`, `<@&id>` and `<#id>` point at.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ref {
    User(Id),
    Role(Id),
    Channel(Id),
}

pub fn parse(content: &str, resolve: &dyn Fn(Ref) -> String) -> Vec<Block> {
    let mut blocks = Vec::new();
    for (i, part) in content.split("```").enumerate() {
        if i % 2 == 1 {
            blocks.push(Block::Code(strip_language(part)));
        } else {
            parse_text(part, resolve, &mut blocks);
        }
    }
    // An unclosed fence: the split above already treated the rest as code, which matches Discord.
    blocks
}

fn strip_language(code: &str) -> String {
    let code = code.strip_prefix('\n').unwrap_or(code);
    if let Some((first, rest)) = code.split_once('\n')
        && !first.is_empty() && first.len() <= 20 && first.chars().all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '#') {
            return rest.trim_end_matches('\n').to_owned();
        }
    code.trim_end_matches('\n').to_owned()
}

fn parse_text(text: &str, resolve: &dyn Fn(Ref) -> String, blocks: &mut Vec<Block>) {
    let mut paragraph: Vec<Inline> = Vec::new();
    let mut quote: Vec<Inline> = Vec::new();
    let flush = |list: &mut Vec<Inline>, blocks: &mut Vec<Block>, quoted: bool| {
        while list.last() == Some(&Inline::Newline) {
            list.pop();
        }
        if !list.is_empty() {
            let items = std::mem::take(list);
            blocks.push(if quoted { Block::Quote(items) } else { Block::Paragraph(items) });
        }
    };
    let lines: Vec<&str> = text.split('\n').collect();
    let last = lines.len().saturating_sub(1);
    for (i, line) in lines.iter().enumerate() {
        if let Some(rest) = line.strip_prefix("> ").or_else(|| (*line == ">").then_some("")) {
            flush(&mut paragraph, blocks, false);
            quote.extend(parse_inline(rest, resolve));
            quote.push(Inline::Newline);
            continue;
        }
        flush(&mut quote, blocks, true);
        let heading = ["### ", "## ", "# "].iter().position(|p| line.starts_with(p));
        if let Some(level) = heading {
            flush(&mut paragraph, blocks, false);
            let prefix = 4 - level;
            blocks.push(Block::Heading(3 - level as u8, parse_inline(&line[prefix..], resolve)));
            continue;
        }
        paragraph.extend(parse_inline(line, resolve));
        if i < last {
            paragraph.push(Inline::Newline);
        }
    }
    flush(&mut quote, blocks, true);
    flush(&mut paragraph, blocks, false);
}

fn parse_inline(line: &str, resolve: &dyn Fn(Ref) -> String) -> Vec<Inline> {
    let mut out = Vec::new();
    let mut style = Style::default();
    let mut buffer = String::new();
    let mut i = 0;

    macro_rules! flush {
        () => {
            if !buffer.is_empty() {
                out.push(Inline::Text(std::mem::take(&mut buffer), style));
            }
        };
    }

    while i < line.len() {
        let rest = &line[i..];
        let prev = if i == 0 { ' ' } else { line[..i].chars().next_back().unwrap_or(' ') };

        // Paired markers toggle a style when the closing marker exists further on.
        let mut toggled = false;
        for (marker, field) in [("**", 0), ("__", 1), ("~~", 2), ("||", 3)] {
            if rest.starts_with(marker) {
                let on = match field {
                    0 => style.bold,
                    1 => style.underline,
                    2 => style.strike,
                    _ => style.spoiler,
                };
                if on || rest[2..].contains(marker) {
                    flush!();
                    match field {
                        0 => style.bold = !on,
                        1 => style.underline = !on,
                        2 => style.strike = !on,
                        _ => style.spoiler = !on,
                    }
                    i += 2;
                    toggled = true;
                    break;
                }
            }
        }
        if toggled {
            continue;
        }

        let c = rest.chars().next().unwrap_or(' ');
        match c {
            '*' | '_' => {
                let opens = !style.italic
                    && !prev.is_alphanumeric()
                    && rest[1..].chars().next().is_some_and(|n| !n.is_whitespace() && n != c)
                    && rest[1..].contains(c);
                if opens || (style.italic && (c == '*' || !rest[1..].starts_with(|n: char| n.is_alphanumeric()))) {
                    flush!();
                    style.italic = !style.italic;
                    i += 1;
                    continue;
                }
            }
            '`' => {
                if let Some(end) = rest[1..].find('`') {
                    flush!();
                    out.push(Inline::Code(rest[1..1 + end].to_owned()));
                    i += end + 2;
                    continue;
                }
            }
            '<' => {
                if let Some(end) = rest.find('>')
                    && let Some(item) = parse_angle(&rest[1..end], resolve) {
                        flush!();
                        out.push(item);
                        i += end + 1;
                        continue;
                    }
            }
            'h' if !prev.is_alphanumeric() && (rest.starts_with("https://") || rest.starts_with("http://")) => {
                let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
                let mut url = &rest[..end];
                while url.ends_with(['.', ',', ')', '!', '?', ':', ';', '"', '\'']) {
                    url = &url[..url.len() - 1];
                }
                flush!();
                out.push(Inline::Link { label: url.to_owned(), url: url.to_owned() });
                i += url.len();
                continue;
            }
            '\\' if rest.len() > 1 && rest[1..].starts_with(['*', '_', '`', '~', '|', '<', '>', '\\']) => {
                let escaped = rest[1..].chars().next().unwrap_or(' ');
                buffer.push(escaped);
                i += 1 + escaped.len_utf8();
                continue;
            }
            _ => {}
        }
        buffer.push(c);
        i += c.len_utf8();
    }
    flush!();
    out
}

fn parse_angle(inner: &str, resolve: &dyn Fn(Ref) -> String) -> Option<Inline> {
    let id = |s: &str| s.parse::<u64>().ok().map(Id);
    if let Some(rest) = inner.strip_prefix("@&") {
        return Some(Inline::Mention(resolve(Ref::Role(id(rest)?))));
    }
    if let Some(rest) = inner.strip_prefix("@!").or_else(|| inner.strip_prefix('@')) {
        return Some(Inline::Mention(resolve(Ref::User(id(rest)?))));
    }
    if let Some(rest) = inner.strip_prefix('#') {
        return Some(Inline::Mention(resolve(Ref::Channel(id(rest)?))));
    }
    if let Some(rest) = inner.strip_prefix("a:").or_else(|| inner.strip_prefix(':')) {
        let (name, emoji_id) = rest.rsplit_once(':')?;
        let emoji_id = id(emoji_id)?;
        let emoji = Emoji { id: Some(emoji_id), name: Some(name.to_owned()), animated: inner.starts_with("a:") };
        let url = crate::media::emoji(&emoji)?;
        return Some(Inline::Emoji { url, name: format!(":{name}:") });
    }
    if let Some(rest) = inner.strip_prefix("t:") {
        let (seconds, style) = rest.split_once(':').unwrap_or((rest, "f"));
        let seconds: i64 = seconds.parse().ok()?;
        return Some(Inline::Mention(format_timestamp(seconds, style)));
    }
    if inner.starts_with("https://") || inner.starts_with("http://") {
        return Some(Inline::Link { label: inner.to_owned(), url: inner.to_owned() });
    }
    None
}

fn format_timestamp(seconds: i64, style: &str) -> String {
    use chrono::{Local, TimeZone};
    let Some(time) = Local.timestamp_opt(seconds, 0).single() else { return seconds.to_string() };
    match style {
        "t" => time.format("%H:%M").to_string(),
        "T" => time.format("%H:%M:%S").to_string(),
        "d" => time.format("%d/%m/%Y").to_string(),
        "D" => time.format("%-d %B %Y").to_string(),
        "R" => relative(seconds - Local::now().timestamp()),
        "F" => time.format("%A, %-d %B %Y %H:%M").to_string(),
        _ => time.format("%-d %B %Y %H:%M").to_string(),
    }
}

fn relative(delta: i64) -> String {
    let (n, unit) = match delta.abs() {
        s if s < 60 => (s, "second"),
        s if s < 3600 => (s / 60, "minute"),
        s if s < 86_400 => (s / 3600, "hour"),
        s if s < 2_592_000 => (s / 86_400, "day"),
        s if s < 31_536_000 => (s / 2_592_000, "month"),
        s => (s / 31_536_000, "year"),
    };
    let plural = if n == 1 { "" } else { "s" };
    if delta >= 0 { format!("in {n} {unit}{plural}") } else { format!("{n} {unit}{plural} ago") }
}

/// A message made only of up to 27 emojis is drawn large, as Discord does.
pub fn is_emoji_only(blocks: &[Block]) -> bool {
    let [Block::Paragraph(items)] = blocks else { return false };
    let mut count = 0;
    for item in items {
        match item {
            Inline::Emoji { .. } => count += 1,
            Inline::Text(text, _) if text.trim().is_empty() => {}
            _ => return false,
        }
    }
    count > 0 && count <= 27
}

// ---- Drawing ---------------------------------------------------------------------------------

/// Draws the blocks; returns the link that was right-clicked, if any (for the message's menu).
pub fn show(ui: &mut Ui, blocks: &[Block], base_color: Color32) -> Option<String> {
    let jumbo = is_emoji_only(blocks);
    let mut link = None;
    for block in blocks {
        match block {
            Block::Paragraph(items) => link = link.or(inline(ui, items, base_color, 15.0, jumbo)),
            Block::Heading(level, items) => {
                let size = match level {
                    1 => 24.0,
                    2 => 20.0,
                    _ => 17.0,
                };
                ui.add_space(4.0);
                link = link.or(inline(ui, items, theme::BRIGHT, size, false));
            }
            Block::Quote(items) => {
                let response = egui::Frame::new().inner_margin(egui::Margin { left: 12, right: 0, top: 0, bottom: 0 }).show(ui, |ui| {
                    inline(ui, items, base_color, 15.0, false)
                });
                link = link.or(response.inner);
                let rect = response.response.rect;
                ui.painter().rect_filled(
                    egui::Rect::from_min_size(rect.min, egui::vec2(4.0, rect.height())),
                    2.0,
                    theme::FAINT,
                );
            }
            Block::Code(code) => {
                egui::Frame::new()
                    .fill(theme::CODE)
                    .stroke(egui::Stroke::new(1.0, theme::RAIL))
                    .corner_radius(4.0)
                    .inner_margin(8.0)
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(RichText::new(code).monospace().color(theme::TEXT));
                    });
            }
        }
    }
    link
}

fn inline(ui: &mut Ui, items: &[Inline], base_color: Color32, size: f32, jumbo: bool) -> Option<String> {
    let mut right_clicked = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(0.0, 2.0);
        for item in items {
            match item {
                Inline::Text(text, style) => {
                    let mut rich = if style.bold || size > 16.0 {
                        RichText::new(text).font(theme::bold(size))
                    } else {
                        RichText::new(text).size(size)
                    };
                    rich = rich.color(if style.bold { theme::BRIGHT } else { base_color });
                    if style.italic {
                        rich = rich.italics();
                    }
                    if style.underline {
                        rich = rich.underline();
                    }
                    if style.strike {
                        rich = rich.strikethrough();
                    }
                    if style.spoiler {
                        rich = rich.background_color(theme::RAIL).color(theme::RAIL);
                        ui.label(rich).on_hover_text(text);
                    } else {
                        ui.label(rich);
                    }
                }
                Inline::Code(code) => {
                    ui.label(RichText::new(code).font(FontId::monospace(size - 1.0)).background_color(theme::CODE).color(theme::TEXT));
                }
                Inline::Mention(label) => {
                    ui.label(RichText::new(label).size(size).color(theme::MENTION_TEXT).background_color(theme::MENTION_BG));
                }
                Inline::Link { label, url } => {
                    if ui.hyperlink_to(RichText::new(label).size(size).color(theme::LINK), url).secondary_clicked() {
                        right_clicked = Some(url.clone());
                    }
                }
                Inline::Emoji { url, name } => {
                    let side = if jumbo { 48.0 } else { 22.0 };
                    let image = egui::Image::from_uri(url.clone());
                    crate::ui::sized_picture(ui, image, egui::vec2(side, side), egui::Sense::hover()).on_hover_text(name);
                }
                Inline::Newline => ui.end_row(),
            }
        }
    });
    right_clicked
}

#[cfg(test)]
mod tests {
    use crate::discord::model::Id;
    use crate::markup::*;

    fn resolve(r: Ref) -> String {
        match r {
            Ref::User(Id(1)) => "@ana".into(),
            Ref::Role(_) => "@mods".into(),
            Ref::Channel(_) => "#general".into(),
            Ref::User(_) => "@unknown".into(),
        }
    }

    fn texts(blocks: &[Block]) -> Vec<Inline> {
        match blocks {
            [Block::Paragraph(items)] => items.clone(),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn bold_italic_and_code() {
        let items = texts(&parse("hi **there** *you* `x`", &resolve));
        assert_eq!(items[0], Inline::Text("hi ".into(), Style::default()));
        assert_eq!(items[1], Inline::Text("there".into(), Style { bold: true, ..Default::default() }));
        assert_eq!(items[3], Inline::Text("you".into(), Style { italic: true, ..Default::default() }));
        assert_eq!(items[5], Inline::Code("x".into()));
    }

    #[test]
    fn snake_case_is_not_italic() {
        let items = texts(&parse("my_var_name", &resolve));
        assert_eq!(items, vec![Inline::Text("my_var_name".into(), Style::default())]);
    }

    #[test]
    fn mentions_emojis_and_links() {
        let items = texts(&parse("<@!1> <#5> <:wave:42> see https://x.dev/a.", &resolve));
        assert_eq!(items[0], Inline::Mention("@ana".into()));
        assert_eq!(items[2], Inline::Mention("#general".into()));
        assert!(matches!(&items[4], Inline::Emoji { name, .. } if name == ":wave:"));
        assert_eq!(items[6], Inline::Link { label: "https://x.dev/a".into(), url: "https://x.dev/a".into() });
    }

    #[test]
    fn code_blocks_quotes_and_headings() {
        let blocks = parse("# Title\n> quoted\nplain\n```rust\nfn main() {}\n```", &resolve);
        assert!(matches!(&blocks[0], Block::Heading(1, _)));
        assert!(matches!(&blocks[1], Block::Quote(_)));
        assert!(matches!(&blocks[2], Block::Paragraph(_)));
        assert_eq!(blocks[3], Block::Code("fn main() {}".into()));
    }

    #[test]
    fn emoji_only_messages_are_jumbo() {
        assert!(is_emoji_only(&parse("<:a:1> <:b:2>", &resolve)));
        assert!(!is_emoji_only(&parse("hi <:a:1>", &resolve)));
    }

    #[test]
    fn unmatched_markers_stay_literal() {
        let items = texts(&parse("2 * 3 = 6 and **open", &resolve));
        assert_eq!(items, vec![Inline::Text("2 * 3 = 6 and **open".into(), Style::default())]);
    }
}
