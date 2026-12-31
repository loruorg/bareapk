//! A small engine for pages without scripts: help, licences, "about", articles that an app has put together.
//!
//! It reads HTML and CSS, lays the page out and draws it with calls on a canvas, which costs a small part of what a browser
//! needs. It knows what it cannot do: [`Drawn::doubts`] names everything on a page that a browser would show in another way.

mod boxes;
mod cascade;
mod css;
mod dom;
mod fonts;
mod inspect;
mod layout;
mod lines;
mod paint;
mod select;
mod style;
mod table;
mod terms;
mod values;

use std::collections::HashMap;
use std::sync::Arc;

use bareapk_gfx::bitmap::Bitmap;
use bareapk_gfx::canvas::DisplayList;

use crate::page::{Node, Settings, Size};
use boxes::{Box, BoxId, Maker};
use cascade::{Cascade, Doubts, Rules};
use css::{Medium, Sheet};
use dom::{Document, Kind};
use fonts::Fonts;
pub use fonts::Platform;
use inspect::{Inspector, Match};
use layout::Layout;
use style::Style;

/// A document with everything that belongs to it, ready to be laid out at any size.
pub struct Source {
    document: Document,
    /// Texts of the style sheets, in their order.
    sheets: Vec<String>,
    /// Pictures by the address in the document.
    addresses: HashMap<String, usize>,
    pictures: Vec<Bitmap>,
    /// Address of the page, from which links count.
    pub base: String,
    /// Reasons that are clear before the layout.
    doubts: Vec<String>,
    /// Pictures are missing, because the settings did not allow them.
    pub lacks_pictures: bool,
}

/// Something that a document needs from outside.
pub enum Part {
    Sheet(String),
    Picture(String),
}

impl Source {
    /// Reads a document. `load` gets the full address of each part and gives its content, or None if it is not there. An
    /// error means that the part has to come from the network, and that this engine should not show the page.
    pub fn read(
        html: &str,
        address: &str,
        settings: &Settings,
        load: &mut dyn FnMut(Part) -> Result<Option<Vec<u8>>, String>,
    ) -> Source {
        let document = Document::parse(html);
        let mut out = Source {
            document,
            sheets: Vec::new(),
            addresses: HashMap::new(),
            pictures: Vec::new(),
            base: address.to_owned(),
            doubts: Vec::new(),
            lacks_pictures: false,
        };
        let nodes = out.document.below(Document::ROOT);
        let base = nodes.iter().find(|n| out.document.name(**n) == "base");
        if let Some(href) = base.and_then(|n| out.document.attribute(*n, "href")) {
            out.base = crate::url::resolve(address, href);
        }
        for node in nodes {
            out.look_at(node, settings, load);
        }
        out
    }

    fn look_at(
        &mut self,
        node: dom::Id,
        settings: &Settings,
        load: &mut dyn FnMut(Part) -> Result<Option<Vec<u8>>, String>,
    ) {
        let d = &self.document;
        let Some(e) = d.element(node) else { return };
        if settings.runs_scripts {
            let is_code = &*e.name == "script"
                && !matches!(e.attribute("type"), Some(t) if !t.contains("script") && t != "module" && !t.is_empty());
            let has_handler = e.attributes.iter().any(|(n, _)| n.starts_with("on") && n.len() > 3);
            let is_link = e
                .attribute("href")
                .is_some_and(|h| h.trim_start().to_ascii_lowercase().starts_with("javascript:"));
            if is_code || has_handler || is_link {
                self.doubts.push("the page has scripts".into());
                return;
            }
        }
        let attribute = |name: &str| e.attribute(name).map(str::to_owned);
        match &*e.name {
            "style" => {
                let text = d.text(node);
                self.sheet(text, &self.base.clone(), 0, load);
            }
            "link" => {
                let rel = attribute("rel").unwrap_or_default().to_ascii_lowercase();
                let is_sheet =
                    rel.split_ascii_whitespace().any(|r| r == "stylesheet") && !rel.contains("alternate");
                if let Some(href) = attribute("href").filter(|_| is_sheet) {
                    let address = crate::url::resolve(&self.base, &href);
                    let media = attribute("media").unwrap_or_default();
                    match load(Part::Sheet(address.clone())) {
                        Ok(Some(text)) => {
                            let text = String::from_utf8_lossy(&text).into_owned();
                            let text =
                                if media.is_empty() { text } else { format!("@media {media} {{{text}}}") };
                            self.sheet(text, &address, 0, load);
                        }
                        Ok(None) => {}
                        Err(why) => self.doubts.push(why),
                    }
                }
            }
            "img" => {
                let Some(src) = attribute("src").map(|s| s.trim().to_owned()) else { return };
                if src.is_empty() || self.addresses.contains_key(&src) {
                    return;
                }
                if !settings.loads_images {
                    self.lacks_pictures = true;
                    return;
                }
                let address = crate::url::resolve(&self.base, &src);
                let bytes = match crate::url::read_data(&address) {
                    Some((_, bytes)) => Ok(Some(bytes)),
                    None => load(Part::Picture(address)),
                };
                match bytes {
                    Ok(Some(bytes)) => match bareapk_gfx::picture::inspect(&bytes) {
                        Ok(info) if info.animated => self.doubts.push("a picture moves".into()),
                        Ok(_) => {
                            if let Some(bitmap) = bareapk_gfx::picture::decode(&bytes) {
                                self.addresses.insert(src, self.pictures.len());
                                self.pictures.push(bitmap);
                            }
                        }
                        Err(_) if bytes.iter().take(300).any(|b| *b == b'<') => {
                            self.doubts.push("a picture is of a kind that only browsers know".into());
                        }
                        Err(_) => {}
                    },
                    Ok(None) => {}
                    Err(why) => self.doubts.push(why),
                }
            }
            "meta" => {
                let equiv = attribute("http-equiv").unwrap_or_default().to_ascii_lowercase();
                if equiv == "refresh" {
                    self.doubts.push("the page goes on by itself".into());
                }
                let is_view = attribute("name").is_some_and(|n| n.eq_ignore_ascii_case("viewport"));
                let content = attribute("content").unwrap_or_default().to_ascii_lowercase().replace(' ', "");
                if is_view
                    && settings.wide_viewport
                    && content.contains("width=")
                    && !content.contains("width=device-width")
                {
                    self.doubts.push("the page names its own width".into());
                }
            }
            "iframe" | "frameset" | "object" | "embed" => {
                self.doubts.push(format!("the page has <{}>", e.name))
            }
            _ => {}
        }
    }

    /// Adds a style sheet after those that it imports.
    fn sheet(
        &mut self,
        text: String,
        address: &str,
        depth: usize,
        load: &mut dyn FnMut(Part) -> Result<Option<Vec<u8>>, String>,
    ) {
        /// Sheets that import each other would go on for ever.
        const DEEPEST: usize = 8;
        // Conditions do not matter for the list of imports.
        let any = Medium { width: 1000.0, height: 1000.0, density: 1.0, is_dark: false };
        let imports = Sheet::parse(&text, &any).imports;
        for import in imports.into_iter().filter(|_| depth < DEEPEST) {
            let address = crate::url::resolve(address, &import);
            match load(Part::Sheet(address.clone())) {
                Ok(Some(text)) => {
                    let text = String::from_utf8_lossy(&text).into_owned();
                    self.sheet(text, &address, depth + 1, load);
                }
                Ok(None) => {}
                Err(why) => self.doubts.push(why),
            }
        }
        self.sheets.push(text);
    }

    pub fn title(&self) -> Option<String> {
        self.document.title()
    }

    pub fn has_pictures(&self) -> bool {
        self.document.find("img").is_some()
    }

    /// Whether the page needs the width of its content: it has a viewport of its own or none at all.
    fn has_viewport(&self) -> bool {
        let d = &self.document;
        d.below(Document::ROOT).into_iter().any(|n| {
            d.name(n) == "meta" && d.attribute(n, "name").is_some_and(|v| v.eq_ignore_ascii_case("viewport"))
        })
    }

    /// Lays the page out for a view and draws it.
    pub fn draw(&self, platform: &Arc<Platform>, size: Size, settings: &Settings, found: &str) -> Drawn {
        let density = size.density.max(0.1);
        let fonts =
            Fonts::new(platform.clone(), density, settings.text_zoom as f32 / 100.0, &settings.languages);
        let mut doubts = Doubts::default();
        doubts.reasons.extend(self.doubts.iter().cloned());
        if settings.wide_viewport && !self.has_viewport() {
            // Such pages are as wide as on a computer, and a person zooms into them.
            doubts.add("viewport", "none");
        }
        let medium = Medium {
            width: (size.width as f32 / density).ceil(),
            height: size.height as f32 / density,
            density,
            is_dark: settings.is_dark,
        };
        let sheets: Vec<Sheet> = self.sheets.iter().map(|s| Sheet::parse(s, &medium)).collect();
        if sheets.iter().any(|s| s.has_fonts) {
            doubts.add("@font-face", "fonts of the page");
        }
        let rules = Rules::new(sheets, &medium);
        let cascade = Cascade {
            document: &self.document,
            rules: &rules,
            medium,
            rem: settings.font_size as f32,
            least_font_size: settings.least_logical_font_size.max(settings.least_font_size) as f32,
            fixed_font_size: settings.fixed_font_size as f32,
            doubts,
        };
        let first = Style::first(settings.font_size as f32, &settings.fonts[0], 0xff00_0000);
        let mut maker = Maker::new(cascade, &fonts, &self.addresses);
        let root = maker.root(&first);
        let (mut boxes, mut doubts) = (maker.boxes, maker.cascade.doubts);
        let Some(root) = root else {
            return Drawn {
                list: Arc::default(),
                background: 0,
                height: 0.0,
                boxes,
                root: None,
                fonts,
                size,
                marks: Vec::new(),
                doubts: doubts.reasons.into_iter().collect(),
            };
        };
        let sizes: Vec<(f32, f32)> =
            self.pictures.iter().map(|p| (p.width() as f32, p.height() as f32)).collect();
        let window = (size.width as f32, size.height as f32);
        let mut layout = Layout {
            fonts: &fonts,
            boxes: &mut boxes,
            pictures: &sizes,
            window,
            is_quirky: self.document.is_quirky,
            overflows: false,
            border_of_cell: None,
        };
        let height = layout.document(root);
        if layout.overflows && doubts.may_scroll {
            doubts.add("overflow", "a part scrolls by itself");
        }
        let marks: Vec<(BoxId, std::ops::Range<usize>, bool)> = if found.is_empty() {
            Vec::new()
        } else {
            let inspector = Inspector { document: &self.document, layout: &layout, count: 0 };
            inspector.find(root, found).into_iter().map(|(id, range)| (id, range, false)).collect()
        };
        let (list, background) = paint::paint(&layout, root, &self.pictures, &marks, height);
        Drawn {
            list: Arc::new(list),
            background,
            height,
            boxes,
            root: Some(root),
            fonts,
            size,
            marks,
            doubts: doubts.reasons.into_iter().collect(),
        }
    }

    /// Draws a page again after another match became the current one.
    pub fn mark(&self, drawn: &mut Drawn, current: usize) {
        for (i, (_, _, is_current)) in drawn.marks.iter_mut().enumerate() {
            *is_current = i == current;
        }
        let Some(root) = drawn.root else { return };
        let marks = drawn.marks.clone();
        let height = drawn.height;
        let list = drawn.with_layout(|layout| paint::paint(layout, root, &self.pictures, &marks, height).0);
        drawn.list = Arc::new(list);
    }

    /// The address and the text of the link at a place of the page, and the address of a picture there.
    pub fn hit(&self, drawn: &mut Drawn, x: f32, y: f32) -> Hit {
        let Some(root) = drawn.root else { return Hit::default() };
        let d = &self.document;
        let element =
            drawn.with_layout(|layout| Inspector { document: d, layout, count: 0 }.hit(root, (x, y)));
        let Some(element) = element else { return Hit::default() };
        let link = d.closest(element, "a").filter(|a| d.attribute(*a, "href").is_some());
        let has_text = |id: dom::Id| match &d.nodes[id].kind {
            dom::Kind::Text(text) => !text.trim().is_empty(),
            _ => false,
        };
        let of = |id: dom::Id, name: &str| d.attribute(id, name).map(|h| crate::url::resolve(&self.base, h));
        Hit {
            link: link.and_then(|a| of(a, "href")),
            text: link.map(|a| d.text(a)).unwrap_or_default(),
            picture: (d.name(element) == "img").then(|| of(element, "src")).flatten(),
            is_field: matches!(d.name(element), "input" | "textarea" | "select" | "button" | "summary"),
            has_words: link.is_none()
                && (has_text(element) || d.nodes[element].children.iter().any(|c| has_text(*c))),
        }
    }

    /// The parts of the page, with places from the corner of the page.
    pub fn tree(&self, drawn: &mut Drawn) -> Option<Node> {
        let root = drawn.root?;
        let title = self.title().unwrap_or_default();
        Some(
            drawn.with_layout(|layout| {
                Inspector { document: &self.document, layout, count: 0 }.tree(root, title)
            }),
        )
    }

    /// Name and place of each element that has a box, by its number among all elements of the document.
    pub fn places(&self, drawn: &mut Drawn) -> Vec<Option<(String, [f64; 4])>> {
        let d = &self.document;
        let Some(root) = drawn.root else { return Vec::new() };
        let found = drawn.with_layout(|layout| Inspector { document: d, layout, count: 0 }.places(root));
        let elements = d.below(Document::ROOT).into_iter().filter(|n| d.element(*n).is_some());
        elements.map(|n| found.get(&n).map(|e| (d.name(n).to_owned(), e.map(f64::from)))).collect()
    }

    /// Where the element with a name begins, for links with `#`.
    pub fn place_of(&self, drawn: &mut Drawn, name: &str) -> Option<f32> {
        let d = &self.document;
        if name.is_empty() || name == "top" {
            return Some(0.0);
        }
        let element = d.below(Document::ROOT).into_iter().find(|n| {
            matches!(d.nodes[*n].kind, Kind::Element(_))
                && (d.attribute(*n, "id") == Some(name)
                    || d.name(*n) == "a" && d.attribute(*n, "name") == Some(name))
        })?;
        let root = drawn.root?;
        drawn.with_layout(|layout| Inspector { document: d, layout, count: 0 }.top_of(root, element))
    }

    /// The upper edge of a found word.
    pub fn place_of_match(&self, drawn: &mut Drawn, index: usize) -> Option<f32> {
        let found: Match = drawn.marks.get(index).map(|(id, range, _)| (*id, range.clone()))?;
        let root = drawn.root?;
        let d = &self.document;
        drawn.with_layout(|layout| Inspector { document: d, layout, count: 0 }.top_of_match(root, &found))
    }
}

/// What is under a finger.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Hit {
    pub link: Option<String>,
    pub text: String,
    pub picture: Option<String>,
    /// It is something that a person can change.
    pub is_field: bool,
    /// It has words that are no link.
    pub has_words: bool,
}

/// A page that is laid out and drawn.
pub struct Drawn {
    pub list: Arc<DisplayList>,
    /// Colour behind the page, or 0.
    pub background: u32,
    /// In pixels of the screen.
    pub height: f32,
    boxes: Vec<Box>,
    root: Option<BoxId>,
    fonts: Fonts,
    size: Size,
    marks: Vec<(BoxId, std::ops::Range<usize>, bool)>,
    /// What a browser would show in another way. A page without doubts looks right.
    pub doubts: Vec<String>,
}

impl Drawn {
    fn with_layout<R>(&mut self, work: impl FnOnce(&Layout) -> R) -> R {
        let window = (self.size.width as f32, self.size.height as f32);
        let layout = Layout {
            fonts: &self.fonts,
            boxes: &mut self.boxes,
            pictures: &[],
            window,
            // Everything has its place already.
            is_quirky: false,
            overflows: false,
            border_of_cell: None,
        };
        work(&layout)
    }

    /// How many words were found.
    pub fn found(&self) -> usize {
        self.marks.len()
    }
}
