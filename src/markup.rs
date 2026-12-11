//! Discord's message markdown: bold, italics, underline, strikethrough, spoilers, inline code and
//! code blocks (with syntax colors), quotes (`>` and `>>>`), headings, subtext (`-#`), lists,
//! links (bare, `<…>` and `[label](url)`), mentions, custom emojis and timestamps.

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
    /// `-# small print`: small, muted text.
    Subtext(Vec<Inline>),
    /// A list item: its marker (`•` or `3.`), how deep it is nested (0 = top) and its text.
    Item { marker: String, depth: u8, items: Vec<Inline> },
    Code { language: Option<String>, code: String },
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
            let (language, code) = split_language(part);
            blocks.push(Block::Code { language, code });
        } else {
            parse_text(part, resolve, &mut blocks);
        }
    }
    // An unclosed fence: the split above already treated the rest as code, which matches Discord.
    blocks
}

/// A fence's language (` ```rust `) and its code.
fn split_language(code: &str) -> (Option<String>, String) {
    let code = code.strip_prefix('\n').unwrap_or(code);
    if let Some((first, rest)) = code.split_once('\n')
        && !first.is_empty() && first.len() <= 20 && first.chars().all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '#') {
            return (Some(first.to_ascii_lowercase()), rest.trim_end_matches('\n').to_owned());
        }
    (None, code.trim_end_matches('\n').to_owned())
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
    // `>>> `: this line and every one after it are quoted.
    let mut quote_rest = false;
    for (i, line) in lines.iter().enumerate() {
        let quoted = if quote_rest {
            Some(*line)
        } else if let Some(rest) = line.strip_prefix(">>> ") {
            quote_rest = true;
            Some(rest)
        } else {
            line.strip_prefix("> ").or_else(|| (*line == ">").then_some(""))
        };
        if let Some(rest) = quoted {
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
        if let Some(rest) = line.strip_prefix("-# ") {
            flush(&mut paragraph, blocks, false);
            blocks.push(Block::Subtext(parse_inline(rest, resolve)));
            continue;
        }
        if let Some((marker, depth, rest)) = list_item(line) {
            flush(&mut paragraph, blocks, false);
            blocks.push(Block::Item { marker, depth, items: parse_inline(rest, resolve) });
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

/// `- item`, `* item` or `3. item`, indented by two spaces a level: its marker, depth and text.
fn list_item(line: &str) -> Option<(String, u8, &str)> {
    let indent = line.len() - line.trim_start_matches(' ').len();
    let rest = &line[indent..];
    let depth = (indent / 2).min(4) as u8;
    if let Some(text) = rest.strip_prefix("- ").or_else(|| rest.strip_prefix("* ")) {
        return Some(((if depth == 0 { "•" } else { "◦" }).to_owned(), depth, text));
    }
    let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    if (1..=9).contains(&digits)
        && let Some(text) = rest[digits..].strip_prefix(". ")
    {
        return Some((format!("{}.", &rest[..digits]), depth, text));
    }
    None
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
                    out.push(covered(Inline::Code(rest[1..1 + end].to_owned()), style));
                    i += end + 2;
                    continue;
                }
            }
            '<' => {
                if let Some(end) = rest.find('>')
                    && let Some(item) = parse_angle(&rest[1..end], resolve) {
                        flush!();
                        out.push(covered(item, style));
                        i += end + 1;
                        continue;
                    }
            }
            '[' => {
                if let Some((label, url, used)) = masked_link(rest) {
                    flush!();
                    out.push(covered(Inline::Link { label: label.to_owned(), url: url.to_owned() }, style));
                    i += used;
                    continue;
                }
            }
            'h' if !prev.is_alphanumeric() && (rest.starts_with("https://") || rest.starts_with("http://")) => {
                let mut end = rest.find(char::is_whitespace).unwrap_or(rest.len());
                // `||https://…||`: the closing marker ends the address.
                if style.spoiler
                    && let Some(close) = rest[..end].find("||")
                {
                    end = close;
                }
                let mut url = &rest[..end];
                while url.ends_with(['.', ',', ')', '!', '?', ':', ';', '"', '\'']) {
                    url = &url[..url.len() - 1];
                }
                flush!();
                out.push(covered(Inline::Link { label: url.to_owned(), url: url.to_owned() }, style));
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

/// Inside a spoiler, code, mentions, links and emoji are covered like its text: they become text
/// in the spoiler's style, hidden until clicked (a link stops being one).
fn covered(item: Inline, style: Style) -> Inline {
    if !style.spoiler {
        return item;
    }
    let text = match item {
        Inline::Code(code) => code,
        Inline::Mention(label) => label,
        Inline::Link { label, .. } => label,
        Inline::Emoji { name, .. } => name,
        other => return other,
    };
    Inline::Text(text, style)
}

/// `[label](https://…)` at the start of `rest`: its label, address and length.
fn masked_link(rest: &str) -> Option<(&str, &str, usize)> {
    let close = rest.find("](")?;
    let label = &rest[1..close];
    if label.is_empty() || label.contains(['[', '\n']) {
        return None;
    }
    let after = &rest[close + 2..];
    let end = after.find(')')?;
    let url = after[..end].trim().trim_start_matches('<').trim_end_matches('>');
    let web = url.starts_with("https://") || url.starts_with("http://");
    // As in Discord, a label that reads as an address stays text: `[discord.com](https://evil.example)`
    // would otherwise show one site and open another.
    (web && !url.contains(char::is_whitespace) && !looks_like_address(label)).then_some((label, url, close + 2 + end + 1))
}

/// Whether a link's label could pass for an address (`x.com`, `https://…`, `www.…`), also when
/// written with hidden characters or other scripts' dots (`discord．com`). A first line of defense:
/// masked links still ask before they open (`ui::leaving`).
fn looks_like_address(label: &str) -> bool {
    let label: String = crate::downloads::without_hidden(label)
        .chars()
        .map(|c| if matches!(c, '\u{FF0E}' | '\u{3002}' | '\u{FF61}' | '\u{FE52}' | '\u{2024}') { '.' } else { c })
        .collect::<String>()
        .to_lowercase();
    label.contains("://")
        || label.contains("www.")
        || label.split(|c: char| !(c.is_alphanumeric() || c == '.' || c == '-')).any(|word| {
            let pieces: Vec<&str> = word.split('.').filter(|piece| !piece.is_empty()).collect();
            pieces.len() >= 2
                && pieces.last().is_some_and(|tld| tld.starts_with("xn--") || (tld.chars().count() >= 2 && tld.chars().all(char::is_alphabetic)))
        })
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
        "D" => crate::i18n::date(&time),
        "R" => relative(seconds - Local::now().timestamp()),
        "F" => format!("{}, {} {}", crate::i18n::weekday(&time), crate::i18n::date(&time), time.format("%H:%M")),
        _ => format!("{} {}", crate::i18n::date(&time), time.format("%H:%M")),
    }
}

fn relative(delta: i64) -> String {
    let (n, unit) = match delta.abs() {
        s if s < 60 => (s, 0),
        s if s < 3600 => (s / 60, 1),
        s if s < 86_400 => (s / 3600, 2),
        s if s < 2_592_000 => (s / 86_400, 3),
        s if s < 31_536_000 => (s / 2_592_000, 4),
        s => (s / 31_536_000, 5),
    };
    // Whole phrases, since languages put the words and the number in their own order.
    let [one_later, later, one_ago, ago] = match unit {
        0 => [t!("in 1 second"), t!("in {n} seconds"), t!("1 second ago"), t!("{n} seconds ago")],
        1 => [t!("in 1 minute"), t!("in {n} minutes"), t!("1 minute ago"), t!("{n} minutes ago")],
        2 => [t!("in 1 hour"), t!("in {n} hours"), t!("1 hour ago"), t!("{n} hours ago")],
        3 => [t!("in 1 day"), t!("in {n} days"), t!("1 day ago"), t!("{n} days ago")],
        4 => [t!("in 1 month"), t!("in {n} months"), t!("1 month ago"), t!("{n} months ago")],
        _ => [t!("in 1 year"), t!("in {n} years"), t!("1 year ago"), t!("{n} years ago")],
    };
    let template = match (delta >= 0, n == 1) {
        (true, true) => one_later,
        (true, false) => later,
        (false, true) => one_ago,
        (false, false) => ago,
    };
    crate::i18n::fill(template, &[("n", &n)])
}

/// A message made only of up to 27 emojis is drawn large, as Discord does.
/// The text alone, on one line: mentions and links as they read, emoji by name, code as typed,
/// and spoilers still covered.
pub fn plain(blocks: &[Block]) -> String {
    let mut text = String::new();
    for block in blocks {
        let inlines: &[Inline] = match block {
            Block::Paragraph(items) | Block::Quote(items) | Block::Heading(_, items) | Block::Subtext(items) | Block::Item { items, .. } => items,
            Block::Code { code, .. } => {
                if !text.is_empty() {
                    text.push(' ');
                }
                text.push_str(&code.split_whitespace().collect::<Vec<_>>().join(" "));
                continue;
            }
        };
        if !text.is_empty() {
            text.push(' ');
        }
        for inline in inlines {
            match inline {
                Inline::Text(_, style) if style.spoiler => {
                    if !text.ends_with(SPOILER) {
                        text.push_str(SPOILER);
                    }
                }
                Inline::Text(part, _) | Inline::Code(part) | Inline::Mention(part) => text.push_str(part),
                Inline::Link { label, .. } => text.push_str(label),
                Inline::Emoji { name, .. } => {
                    text.push(':');
                    text.push_str(name.trim_matches(':'));
                    text.push(':');
                }
                Inline::Newline => text.push(' '),
            }
        }
    }
    text.trim().to_owned()
}

/// What a spoiler reads as in plain text.
const SPOILER: &str = "▒▒▒";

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
            Block::Subtext(items) => link = link.or(inline(ui, items, theme::MUTED, 12.5, false)),
            Block::Item { marker, depth, items } => {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.add_space(4.0 + f32::from(*depth) * 20.0);
                    let (rect, _) = ui.allocate_exact_size(egui::vec2(16.0, 20.0), egui::Sense::hover());
                    ui.painter().text(rect.right_center(), egui::Align2::RIGHT_CENTER, marker, FontId::proportional(15.0), theme::MUTED);
                    let clicked = ui.vertical(|ui| inline(ui, items, base_color, 15.0, false)).inner;
                    link = link.take().or(clicked);
                });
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
            Block::Code { language, code } => {
                egui::Frame::new()
                    .fill(theme::CODE)
                    .stroke(egui::Stroke::new(1.0, theme::RAIL))
                    .corner_radius(theme::radius::SMALL)
                    .inner_margin(egui::Margin::symmetric(12, 10))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(crate::highlight::job(code, language.as_deref()));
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
                        // Hidden until clicked, as in Discord; it stays shown after that.
                        let id = ui.next_auto_id();
                        let shown = ui.data(|d| d.get_temp::<bool>(id).unwrap_or(false));
                        let rich = if shown { rich.background_color(theme::HOVER) } else { rich.background_color(theme::RAIL).color(theme::RAIL) };
                        let response = ui.add(egui::Label::new(rich).sense(egui::Sense::click()));
                        if !shown && response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                            ui.data_mut(|d| d.insert_temp(id, true));
                        }
                    } else {
                        ui.label(rich);
                    }
                }
                Inline::Code(code) => {
                    ui.label(RichText::new(code).font(FontId::monospace(size - 1.5)).background_color(theme::CODE).color(theme::TEXT));
                }
                Inline::Mention(label) => {
                    ui.label(RichText::new(label).size(size).color(theme::MENTION_TEXT).background_color(theme::MENTION_BG));
                }
                Inline::Link { label, url } => {
                    // A plain address opens straight away; a masked one names its real site on
                    // hover and asks before it opens, whatever its label says.
                    let link = if label == url {
                        ui.hyperlink_to(RichText::new(label).size(size).color(theme::LINK), url)
                    } else {
                        let link = ui.link(RichText::new(label).size(size).color(theme::LINK)).on_hover_text(url);
                        if link.clicked() {
                            crate::ui::leaving::ask(ui.ctx(), url);
                        }
                        link
                    };
                    if link.secondary_clicked() {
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
    fn spoilers_cover_code_mentions_and_links() {
        let items = texts(&parse("||`key` <@1> https://x.dev/secret [docs](https://x.dev)||", &resolve));
        assert!(items.iter().all(|item| matches!(item, Inline::Text(_, style) if style.spoiler)), "{items:?}");
        assert_eq!(plain(&parse("hi ||secret <@1> https://x.dev/a|| bye", &resolve)), "hi ▒▒▒ bye");
        assert_eq!(plain(&parse("||a **b** c||", &resolve)), "▒▒▒");
    }

    #[test]
    fn plain_text_reads_as_written() {
        let text = plain(&parse("**Hi** <@1>, see <#5> <:wave:42>\n> quoted\n```rust\nfn  main() {}\n```", &resolve));
        assert_eq!(text, "Hi @ana, see #general :wave: quoted fn main() {}");
        assert_eq!(plain(&parse("[the docs](https://x.dev)", &resolve)), "the docs");
        assert_eq!(plain(&[]), "");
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
        assert_eq!(blocks[3], Block::Code { language: Some("rust".into()), code: "fn main() {}".into() });
    }

    #[test]
    fn lists_subtext_and_long_quotes() {
        let blocks = parse("- one\n  - nested\n3. three\n-# small\n>>> all\nof this", &resolve);
        assert!(matches!(&blocks[0], Block::Item { marker, depth: 0, .. } if marker == "•"));
        assert!(matches!(&blocks[1], Block::Item { depth: 1, .. }));
        assert!(matches!(&blocks[2], Block::Item { marker, .. } if marker == "3."));
        assert!(matches!(&blocks[3], Block::Subtext(_)));
        assert!(matches!(&blocks[4], Block::Quote(items) if items.len() == 3));
        assert_eq!(blocks.len(), 5);
    }

    #[test]
    fn masked_links() {
        let items = texts(&parse("see [the docs](https://x.dev/d) now", &resolve));
        assert_eq!(items[1], Inline::Link { label: "the docs".into(), url: "https://x.dev/d".into() });
        // Not a web address: left as text.
        let items = texts(&parse("[x](javascript:alert(1))", &resolve));
        assert!(matches!(&items[0], Inline::Text(text, _) if text.starts_with("[x]")));
        // A label that passes for an address: never a masked link, so every link shown reads as
        // the address it opens.
        for spoof in ["[discord.com](https://x.dev)", "[https://a.dev](https://x.dev)", "[go to www.a](https://x.dev)", "[see steam.com/gift](https://x.dev)"] {
            let items = texts(&parse(spoof, &resolve));
            assert!(!items.iter().any(|item| matches!(item, Inline::Link { label, url } if label != url)), "{spoof}: {items:?}");
        }
        // Other scripts' dots and hidden characters do not get past.
        for spoof in ["[discord\u{FF0E}com](https://x.dev)", "[disc\u{200B}ord.com](https://x.dev)", "[steam。com](https://x.dev)", "[пример.рф](https://x.dev)"] {
            let items = texts(&parse(spoof, &resolve));
            assert!(!items.iter().any(|item| matches!(item, Inline::Link { label, url } if label != url)), "{spoof}: {items:?}");
        }
        // Words with dots that are not addresses still work.
        let items = texts(&parse("[v1.2 notes](https://x.dev)", &resolve));
        assert_eq!(items[0], Inline::Link { label: "v1.2 notes".into(), url: "https://x.dev".into() });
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
