//! One mod's page: its pictures, facts and description. LoversLab, the Workshop and the mod websites use it.

use std::rc::Rc;

use antinomy::description::{pictures, Block, Frame, Kind};
use slint::{ComponentHandle, Model, ModelRc, StyledText, VecModel};

use super::ui::{self, App, BlockFrame, BlockKind, PageOf, WebBlock, WebFact, WebShot};
use super::webpics::{Place, Size};
use super::{files, show_rows, with, State};

#[derive(Default)]
pub struct Page {
    blocks: Rc<VecModel<WebBlock>>,
    shots: Rc<VecModel<WebShot>>,
    /// The addresses of `shots`.
    shot_urls: Vec<String>,
    facts: Rc<VecModel<WebFact>>,
}

pub fn wire(app: &App) {
    let p = app.global::<ui::Page>();
    p.on_close(|| {
        with(|s, app| s.close_page(app));
    });
    p.on_retry(|| {
        with(|s, app| {
            s.web_pics.retry_failed();
            match app.global::<ui::Page>().get_of() {
                PageOf::Adult => {
                    if let Some(card) = s.web.open.clone() {
                        s.open_mod_page(app, card);
                    }
                }
                PageOf::Workshop => s.reopen_item(app),
                PageOf::Site => s.reopen_entry(app),
                PageOf::None => {}
            }
        });
    });
    p.on_open_in_browser(|| {
        with(|s, app| match app.global::<ui::Page>().get_of() {
            PageOf::Adult => files::open_link(s.web.open.as_ref().map_or("", |c| &c.url)),
            PageOf::Workshop => s.open_item_in_browser(None),
            PageOf::Site => s.open_entry_in_browser(),
            PageOf::None => {}
        });
    });
    p.on_open_link(|link| files::open_link(&link));
    with(|s, app| {
        let p = app.global::<ui::Page>();
        p.set_shots(ModelRc::from(s.page.shots.clone()));
        p.set_blocks(ModelRc::from(s.page.blocks.clone()));
        p.set_facts(ModelRc::from(s.page.facts.clone()));
    });
}

impl State {
    /// Shows an empty page while its content loads. Only one can be open.
    pub fn open_page(&mut self, app: &App, of: PageOf, title: &str) {
        self.close_page(app);
        let p = app.global::<ui::Page>();
        p.set_title(title.into());
        p.set_shot(0);
        p.set_enlarged(false);
        p.set_error("".into());
        p.set_loading(true);
        p.set_of(of);
    }

    pub fn close_page(&mut self, app: &App) {
        self.forget_open_mod();
        self.forget_open_item();
        self.forget_open_entry(app);
        app.global::<ui::Page>().set_of(PageOf::None);
        self.page.blocks.set_vec(Vec::new());
        self.page.shots.set_vec(Vec::new());
        self.page.facts.set_vec(Vec::new());
        self.page.shot_urls.clear();
        self.web_pics.drop_page();
    }

    pub fn page_failed(&mut self, app: &App, why: &str) {
        let p = app.global::<ui::Page>();
        p.set_loading(false);
        p.set_error(why.into());
    }

    pub fn show_facts<const N: usize>(&self, facts: [(&str, String); N]) {
        let facts = facts.into_iter().filter(|(_, value)| !value.is_empty());
        // Long paths may only break after a backslash
        let breakable = |value: String| value.replace('\\', "\\\u{200b}").into();
        show_rows(&self.page.facts, facts.map(|(name, value)| WebFact { name: name.into(), value: breakable(value) }).collect());
    }

    /// Shows a page's content. Its pictures come from `place`, except those that are files on this PC.
    pub fn fill_page(&mut self, app: &App, shots: &[String], blocks: &[Block], place: Place) {
        app.global::<ui::Page>().set_loading(false);
        self.page.shot_urls = shots.to_vec();
        let rows: Vec<WebBlock> = blocks
            .iter()
            .map(|b| WebBlock {
                kind: match b.kind {
                    Kind::Text => BlockKind::Text,
                    Kind::Heading => BlockKind::Heading,
                    Kind::Code => BlockKind::Code,
                    Kind::Picture => BlockKind::Picture,
                    Kind::Label => BlockKind::Label,
                    Kind::Line => BlockKind::Line,
                },
                frame: match b.frame {
                    Frame::None => BlockFrame::None,
                    Frame::Quote => BlockFrame::Quote,
                    Frame::Spoiler => BlockFrame::Spoiler,
                },
                text: b.text.as_str().into(),
                styled: StyledText::from_markdown(&b.styled).unwrap_or_else(|_| StyledText::from_plain_text(&b.text)),
                ..Default::default()
            })
            .collect();
        self.page.blocks.set_vec(rows);
        self.page.shots.set_vec(vec![WebShot::default(); shots.len()]);
        for url in shots.iter().cloned().chain(pictures(blocks)) {
            let place = if url.starts_with("http") { place } else { Place::ThisPc };
            self.want_pic(app, &url, Size::Page, place);
            self.page_picture_ready(&url);
        }
    }

    /// Shows a picture that finished loading, or that it can't be shown.
    pub fn page_picture_ready(&mut self, url: &str) {
        let (picture, failed) = (self.web_pics.get(url, Size::Page), self.web_pics.failed(url, Size::Page));
        if picture.is_none() && !failed {
            return;
        }
        for i in (0..self.page.shot_urls.len()).filter(|&i| self.page.shot_urls[i] == url) {
            if self.page.shots.row_data(i).is_some_and(|shot| !shot.loaded) {
                self.page.shots.set_row_data(i, WebShot { loaded: picture.is_some(), failed, picture: picture.clone().unwrap_or_default() });
            }
        }
        for (i, mut b) in self.page.blocks.iter().enumerate() {
            if b.kind == BlockKind::Picture && b.text == url && !b.loaded {
                (b.loaded, b.failed, b.picture) = (picture.is_some(), failed, picture.clone().unwrap_or_default());
                self.page.blocks.set_row_data(i, b);
            }
        }
    }
}
