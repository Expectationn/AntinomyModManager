//! Steam's descriptions, which are written in BBCode, as blocks the window can draw.

use std::sync::OnceLock;

use regex::Regex;
use scraper::Html;

use crate::category::re;
use crate::description::{self, Block};

pub fn blocks(text: &str) -> Vec<Block> {
    description::blocks(Html::parse_fragment(&to_html(text)).root_element())
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// Authors often leave out the `https://`.
fn address(text: &str) -> String {
    let a = text.trim().trim_matches(['"', '\'']);
    if a.contains("://") || a.is_empty() { a.to_owned() } else { format!("https://{a}") }
}

#[derive(Default)]
struct Writer {
    out: String,
    /// Inside a link, where addresses are not made into links of their own.
    in_link: bool,
    /// Cells so far in the open table row.
    cells: usize,
    in_table: bool,
    /// Steam doesn't show the line break after a heading, list and so on.
    after_block: bool,
}

impl Writer {
    fn text(&mut self, text: &str) {
        static LINK: OnceLock<Regex> = OnceLock::new();
        if self.in_table && self.cells == 0 && text.trim().is_empty() {
            return;
        }
        let text = if self.after_block { text.strip_prefix('\n').unwrap_or(text) } else { text };
        if text.is_empty() {
            return;
        }
        self.after_block = false;
        let (mut done, linked) = (0, self.in_link);
        let links = re(&LINK, r#"https?://[^\s\[\]<>"]+[^\s\[\]<>".,;:!?)']"#);
        for m in links.find_iter(text).filter(|_| !linked) {
            self.plain(&text[done..m.start()]);
            let to = escape(m.as_str());
            self.out.push_str(&format!("<a href=\"{to}\">{to}</a>"));
            done = m.end();
        }
        self.plain(&text[done..]);
    }

    fn plain(&mut self, text: &str) {
        self.out.push_str(&escape(text).replace('\n', "<br>"));
    }

    fn block(&mut self, html: &str) {
        self.out.push_str(html);
        self.after_block = true;
    }
}

fn to_html(text: &str) -> String {
    static TAG: OnceLock<Regex> = OnceLock::new();
    let tag = re(&TAG, r"\[(/?)([A-Za-z][A-Za-z0-9]*|\*)(?:\s*=\s*([^\]]*)|\s+[^\]]*)?\]");
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut w = Writer::default();
    let mut rest = &text[..];
    while let Some(c) = tag.captures(rest) {
        let whole = c.get(0).expect("always there");
        let (closing, name) = (&c[1] == "/", c[2].to_lowercase());
        let value = c.get(3).map_or("", |v| v.as_str()).to_owned();
        w.text(&rest[..whole.start()]);
        let source = whole.as_str();
        rest = &rest[whole.end()..];

        // Tags whose content is not read as BBCode
        if !closing && matches!(name.as_str(), "code" | "noparse" | "img" | "previewyoutube") {
            let ends = Regex::new(&format!(r"(?i)\[/{name}\]")).expect("a plain word");
            let (inner, after) = match ends.find(rest) {
                Some(end) => (&rest[..end.start()], &rest[end.end()..]),
                None if name == "code" || name == "noparse" => (rest, ""),
                None => ("", rest),
            };
            rest = after;
            match name.as_str() {
                "code" => w.block(&format!("<pre>{}</pre>", escape(inner))),
                "noparse" => w.plain(inner),
                "img" => {
                    let shown = if inner.trim().is_empty() { &value } else { inner };
                    if shown.trim().starts_with("http") {
                        w.block(&format!("<img src=\"{}\">", escape(shown.trim())));
                    }
                }
                _ => {
                    let video: String = value.chars().take_while(|c| c.is_ascii_alphanumeric() || "-_".contains(*c)).collect();
                    if !video.is_empty() {
                        w.block(&format!("<p><a href=\"https://www.youtube.com/watch?v={video}\">▶ Watch the video on YouTube</a></p>"));
                    }
                }
            }
            continue;
        }
        let slash = if closing { "/" } else { "" };
        match name.as_str() {
            "h1" | "h2" | "h3" => w.block(&format!("<{slash}{name}>")),
            "b" | "i" | "u" | "strike" => w.out.push_str(&format!("<{slash}{name}>")),
            "p" => w.block(&format!("<{slash}p>")),
            "list" => w.block(&format!("<{slash}ul>")),
            "olist" => w.block(&format!("<{slash}ol>")),
            "*" if closing => {}
            "*" => w.block("<li>"),
            "hr" if closing => w.after_block = true,
            "hr" => w.block("<hr>"),
            "quote" if closing => w.block("</blockquote>"),
            "quote" => {
                let who = value.split(';').next().unwrap_or("").trim();
                let who = if who.is_empty() { String::new() } else { format!("<div class=\"ipsQuote_citation\">{}</div>", escape(who)) };
                w.block(&format!("<blockquote>{who}"));
            }
            // Shown as they are: there is nothing to click in the middle of a line
            "spoiler" => {}
            "url" if closing => {
                if std::mem::take(&mut w.in_link) {
                    w.out.push_str("</a>");
                }
            }
            "url" => {
                let to = if value.trim().is_empty() { rest.split('[').next().unwrap_or("") } else { &value };
                w.out.push_str(&format!("<a href=\"{}\">", escape(&address(to))));
                w.in_link = true;
            }
            "table" => {
                (w.in_table, w.cells) = (!closing, 0);
                w.block(&format!("<{slash}div>"));
            }
            "tr" => {
                w.cells = 0;
                w.block(&format!("<{slash}div>"));
            }
            "td" | "th" => {
                if !closing {
                    w.cells += 1;
                    if w.cells > 1 {
                        w.out.push_str("&nbsp; | &nbsp;");
                    }
                }
                if name == "th" {
                    w.out.push_str(&format!("<{slash}b>"));
                }
                w.after_block = true;
            }
            _ => w.plain(source),
        }
    }
    w.text(rest);
    w.out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::description::{pictures, Kind};

    fn shown(text: &str) -> Vec<(Kind, String)> {
        blocks(text).into_iter().map(|b| (b.kind, b.text)).collect()
    }

    #[test]
    fn steam_markup_becomes_blocks() {
        let text = "[h1]My Mod[/h1]\r\n\r\nUse <it> & [b]enjoy[/b].\r\nSecond line\r\n[list]\r\n[*]One\r\n[*][i]Two[/i]\r\n[/list]\r\n[hr][/hr]\r\n\
                    [table]\r\n[tr]\r\n[th]A[/th]\r\n[th]B[/th]\r\n[/tr]\r\n[tr]\r\n[td]1[/td]\r\n[td]2[/td]\r\n[/tr]\r\n[/table]\r\n\
                    [img]https://i.example/x.png[/img][code]if [b] { }[/code]";
        let expected = [
            (Kind::Heading, "My Mod"),
            (Kind::Text, "Use <it> & enjoy.\nSecond line"),
            (Kind::Text, "•\u{a0}One"),
            (Kind::Text, "•\u{a0}Two"),
            (Kind::Line, ""),
            (Kind::Text, "A\u{a0} | \u{a0}B"),
            (Kind::Text, "1\u{a0} | \u{a0}2"),
            (Kind::Picture, "https://i.example/x.png"),
            (Kind::Code, "if [b] { }"),
        ];
        assert_eq!(shown(text), expected.map(|(k, t)| (k, t.to_owned())));
        assert_eq!(pictures(&blocks(text)), ["https://i.example/x.png"]);
    }

    #[test]
    fn links_and_unknown_tags_survive() {
        let b = blocks("See [url=www.example.com/a]this[/url], https://example.com/b. [1.18] [url]https://example.com/c[/url] [quote=Ann;12]Hi[/quote]");
        assert!(b[0].styled.contains("(<https://www.example.com/a>)"), "{}", b[0].styled);
        assert!(b[0].styled.contains("(<https://example.com/b>)"), "{}", b[0].styled);
        assert_eq!(b[0].styled.matches("https://example.com/c>").count(), 1, "{}", b[0].styled);
        assert!(b[0].text.contains("[1.18]"));
        assert_eq!((b[1].text.as_str(), b[2].text.as_str()), ("❝ Ann", "Hi"));
    }

    #[test]
    fn broken_markup_does_not_break_anything() {
        for text in ["[b", "[b]", "[/b][/url]", "[url=]x", "[img]", "[code]open", "[table][td]x", "[h1][list][*]", "[quote", "[]", "[*]x", "[tr][/table][tr]"] {
            let _ = blocks(text);
        }
        assert_eq!(shown("[code]open [b]"), [(Kind::Code, "open [b]".to_owned())]);
    }
}
