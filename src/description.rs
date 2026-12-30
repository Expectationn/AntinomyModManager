//! A mod's description as a list of text and picture blocks the window can draw.

use scraper::{ElementRef, Node};

use crate::category::{attr, full_url};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Text,
    Heading,
    Code,
    Picture,
    /// The title of a quote or spoiler.
    Label,
    Line,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Frame {
    #[default]
    None,
    Quote,
    Spoiler,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Block {
    pub kind: Kind,
    pub frame: Frame,
    /// Text without formatting, or a picture's address.
    pub text: String,
    /// The same text with bold, links and so on, as the markdown Slint's `StyledText` reads.
    pub styled: String,
}

#[derive(Clone, Default, PartialEq)]
struct Style {
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
    code: bool,
    color: Option<String>,
    link: Option<String>,
}

#[derive(Default)]
struct Writer {
    blocks: Vec<Block>,
    /// The paragraph being read, in pieces of one style.
    runs: Vec<(Style, String)>,
    frame: Frame,
    heading: bool,
    /// The number of the next item in each open list. `None` for bullets.
    lists: Vec<Option<u32>>,
}

/// Whether an address is a real picture, not a placeholder, avatar or emoticon.
pub fn is_picture(address: &str) -> bool {
    let a = address.trim().to_lowercase();
    let ignored = ["spacer.png", "default_photo", "emoticons/", "/emoji/", "twemoji", "ips_clear.png"];
    !a.is_empty() && !a.starts_with("data:") && !ignored.iter().any(|i| a.contains(i))
}

pub fn blocks(root: ElementRef) -> Vec<Block> {
    let mut w = Writer::default();
    w.children(root, &Style::default());
    w.end_paragraph();
    // Rules and labels with nothing around them
    while w.blocks.last().is_some_and(|b| b.kind == Kind::Line) {
        w.blocks.pop();
    }
    w.blocks
}

/// The addresses of the pictures in a description, without repeats.
pub fn pictures(blocks: &[Block]) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for b in blocks.iter().filter(|b| b.kind == Kind::Picture) {
        if !found.contains(&b.text) {
            found.push(b.text.clone());
        }
    }
    found
}

fn has_class(el: ElementRef, name: &str) -> bool {
    el.value().classes().any(|c| c.eq_ignore_ascii_case(name))
}

fn inner_text(el: ElementRef) -> String {
    el.text().flat_map(str::split_whitespace).collect::<Vec<_>>().join(" ")
}

fn below<'a>(el: ElementRef<'a>, class: &str) -> Option<ElementRef<'a>> {
    el.descendants().filter_map(ElementRef::wrap).find(|e| has_class(*e, class))
}

impl Writer {
    fn children(&mut self, el: ElementRef, style: &Style) {
        for child in el.children() {
            match child.value() {
                Node::Text(t) => self.write(t, style),
                Node::Element(_) => self.element(ElementRef::wrap(child).expect("it is an element"), style),
                _ => {}
            }
        }
    }

    fn write(&mut self, text: &str, style: &Style) {
        let mut out = String::new();
        let mut spaced = self.runs.last().is_none_or(|(_, t)| t.ends_with([' ', '\n', '\u{a0}']));
        for c in text.chars() {
            if c.is_whitespace() && c != '\u{a0}' {
                if !spaced {
                    out.push(' ');
                }
                spaced = true;
            } else {
                out.push(c);
                spaced = false;
            }
        }
        self.push(out, style);
    }

    fn push(&mut self, text: String, style: &Style) {
        match self.runs.last_mut() {
            _ if text.is_empty() => {}
            Some((last, t)) if last == style => t.push_str(&text),
            _ => self.runs.push((style.clone(), text)),
        }
    }

    fn add(&mut self, kind: Kind, text: String, styled: String) {
        self.blocks.push(Block { kind, frame: self.frame, text, styled });
    }

    fn end_paragraph(&mut self) {
        let runs = std::mem::take(&mut self.runs);
        let plain: String = runs.iter().map(|(_, t)| t.as_str()).collect();
        // One style per line, because a style can't span lines in every reader
        let mut lines: Vec<Vec<(&Style, &str)>> = vec![Vec::new()];
        for (style, text) in &runs {
            for (i, part) in text.split('\n').enumerate() {
                if i > 0 {
                    lines.push(Vec::new());
                }
                lines.last_mut().expect("never empty").push((style, part));
            }
        }
        let plain = plain.lines().map(|l| l.trim_matches(' ')).collect::<Vec<_>>().join("\n");
        let blank = |c: char| c.is_whitespace();
        let text = plain.trim_matches('\n').trim_end_matches(blank).to_owned();
        if text.trim_matches(blank).is_empty() {
            return;
        }
        let styled: Vec<String> = lines.iter().map(|l| l.iter().map(|(s, t)| markdown(s, t)).collect::<String>()).collect();
        // An empty line would end the paragraph, so it gets something invisible
        let first = styled.iter().position(|l| !l.trim().is_empty()).unwrap_or(0);
        let last = styled.iter().rposition(|l| !l.trim().is_empty()).unwrap_or(0);
        let styled: Vec<&str> = styled[first..=last].iter().map(|l| if l.trim().is_empty() { "\u{200b}" } else { l.trim_matches(' ') }).collect();
        let kind = if self.heading { Kind::Heading } else { Kind::Text };
        self.add(kind, text, styled.join("\n"));
    }

    fn framed(&mut self, frame: Frame, label: String, body: ElementRef, skip: Option<ElementRef>, style: &Style) {
        self.end_paragraph();
        let before = std::mem::replace(&mut self.frame, frame);
        if !label.is_empty() {
            self.add(Kind::Label, label.clone(), escape(&label));
        }
        for child in body.children() {
            if skip.is_some_and(|s| s.id() == child.id()) {
                continue;
            }
            match child.value() {
                Node::Text(t) => self.write(t, style),
                Node::Element(_) => self.element(ElementRef::wrap(child).expect("it is an element"), style),
                _ => {}
            }
        }
        self.end_paragraph();
        self.frame = before;
    }

    fn element(&mut self, el: ElementRef, outer: &Style) {
        let name = el.value().name();
        if el.value().attr("data-ipsspoiler").is_some() || name == "div" && has_class(el, "ipsSpoiler") {
            let header = below(el, "ipsSpoiler_header").or_else(|| below(el, "ipsStyle_spoilerFancy"));
            let label = header.map_or_else(|| "Spoiler".to_owned(), inner_text);
            let body = below(el, "ipsSpoiler_contents").unwrap_or(el);
            return self.framed(Frame::Spoiler, format!("▸ {label}"), body, header, outer);
        }
        let mut style = outer.clone();
        read_css(attr(el, "style"), &mut style);
        match name {
            "script" | "style" | "iframe" | "noscript" => {}
            "br" => {
                self.push("\n".into(), &Style::default());
            }
            "img" => self.picture(el, outer),
            "hr" => {
                self.end_paragraph();
                self.add(Kind::Line, String::new(), String::new());
            }
            "pre" => {
                self.end_paragraph();
                let text: String = el.text().collect();
                let text = text.trim_matches('\n').trim_end().to_owned();
                if !text.is_empty() {
                    self.add(Kind::Code, text, String::new());
                }
            }
            "blockquote" => {
                let cite = below(el, "ipsQuote_citation");
                let label = cite.map(inner_text).filter(|c| !c.is_empty()).map_or_else(String::new, |c| format!("❝ {c}"));
                self.framed(Frame::Quote, label, below(el, "ipsQuote_contents").unwrap_or(el), cite, &style);
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                self.end_paragraph();
                self.heading = true;
                self.children(el, &style);
                self.end_paragraph();
                self.heading = false;
            }
            "ul" | "ol" => {
                self.end_paragraph();
                self.lists.push((name == "ol").then_some(1));
                self.children(el, &style);
                self.lists.pop();
                self.end_paragraph();
            }
            "li" => {
                self.end_paragraph();
                let depth = self.lists.len().saturating_sub(1);
                let mark = match self.lists.last_mut() {
                    Some(Some(n)) => {
                        *n += 1;
                        format!("{}.", *n - 1)
                    }
                    _ => if depth % 2 == 0 { "•" } else { "◦" }.to_owned(),
                };
                self.push(format!("{}{mark}\u{a0}", "\u{a0}".repeat(4 * depth)), &Style::default());
                let start = self.blocks.len();
                self.children(el, &style);
                if self.blocks.len() == start || self.runs.iter().any(|(_, t)| !t.trim().is_empty()) {
                    self.end_paragraph();
                }
            }
            "p" | "div" | "section" | "article" | "table" | "tr" | "center" | "figure" | "details" | "summary" => {
                // The first paragraph of a list item stays beside its bullet
                let after_mark = name == "p" && self.runs.len() == 1 && self.runs[0].1.ends_with('\u{a0}');
                if !after_mark {
                    self.end_paragraph();
                }
                self.children(el, &style);
                self.end_paragraph();
            }
            "td" | "th" => {
                self.write(" ", outer);
                self.children(el, &style);
            }
            _ => {
                match name {
                    "b" | "strong" => style.bold = true,
                    "i" | "em" | "cite" => style.italic = true,
                    "u" | "ins" => style.underline = true,
                    "s" | "strike" | "del" => style.strike = true,
                    "code" | "kbd" | "tt" => style.code = true,
                    "font" => style.color = readable_color(attr(el, "color")).or(style.color),
                    "a" => {
                        let to = full_url(attr(el, "href"));
                        if to.starts_with("http") {
                            style.link = Some(to);
                        }
                    }
                    _ => {}
                }
                self.children(el, &style);
            }
        }
    }

    fn picture(&mut self, img: ElementRef, style: &Style) {
        let classes = attr(img, "class").to_lowercase();
        let or = |names: &[&str]| names.iter().map(|n| attr(img, n)).find(|v| !v.is_empty()).unwrap_or("").to_owned();
        let raw = or(&["data-fullurl", "data-src", "data-original", "src"]);
        let low = raw.to_lowercase();
        if ["ipsemoji", "emoticon"].iter().any(|c| classes.contains(c))
            || ["/emoticons/", "/emoji/", "twemoji"].iter().any(|c| low.contains(c))
        {
            return self.push(or(&["alt", "title"]), style);
        }
        let mut address = full_url(&or(&["data-src", "src", "data-fullurl", "data-original"]));
        if !is_picture(&address) {
            // The link around it may lead to the full picture
            let link = img.ancestors().filter_map(ElementRef::wrap).find(|e| e.value().name() == "a");
            address = full_url(link.map_or("", |a| attr(a, "data-fullurl")));
            if !is_picture(&address) {
                return;
            }
        }
        self.end_paragraph();
        self.add(Kind::Picture, address, String::new());
    }
}

/// Keeps an author's colors and emphasis from a `style` attribute.
fn read_css(css: &str, style: &mut Style) {
    for (key, value) in css.split(';').filter_map(|d| d.split_once(':')) {
        let value = value.trim().to_lowercase();
        match key.trim().to_lowercase().as_str() {
            "color" => style.color = readable_color(&value).or(style.color.take()),
            "font-weight" => style.bold = value == "bold" || value.parse::<u32>().is_ok_and(|w| w >= 600),
            "font-style" => style.italic = value == "italic",
            "text-decoration" => {
                style.underline |= value.contains("underline");
                style.strike |= value.contains("line-through");
            }
            _ => {}
        }
    }
}

/// `#rrggbb` for a color that can be read on the dark background.
fn readable_color(value: &str) -> Option<String> {
    let v = value.trim().to_lowercase();
    let rgb: Vec<u8> = if let Some(hex) = v.strip_prefix('#').filter(|h| h.is_ascii()) {
        match hex.len() {
            3 => hex.chars().map(|c| c.to_digit(16).map(|d| d as u8 * 17)).collect::<Option<_>>()?,
            6 => (0..3).map(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()).collect::<Option<_>>()?,
            _ => return None,
        }
    } else if let Some(list) = v.strip_prefix("rgb").and_then(|r| r.trim_start_matches('a').strip_prefix('(')) {
        list.split(|c: char| !c.is_ascii_digit()).filter(|n| !n.is_empty()).take(3).map(|n| n.parse().ok()).collect::<Option<_>>()?
    } else {
        let named = match v.as_str() {
            "red" => "ff5555",
            "orange" => "ffa500",
            "yellow" => "ffff00",
            "lime" | "green" => "3fb950",
            "blue" => "58a6ff",
            "purple" | "magenta" => "d2a8ff",
            "white" => "ffffff",
            _ => return None,
        };
        return Some(format!("#{named}"));
    };
    (rgb.len() == 3 && rgb.iter().any(|c| *c >= 85)).then(|| format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2]))
}

pub(crate) fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    for c in text.chars() {
        if c.is_ascii_punctuation() {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// One piece of a line in markdown. The invisible spaces make every marker count wherever it stands,
/// such as in the middle of a word or beside a bracket.
fn markdown(style: &Style, text: &str) -> String {
    let body = text.trim_matches(' ');
    if body.is_empty() || *style == Style::default() {
        return escape(text);
    }
    let start = text.len() - text.trim_start_matches(' ').len();
    let (before, after) = (&text[..start], &text[start + body.len()..]);
    let mut out = if style.code {
        let fence = "`".repeat(body.split(|c| c != '`').map(str::len).max().unwrap_or(0) + 1);
        let pad = if body.starts_with('`') || body.ends_with('`') { " " } else { "" };
        format!("{fence}{pad}{body}{pad}{fence}")
    } else {
        escape(body)
    };
    for (on, mark) in [(style.strike, "~~"), (style.italic, "*"), (style.bold, "**")] {
        if on {
            out = format!("{mark}\u{200b}{out}\u{200b}{mark}");
        }
    }
    if style.underline && style.link.is_none() {
        out = format!("<u>{out}</u>");
    }
    match (&style.link, &style.color) {
        (Some(to), _) => {
            let to = to.replace('<', "%3C").replace('>', "%3E").replace('\\', "%5C").replace(char::is_whitespace, "%20");
            out = format!("[{out}](<{to}>)");
        }
        (None, Some(color)) => out = format!("<font color=\"{color}\">{out}</font>"),
        _ => {}
    }
    format!("{before}\u{200b}{out}\u{200b}{after}")
}
