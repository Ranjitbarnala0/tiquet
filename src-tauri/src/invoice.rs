// A full invoice (factura completa) on A4 paper, for the customer who needs
// one: a business buying a phone, or anyone who asks. The page is laid out
// once, in millimetres from its top left corner, and then written as a PDF or
// drawn through any Windows printer's own driver, so both come out the same.
// Text is placed and wrapped with Helvetica's widths: the PDF names Helvetica
// (every reader has it, nothing to embed) and the printer draws Arial, whose
// letters are as wide, each one advanced by exactly those widths.

use serde::{Deserialize, Serialize};

use crate::codepage::{byte, printable, CodePage};
use crate::layout::{date, datetime, method_label};
use crate::money::{div_round, fmt, fmt_rate};
use crate::settings::{Logo, Settings};
use crate::tickets::{compute, Customer, Payment, SaleLine, ShopInfo, TicketRecord, VatRow, VatView};
use crate::verifactu;

// one A4 page
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Sheet {
    pub items: Vec<Mark>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FontFace {
    #[default]
    Sans,
    Serif,
    Mono,
}

impl FontFace {
    fn is_default(&self) -> bool {
        *self == FontFace::Sans
    }
}

fn is_false(b: &bool) -> bool {
    !*b
}

fn is_zero_f32(v: &f32) -> bool {
    *v == 0.0
}

// What is drawn, in millimetres from the page's top left corner.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Mark {
    // y is the baseline
    Text {
        x: f32,
        y: f32,
        pt: f32,
        bold: bool,
        align: Align,
        text: String,
        #[serde(default, skip_serializing_if = "FontFace::is_default")]
        face: FontFace,
        #[serde(default, skip_serializing_if = "is_false")]
        invert: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        color: Option<String>,
    },
    Line {
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        width: f32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        color: Option<String>,
    },
    // fill is a gray from 0 (black) to 1 (white); fill_rgb / stroke_rgb override
    // with #rrggbb hex for modern editorial invoices; radius is corner radius in mm
    Rect {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        fill: Option<f32>,
        stroke: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fill_rgb: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stroke_rgb: Option<String>,
        #[serde(default, skip_serializing_if = "is_zero_f32")]
        radius: f32,
    },
    // 1-bit: rows padded to whole bytes, most significant bit first, 1 black,
    // as settings::Logo::raster gives it
    Image { x: f32, y: f32, w: f32, h: f32, bits: Vec<u8>, px_w: u32, px_h: u32 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Align {
    Left,
    Right,
    Center,
}

// All 5 built-in luxury A4 invoice designs (default pure editorial black & white).
pub const BUILTIN_TEMPLATES: &[&str] = &["executive", "minimal", "classic", "nordic", "monolith"];

#[derive(Clone, Debug)]
pub struct InvoiceOpts {
    // under the totals: guarantee, returns, whatever the shop states; may
    // have several lines
    pub terms: String,
    // a reprint: COPIA next to the title
    pub copy: bool,
    // a simplified invoice with the table of VAT per rate too; without it
    // the total says "IVA incluido". A full invoice always has the table.
    pub vat_table: bool,
    // "executive" (Editorial Suizo), "minimal" (Atelier Clásico), "classic" (Contemporáneo),
    // "nordic" (Nórdico Puro), or "monolith" (Corporativo)
    pub template: String,
    // "sans", "serif", "mono", or "editorial" (serif name + sans body)
    pub font: String,
    // brand accent hex (#rrggbb); default pure editorial black & white (#111111)
    pub accent: String,
    // optional bank transfer / IBAN details shown beside totals
    pub iban: String,
    // optional overrides injected by a remote custom template from tiquet-control
    pub header_note_extra: String,
    pub footer_note_extra: String,
    pub uppercase_name: bool,
}

impl Default for InvoiceOpts {
    fn default() -> Self {
        InvoiceOpts {
            terms: String::new(),
            copy: false,
            vat_table: false,
            template: "executive".into(),
            font: "sans".into(),
            accent: "#111111".into(),
            iban: String::new(),
            header_note_extra: String::new(),
            footer_note_extra: String::new(),
            uppercase_name: false,
        }
    }
}

impl InvoiceOpts {
    // as Ajustes has them
    pub fn of(s: &Settings, copy: bool) -> InvoiceOpts {
        InvoiceOpts {
            terms: s.invoice_terms.clone(),
            copy,
            vat_table: s.invoice_vat_table,
            template: s.bill_template.clone(),
            font: s.bill_font.clone(),
            accent: s.bill_accent.clone(),
            iban: s.bill_iban.clone(),
            header_note_extra: String::new(),
            footer_note_extra: String::new(),
            uppercase_name: false,
        }
    }
}

#[derive(Clone, Debug)]
struct Palette {
    accent: String,
    tint: String,
    tint_mid: String,
    ink: &'static str,
    slate: &'static str,
    muted: &'static str,
    border: &'static str,
    grid: &'static str,
}

fn parse_hex_u8(s: &str) -> Option<(u8, u8, u8)> {
    let h = s.trim().strip_prefix('#')?;
    if h.len() != 6 || !h.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let r = u8::from_str_radix(&h[0..2], 16).ok()?;
    let g = u8::from_str_radix(&h[2..4], 16).ok()?;
    let b = u8::from_str_radix(&h[4..6], 16).ok()?;
    Some((r, g, b))
}

fn parse_hex_f32(s: &str) -> Option<(f32, f32, f32)> {
    let (r, g, b) = parse_hex_u8(s)?;
    Some((r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0))
}

fn mix_white(s: &str, amount: f32) -> String {
    let (r, g, b) = parse_hex_u8(s).unwrap_or((17, 17, 17));
    let blend = |c: u8| ((255.0 * (1.0 - amount) + c as f32 * amount).round().clamp(0.0, 255.0)) as u8;
    format!("#{:02x}{:02x}{:02x}", blend(r), blend(g), blend(b))
}

impl Palette {
    fn from_hex(raw: &str) -> Palette {
        let accent = if parse_hex_u8(raw).is_some() { raw.trim().to_lowercase() } else { "#111111".into() };
        let (r, g, b) = parse_hex_u8(&accent).unwrap_or((17, 17, 17));
        let sat = r.max(g).max(b).saturating_sub(r.min(g).min(b));
        if sat <= 24 {
            // Pure luxury neutral monochrome (zero blueish cast)
            Palette {
                accent,
                tint: "#f7f7f7".into(),
                tint_mid: "#ededed".into(),
                ink: "#111111",
                slate: "#52525b",
                muted: "#71717a",
                border: "#d4d4d8",
                grid: "#e4e4e7",
            }
        } else {
            Palette {
                accent: accent.clone(),
                tint: mix_white(&accent, 0.048),
                tint_mid: mix_white(&accent, 0.115),
                ink: "#111111",
                slate: "#4b5563",
                muted: "#6b7280",
                border: "#d4d4d8",
                grid: "#e5e7eb",
            }
        }
    }
}

// What the page is called, as the receipt calls it: a full invoice has a
// customer; without one it is a simplified invoice, or a plain ticket for a
// shop with no NIF.
fn title(rec: &TicketRecord) -> String {
    let custom = rec.doc_title.trim();
    if !custom.is_empty() {
        return custom.to_uppercase();
    }
    let fiscal = !rec.shop.name_only && !rec.shop.nif.trim().is_empty();
    let full = rec.customer.as_ref().is_some_and(Customer::is_fiscal);
    match (full, rec.kind == "refund", fiscal) {
        (true, false, _) => "FACTURA",
        (true, true, _) => "FACTURA RECTIFICATIVA",
        (false, false, true) => "FACTURA SIMPLIFICADA",
        (false, true, true) => "FACTURA SIMPLIFICADA RECTIFICATIVA",
        (false, false, false) => "TICKET",
        (false, true, false) => "TICKET DE DEVOLUCIÓN",
    }
    .to_string()
}

const PAGE_W: f32 = 210.0;
const PAGE_H: f32 = 297.0;
const LEFT: f32 = 15.0;
const RIGHT: f32 = 195.0;
const TOP: f32 = 15.0;
// nothing but the page number goes below this
const BOTTOM: f32 = 279.0;
const FOOT: f32 = 289.0;
// one point, in mm
const PT: f32 = 25.4 / 72.0;
// a rectangle's outline
const STROKE: f32 = 0.2;
// behind headings: light enough for black text on a mono laser
const SHADE: f32 = 0.86;
// the AEAT's QR must measure 30 to 40 mm (the receipt's does too)
const QR: f32 = 32.0;
// the lines table: description, quantity, unit price without and with VAT,
// rate, amount; numbers right aligned 2 mm inside their column
const COLS: [f32; 7] = [LEFT, 104.0, 116.0, 138.0, 160.0, 173.0, RIGHT];
// and on a bill that says nothing about VAT: description, quantity, price,
// amount
const PLAIN: [f32; 5] = [LEFT, 132.0, 148.0, 172.0, RIGHT];

// the table's column edges for what the bill shows
fn cols(view: VatView) -> &'static [f32] {
    if view == VatView::None {
        &PLAIN
    } else {
        &COLS
    }
}
const BODY: f32 = 9.0;
const ROW_LEAD: f32 = 3.8;
const ROW_PAD: f32 = 0.6;
// between the last row and the totals
const GAP: f32 = 5.0;

// Helvetica's advance widths in thousandths of an em, WinAnsi 32..=255, from
// Adobe's AFM files. Arial has the same widths.
#[rustfmt::skip]
const HELVETICA: [u16; 224] = [
    278, 278, 355, 556, 556, 889, 667, 191, 333, 333, 389, 584, 278, 333, 278, 278,
    556, 556, 556, 556, 556, 556, 556, 556, 556, 556, 278, 278, 584, 584, 584, 556,
    1015, 667, 667, 722, 722, 667, 611, 778, 722, 278, 500, 667, 556, 833, 722, 778,
    667, 778, 722, 667, 611, 722, 667, 944, 667, 667, 611, 278, 278, 278, 469, 556,
    333, 556, 556, 500, 556, 556, 278, 556, 556, 222, 222, 500, 222, 833, 556, 556,
    556, 556, 333, 500, 278, 556, 500, 722, 500, 500, 500, 334, 260, 334, 584, 0,
    556, 0, 222, 556, 333, 1000, 556, 556, 333, 1000, 667, 333, 1000, 0, 611, 0,
    0, 222, 222, 333, 333, 350, 556, 1000, 333, 1000, 500, 333, 944, 0, 500, 667,
    278, 333, 556, 556, 556, 556, 260, 556, 333, 737, 370, 556, 584, 333, 737, 333,
    400, 584, 333, 333, 333, 556, 537, 278, 333, 333, 365, 556, 834, 834, 834, 611,
    667, 667, 667, 667, 667, 667, 1000, 722, 667, 667, 667, 667, 278, 278, 278, 278,
    722, 722, 778, 778, 778, 778, 778, 584, 778, 722, 722, 722, 722, 667, 667, 611,
    556, 556, 556, 556, 556, 556, 889, 500, 556, 556, 556, 556, 278, 278, 278, 278,
    556, 556, 556, 556, 556, 556, 556, 584, 611, 556, 556, 556, 556, 500, 556, 500,
];

#[rustfmt::skip]
const HELVETICA_BOLD: [u16; 224] = [
    278, 333, 474, 556, 556, 889, 722, 238, 333, 333, 389, 584, 278, 333, 278, 278,
    556, 556, 556, 556, 556, 556, 556, 556, 556, 556, 333, 333, 584, 584, 584, 611,
    975, 722, 722, 722, 722, 667, 611, 778, 722, 278, 556, 722, 611, 833, 722, 778,
    667, 778, 722, 667, 611, 722, 667, 944, 667, 667, 611, 333, 278, 333, 584, 556,
    333, 556, 611, 556, 611, 556, 333, 611, 611, 278, 278, 556, 278, 889, 611, 611,
    611, 611, 389, 556, 333, 611, 556, 778, 556, 556, 500, 389, 280, 389, 584, 0,
    556, 0, 278, 556, 500, 1000, 556, 556, 333, 1000, 667, 333, 1000, 0, 611, 0,
    0, 278, 278, 500, 500, 350, 556, 1000, 333, 1000, 556, 333, 944, 0, 500, 667,
    278, 333, 556, 556, 556, 556, 280, 556, 333, 737, 370, 556, 584, 333, 737, 333,
    400, 584, 333, 333, 333, 611, 556, 278, 333, 333, 365, 556, 834, 834, 834, 611,
    722, 722, 722, 722, 722, 722, 1000, 722, 667, 667, 667, 667, 278, 278, 278, 278,
    722, 722, 778, 778, 778, 778, 778, 584, 778, 722, 722, 722, 722, 667, 667, 611,
    556, 556, 556, 556, 556, 556, 889, 556, 556, 556, 556, 556, 278, 278, 278, 278,
    611, 611, 611, 611, 611, 611, 611, 584, 611, 611, 611, 611, 611, 556, 611, 556,
];

// What the PDF and the printer both get is Windows-1252 (the PDF's WinAnsi):
// anything else becomes its nearest letter or a '?' before it is measured, so
// the widths are those of what is drawn.
fn clean(s: &str) -> String {
    printable(s, CodePage::Cp1252)
}

fn ansi(s: &str) -> Vec<u8> {
    clean(s).chars().map(|c| byte(c, CodePage::Cp1252).unwrap_or(b'?')).collect()
}

fn advance(b: u8, bold: bool) -> u32 {
    let t = if bold { &HELVETICA_BOLD } else { &HELVETICA };
    b.checked_sub(32).map_or(0, |i| t[i as usize] as u32)
}

pub fn text_width_mm(text: &str, pt: f32, bold: bool) -> f32 {
    let units: u32 = ansi(text).into_iter().map(|b| advance(b, bold)).sum();
    units as f32 / 1000.0 * pt * PT
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Font {
    pt: f32,
    bold: bool,
}

const fn font(pt: f32, bold: bool) -> Font {
    Font { pt, bold }
}

impl Font {
    fn em(self) -> f32 {
        self.pt * PT
    }

    // from one line to the next
    fn lead(self) -> f32 {
        self.em() * 1.3
    }

    // from the top of a line to its baseline: capitals and descenders sit in
    // the middle of the line
    fn ascent(self) -> f32 {
        self.em() * 0.9
    }

    // the height of a capital, to centre a line on something
    fn cap(self) -> f32 {
        self.em() * 0.718
    }

    fn width(self, s: &str) -> f32 {
        text_width_mm(s, self.pt, self.bold)
    }
}

// Lines no wider than `width`, words kept whole where they fit. IMEI stays
// with its number, and a lone "·" (or dash) between two parts of a name is
// where a line breaks best: it is left out at the break, so a phone reads
// "iPhone 15 128 GB Negro" and then "IMEI 356789012345678".
fn wrap(text: &str, f: Font, width: f32) -> Vec<String> {
    let fits = |s: &str| f.width(s) <= width;
    let mut out = Vec::new();
    for para in text.lines() {
        let mut line = String::new();
        let mut sep: Option<String> = None;
        for unit in units(&clean(para)) {
            if !line.is_empty() && is_sep(&unit) {
                sep = Some(unit);
                continue;
            }
            let joined = match sep.take() {
                _ if line.is_empty() => unit.clone(),
                Some(s) => format!("{line} {s} {unit}"),
                None => format!("{line} {unit}"),
            };
            if fits(&joined) {
                line = joined;
                continue;
            }
            if !line.is_empty() {
                out.push(std::mem::take(&mut line));
            }
            // a word wider than the column is cut where it has to be
            let mut rest = unit;
            while !fits(&rest) && rest.chars().count() > 1 {
                let mut cut = String::new();
                for c in rest.chars() {
                    let longer = format!("{cut}{c}");
                    if !cut.is_empty() && !fits(&longer) {
                        break;
                    }
                    cut = longer;
                }
                rest = rest[cut.len()..].to_string();
                out.push(cut);
            }
            line = rest;
        }
        if let Some(s) = sep {
            let joined = format!("{line} {s}");
            if fits(&joined) {
                line = joined;
            }
        }
        out.push(line);
    }
    out
}

// words, with a label such as IMEI joined to the number after it
fn units(para: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut glue = false;
    for w in para.split_whitespace() {
        match out.last_mut() {
            Some(last) if glue => {
                last.push(' ');
                last.push_str(w);
            }
            _ => out.push(w.to_string()),
        }
        glue = matches!(w.trim_end_matches(':').to_uppercase().as_str(), "IMEI" | "IMEI1" | "IMEI2" | "SN" | "S/N" | "N/S" | "Nº" | "N.º");
    }
    out
}

fn is_sep(w: &str) -> bool {
    matches!(w, "·" | "•" | "|" | "-" | "–" | "—")
}

// The narrowest width that takes no more lines: lines aligned on the right
// come out of even length instead of one word left alone on the last.
fn even(s: &str, f: Font, width: f32) -> f32 {
    let n = wrap(s, f, width).len();
    let (mut lo, mut hi) = (0.0, width);
    for _ in 0..16 {
        let mid = (lo + hi) / 2.0;
        if wrap(s, f, mid).len() <= n {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    hi
}

// cut to fit `width`, with "…" where it was cut
fn fit(s: &str, f: Font, width: f32) -> String {
    let s = clean(s);
    if f.width(&s) <= width {
        return s;
    }
    let mut out = String::new();
    for c in s.chars() {
        if f.width(&format!("{out}{c}…")) > width {
            break;
        }
        out.push(c);
    }
    format!("{}…", out.trim_end())
}

struct Doc {
    sheets: Vec<Sheet>,
    // across the top of every page: PRUEBA, ANULADA
    banner: String,
    // what heads the pages after the first
    shop: String,
    title: String,
    name_face: FontFace,
    body_face: FontFace,
    template: String,
    pal: Palette,
}

impl Doc {
    // for measuring a block before it is placed
    fn scratch() -> Doc {
        Doc {
            sheets: vec![Sheet::default()],
            banner: String::new(),
            shop: String::new(),
            title: String::new(),
            name_face: FontFace::Sans,
            body_face: FontFace::Sans,
            template: "executive".into(),
            pal: Palette::from_hex("#1e3a8a"),
        }
    }

    fn put(&mut self, m: Mark) {
        if self.sheets.is_empty() {
            self.sheets.push(Sheet::default());
        }
        if let Some(s) = self.sheets.last_mut() {
            s.items.push(m);
        }
    }

    fn text(&mut self, x: f32, y: f32, f: Font, align: Align, s: &str) {
        self.text_styled(x, y, f, align, s, self.body_face, false, None);
    }

    fn text_color(&mut self, x: f32, y: f32, f: Font, align: Align, s: &str, color: &str) {
        self.text_styled(x, y, f, align, s, self.body_face, false, Some(color.to_string()));
    }

    #[allow(clippy::too_many_arguments)]
    fn text_styled(&mut self, x: f32, y: f32, f: Font, align: Align, s: &str, face: FontFace, invert: bool, color: Option<String>) {
        let text = clean(s);
        if !text.trim().is_empty() {
            self.put(Mark::Text { x, y, pt: f.pt, bold: f.bold, align, text, face, invert, color });
        }
    }

    fn line(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, width: f32) {
        self.put(Mark::Line { x1, y1, x2, y2, width, color: None });
    }

    fn line_color(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, width: f32, color: &str) {
        self.put(Mark::Line { x1, y1, x2, y2, width, color: Some(color.to_string()) });
    }

    fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, fill: Option<f32>, stroke: bool) {
        self.put(Mark::Rect { x, y, w, h, fill, stroke, fill_rgb: None, stroke_rgb: None, radius: 0.0 });
    }

    #[allow(clippy::too_many_arguments)]
    fn rect_rgb(&mut self, x: f32, y: f32, w: f32, h: f32, fill_rgb: Option<&str>, stroke_rgb: Option<&str>, radius: f32) {
        self.put(Mark::Rect {
            x,
            y,
            w,
            h,
            fill: None,
            stroke: stroke_rgb.is_some(),
            fill_rgb: fill_rgb.map(str::to_string),
            stroke_rgb: stroke_rgb.map(str::to_string),
            radius,
        });
    }

    // Wrapped text whose first line's top is at y, x being the edge it is
    // aligned on. Returns the top of the line after it.
    #[allow(clippy::too_many_arguments)]
    fn para_color(&mut self, x: f32, y: f32, width: f32, f: Font, align: Align, s: &str, color: &str) -> f32 {
        self.para_styled(x, y, width, f, align, s, self.body_face, Some(color))
    }

    #[allow(clippy::too_many_arguments)]
    fn para_styled(&mut self, x: f32, y: f32, width: f32, f: Font, align: Align, s: &str, face: FontFace, color: Option<&str>) -> f32 {
        let width = if align == Align::Right { even(s, f, width) } else { width };
        let mut y = y;
        for l in wrap(s, f, width) {
            self.text_styled(x, y + f.ascent(), f, align, &l, face, false, color.map(str::to_string));
            y += f.lead();
        }
        y
    }

    // A new page: the banner when there is one, and from the second page on
    // the shop and the invoice number above a rule. Returns where its
    // content starts.
    fn sheet(&mut self) -> f32 {
        self.sheets.push(Sheet::default());
        let mut y = TOP;
        if !self.banner.is_empty() {
            let f = font(11.5, true);
            let banner = self.banner.clone();
            let pal = self.pal.clone();
            if self.template == "classic" {
                self.rect(LEFT, y, RIGHT - LEFT, 8.5, Some(SHADE), false);
                self.text(PAGE_W / 2.0, y + 4.25 + f.cap() / 2.0, f, Align::Center, &banner);
            } else {
                self.rect_rgb(LEFT, y, RIGHT - LEFT, 8.5, Some(&pal.tint_mid), Some(&pal.accent), 2.0);
                self.text_color(PAGE_W / 2.0, y + 4.25 + f.cap() / 2.0, f, Align::Center, &banner, &pal.accent);
            }
            y += 12.0;
        }
        if self.sheets.len() > 1 {
            let f = font(9.5, true);
            let title = self.title.clone();
            let shop = fit(&self.shop, f, RIGHT - LEFT - f.width(&title) - 6.0);
            let pal = self.pal.clone();
            self.text_styled(LEFT, y + 4.0, f, Align::Left, &shop, self.name_face, false, Some(pal.ink.to_string()));
            self.text_color(RIGHT, y + 4.0, f, Align::Right, &title, &pal.accent);
            self.line_color(LEFT, y + 6.5, RIGHT, y + 6.5, 0.25, pal.border);
            y += 10.5;
        }
        y
    }
}

// the trade name, or the owner's name when there is none, and the owner's
// name under it when it says something more
fn names(shop: &ShopInfo) -> (&str, &str) {
    let (name, legal) = (shop.name.trim(), shop.legal_name.trim());
    match (name.is_empty(), legal.eq_ignore_ascii_case(name)) {
        (true, _) => (legal, ""),
        (false, true) => (name, ""),
        (false, false) => (name, legal),
    }
}

// the logo at the size it prints on a receipt (203 dpi), made smaller to fit
// 45 x 20 mm
fn logo_mark(logo: &Logo, x: f32, y: f32) -> Option<Mark> {
    let bits = logo.raster()?;
    if logo.w == 0 || logo.h == 0 {
        return None;
    }
    let (w, h) = (logo.w as f32 * 25.4 / 203.0, logo.h as f32 * 25.4 / 203.0);
    let k = (45.0 / w).min(20.0 / h).min(1.0);
    Some(Mark::Image { x, y, w: w * k, h: h * k, bits, px_w: logo.w, px_h: logo.h })
}

// Renders shop contact details cleanly without clutter or redundant fields.
fn shop_meta_lines(d: &mut Doc, x: f32, mut y: f32, width: f32, rec: &TicketRecord, full: bool, pal: &Palette) -> f32 {
    let shop = &rec.shop;
    if shop.name_only {
        return y;
    }
    let (_, legal) = names(shop);
    let show_legal = (full || shop.show_legal.unwrap_or(true)) && !legal.is_empty();
    let legal_bottom = shop.legal_bottom.unwrap_or(false);
    let small = font(8.6, false);
    if show_legal && !legal_bottom {
        y = d.para_color(x, y, width, small, Align::Left, legal, pal.slate);
    }
    if !legal_bottom && !shop.nif.trim().is_empty() {
        y = d.para_color(x, y, width, small, Align::Left, &format!("NIF: {}", shop.nif.trim()), pal.slate);
    }
    for a in shop.address.lines().map(str::trim).filter(|a| !a.is_empty()) {
        y = d.para_color(x, y, width, small, Align::Left, a, pal.slate);
    }
    if shop.show_phone.unwrap_or(true) && !shop.phone.trim().is_empty() {
        y = d.para_color(x, y, width, small, Align::Left, &format!("Tel. {}", shop.phone.trim()), pal.slate);
    }
    if (full || shop.show_email.unwrap_or(true)) && !shop.email.trim().is_empty() {
        y = d.para_color(x, y, width, small, Align::Left, shop.email.trim(), pal.slate);
    }
    if (full || shop.show_website.unwrap_or(true)) && !shop.website.trim().is_empty() {
        y = d.para_color(x, y, width, small, Align::Left, shop.website.trim(), &pal.accent);
    }
    if legal_bottom {
        if show_legal && !shop.nif.trim().is_empty() {
            y = d.para_color(x, y, width, small, Align::Left, &format!("{legal} · NIF: {}", shop.nif.trim()), pal.slate);
        } else if show_legal {
            y = d.para_color(x, y, width, small, Align::Left, legal, pal.slate);
        } else if !shop.nif.trim().is_empty() {
            y = d.para_color(x, y, width, small, Align::Left, &format!("NIF: {}", shop.nif.trim()), pal.slate);
        }
    }
    for note in shop.header_note.lines().map(str::trim).filter(|n| !n.is_empty()) {
        y = d.para_color(x, y, width, small, Align::Left, note, pal.muted);
    }
    y
}

// 5 distinct 2027 editorial mastheads (no clutter: only Número & Fecha, never Hora).
fn head(d: &mut Doc, y: f32, rec: &TicketRecord, logo: Option<&Logo>, copy: bool, uppercase_name: bool, header_extra: &str) -> f32 {
    let exec = d.template == "executive";
    let minimal = d.template == "minimal";
    let nordic = d.template == "nordic";
    let monolith = d.template == "monolith";
    let pal = d.pal.clone();
    let name_face = d.name_face;
    let body_face = d.body_face;
    let shop = &rec.shop;
    let name_only = shop.name_only;
    let (raw_name, _) = names(shop);
    let name_buf = if uppercase_name { raw_name.to_uppercase() } else { raw_name.to_string() };
    let name = name_buf.as_str();
    let full = rec.customer.as_ref().is_some_and(Customer::is_fiscal);
    let refund = rec.kind == "refund";
    let title = title(rec);
    let day = date(&rec.issued_at);
    let (label, value) = (font(8.2, false), font(9.2, true));
    let stamp = font(8.0, true);
    let stamp_w = stamp.width("COPIA") + 4.5;

    // Design 4 — Nórdico Puro (`nordic`): thin top bar, gallery whitespace & centered metadata strip
    if nordic {
        d.rect_rgb(LEFT, y - 3.0, RIGHT - LEFT, 1.3, Some(&pal.accent), None, 0.0);
        let top = y + 3.0;
        let big = font(21.0, true);
        let mut l = top;
        if let Some(m) = if name_only { None } else { logo.and_then(|g| logo_mark(g, LEFT, top)) } {
            if let Mark::Image { h, .. } = m {
                l += h + 3.0;
            }
            d.put(m);
        }
        l = d.para_styled(LEFT, l, 98.0, big, Align::Left, name, name_face, Some(pal.ink)) + 0.8;
        if !name_only && (full || shop.show_tagline.unwrap_or(true)) && !shop.tagline.trim().is_empty() {
            l = d.para_color(LEFT, l, 98.0, font(8.6, false), Align::Left, shop.tagline.trim(), pal.muted) + 1.0;
        }
        l = shop_meta_lines(d, LEFT, l, 98.0, rec, full, &pal);
        if !name_only && !header_extra.trim().is_empty() {
            l = d.para_color(LEFT, l, 98.0, font(8.2, false), Align::Left, header_extra.trim(), &pal.accent);
        }

        let room = if copy { 72.0 - stamp_w - 3.5 } else { 72.0 };
        let t = font(14.5f32.min(room / text_width_mm(&title, 1.0, true)), true);
        let title_base = top + t.cap() + 2.0;
        d.text_styled(RIGHT, title_base, t, Align::Right, &title, name_face, false, Some(pal.ink.to_string()));
        if copy {
            let x = RIGHT - t.width(&title) - 3.5 - stamp_w;
            let mid = title_base - t.cap() / 2.0;
            d.rect_rgb(x, mid - 2.7, stamp_w, 5.4, None, Some(&pal.accent), 0.8);
            d.text_color(x + stamp_w / 2.0, mid + stamp.cap() / 2.0, stamp, Align::Center, "COPIA", &pal.accent);
        }
        let mut r = title_base + 5.5;
        d.text_color(RIGHT, r + value.ascent(), value, Align::Right, &format!("Nº {}", rec.number), pal.ink);
        r += value.lead() + 0.4;
        d.text_color(RIGHT, r + label.ascent(), label, Align::Right, &day, pal.muted);
        r += label.lead();
        if refund {
            r += 1.5;
            if let Some(tref) = &rec.refund_of {
                r = d.para_color(RIGHT, r, 74.0, label, Align::Right, &format!("Rectifica a: {} del {}", tref.number, date(&tref.issued_at)), pal.slate);
            }
            if let Some(m) = rec.refund_reason.as_deref().map(str::trim).filter(|m| !m.is_empty()) {
                r = d.para_color(RIGHT, r, 74.0, label, Align::Right, &format!("Motivo: {m}"), pal.slate);
            }
        }
        let bot = l.max(r) + 5.0;
        d.line_color(LEFT, bot, RIGHT, bot, 0.22, pal.border);
        return bot + 7.5;
    }

    // Design 5 — Corporativo (`monolith`): vertical architectural pillar beside masthead & framed metadata
    if monolith {
        let mut l = y;
        if let Some(m) = if name_only { None } else { logo.and_then(|g| logo_mark(g, LEFT + 5.5, y)) } {
            if let Mark::Image { h, .. } = m {
                l += h + 2.5;
            }
            d.put(m);
        }
        let big = font(19.0, true);
        l = d.para_styled(LEFT + 5.5, l, 94.0, big, Align::Left, name, name_face, Some(pal.ink)) + 0.8;
        if !name_only && (full || shop.show_tagline.unwrap_or(true)) && !shop.tagline.trim().is_empty() {
            l = d.para_color(LEFT + 5.5, l, 94.0, font(8.6, false), Align::Left, shop.tagline.trim(), &pal.accent) + 0.8;
        }
        l = shop_meta_lines(d, LEFT + 5.5, l, 94.0, rec, full, &pal);
        if !name_only && !header_extra.trim().is_empty() {
            l = d.para_color(LEFT + 5.5, l, 94.0, font(8.2, false), Align::Left, header_extra.trim(), pal.slate);
        }
        d.rect_rgb(LEFT, y, 2.8, (l - y).max(16.0), Some(&pal.accent), None, 0.0);

        let bx = RIGHT - 68.0;
        let bh = 21.0 + if refund { 8.0 } else { 0.0 };
        d.rect_rgb(bx, y, 68.0, bh, Some(&pal.tint), Some(pal.border), 0.0);
        let room = if copy { 62.0 - stamp_w - 2.5 } else { 62.0 };
        let t = font(13.0f32.min(room / text_width_mm(&title, 1.0, true)), true);
        d.text_styled(bx + 3.5, y + 6.5, t, Align::Left, &title, name_face, false, Some(pal.accent.clone()));
        if copy {
            let x = RIGHT - 3.5 - stamp_w;
            d.rect_rgb(x, y + 2.4, stamp_w, 5.0, None, Some(&pal.accent), 0.6);
            d.text_color(x + stamp_w / 2.0, y + 4.9 + stamp.cap() / 2.0, stamp, Align::Center, "COPIA", &pal.accent);
        }
        let mut r = y + 10.5;
        d.text_color(bx + 3.5, r + label.ascent(), label, Align::Left, "Número", pal.muted);
        d.text_color(RIGHT - 3.5, r + value.ascent(), value, Align::Right, &rec.number, pal.ink);
        r += value.lead() + 0.5;
        d.text_color(bx + 3.5, r + label.ascent(), label, Align::Left, "Fecha", pal.muted);
        d.text_color(RIGHT - 3.5, r + value.ascent(), value, Align::Right, &day, pal.ink);
        if refund {
            r += value.lead() + 0.8;
            if let Some(tref) = &rec.refund_of {
                d.para_color(bx + 3.5, r, 61.0, font(7.5, false), Align::Left, &format!("Rect.: {}", tref.number), pal.slate);
            }
        }
        let bot = l.max(y + bh) + 5.0;
        d.line_color(LEFT, bot, RIGHT, bot, 0.3, pal.border);
        return bot + 6.5;
    }

    // Design 3 — Contemporáneo (`classic`): solid high-contrast architectural header block
    if !exec && !minimal {
        let has_tag = !name_only && (full || shop.show_tagline.unwrap_or(true)) && !shop.tagline.trim().is_empty();
        let band_h = if has_tag { 23.0 } else { 19.0 };
        d.rect_rgb(LEFT, y, RIGHT - LEFT, band_h, Some(&pal.accent), None, 0.0);
        let big = font(18.5, true);
        let name_y = y + if has_tag { 10.6 } else { band_h / 2.0 + big.cap() / 2.0 };
        d.text_styled(LEFT + 7.0, name_y, big, Align::Left, name, name_face, true, None);
        if has_tag {
            d.text_styled(LEFT + 7.0, name_y + 5.8, font(8.6, false), Align::Left, shop.tagline.trim(), body_face, true, None);
        }
        let room = if copy { 68.0 - stamp_w - 3.5 } else { 68.0 };
        let t = font(15.0f32.min(room / text_width_mm(&title, 1.0, true)), true);
        d.text_styled(RIGHT - 7.0, name_y, t, Align::Right, &title, name_face, true, None);
        if copy {
            let x = RIGHT - 7.0 - t.width(&title) - 3.5 - stamp_w;
            let mid = name_y - t.cap() / 2.0;
            d.rect_rgb(x, mid - 2.7, stamp_w, 5.4, None, Some("#ffffff"), 0.8);
            d.text_styled(x + stamp_w / 2.0, mid + stamp.cap() / 2.0, stamp, Align::Center, "COPIA", body_face, true, None);
        }
        d.text_styled(RIGHT - 7.0, name_y + 5.8, font(9.0, false), Align::Right, &format!("Nº {}", rec.number), body_face, true, None);

        let mut l = y + band_h + 6.0;
        if let Some(m) = if name_only { None } else { logo.and_then(|g| logo_mark(g, LEFT, l)) } {
            if let Mark::Image { h, .. } = m {
                l += h + 3.0;
            }
            d.put(m);
        }
        l = shop_meta_lines(d, LEFT, l, 82.0, rec, full, &pal);
        if !name_only && !header_extra.trim().is_empty() {
            l = d.para_color(LEFT, l, 82.0, font(8.2, false), Align::Left, header_extra.trim(), &pal.accent);
        }
        let mut r = y + band_h + 6.0;
        d.text_color(RIGHT - 48.0, r + value.ascent(), label, Align::Left, "Número", pal.muted);
        d.text_color(RIGHT, r + value.ascent(), value, Align::Right, &rec.number, pal.ink);
        r += value.lead() + 0.6;
        d.text_color(RIGHT - 48.0, r + value.ascent(), label, Align::Left, "Fecha", pal.muted);
        d.text_color(RIGHT, r + value.ascent(), value, Align::Right, &day, pal.ink);
        r += value.lead();
        if refund {
            r += 1.5;
            if let Some(tref) = &rec.refund_of {
                r = d.para_color(RIGHT, r, 74.0, label, Align::Right, &format!("Rectifica a: {} del {}", tref.number, date(&tref.issued_at)), pal.slate);
            }
            if let Some(m) = rec.refund_reason.as_deref().map(str::trim).filter(|m| !m.is_empty()) {
                r = d.para_color(RIGHT, r, 74.0, label, Align::Right, &format!("Motivo: {m}"), pal.slate);
            }
        }
        let bot = l.max(r) + 2.5;
        d.line_color(LEFT, bot, RIGHT, bot, 0.2, pal.border);
        return bot + 6.0;
    }

    // Design 1 (`executive` Editorial Suizo) & Design 2 (`minimal` Atelier Clásico)
    let big = font(if exec { 20.5 } else { 19.5 }, true);
    let col = 96.0;
    let mut l = y;
    if let Some(m) = if name_only { None } else { logo.and_then(|g| logo_mark(g, LEFT, y)) } {
        if let Mark::Image { h, .. } = m {
            l += h + 3.0;
        }
        d.put(m);
    }
    l = d.para_styled(LEFT, l, col, big, Align::Left, name, name_face, Some(pal.ink)) + 0.8;
    if !name_only && (full || shop.show_tagline.unwrap_or(true)) && !shop.tagline.trim().is_empty() {
        l = d.para_color(LEFT, l, col, font(8.8, false), Align::Left, shop.tagline.trim(), if exec { pal.muted } else { &pal.accent }) + 1.0;
    }
    l = shop_meta_lines(d, LEFT, l, col, rec, full, &pal);
    if !name_only && !header_extra.trim().is_empty() {
        l = d.para_color(LEFT, l, col, font(8.2, false), Align::Left, header_extra.trim(), &pal.accent);
    }

    let width = 76.0;
    let room = if copy { width - stamp_w - 3.5 } else { width };
    let t = font((if exec { 16.5f32 } else { 15.5f32 }).min(room / text_width_mm(&title, 1.0, true)), true);
    let title_base = y + t.cap() + 1.0;
    d.text_styled(RIGHT, title_base, t, Align::Right, &title, name_face, false, Some(pal.accent.clone()));
    if copy {
        let x = RIGHT - t.width(&title) - 3.5 - stamp_w;
        let mid = title_base - t.cap() / 2.0;
        d.rect_rgb(x, mid - 2.7, stamp_w, 5.4, None, Some(&pal.accent), 0.8);
        d.text_color(x + stamp_w / 2.0, mid + stamp.cap() / 2.0, stamp, Align::Center, "COPIA", &pal.accent);
    }
    let mut r = title_base + 5.5;
    for (k, v) in [("Número", rec.number.as_str()), ("Fecha", day.as_str())] {
        d.text_color(RIGHT - 52.0, r + value.ascent(), label, Align::Left, k, pal.muted);
        d.text_color(RIGHT, r + value.ascent(), value, Align::Right, v, pal.ink);
        r += value.lead() + 0.5;
    }
    if refund {
        r += 1.5;
        if let Some(tref) = &rec.refund_of {
            r = d.para_color(RIGHT, r, width, label, Align::Right, &format!("Rectifica a: {} del {}", tref.number, date(&tref.issued_at)), pal.slate);
        }
        if let Some(m) = rec.refund_reason.as_deref().map(str::trim).filter(|m| !m.is_empty()) {
            r = d.para_color(RIGHT, r, width, label, Align::Right, &format!("Motivo: {m}"), pal.slate);
        }
    }
    let bottom = l.max(r) + 4.5;
    if exec {
        // Authoritative single Swiss horizontal rule
        d.line_color(LEFT, bottom, RIGHT, bottom, 0.85, &pal.accent);
        bottom + 7.5
    } else {
        // Atelier classic double hairline rule
        d.line_color(LEFT, bottom, RIGHT, bottom, 0.55, &pal.accent);
        d.line_color(LEFT, bottom + 1.1, RIGHT, bottom + 1.1, 0.16, pal.border);
        bottom + 7.5
    }
}

// Client info cleanly laid out without clunky boxes, plus VERI*FACTU QR only when active.
fn customer(d: &mut Doc, y: f32, rec: &TicketRecord) -> f32 {
    let exec = d.template == "executive";
    let minimal = d.template == "minimal";
    let pal = d.pal.clone();
    let (name, body, head) = (font(11.0, true), font(8.9, false), font(7.4, true));
    let mut bottom = y;
    let has_qr = rec.qr.is_some();
    if let Some(c) = rec.customer.as_ref().filter(|c| !c.is_empty()) {
        let w = if has_qr { 126.0 } else { RIGHT - LEFT };
        let mut lines: Vec<(Font, String, &'static str)> = Vec::new();
        let mut add = |f: Font, s: &str, col: &'static str| lines.extend(wrap(s, f, w - 6.0).into_iter().map(|l| (f, l, col)));
        if !c.name.trim().is_empty() {
            add(name, &c.name, pal.ink);
        }
        if !c.nif.trim().is_empty() {
            let doc_lbl = match c.doc_type.trim() {
                "" | "DNI/NIE" | "NIF" => "NIF",
                other => other,
            };
            add(body, &format!("{doc_lbl}: {}", c.nif.trim()), pal.slate);
        }
        if !c.phone.trim().is_empty() {
            add(body, &format!("Tel.: {}", c.phone.trim()), pal.slate);
        }
        if !c.email.trim().is_empty() {
            add(body, &format!("Email: {}", c.email.trim()), pal.slate);
        }
        for a in c.address.lines().map(str::trim).filter(|a| !a.is_empty()) {
            add(body, a, pal.slate);
        }
        let body_h: f32 = lines.iter().map(|(f, _, _)| f.lead()).sum();
        if exec {
            // Swiss editorial: borderless with crisp left vertical rule
            let h = head.lead() + 1.0 + body_h;
            d.line_color(LEFT, y + 0.5, LEFT, y + h - 0.5, 0.55, &pal.accent);
            d.text_color(LEFT + 4.5, y + head.ascent(), head, Align::Left, "Cliente", pal.muted);
            let mut t = y + head.lead() + 1.0;
            for (f, l, col) in &lines {
                d.text_color(LEFT + 4.5, t + f.ascent(), *f, Align::Left, l, col);
                t += f.lead();
            }
            bottom = y + h;
        } else if minimal {
            // Atelier fine-lined ledger band
            let h = 2.8 + head.lead() + 0.8 + body_h + 2.8;
            d.text_color(LEFT, y + 2.8 + head.ascent(), head, Align::Left, "Cliente", &pal.accent);
            let mut t = y + 2.8 + head.lead() + 0.8;
            for (f, l, col) in &lines {
                d.text_color(LEFT, t + f.ascent(), *f, Align::Left, l, col);
                t += f.lead();
            }
            d.line_color(LEFT, y + h, RIGHT, y + h, 0.2, pal.border);
            bottom = y + h;
        } else {
            // Contemporáneo: clean side accent bar on white
            let h = head.lead() + 1.0 + body_h + 1.0;
            d.rect_rgb(LEFT, y, 1.4, h, Some(&pal.accent), None, 0.0);
            d.text_color(LEFT + 4.8, y + head.ascent(), head, Align::Left, "Cliente", &pal.accent);
            let mut t = y + head.lead() + 1.0;
            for (f, l, col) in &lines {
                d.text_color(LEFT + 4.8, t + f.ascent(), *f, Align::Left, l, col);
                t += f.lead();
            }
            bottom = y + h;
        }
    }
    if let Some(rows) = rec.qr.as_deref().and_then(verifactu::qr_rows) {
        let x = RIGHT - QR;
        d.text_color(x + QR / 2.0, y + head.cap(), head, Align::Center, "QR tributario:", pal.muted);
        let top = y + head.cap() + 4.0;
        modules(d, x, top, &rows);
        let under = top + QR + 3.5 + head.cap();
        d.text_color(x + QR / 2.0, under, head, Align::Center, "VERI*FACTU", pal.ink);
        bottom = bottom.max(under + 1.0);
    }
    if bottom == y {
        return y;
    }
    bottom + 8.0
}

// the QR's dark modules as filled squares, each run along a row as one
fn modules(d: &mut Doc, x: f32, y: f32, rows: &[String]) {
    let m = QR / rows.len().max(1) as f32;
    for (r, row) in rows.iter().enumerate() {
        let row = row.as_bytes();
        let mut c = 0;
        while c < row.len() {
            if row[c] != b'1' {
                c += 1;
                continue;
            }
            let start = c;
            while c < row.len() && row[c] == b'1' {
                c += 1;
            }
            d.rect(x + start as f32 * m, y + r as f32 * m, (c - start) as f32 * m, m, Some(0.0), false);
        }
    }
}

// the lines table's heading bar, on every page that has rows
fn table_head(d: &mut Doc, y: f32, view: VatView) -> f32 {
    let f = font(7.9, true);
    let exec = d.template == "executive";
    let minimal = d.template == "minimal";
    let nordic = d.template == "nordic";
    let monolith = d.template == "monolith";
    let pal = d.pal.clone();
    let face = d.body_face;
    let txt_col = if exec || !minimal { Some(pal.accent.clone()) } else { Some(pal.ink.to_string()) };
    if view == VatView::None {
        let h = 7.6;
        if monolith {
            d.rect_rgb(LEFT, y, RIGHT - LEFT, h, Some(&pal.accent), None, 0.0);
        } else if nordic {
            d.line_color(LEFT, y + h, RIGHT, y + h, 0.25, pal.border);
        } else if exec {
            d.line_color(LEFT, y, RIGHT, y, 0.7, &pal.accent);
            d.line_color(LEFT, y + h, RIGHT, y + h, 0.25, pal.border);
        } else if minimal {
            d.rect_rgb(LEFT, y, RIGHT - LEFT, h, Some(&pal.tint), None, 0.0);
            d.line_color(LEFT, y, RIGHT, y, 0.25, pal.border);
            d.line_color(LEFT, y + h, RIGHT, y + h, 0.25, pal.border);
        } else {
            d.line_color(LEFT, y + h, RIGHT, y + h, 0.7, &pal.accent);
        }
        let one = y + h / 2.0 + f.cap() / 2.0;
        let lbl_col = if monolith { None } else { txt_col.clone() };
        d.text_styled(PLAIN[0] + 2.5, one, f, Align::Left, "Descripción", face, monolith, lbl_col.clone());
        for (e, l) in PLAIN[2..].iter().zip(["Cant.", "Precio", "Importe"]) {
            d.text_styled(*e - 2.0, one, f, Align::Right, l, face, monolith, lbl_col.clone());
        }
        return y + h;
    }
    let h = 9.0;
    if monolith {
        d.rect_rgb(LEFT, y, RIGHT - LEFT, h, Some(&pal.accent), None, 0.0);
    } else if nordic {
        d.line_color(LEFT, y + h, RIGHT, y + h, 0.25, pal.border);
    } else if exec {
        d.line_color(LEFT, y, RIGHT, y, 0.7, &pal.accent);
        d.line_color(LEFT, y + h, RIGHT, y + h, 0.25, pal.border);
    } else if minimal {
        d.rect_rgb(LEFT, y, RIGHT - LEFT, h, Some(&pal.tint), None, 0.0);
        d.line_color(LEFT, y, RIGHT, y, 0.25, pal.border);
        d.line_color(LEFT, y + h, RIGHT, y + h, 0.25, pal.border);
    } else {
        d.line_color(LEFT, y + h, RIGHT, y + h, 0.7, &pal.accent);
    }
    let one = y + h / 2.0 + f.cap() / 2.0;
    let (a, b) = (y + 3.7, y + 7.1);
    let lbl_col = if monolith { None } else { txt_col };
    d.text_styled(COLS[0] + 2.5, one, f, Align::Left, "Descripción", face, monolith, lbl_col.clone());
    d.text_styled(COLS[2] - 2.0, one, f, Align::Right, "Cant.", face, monolith, lbl_col.clone());
    d.text_styled(COLS[3] - 2.0, a, f, Align::Right, "Precio", face, monolith, lbl_col.clone());
    d.text_styled(COLS[3] - 2.0, b, f, Align::Right, "sin IVA", face, monolith, lbl_col.clone());
    d.text_styled(COLS[4] - 2.0, a, f, Align::Right, "Precio", face, monolith, lbl_col.clone());
    d.text_styled(COLS[4] - 2.0, b, f, Align::Right, "con IVA", face, monolith, lbl_col.clone());
    d.text_styled(COLS[5] - 2.0, one, f, Align::Right, "IVA %", face, monolith, lbl_col.clone());
    d.text_styled(COLS[6] - 2.0, one, f, Align::Right, "Importe", face, monolith, lbl_col);
    y + h
}

struct Row {
    desc: Vec<String>,
    cells: Vec<String>,
    pad: f32,
}

impl Row {
    fn of(l: &SaleLine, view: VatView, pad: f32) -> Row {
        let c = cols(view);
        let desc = wrap(&l.name, font(BODY, false), c[1] - c[0] - 4.5);
        if view == VatView::None {
            return Row { desc, cells: vec![l.qty.to_string(), fmt(l.unit_cents), fmt(l.total())], pad };
        }
        let net = div_round(l.unit_cents * 10_000, 10_000 + l.vat_bp);
        Row { desc, cells: vec![l.qty.to_string(), fmt(net), fmt(l.unit_cents), fmt_rate(l.vat_bp), fmt(l.total())], pad }
    }

    fn height(&self) -> f32 {
        2.0 * self.pad + self.desc.len().max(1) as f32 * ROW_LEAD
    }
}

fn draw_row(d: &mut Doc, y: f32, r: &Row, cols: &[f32], zebra: bool) -> f32 {
    let pal = d.pal.clone();
    let exec = d.template == "executive";
    let minimal = d.template == "minimal";
    if zebra && !exec && !minimal {
        d.rect_rgb(LEFT, y, RIGHT - LEFT, r.height(), Some(&pal.tint), None, 0.0);
    }
    let f = font(BODY, false);
    let base = |i: usize| y + r.pad + ROW_LEAD * (i as f32 + 0.5) + f.cap() / 2.0;
    for (i, l) in r.desc.iter().enumerate() {
        d.text_color(cols[0] + 2.5, base(i), f, Align::Left, l, pal.ink);
    }
    for (i, c) in r.cells.iter().enumerate().take(cols.len().saturating_sub(2)) {
        let room = cols[i + 2] - cols[i + 1] - 3.0;
        let w = f.width(c);
        let g = if w > room { font(BODY * room / w, false) } else { f };
        d.text_color(cols[i + 2] - 2.0, base(0), g, Align::Right, c, pal.ink);
    }
    let bottom = y + r.height();
    d.line_color(LEFT, bottom, RIGHT, bottom, 0.12, pal.grid);
    bottom
}

// Under the table on the right: clean VAT summary, prominent TOTAL, payment method.
fn totals(d: &mut Doc, y: f32, rec: &TicketRecord, vat: &[VatRow], view: VatView) -> f32 {
    let x0 = 100.0;
    let edges = [133.0, 149.0, 171.0, RIGHT - 2.0];
    let (head, f, big) = (font(7.8, true), font(BODY, false), font(16.0, true));
    let tax_lbl = if rec.tax_label.trim().is_empty() { "IVA" } else { rec.tax_label.trim() };
    let exec = d.template == "executive";
    let minimal = d.template == "minimal";
    let pal = d.pal.clone();
    let mut y = y;
    if view == VatView::Full {
        if minimal {
            d.rect_rgb(x0, y, RIGHT - x0, 6.6, Some(&pal.tint), None, 0.0);
        }
        let h_rate = format!("Tipo {tax_lbl}");
        let h_quota = format!("Cuota {tax_lbl}");
        for (e, l) in edges.iter().zip(["Base imponible", h_rate.as_str(), h_quota.as_str(), "Total"]) {
            d.text_color(*e, y + 3.3 + head.cap() / 2.0, head, Align::Right, l, pal.muted);
        }
        y += 6.6;
        d.line_color(x0, y, RIGHT, y, 0.2, pal.border);
        for v in vat {
            for (e, s) in edges.iter().zip([fmt(v.base_cents), fmt_rate(v.vat_bp), fmt(v.vat_cents), fmt(v.total_cents)]) {
                d.text_color(*e, y + 2.6 + f.cap() / 2.0, f, Align::Right, &s, pal.ink);
            }
            y += 5.2;
            d.line_color(x0, y, RIGHT, y, 0.12, pal.grid);
        }
        y += 3.0;
    }
    let face = d.body_face;
    if exec {
        // Editorial Suizo: razor-sharp horizontal rule + bold open typography (no plastic box)
        d.line_color(x0, y, RIGHT, y, 0.75, &pal.accent);
        let base = y + 6.4 + big.cap() / 2.0;
        d.text_styled(x0, base, font(11.0, true), Align::Left, "TOTAL", face, false, Some(pal.ink.to_string()));
        d.text_styled(RIGHT - 1.0, base, big, Align::Right, &format!("{} €", fmt(rec.total_cents)), face, false, Some(pal.accent.clone()));
        y += 11.4;
        d.line_color(x0, y, RIGHT, y, 0.22, pal.border);
    } else if minimal {
        // Atelier Clásico: crisp sharp-cornered solid accent TOTAL bar
        d.rect_rgb(x0, y, RIGHT - x0, 10.6, Some(&pal.accent), None, 0.0);
        let base = y + 5.3 + font(14.0, true).cap() / 2.0;
        d.text_styled(x0 + 3.5, base, font(13.0, true), Align::Left, "TOTAL", face, true, None);
        d.text_styled(RIGHT - 3.0, base, font(14.5, true), Align::Right, &format!("{} €", fmt(rec.total_cents)), face, true, None);
        y += 10.6;
    } else {
        // Contemporáneo: architectural outlined TOTAL box with subtle stone fill
        d.rect_rgb(x0, y, RIGHT - x0, 11.0, Some(&pal.tint), Some(&pal.accent), 0.0);
        let base = y + 5.5 + font(14.5, true).cap() / 2.0;
        d.text_styled(x0 + 3.5, base, font(11.5, true), Align::Left, "TOTAL", face, false, Some(pal.ink.to_string()));
        d.text_styled(RIGHT - 3.0, base, font(15.5, true), Align::Right, &format!("{} €", fmt(rec.total_cents)), face, false, Some(pal.accent.clone()));
        y += 11.0;
    }
    let pay = font(9.0, false);
    let tax_note = rec.tax_note.trim();
    if !tax_note.is_empty() {
        d.text_color(RIGHT - 1.0, y + 5.0, pay, Align::Right, tax_note, pal.slate);
        y += 5.0;
    } else if view == VatView::Note {
        d.text_color(RIGHT - 1.0, y + 5.0, pay, Align::Right, &format!("{tax_lbl} incluido"), pal.slate);
        y += 5.0;
    }
    let label = if rec.kind == "refund" { "Forma de devolución" } else { "Forma de pago" };
    d.text_color(RIGHT - 1.0, y + 5.0, pay, Align::Right, &format!("{label}: {}", method_label(&rec.payment.method)), pal.slate);
    y += 6.5;
    if rec.payment.method == "mixed" {
        if let Some(sp) = rec.payment.splits {
            let small = font(8.3, false);
            for (lbl, c) in [
                ("Efectivo", sp.cash_cents),
                ("Tarjeta", sp.card_cents),
                ("Bizum", sp.bizum_cents),
                ("Transferencia", sp.transfer_cents),
            ] {
                if c != 0 {
                    d.text_color(RIGHT - 1.0, y + 3.5, small, Align::Right, &format!("{lbl}: {} €", fmt(c)), pal.muted);
                    y += 4.2;
                }
            }
        }
    }
    y
}

// Quiet, borderless Observaciones & optional IBAN payment info beside totals.
fn note_and_iban(d: &mut Doc, y: f32, text: &str, iban: &str) -> f32 {
    let text = text.trim();
    let iban = iban.trim();
    let pal = d.pal.clone();
    let (head, f) = (font(7.6, true), font(8.6, false));
    let mut cur = y;
    if !text.is_empty() {
        let lines = wrap(text, f, 76.0);
        let h = head.lead() + 0.8 + lines.len() as f32 * f.lead();
        d.line_color(LEFT, cur + 0.5, LEFT, cur + h - 0.5, 0.35, pal.border);
        d.text_color(LEFT + 3.5, cur + head.ascent(), head, Align::Left, "Observaciones", pal.muted);
        cur += head.lead() + 0.8;
        for l in &lines {
            d.text_color(LEFT + 3.5, cur + f.ascent(), f, Align::Left, l, pal.slate);
            cur += f.lead();
        }
        cur += 4.5;
    }
    if !iban.is_empty() {
        let lines = wrap(iban, f, 75.0);
        let h = head.lead() + 0.8 + lines.len() as f32 * f.lead();
        d.line_color(LEFT, cur + 0.5, LEFT, cur + h - 0.5, 0.65, &pal.accent);
        d.text_color(LEFT + 3.5, cur + head.ascent(), head, Align::Left, "Datos de pago / IBAN", &pal.accent);
        let mut iy = cur + head.lead() + 0.8;
        for l in &lines {
            d.text_color(LEFT + 3.5, iy + f.ascent(), f, Align::Left, l, pal.ink);
            iy += f.lead();
        }
        cur += h;
    }
    cur
}

// The shop's terms at the foot of the last page, or after the totals when
// they do not fit there, onto more pages if they must.
fn terms(d: &mut Doc, y: f32, text: &str) {
    let f = font(8.0, false);
    let lines = wrap(text.trim(), f, RIGHT - LEFT);
    if lines.is_empty() {
        return;
    }
    let h = lines.len() as f32 * f.lead();
    let mut y = if y + 8.0 + h <= BOTTOM {
        BOTTOM - h
    } else if y + 8.0 + f.lead() <= BOTTOM {
        y + 8.0
    } else {
        d.sheet() + 2.0
    };
    d.line(LEFT, y - 2.0, RIGHT, y - 2.0, 0.1);
    for l in &lines {
        if y + f.lead() > BOTTOM {
            y = d.sheet();
        }
        d.text(LEFT, y + f.ascent(), f, Align::Left, l);
        y += f.lead();
    }
}

// The pages of a full invoice. Rows that do not fit go on to another page
// under the table's heading again; the totals only come on the last, which
// always keeps at least the last row with them.
// The page Ajustes prints to try the A4 printer: the shop's own header, a
// customer and a phone, marked as a test so it can never pass for an invoice.
pub fn sample(s: &Settings) -> TicketRecord {
    let mut lines = vec![SaleLine {
        name: "Teléfono de ejemplo · IMEI 350000000000000".into(),
        qty: 1,
        unit_cents: 19_900,
        vat_bp: s.default_vat_bp,
        ..SaleLine::default()
    }];
    lines.extend(crate::tickets::sample_lines(s.default_vat_bp));
    let t = compute(&lines);
    TicketRecord {
        id: 0,
        kind: "sale".into(),
        number: "PRUEBA".into(),
        issued_at: crate::tickets::now(),
        user_name: String::new(),
        total_cents: t.total_cents,
        item_count: t.item_count,
        payment: Payment { method: "card".into(), tendered_cents: t.total_cents, change_cents: 0, machine: None, splits: None },
        voided_at: None,
        voided_by: None,
        void_reason: None,
        refund_of: None,
        refund_reason: None,
        refunds: Vec::new(),
        lines,
        vat: t.vat,
        prints: Vec::new(),
        payment_changes: Vec::new(),
        shop: ShopInfo::from_settings_for(s, true),
        customer: Some(Customer { name: "Cliente de prueba".into(), nif: "B12345674".into(), address: "Calle Mayor, 1\n17600 Figueres".into(), ..Customer::default() }),
        training: true,
        qr: None,
        aeat: None,
        bill: true,
        replaces: None,
        replaced_by: None,
        note: None,
        doc_title: String::new(),
        tax_label: String::new(),
        tax_note: String::new(),
    }
}

#[cfg(not(windows))]
pub fn print(_printer: &str, _sheets: &[Sheet], _copies: u32) -> crate::error::Result<()> {
    crate::error::fail("E_PRINT:printing needs Windows")
}

pub fn invoice(rec: &TicketRecord, logo: Option<&Logo>, opts: &InvoiceOpts) -> Vec<Sheet> {
    let title = title(rec);
    // A bill says how it shows its VAT. One from before 1.13 does not: an
    // invoice with a customer always stated the VAT of each rate, a simple
    // one when Ajustes asked for it.
    let view = rec.shop.vat.unwrap_or(if opts.vat_table || rec.customer.as_ref().is_some_and(Customer::is_fiscal) { VatView::Full } else { VatView::Note });
    let cols = cols(view);
    let mut banner = Vec::new();
    if rec.training {
        banner.push("PRUEBA · SIN VALIDEZ");
    }
    if rec.voided_at.is_some() {
        banner.push("ANULADA");
    }
    let copy = if opts.copy { " · COPIA" } else { "" };
    let (name_face, body_face) = match opts.font.as_str() {
        "serif" => (FontFace::Serif, FontFace::Serif),
        "mono" => (FontFace::Mono, FontFace::Mono),
        "editorial" => (FontFace::Serif, FontFace::Sans),
        _ => (FontFace::Sans, FontFace::Sans),
    };
    let template = match opts.template.as_str() {
        "minimal" => "minimal",
        "classic" => "classic",
        "nordic" => "nordic",
        "monolith" => "monolith",
        _ => "executive",
    };
    let pal = Palette::from_hex(&opts.accent);
    let mut d = Doc {
        sheets: Vec::new(),
        banner: banner.join(" · "),
        shop: names(&rec.shop).0.to_string(),
        title: format!("{title} {}{copy}", rec.number),
        name_face,
        body_face,
        template: template.to_string(),
        pal: pal.clone(),
    };
    let y = d.sheet();
    let y = head(&mut d, y, rec, logo, opts.copy, opts.uppercase_name, &opts.header_note_extra);
    let y = customer(&mut d, y, rec);
    let mut table_top = table_head(&mut d, y, view);
    let mut y = table_top;

    let combined_terms = match (opts.terms.trim(), opts.footer_note_extra.trim()) {
        ("", "") => String::new(),
        (a, "") => a.to_string(),
        ("", b) => b.to_string(),
        (a, b) => format!("{a}\n{b}"),
    };
    // a reprint shows the VAT stored when the ticket was issued
    let vat = if rec.vat.is_empty() { compute(&rec.lines).vat } else { rec.vat.clone() };
    let words = rec.note.as_deref().unwrap_or_default();
    let iban = opts.iban.trim();
    // the totals and the note/IBAN stand side by side: the taller one counts
    let tail = totals(&mut Doc::scratch(), 0.0, rec, &vat, view).max(note_and_iban(&mut Doc::scratch(), 0.0, words, iban));
    let terms_h = {
        let f = font(8.0, false);
        let n = wrap(combined_terms.trim(), f, RIGHT - LEFT).len();
        if n == 0 { 0.0 } else { n as f32 * f.lead() + 5.0 }
    };
    let row_pad = if rec.lines.len() <= 20 { 1.7 } else { ROW_PAD };
    let mut rows: Vec<Row> = rec.lines.iter().map(|l| Row::of(l, view, row_pad)).collect();
    if rows.is_empty() {
        rows.push(Row { desc: vec!["(sin artículos)".into()], cells: Vec::new(), pad: row_pad });
    }
    let mut fresh = true;
    for (i, r) in rows.iter().enumerate() {
        let need = r.height() + if i + 1 == rows.len() { GAP + tail } else { 0.0 };
        if !fresh && y + need > BOTTOM {
            y = d.sheet();
            table_top = table_head(&mut d, y, view);
            y = table_top;
        }
        y = draw_row(&mut d, y, r, cols, i % 2 == 1);
        fresh = false;
    }
    if y + GAP + tail > BOTTOM {
        y = d.sheet();
    } else if y > table_top {
        // Extend the clean architectural table rhythm down to the summary dock
        // so short bills look balanced and composed instead of empty at the bottom.
        let anchor_y = (BOTTOM - terms_h - tail - GAP - 5.0).max(y);
        if template == "minimal" || template == "monolith" {
            d.rect_rgb(LEFT, table_top, RIGHT - LEFT, anchor_y - table_top, None, Some(pal.border), 0.0);
        } else if template == "executive" {
            if anchor_y > y + 4.0 {
                for &cx in &cols[1..cols.len() - 1] {
                    d.line_color(cx, table_top, cx, anchor_y, 0.08, pal.grid);
                }
            }
            d.line_color(LEFT, anchor_y, RIGHT, anchor_y, 0.35, &pal.accent);
        } else if anchor_y > y + 4.0 {
            d.line_color(LEFT, anchor_y, RIGHT, anchor_y, 0.25, pal.border);
        }
        y = anchor_y;
    }
    let under = note_and_iban(&mut d, y + GAP, words, iban);
    let y = totals(&mut d, y + GAP, rec, &vat, view).max(under);
    terms(&mut d, y, &combined_terms);

    let n = d.sheets.len();
    // Only show "Página X de N" on multi-page invoices; single-page bills stay clutter-free.
    if n > 1 {
        for (i, s) in d.sheets.iter_mut().enumerate() {
            let text = format!("Página {} de {n}", i + 1);
            s.items.push(Mark::Text {
                x: PAGE_W / 2.0,
                y: FOOT,
                pt: 8.0,
                bold: false,
                align: Align::Center,
                text,
                face: body_face,
                invert: false,
                color: Some(pal.muted.to_string()),
            });
        }
    }
    d.sheets
}

// ------------------------------------------------ full-page A4 sales sheet

const R_LEFT: f32 = 12.0;
const R_RIGHT: f32 = 198.0; // 186 mm usable width
const R_BOTTOM: f32 = 281.0;

fn clamp_text(text: &str, f: Font, max_w: f32) -> String {
    let cleaned = clean(text);
    if f.width(&cleaned) <= max_w {
        return cleaned;
    }
    let mut out = String::new();
    for ch in cleaned.chars() {
        let mut try_s = out.clone();
        try_s.push(ch);
        try_s.push('…');
        if f.width(&try_s) > max_w {
            break;
        }
        out.push(ch);
    }
    if out.is_empty() {
        "…".into()
    } else {
        out.push('…');
        out
    }
}

fn report_pay_label(s: &Settings, r: &crate::book::Row) -> String {
    if let Some(sp) = r.splits {
        return crate::layout::mixed_summary(s, &sp, r.machine);
    }
    let base = method_label(&r.method);
    if let Some(m) = r.machine {
        if r.source == "recharge" || r.method != "card" || s.several_machines() {
            return if r.method == "card" && r.source != "recharge" {
                s.machine_name(m).to_string()
            } else {
                format!("{base} · {}", s.machine_name(m))
            };
        }
    }
    base.to_string()
}

fn report_table_head(d: &mut Doc, y: f32, pal: &Palette) -> f32 {
    let cols = [R_LEFT, 32.0, 60.0, 126.0, 158.0, 177.0, R_RIGHT];
    let h = 6.8;
    d.rect_rgb(R_LEFT, y, R_RIGHT - R_LEFT, h, Some(&pal.accent), None, 0.0);
    let f = font(7.3, true);
    let mid = y + h / 2.0 + f.cap() / 2.0;
    let face = d.body_face;
    d.text_styled(cols[0] + 1.8, mid, f, Align::Left, "Fecha / Hora", face, true, None);
    d.text_styled(cols[1] + 1.8, mid, f, Align::Left, "Nº / Tipo", face, true, None);
    d.text_styled(cols[2] + 1.8, mid, f, Align::Left, "Concepto", face, true, None);
    d.text_styled(cols[3] + 1.8, mid, f, Align::Left, "Pago / Máquina", face, true, None);
    d.text_styled(cols[4] + 1.8, mid, f, Align::Left, "Cajero", face, true, None);
    d.text_styled(cols[6] - 1.8, mid, f, Align::Right, "Importe", face, true, None);
    y + h
}

#[allow(clippy::too_many_arguments)]
pub fn report_sheets(
    sum: &crate::reports::Summary,
    day: &crate::book::Summary,
    rows: &[crate::book::Row],
    from: &str,
    to: &str,
    s: &Settings,
    user: &str,
    detail: bool,
) -> Vec<Sheet> {
    let pal = Palette::from_hex(&s.bill_accent);
    let (name_face, body_face) = match s.bill_font.as_str() {
        "serif" => (FontFace::Serif, FontFace::Serif),
        "mono" => (FontFace::Mono, FontFace::Mono),
        "editorial" => (FontFace::Serif, FontFace::Sans),
        _ => (FontFace::Sans, FontFace::Sans),
    };
    let one_day = from == to;
    let period_txt = if one_day {
        format!("Día {}", date(from))
    } else {
        format!("Del {} al {}", date(from), date(to))
    };
    let doc_title = if detail { "HOJA DE VENTAS" } else { "RESUMEN DE VENTAS" };
    let shop = if s.shop_name.trim().is_empty() { "Tiquet" } else { s.shop_name.trim() };
    let printed = datetime(&crate::tickets::now());

    let mut d = Doc {
        sheets: Vec::new(),
        banner: String::new(),
        shop: shop.to_string(),
        title: format!("{doc_title} · {period_txt}"),
        name_face,
        body_face,
        template: "executive".into(),
        pal: pal.clone(),
    };
    d.sheets.push(Sheet::default());
    let mut y = 12.5;

    // Header bar
    d.text_styled(R_LEFT, y + 5.8, font(16.5, true), Align::Left, shop, name_face, false, Some(pal.ink.to_string()));
    let mut ly = y + 10.2;
    if !s.shop_nif.trim().is_empty() {
        d.text_color(R_LEFT, ly, font(8.0, false), Align::Left, &format!("NIF: {}", s.shop_nif.trim()), pal.muted);
        ly += 3.8;
    }
    if let (Some(a), Some(b)) = (&sum.first_number, &sum.last_number) {
        d.text_color(R_LEFT, ly, font(7.8, false), Align::Left, &format!("Tickets: {a} → {b}"), pal.slate);
        ly += 3.6;
    }

    d.text_styled(R_RIGHT, y + 5.4, font(14.0, true), Align::Right, doc_title, name_face, false, Some(pal.accent.clone()));
    d.text_color(R_RIGHT, y + 9.8, font(9.0, true), Align::Right, &period_txt, pal.ink);
    d.text_color(R_RIGHT, y + 13.6, font(7.6, false), Align::Right, &format!("Impreso: {printed} · {user}"), pal.muted);

    y = ly.max(y + 15.2) + 1.5;
    d.line_color(R_LEFT, y, R_RIGHT, y, 0.8, &pal.accent);
    y += 4.5;

    // 5 Executive KPI Cards across 186 mm
    let gap = 2.5;
    let cw = (R_RIGHT - R_LEFT - gap * 4.0) / 5.0;
    let ch = 15.5;
    let others = day.recharge_cents + day.bizum_cents + day.other_cents;
    let kpis = [
        ("TOTAL VENTAS", format!("{} €", fmt(sum.total_cents)), format!("{} ventas · {} uds", sum.tickets, sum.items), false),
        ("EFECTIVO", format!("{} €", fmt(day.cash_cents)), format!("Caja neta: {} €", fmt(day.drawer_cents)), false),
        ("TARJETA", format!("{} €", fmt(day.card_cents)), format!("{} máquina(s)", day.machines.len().max(1)), false),
        ("RECARGAS / OTROS", format!("{} €", fmt(others)), format!("{} recargas", day.recharge_count), false),
        ("QUEDA (NETO)", format!("{} €", fmt(day.net_cents)), format!("Gastos: {} €", fmt(-day.expense_cents)), true),
    ];
    for (i, (lbl, val, sub, strong)) in kpis.iter().enumerate() {
        let kx = R_LEFT + i as f32 * (cw + gap);
        d.rect_rgb(kx, y, cw, ch, Some(if *strong { &pal.tint_mid } else { &pal.tint }), Some(if *strong { &pal.accent } else { pal.border }), 0.8);
        d.text_color(kx + 2.8, y + 4.2, font(6.4, true), Align::Left, lbl, pal.muted);
        d.text_styled(kx + 2.8, y + 9.8, font(11.0, true), Align::Left, val, body_face, false, Some(if *strong { pal.accent.clone() } else { pal.ink.to_string() }));
        d.text_color(kx + 2.8, y + 13.6, font(6.8, false), Align::Left, &clamp_text(sub, font(6.8, false), cw - 5.0), pal.slate);
    }
    y += ch + 5.0;

    // 2-Column Breakdown Band: Left = Payment methods & machines; Right = VAT & extras
    let col_gap = 6.0;
    let lw = (R_RIGHT - R_LEFT - col_gap) / 2.0; // 90 mm
    let lx = R_LEFT;
    let rx = R_LEFT + lw + col_gap;
    let mut ly = y;
    let mut ry = y;
    let h_f = font(7.4, true);
    let b_f = font(7.9, false);
    let b_b = font(7.9, true);

    d.text_color(lx, ly + h_f.ascent(), h_f, Align::Left, "FORMAS DE PAGO Y MÁQUINAS", &pal.accent);
    ly += 3.8;
    d.line_color(lx, ly, lx + lw, ly, 0.35, &pal.accent);
    ly += 3.8;
    for m in &sum.by_method {
        d.text_color(lx + 1.0, ly, b_f, Align::Left, &format!("{} ({})", method_label(&m.method), m.count), pal.ink);
        d.text_color(lx + lw - 1.0, ly, b_b, Align::Right, &format!("{} €", fmt(m.total_cents)), pal.ink);
        ly += 4.3;
    }
    if !day.machines.is_empty() {
        ly += 1.2;
        d.line_color(lx, ly - 1.8, lx + lw, ly - 1.8, 0.14, pal.grid);
        for m in &day.machines {
            let name = s.machine_name(m.id);
            let total = m.sales_cents + m.recharge_cents;
            let extra = if m.recharge_cents != 0 {
                format!("V: {} · R: {}", fmt(m.sales_cents), fmt(m.recharge_cents))
            } else {
                format!("{} op.", m.count)
            };
            d.text_color(lx + 1.0, ly + 0.5, b_f, Align::Left, &clamp_text(&format!("{name} ({extra})"), b_f, lw - 26.0), pal.slate);
            d.text_color(lx + lw - 1.0, ly + 0.5, b_b, Align::Right, &format!("{} €", fmt(total)), pal.ink);
            ly += 4.2;
        }
    }
    if sum.refunds > 0 || sum.discounts > 0 || sum.voided > 0 || day.expense_cents != 0 {
        ly += 1.0;
        d.line_color(lx, ly - 1.8, lx + lw, ly - 1.8, 0.14, pal.grid);
        if sum.refunds > 0 {
            d.text_color(lx + 1.0, ly + 0.5, b_f, Align::Left, &format!("Devoluciones ({})", sum.refunds), pal.slate);
            d.text_color(lx + lw - 1.0, ly + 0.5, b_f, Align::Right, &format!("{} €", fmt(sum.refund_cents)), pal.ink);
            ly += 4.0;
        }
        if sum.discounts > 0 {
            d.text_color(lx + 1.0, ly + 0.5, b_f, Align::Left, &format!("Descuentos ({})", sum.discounts), pal.slate);
            d.text_color(lx + lw - 1.0, ly + 0.5, b_f, Align::Right, &format!("{} €", fmt(sum.discount_cents)), pal.ink);
            ly += 4.0;
        }
        if day.expense_cents != 0 {
            d.text_color(lx + 1.0, ly + 0.5, b_f, Align::Left, "Total gastos (compras / comisiones)", pal.slate);
            d.text_color(lx + lw - 1.0, ly + 0.5, b_f, Align::Right, &format!("{} €", fmt(-day.expense_cents)), pal.ink);
            ly += 4.0;
        }
        if sum.voided > 0 {
            d.text_color(lx + 1.0, ly + 0.5, b_f, Align::Left, "Tickets anulados", pal.muted);
            d.text_color(lx + lw - 1.0, ly + 0.5, b_f, Align::Right, &sum.voided.to_string(), pal.muted);
            ly += 4.0;
        }
    }

    // Right column: VAT Breakdown + Margin
    d.text_color(rx, ry + h_f.ascent(), h_f, Align::Left, "DESGLOSE DE IVA", &pal.accent);
    ry += 3.8;
    d.line_color(rx, ry, rx + lw, ry, 0.35, &pal.accent);
    ry += 3.8;
    let ve = [rx + 1.0, rx + 40.0, rx + 54.0, rx + 72.0, rx + lw - 1.0];
    if sum.vat.is_empty() {
        d.text_color(ve[0], ry, b_f, Align::Left, "Sin datos de IVA en el periodo.", pal.muted);
        ry += 4.5;
    } else {
        d.text_color(ve[0], ry, font(7.0, true), Align::Left, "Tipo", pal.muted);
        d.text_color(ve[1], ry, font(7.0, true), Align::Right, "Base", pal.muted);
        d.text_color(ve[3], ry, font(7.0, true), Align::Right, "Cuota", pal.muted);
        d.text_color(ve[4], ry, font(7.0, true), Align::Right, "Total", pal.muted);
        ry += 3.8;
        for v in &sum.vat {
            d.text_color(ve[0], ry, b_f, Align::Left, &fmt_rate(v.vat_bp), pal.ink);
            d.text_color(ve[1], ry, b_f, Align::Right, &fmt(v.base_cents), pal.ink);
            d.text_color(ve[3], ry, b_f, Align::Right, &fmt(v.vat_cents), pal.ink);
            d.text_color(ve[4], ry, b_b, Align::Right, &fmt(v.total_cents), pal.ink);
            ry += 4.2;
        }
    }
    if sum.cost_cents > 0 {
        ry += 1.5;
        d.line_color(rx, ry - 1.8, rx + lw, ry - 1.8, 0.14, pal.grid);
        d.text_color(rx + 1.0, ry + 0.5, b_f, Align::Left, &format!("Coste mercancía: {} €", fmt(sum.cost_cents)), pal.slate);
        d.text_color(rx + lw - 1.0, ry + 0.5, b_b, Align::Right, &format!("Margen: {} €", fmt(sum.margin_cents)), pal.ink);
        ry += 4.4;
    }

    y = ly.max(ry) + 4.5;

    // Multi-day breakdown when printing a summary-only range report
    if !detail && !one_day && !sum.by_day.is_empty() {
        d.text_color(R_LEFT, y + h_f.ascent(), h_f, Align::Left, "RESUMEN POR DÍA / MES", &pal.accent);
        y += 4.2;
        d.line_color(R_LEFT, y, R_RIGHT, y, 0.35, &pal.accent);
        y += 4.2;
        for (i, dr) in sum.by_day.iter().enumerate() {
            if y + 4.6 > R_BOTTOM {
                d.sheets.push(Sheet::default());
                y = 14.0;
                d.text_color(R_LEFT, y, font(8.0, true), Align::Left, &format!("{shop} · {doc_title} · {period_txt}"), pal.muted);
                y += 4.5;
                d.line_color(R_LEFT, y, R_RIGHT, y, 0.3, pal.border);
                y += 4.5;
            }
            if i % 2 == 1 {
                d.rect_rgb(R_LEFT, y - 2.9, R_RIGHT - R_LEFT, 4.4, Some(&pal.tint), None, 0.0);
            }
            let lbl = if dr.date.len() == 10 { date(&dr.date) } else { dr.date.clone() };
            d.text_color(R_LEFT + 2.0, y, b_f, Align::Left, &lbl, pal.ink);
            d.text_color(R_LEFT + 95.0, y, b_f, Align::Right, &format!("{} tickets", dr.count), pal.slate);
            d.text_color(R_RIGHT - 2.0, y, b_b, Align::Right, &format!("{} €", fmt(dr.total_cents)), pal.ink);
            y += 4.4;
        }
    }

    // Full chronological transaction ledger (like a card-terminal batch statement)
    if detail {
        let mut live: Vec<&crate::book::Row> = rows.iter().filter(|r| !r.gone).collect();
        live.sort_by(|a, b| a.at.cmp(&b.at).then_with(|| a.id.cmp(&b.id)));
        let total_ops = live.len();
        d.text_color(R_LEFT, y + h_f.ascent(), h_f, Align::Left, &format!("DETALLE DE OPERACIONES ({total_ops})"), &pal.accent);
        y += 4.4;
        if y + 14.0 > R_BOTTOM {
            d.sheets.push(Sheet::default());
            y = 14.0;
            d.text_color(R_LEFT, y, font(8.0, true), Align::Left, &format!("{shop} · {doc_title} · {period_txt}"), pal.muted);
            y += 4.0;
        }
        y = report_table_head(&mut d, y, &pal);
        let cols = [R_LEFT, 32.0, 60.0, 126.0, 158.0, 177.0, R_RIGHT];
        let rf = font(7.35, false);
        let rb = font(7.35, true);
        if live.is_empty() {
            d.text_color(R_LEFT + 2.0, y + 5.2, b_f, Align::Left, "No hay operaciones registradas en este periodo.", pal.muted);
            y += 8.0;
        } else {
            for (i, r) in live.iter().enumerate() {
                let concept_lines = wrap(if r.concept.trim().is_empty() { "—" } else { r.concept.trim() }, rf, cols[3] - cols[2] - 3.6);
                let show_lines: Vec<String> = concept_lines.into_iter().take(2).collect();
                let rh = (show_lines.len().max(1) as f32 * 3.15 + 1.8).max(4.8);
                if y + rh > R_BOTTOM {
                    d.sheets.push(Sheet::default());
                    y = 14.0;
                    d.text_color(R_LEFT, y, font(8.0, true), Align::Left, &format!("{shop} · {doc_title} · {period_txt}"), pal.muted);
                    y += 3.5;
                    y = report_table_head(&mut d, y, &pal);
                }
                if i % 2 == 1 {
                    d.rect_rgb(R_LEFT, y, R_RIGHT - R_LEFT, rh, Some(&pal.tint), None, 0.0);
                }
                let when = if one_day {
                    if r.at.len() >= 16 && r.at.is_char_boundary(16) { r.at[11..16].to_string() } else { r.at.clone() }
                } else if r.at.len() >= 16 && r.at.is_char_boundary(16) {
                    format!("{}/{} {}", &r.at[8..10], &r.at[5..7], &r.at[11..16])
                } else {
                    r.at.clone()
                };
                let tag = r.number.as_deref().unwrap_or(match r.source {
                    "recharge" => "Recarga",
                    "expense" => "Gasto",
                    _ => "Venta",
                });
                let pay = report_pay_label(s, r);
                let amt_str = format!("{} €", fmt(r.cents));
                let first_base = y + 3.4;
                d.text_color(cols[0] + 1.8, first_base, rf, Align::Left, &clamp_text(&when, rf, cols[1] - cols[0] - 2.6), pal.slate);
                d.text_color(cols[1] + 1.8, first_base, rf, Align::Left, &clamp_text(tag, rf, cols[2] - cols[1] - 2.6), pal.ink);
                for (li, ln) in show_lines.iter().enumerate() {
                    d.text_color(cols[2] + 1.8, first_base + li as f32 * 3.15, rf, Align::Left, ln, pal.ink);
                }
                d.text_color(cols[3] + 1.8, first_base, rf, Align::Left, &clamp_text(&pay, rf, cols[4] - cols[3] - 2.6), pal.slate);
                d.text_color(cols[4] + 1.8, first_base, rf, Align::Left, &clamp_text(&r.by_name, rf, cols[5] - cols[4] - 2.6), pal.muted);
                d.text_color(cols[6] - 1.8, first_base, if r.refund || r.source == "expense" { rb } else { rf }, Align::Right, &amt_str, pal.ink);
                y += rh;
                d.line_color(R_LEFT, y, R_RIGHT, y, 0.1, pal.grid);
            }
        }
        // Final summary bar
        if y + 10.0 > R_BOTTOM {
            d.sheets.push(Sheet::default());
            y = 16.0;
        }
        y += 2.0;
        d.rect_rgb(R_LEFT, y, R_RIGHT - R_LEFT, 7.6, Some(&pal.tint_mid), Some(&pal.accent), 0.0);
        let mid = y + 3.8 + font(8.5, true).cap() / 2.0;
        d.text_color(R_LEFT + 3.0, mid, font(8.5, true), Align::Left, &format!("Total operaciones: {total_ops}"), pal.ink);
        d.text_color(R_RIGHT - 3.0, mid, font(9.5, true), Align::Right, &format!("TOTAL NETO: {} €", fmt(day.net_cents)), &pal.accent);
    }

    let n = d.sheets.len();
    if n > 1 {
        for (i, sh) in d.sheets.iter_mut().enumerate() {
            sh.items.push(Mark::Text {
                x: PAGE_W / 2.0,
                y: FOOT,
                pt: 7.8,
                bold: false,
                align: Align::Center,
                text: format!("Página {} de {n}", i + 1),
                face: body_face,
                invert: false,
                color: Some(pal.muted.to_string()),
            });
        }
    }
    d.sheets
}

// --- PDF ---------------------------------------------------------------

fn num(v: f32) -> String {
    format!("{v:.2}")
}

// mm from the top left to points from the bottom left
fn pdf_x(mm: f32) -> String {
    num(mm / PT)
}

fn pdf_y(mm: f32) -> String {
    num((PAGE_H - mm) / PT)
}

// WinAnsi bytes as they are; only ( ) and \ need a backslash
fn literal(s: &str) -> Vec<u8> {
    let mut out = vec![b'('];
    for b in ansi(s) {
        if matches!(b, b'(' | b')' | b'\\') {
            out.push(b'\\');
        }
        out.push(b);
    }
    out.push(b')');
    out
}

fn image_ok(bits: &[u8], px_w: u32, px_h: u32) -> bool {
    px_w > 0 && px_h > 0 && bits.len() == (px_w as usize).div_ceil(8) * px_h as usize
}

fn rounded_rect_path(x: f32, y: f32, w: f32, h: f32, r: f32) -> String {
    let r = r.min(w / 2.0).min(h / 2.0).max(0.0);
    if r <= 0.01 {
        return format!("{} {} {} {} re", pdf_x(x), pdf_y(y + h), num(w / PT), num(h / PT));
    }
    let k = r * 0.552_284_8;
    let x0 = x;
    let x1 = x + w;
    let yt = y;
    let yb = y + h;
    format!(
        "{} {} m {} {} l {} {} {} {} {} {} c {} {} l {} {} {} {} {} {} c {} {} l {} {} {} {} {} {} c {} {} l {} {} {} {} {} {} c h",
        pdf_x(x0 + r), pdf_y(yt),
        pdf_x(x1 - r), pdf_y(yt),
        pdf_x(x1 - r + k), pdf_y(yt), pdf_x(x1), pdf_y(yt + r - k), pdf_x(x1), pdf_y(yt + r),
        pdf_x(x1), pdf_y(yb - r),
        pdf_x(x1), pdf_y(yb - r + k), pdf_x(x1 - r + k), pdf_y(yb), pdf_x(x1 - r), pdf_y(yb),
        pdf_x(x0 + r), pdf_y(yb),
        pdf_x(x0 + r - k), pdf_y(yb), pdf_x(x0), pdf_y(yb - r + k), pdf_x(x0), pdf_y(yb - r),
        pdf_x(x0), pdf_y(yt + r),
        pdf_x(x0), pdf_y(yt + r - k), pdf_x(x0 + r - k), pdf_y(yt), pdf_x(x0 + r), pdf_y(yt),
    )
}

// a page's content stream, and its images as XObjects named /Im1, /Im2...
fn page(s: &Sheet) -> (Vec<u8>, Vec<Vec<u8>>) {
    let mut out = Vec::new();
    let mut images = Vec::new();
    // filled rectangles one after another (a QR's modules) are one path,
    // filled once: filled one by one, readers show hairlines between them
    let mut open: Option<f32> = None;
    let close = |out: &mut Vec<u8>, open: &mut Option<f32>| {
        if open.take().is_some() {
            out.extend_from_slice(b"f Q\n");
        }
    };
    for m in &s.items {
        if let Mark::Rect { x, y, w, h, fill: Some(g), stroke: false, fill_rgb: None, stroke_rgb: None, radius } = m {
            if *radius <= 0.01 {
                if open != Some(*g) {
                    close(&mut out, &mut open);
                    out.extend(format!("q {:.3} g\n", g.clamp(0.0, 1.0)).bytes());
                    open = Some(*g);
                }
                out.extend(format!("{} {} {} {} re\n", pdf_x(*x), pdf_y(y + h), num(w / PT), num(h / PT)).bytes());
                continue;
            }
        }
        close(&mut out, &mut open);
        match m {
            Mark::Text { x, y, pt, bold, align, text, face, invert, color } => {
                let w = text_width_mm(text, *pt, *bold);
                let left = match align {
                    Align::Left => *x,
                    Align::Right => x - w,
                    Align::Center => x - w / 2.0,
                };
                let f = match (face, *bold) {
                    (FontFace::Serif, false) => "F3",
                    (FontFace::Serif, true) => "F4",
                    (FontFace::Mono, false) => "F5",
                    (FontFace::Mono, true) => "F6",
                    (FontFace::Sans, false) => "F1",
                    (FontFace::Sans, true) => "F2",
                };
                let rgb = color.as_deref().and_then(parse_hex_f32);
                let colored = *invert || rgb.is_some();
                if *invert {
                    out.extend_from_slice(b"q 1 g ");
                } else if let Some((r, g, b)) = rgb {
                    out.extend(format!("q {r:.3} {g:.3} {b:.3} rg ").bytes());
                }
                out.extend(format!("BT /{f} {} Tf {} {} Td ", num(*pt), pdf_x(left), pdf_y(*y)).bytes());
                out.extend(literal(text));
                out.extend_from_slice(b" Tj ET");
                if colored {
                    out.extend_from_slice(b" Q");
                }
                out.push(b'\n');
            }
            Mark::Line { x1, y1, x2, y2, width, color } => {
                if let Some((r, g, b)) = color.as_deref().and_then(parse_hex_f32) {
                    let line = format!("q {r:.3} {g:.3} {b:.3} RG {} w {} {} m {} {} l S Q\n", num(width / PT), pdf_x(*x1), pdf_y(*y1), pdf_x(*x2), pdf_y(*y2));
                    out.extend(line.bytes());
                } else {
                    let line = format!("{} w {} {} m {} {} l S\n", num(width / PT), pdf_x(*x1), pdf_y(*y1), pdf_x(*x2), pdf_y(*y2));
                    out.extend(line.bytes());
                }
            }
            Mark::Rect { x, y, w, h, fill, stroke, fill_rgb, stroke_rgb, radius } => {
                let path = rounded_rect_path(*x, *y, *w, *h, *radius);
                let f_rgb = fill_rgb.as_deref().and_then(parse_hex_f32);
                let s_rgb = stroke_rgb.as_deref().and_then(parse_hex_f32);
                let has_fill = f_rgb.is_some() || fill.is_some();
                let has_stroke = *stroke || s_rgb.is_some();
                if has_fill || has_stroke {
                    out.extend_from_slice(b"q ");
                    if let Some((r, g, b)) = f_rgb {
                        out.extend(format!("{r:.3} {g:.3} {b:.3} rg ").bytes());
                    } else if let Some(g) = fill {
                        out.extend(format!("{:.3} g ", g.clamp(0.0, 1.0)).bytes());
                    }
                    if let Some((r, g, b)) = s_rgb {
                        out.extend(format!("{r:.3} {g:.3} {b:.3} RG ").bytes());
                    }
                    if has_stroke {
                        out.extend(format!("{} w ", num(STROKE / PT)).bytes());
                    }
                    let op = match (has_fill, has_stroke) {
                        (true, true) => "B",
                        (true, false) => "f",
                        (false, true) => "S",
                        _ => "n",
                    };
                    out.extend(format!("{path} {op} Q\n").bytes());
                }
            }
            Mark::Image { x, y, w, h, bits, px_w, px_h } => {
                if !image_ok(bits, *px_w, *px_h) {
                    continue;
                }
                // 1 = black in the raster; /Decode turns it into the gray 0
                let mut img = format!(
                    "<< /Type /XObject /Subtype /Image /Width {px_w} /Height {px_h} /ColorSpace /DeviceGray /BitsPerComponent 1 /Decode [1 0] /Length {} >>\nstream\n",
                    bits.len()
                )
                .into_bytes();
                img.extend_from_slice(bits);
                img.extend_from_slice(b"\nendstream");
                images.push(img);
                let place = format!("q {} 0 0 {} {} {} cm /Im{} Do Q\n", num(w / PT), num(h / PT), pdf_x(*x), pdf_y(y + h), images.len());
                out.extend(place.bytes());
            }
        }
    }
    close(&mut out, &mut open);
    (out, images)
}

// The sheets as an A4 PDF: Helvetica and Helvetica-Bold in WinAnsi, nothing
// embedded but the logo, a few objects and an xref, as pdf.rs writes tickets.
pub fn to_pdf(sheets: &[Sheet], title: &str) -> Vec<u8> {
    let blank = [Sheet::default()];
    let sheets = if sheets.is_empty() { &blank[..] } else { sheets };
    let mut has_serif = false;
    let mut has_mono = false;
    for s in sheets {
        for m in &s.items {
            if let Mark::Text { face, .. } = m {
                match face {
                    FontFace::Serif => has_serif = true,
                    FontFace::Mono => has_mono = true,
                    FontFace::Sans => {}
                }
            }
        }
    }
    let mut font_res = String::from("/F1 3 0 R /F2 4 0 R");
    // 1 catalog, 2 page tree, 3 and 4 the core Helvetica fonts; optional extra
    // fonts are appended only when used so standard Sans PDFs stay minimal
    let mut objects: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        Vec::new(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_vec(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold /Encoding /WinAnsiEncoding >>".to_vec(),
    ];
    if has_serif {
        let r_id = objects.len() + 1;
        objects.push(b"<< /Type /Font /Subtype /Type1 /BaseFont /Times-Roman /Encoding /WinAnsiEncoding >>".to_vec());
        let b_id = objects.len() + 1;
        objects.push(b"<< /Type /Font /Subtype /Type1 /BaseFont /Times-Bold /Encoding /WinAnsiEncoding >>".to_vec());
        font_res.push_str(&format!(" /F3 {r_id} 0 R /F4 {b_id} 0 R"));
    }
    if has_mono {
        let r_id = objects.len() + 1;
        objects.push(b"<< /Type /Font /Subtype /Type1 /BaseFont /Courier /Encoding /WinAnsiEncoding >>".to_vec());
        let b_id = objects.len() + 1;
        objects.push(b"<< /Type /Font /Subtype /Type1 /BaseFont /Courier-Bold /Encoding /WinAnsiEncoding >>".to_vec());
        font_res.push_str(&format!(" /F5 {r_id} 0 R /F6 {b_id} 0 R"));
    }
    let mut kids = Vec::new();
    for s in sheets {
        let (body, images) = page(s);
        let page_id = objects.len() + 1;
        let content_id = page_id + 1;
        kids.push(format!("{page_id} 0 R"));
        let xobjects: Vec<String> = (0..images.len()).map(|i| format!("/Im{} {} 0 R", i + 1, content_id + 1 + i)).collect();
        let xobject = if xobjects.is_empty() { String::new() } else { format!(" /XObject << {} >>", xobjects.join(" ")) };
        objects.push(
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {} {}] /Resources << /Font << {font_res} >>{xobject} >> /Contents {content_id} 0 R >>",
                num(PAGE_W / PT),
                num(PAGE_H / PT)
            )
            .into_bytes(),
        );
        let mut stream = format!("<< /Length {} >>\nstream\n", body.len()).into_bytes();
        stream.extend(body);
        stream.extend_from_slice(b"\nendstream");
        objects.push(stream);
        objects.extend(images);
    }
    objects[1] = format!("<< /Type /Pages /Kids [{}] /Count {} >>", kids.join(" "), kids.len()).into_bytes();
    let mut info = b"<< /Producer (Tiquet) /Title ".to_vec();
    info.extend(literal(title));
    info.extend_from_slice(b" >>");
    objects.push(info);

    let mut out = b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(o);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!("trailer\n<< /Size {} /Root 1 0 R /Info {} 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1, objects.len()).as_bytes(),
    );
    out
}

// --- Windows printers ----------------------------------------------------

// Prints the sheets on a Windows printer through its own driver, `copies`
// times (1 to 3), each copy its own document so that duplex never puts one
// copy on the back of another. Nothing is ever asked: a queue that would ask
// where to save (PDF and XPS writers) or open a window of its own (fax,
// OneNote) is refused before anything is sent.
#[cfg(windows)]
pub fn print(printer: &str, sheets: &[Sheet], copies: u32) -> crate::error::Result<()> {
    use crate::error::fail;

    let Some((port, driver)) = win::queue(printer) else {
        return fail(format!("E_PRINTER_MISSING:{printer}"));
    };
    if crate::printer::is_virtual(printer, &port, &driver) {
        return fail(format!("E_PRINTER_VIRTUAL:{printer}"));
    }
    // A printer Windows knows is off, unplugged or paused takes nothing: the
    // page would wait in its queue and come out, with every copy asked for
    // meanwhile, when someone switches it on.
    if let Some(state @ ("offline" | "paused")) = crate::printer::queue_state(printer) {
        return fail(format!("E_PRINT:{state}"));
    }
    match win::draw(printer, "Factura", sheets, copies.clamp(1, 3), None) {
        Ok(()) => Ok(()),
        Err(e) => fail(format!("E_PRINT:{e}")),
    }
}

#[cfg(windows)]
mod win {
    use std::ffi::c_void;
    use std::path::Path;
    use std::ptr::{null, null_mut};

    use windows_sys::Win32::Foundation::{HANDLE, RECT};
    use windows_sys::Win32::Graphics::Gdi::{
        CreateDCW, CreateFontW, CreateSolidBrush, DeleteDC, DeleteObject, ExtCreatePen, ExtTextOutW, FillRect, GetDeviceCaps,
        GetStockObject, LineTo, MoveToEx, RoundRect, SelectObject, SetBkMode, SetTextAlign, SetTextColor, StretchDIBits, BITMAPINFO, BITMAPINFOHEADER,
        BI_RGB, BLACK_BRUSH, BS_SOLID, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_QUALITY, DEVMODEW, DIB_RGB_COLORS,
        DMORIENT_PORTRAIT, DMPAPER_A4, DM_FORMNAME, DM_IN_BUFFER, DM_ORIENTATION, DM_OUT_BUFFER, DM_PAPERLENGTH, DM_PAPERSIZE,
        DM_PAPERWIDTH, FF_MODERN, FF_ROMAN, FF_SWISS, FIXED_PITCH, FW_BOLD, FW_NORMAL, HBRUSH, HDC, HFONT, LOGBRUSH, LOGPIXELSX, LOGPIXELSY, NULL_BRUSH, NULL_PEN, OUT_TT_PRECIS,
        PHYSICALHEIGHT, PHYSICALOFFSETX, PHYSICALOFFSETY, PHYSICALWIDTH, PS_ENDCAP_FLAT, PS_GEOMETRIC, PS_SOLID, RGBQUAD,
        SRCCOPY, SYSTEM_FONT, TA_BASELINE, TA_LEFT, TA_NOUPDATECP, TRANSPARENT, VARIABLE_PITCH,
    };
    use windows_sys::Win32::Graphics::Printing::{ClosePrinter, DocumentPropertiesW, GetPrinterW, OpenPrinterW, PRINTER_INFO_2W};
    use windows_sys::Win32::Storage::Xps::{AbortDoc, EndDoc, EndPage, StartDocW, StartPage, DOCINFOW};

    use super::{advance, clean, parse_hex_u8, Align, FontFace, Mark, Sheet, PAGE_H, PAGE_W, PT, STROKE};

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn from_wide(p: *const u16) -> String {
        if p.is_null() {
            return String::new();
        }
        let mut n = 0;
        while *p.add(n) != 0 {
            n += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
    }

    // the queue's port and driver; None when Windows has no such printer
    pub fn queue(name: &str) -> Option<(String, String)> {
        let w = wide(name);
        let mut h: HANDLE = null_mut();
        unsafe {
            if OpenPrinterW(w.as_ptr(), &mut h, null()) == 0 {
                return None;
            }
            let mut needed = 0u32;
            GetPrinterW(h, 2, null_mut(), 0, &mut needed);
            // u64 backing keeps PRINTER_INFO_2W pointer-aligned
            let mut buf = vec![0u64; (needed as usize).div_ceil(8).max(1)];
            let out = if needed > 0 && GetPrinterW(h, 2, buf.as_mut_ptr() as *mut u8, needed, &mut needed) != 0 {
                let p = &*(buf.as_ptr() as *const PRINTER_INFO_2W);
                Some((from_wide(p.pPortName), from_wide(p.pDriverName)))
            } else {
                Some((String::new(), String::new()))
            };
            ClosePrinter(h);
            out
        }
    }

    // The printer's own settings with A4 upright asked for: a page laid out
    // for A4 must not come out on Letter or sideways. The driver checks the
    // change against what the printer can do; None when it will not say,
    // and the page is then fitted to whatever paper it has.
    unsafe fn a4(device: &[u16]) -> Option<Vec<u64>> {
        let mut h: HANDLE = null_mut();
        if OpenPrinterW(device.as_ptr(), &mut h, null()) == 0 {
            return None;
        }
        let size = DocumentPropertiesW(null_mut(), h, device.as_ptr(), null_mut(), null(), 0);
        let mut out = None;
        if size > 0 {
            let mut buf = vec![0u64; (size as usize).div_ceil(8)];
            let dm = buf.as_mut_ptr() as *mut DEVMODEW;
            if DocumentPropertiesW(null_mut(), h, device.as_ptr(), dm, null(), DM_OUT_BUFFER) == 1 {
                // a custom size or a form name would win over the paper size
                (*dm).dmFields &= !(DM_PAPERLENGTH | DM_PAPERWIDTH | DM_FORMNAME);
                (*dm).dmFields |= DM_PAPERSIZE | DM_ORIENTATION;
                (*dm).Anonymous1.Anonymous1.dmPaperSize = DMPAPER_A4 as i16;
                (*dm).Anonymous1.Anonymous1.dmOrientation = DMORIENT_PORTRAIT as i16;
                if DocumentPropertiesW(null_mut(), h, device.as_ptr(), dm, dm, DM_IN_BUFFER | DM_OUT_BUFFER) == 1 {
                    out = Some(buf);
                }
            }
        }
        ClosePrinter(h);
        out
    }

    // `out`: a file a PDF or XPS writer saves to instead of asking where
    pub fn draw(printer: &str, doc: &str, sheets: &[Sheet], copies: u32, out: Option<&Path>) -> Result<(), String> {
        let (driver, device) = (wide("WINSPOOL"), wide(printer));
        let mode = unsafe { a4(&device) };
        let dm = mode.as_ref().map_or(null(), |m| m.as_ptr() as *const DEVMODEW);
        let mut hdc = unsafe { CreateDCW(driver.as_ptr(), device.as_ptr(), null(), dm) };
        // a driver that will not take A4 prints on what it has, fitted
        if hdc.is_null() && !dm.is_null() {
            hdc = unsafe { CreateDCW(driver.as_ptr(), device.as_ptr(), null(), null()) };
        }
        if hdc.is_null() {
            return Err("offline".into());
        }
        let name = wide(doc);
        let out_w = out.map(|p| wide(&p.to_string_lossy()));
        let info = DOCINFOW {
            cbSize: std::mem::size_of::<DOCINFOW>() as i32,
            lpszDocName: name.as_ptr(),
            lpszOutput: out_w.as_ref().map_or(null(), |w| w.as_ptr()),
            lpszDatatype: null(),
            fwType: 0,
        };
        let mut result = Ok(());
        for n in 0..copies.max(1) {
            if let Err(e) = unsafe { document(hdc, &info, sheets) } {
                // the copies before it may be on paper already
                result = Err(if n == 0 { e } else { format!("partial-{e}") });
                break;
            }
        }
        unsafe {
            DeleteDC(hdc);
        }
        result
    }

    // a half-sent document must never reach the paper: aborted, not ended
    unsafe fn document(hdc: HDC, info: &DOCINFOW, sheets: &[Sheet]) -> Result<(), String> {
        if StartDocW(hdc, info) <= 0 {
            return Err("error".into());
        }
        let dev = Device::of(hdc);
        for s in sheets {
            if StartPage(hdc) <= 0 {
                AbortDoc(hdc);
                return Err("error".into());
            }
            let mut c = Canvas { hdc, dev, fonts: Vec::new(), brushes: Vec::new() };
            c.sheet(s);
            c.free();
            if EndPage(hdc) <= 0 {
                AbortDoc(hdc);
                return Err("error".into());
            }
        }
        if EndDoc(hdc) <= 0 {
            AbortDoc(hdc);
            return Err("error".into());
        }
        Ok(())
    }

    // Millimetres to the printer's dots. Its (0, 0) is the corner of what it
    // can print, PHYSICALOFFSET in from the paper's: the page is placed on
    // the paper, not on that area. Paper smaller than A4 (Letter) gets the
    // whole page made smaller to fit, centred across.
    #[derive(Clone, Copy)]
    struct Device {
        kx: f32,
        ky: f32,
        dx: f32,
        dy: f32,
    }

    impl Device {
        unsafe fn of(hdc: HDC) -> Device {
            let cap = |i: u32| GetDeviceCaps(hdc, i as i32) as f32;
            let (dpi_x, dpi_y) = (cap(LOGPIXELSX).max(72.0), cap(LOGPIXELSY).max(72.0));
            let (a4_w, a4_h) = (PAGE_W * dpi_x / 25.4, PAGE_H * dpi_y / 25.4);
            let paper_w = Some(cap(PHYSICALWIDTH)).filter(|w| *w > 0.0).unwrap_or(a4_w);
            let paper_h = Some(cap(PHYSICALHEIGHT)).filter(|h| *h > 0.0).unwrap_or(a4_h);
            let s = (paper_w / a4_w).min(paper_h / a4_h).min(1.0);
            Device {
                kx: s * dpi_x / 25.4,
                ky: s * dpi_y / 25.4,
                dx: ((paper_w - a4_w * s) / 2.0).max(0.0) - cap(PHYSICALOFFSETX),
                dy: -cap(PHYSICALOFFSETY),
            }
        }

        fn x(&self, mm: f32) -> i32 {
            (mm * self.kx + self.dx).round() as i32
        }

        fn y(&self, mm: f32) -> i32 {
            (mm * self.ky + self.dy).round() as i32
        }
    }

    fn colorref(hex: &str) -> u32 {
        let (r, g, b) = parse_hex_u8(hex).unwrap_or((0, 0, 0));
        (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
    }

    struct Canvas {
        hdc: HDC,
        dev: Device,
        fonts: Vec<((i32, bool, FontFace), HFONT)>,
        brushes: Vec<(u32, HBRUSH)>,
    }

    impl Canvas {
        unsafe fn sheet(&mut self, s: &Sheet) {
            SetBkMode(self.hdc, TRANSPARENT as i32);
            SetTextAlign(self.hdc, TA_BASELINE | TA_LEFT | TA_NOUPDATECP);
            for m in &s.items {
                match m {
                    Mark::Text { x, y, pt, bold, align, text, face, invert, color } => self.text(*x, *y, *pt, *bold, *align, text, *face, *invert, color.as_deref()),
                    Mark::Line { x1, y1, x2, y2, width, color } => self.line(*x1, *y1, *x2, *y2, *width, color.as_deref()),
                    Mark::Rect { x, y, w, h, fill, stroke, fill_rgb, stroke_rgb, radius } => {
                        let fill_c = fill_rgb.as_deref().map(colorref).or_else(|| {
                            fill.map(|g| {
                                let v = (g.clamp(0.0, 1.0) * 255.0).round() as u32;
                                v * 0x01_01_01
                            })
                        });
                        let stroke_c = if *stroke || stroke_rgb.is_some() {
                            Some(stroke_rgb.as_deref().map(colorref).unwrap_or(0))
                        } else {
                            None
                        };
                        if *radius > 0.05 {
                            let b_h = fill_c.map(|c| self.brush_rgb(c)).unwrap_or_else(|| GetStockObject(NULL_BRUSH));
                            let old_b = SelectObject(self.hdc, b_h);
                            let custom_pen = stroke_c.map(|c| {
                                let lb = LOGBRUSH { lbStyle: BS_SOLID, lbColor: c, lbHatch: 0 };
                                let pw = (STROKE * self.dev.kx).round().max(1.0) as u32;
                                ExtCreatePen((PS_GEOMETRIC | PS_SOLID | PS_ENDCAP_FLAT) as u32, pw, &lb, 0, null())
                            });
                            let old_p = SelectObject(self.hdc, custom_pen.unwrap_or_else(|| GetStockObject(NULL_PEN)));
                            let rx = (radius * 2.0 * self.dev.kx).round().max(1.0) as i32;
                            let ry = (radius * 2.0 * self.dev.ky).round().max(1.0) as i32;
                            RoundRect(self.hdc, self.dev.x(*x), self.dev.y(*y), self.dev.x(x + w), self.dev.y(y + h), rx, ry);
                            SelectObject(self.hdc, old_p);
                            SelectObject(self.hdc, old_b);
                            if let Some(p) = custom_pen {
                                DeleteObject(p);
                            }
                        } else {
                            if let Some(c) = fill_c {
                                let r = RECT { left: self.dev.x(*x), top: self.dev.y(*y), right: self.dev.x(x + w), bottom: self.dev.y(y + h) };
                                FillRect(self.hdc, &r, self.brush_rgb(c));
                            }
                            if stroke_c.is_some() {
                                let sc = stroke_rgb.as_deref();
                                let half = STROKE / 2.0;
                                self.line(x - half, *y, x + w + half, *y, STROKE, sc);
                                self.line(x - half, y + h, x + w + half, y + h, STROKE, sc);
                                self.line(*x, *y, *x, y + h, STROKE, sc);
                                self.line(x + w, *y, x + w, y + h, STROKE, sc);
                            }
                        }
                    }
                    Mark::Image { .. } => self.image(m),
                }
            }
        }

        unsafe fn font(&mut self, pt: f32, bold: bool, face: FontFace) -> HFONT {
            let h = (pt * PT * self.dev.ky).round().max(1.0) as i32;
            if let Some((_, f)) = self.fonts.iter().find(|(k, _)| *k == (h, bold, face)) {
                return *f;
            }
            let (name, family) = match face {
                FontFace::Serif => ("Times New Roman", VARIABLE_PITCH | FF_ROMAN),
                FontFace::Mono => ("Courier New", FIXED_PITCH | FF_MODERN),
                FontFace::Sans => ("Arial", VARIABLE_PITCH | FF_SWISS),
            };
            let wide_name = wide(name);
            let weight = if bold { FW_BOLD } else { FW_NORMAL };
            // a negative height is the em, as a PDF's font size is
            let f = CreateFontW(
                -h,
                0,
                0,
                0,
                weight as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                OUT_TT_PRECIS as u32,
                CLIP_DEFAULT_PRECIS as u32,
                DEFAULT_QUALITY as u32,
                family as u32,
                wide_name.as_ptr(),
            );
            self.fonts.push(((h, bold, face), f));
            f
        }

        unsafe fn brush_rgb(&mut self, color: u32) -> HBRUSH {
            if let Some((_, b)) = self.brushes.iter().find(|(k, _)| *k == color) {
                return *b;
            }
            let b = CreateSolidBrush(color);
            self.brushes.push((color, b));
            b
        }

        // each letter advanced by Helvetica's width, rounded as it goes so
        // the line is exactly as long as the PDF's: right alignment and
        // wrapping hold on paper too
        #[allow(clippy::too_many_arguments)]
        unsafe fn text(&mut self, x: f32, y: f32, pt: f32, bold: bool, align: Align, text: &str, face: FontFace, invert: bool, color: Option<&str>) {
            let s = clean(text);
            let units: Vec<u16> = s.encode_utf16().collect();
            if units.is_empty() || units.len() != s.chars().count() {
                return;
            }
            let em = pt * PT * self.dev.kx;
            let (mut at, mut prev) = (0.0f32, 0i32);
            let mut dx = Vec::with_capacity(units.len());
            for c in s.chars() {
                let b = windows_byte(c);
                at += advance(b, bold) as f32 * em / 1000.0;
                let r = at.round() as i32;
                dx.push(r - prev);
                prev = r;
            }
            let x0 = self.dev.x(x)
                - match align {
                    Align::Left => 0,
                    Align::Right => prev,
                    Align::Center => prev / 2,
                };
            SelectObject(self.hdc, self.font(pt, bold, face));
            let col = if invert { 0x00FF_FFFF } else { color.map(colorref).unwrap_or(0) };
            SetTextColor(self.hdc, col);
            ExtTextOutW(self.hdc, x0, self.dev.y(y), 0, null(), units.as_ptr(), units.len() as u32, dx.as_ptr());
        }

        // Rules across or down the page are filled rectangles, square ended
        // and at least a dot thick; anything else is a pen.
        unsafe fn line(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, width: f32, color: Option<&str>) {
            let half = width / 2.0;
            let brush = match color {
                Some(hex) => self.brush_rgb(colorref(hex)),
                None => GetStockObject(BLACK_BRUSH),
            };
            if (y1 - y2).abs() < 0.001 {
                let top = self.dev.y(y1 - half);
                let r = RECT { left: self.dev.x(x1.min(x2)), top, right: self.dev.x(x1.max(x2)), bottom: self.dev.y(y1 + half).max(top + 1) };
                FillRect(self.hdc, &r, brush);
            } else if (x1 - x2).abs() < 0.001 {
                let left = self.dev.x(x1 - half);
                let r = RECT { left, top: self.dev.y(y1.min(y2)), right: self.dev.x(x1 + half).max(left + 1), bottom: self.dev.y(y1.max(y2)) };
                FillRect(self.hdc, &r, brush);
            } else {
                let col = color.map(colorref).unwrap_or(0);
                let lb = LOGBRUSH { lbStyle: BS_SOLID, lbColor: col, lbHatch: 0 };
                let w = (width * self.dev.kx).round().max(1.0) as u32;
                let pen = ExtCreatePen((PS_GEOMETRIC | PS_SOLID | PS_ENDCAP_FLAT) as u32, w, &lb, 0, null());
                let old = SelectObject(self.hdc, pen);
                MoveToEx(self.hdc, self.dev.x(x1), self.dev.y(y1), null_mut());
                LineTo(self.hdc, self.dev.x(x2), self.dev.y(y2));
                SelectObject(self.hdc, old);
                DeleteObject(pen);
            }
        }

        // a 1-bit DIB, white and black, its rows padded to 4 bytes
        unsafe fn image(&mut self, m: &Mark) {
            let Mark::Image { x, y, w, h, bits, px_w, px_h } = m else { return };
            if !super::image_ok(bits, *px_w, *px_h) {
                return;
            }
            let row = (*px_w as usize).div_ceil(8);
            let stride = (*px_w as usize).div_ceil(32) * 4;
            let mut buf = vec![0u8; stride * *px_h as usize];
            for r in 0..*px_h as usize {
                buf[r * stride..r * stride + row].copy_from_slice(&bits[r * row..(r + 1) * row]);
            }
            #[repr(C)]
            struct Bmi {
                head: BITMAPINFOHEADER,
                colors: [RGBQUAD; 2],
            }
            let white = RGBQUAD { rgbBlue: 255, rgbGreen: 255, rgbRed: 255, rgbReserved: 0 };
            let black = RGBQUAD { rgbBlue: 0, rgbGreen: 0, rgbRed: 0, rgbReserved: 0 };
            let bmi = Bmi {
                head: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: *px_w as i32,
                    biHeight: -(*px_h as i32),
                    biPlanes: 1,
                    biBitCount: 1,
                    biCompression: BI_RGB,
                    biSizeImage: buf.len() as u32,
                    biXPelsPerMeter: 0,
                    biYPelsPerMeter: 0,
                    biClrUsed: 2,
                    biClrImportant: 2,
                },
                colors: [white, black],
            };
            let (left, top) = (self.dev.x(*x), self.dev.y(*y));
            StretchDIBits(
                self.hdc,
                left,
                top,
                (self.dev.x(x + w) - left).max(1),
                (self.dev.y(y + h) - top).max(1),
                0,
                0,
                *px_w as i32,
                *px_h as i32,
                buf.as_ptr() as *const c_void,
                &bmi as *const Bmi as *const BITMAPINFO,
                DIB_RGB_COLORS,
                SRCCOPY,
            );
        }

        unsafe fn free(&mut self) {
            SelectObject(self.hdc, GetStockObject(SYSTEM_FONT));
            for (_, f) in self.fonts.drain(..) {
                DeleteObject(f);
            }
            for (_, b) in self.brushes.drain(..) {
                DeleteObject(b);
            }
        }
    }

    fn windows_byte(c: char) -> u8 {
        crate::codepage::byte(c, crate::codepage::CodePage::Cp1252).unwrap_or(b'?')
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tickets::{Customer, Payment, TicketRef};
    use base64::Engine;

    fn shop() -> ShopInfo {
        ShopInfo {
            name: "Mi Tienda Móvil".into(),
            legal_name: "Juan Pérez García".into(),
            address: "Plaça Major, 1\n17600 Figueres (Girona)".into(),
            phone: "972 000 000".into(),
            nif: "12345678Z".into(),
            ..ShopInfo::default()
        }
    }

    fn acme() -> Customer {
        Customer { name: "Acme Telecom SL".into(), nif: "B12345674".into(), address: "Rambla Nova, 5, 2º 1ª\n17001 Girona".into(), ..Customer::default() }
    }

    fn line(name: &str, qty: i64, unit_cents: i64, vat_bp: i64) -> SaleLine {
        SaleLine { name: name.into(), qty, unit_cents, vat_bp, ..SaleLine::default() }
    }

    fn record(kind: &str, number: &str, lines: Vec<SaleLine>) -> TicketRecord {
        let t = compute(&lines);
        TicketRecord {
            id: 1,
            kind: kind.into(),
            number: number.into(),
            issued_at: "2026-11-10T17:05:12".into(),
            user_name: "Ana".into(),
            total_cents: t.total_cents,
            item_count: t.item_count,
            payment: Payment { method: "card".into(), tendered_cents: t.total_cents, change_cents: 0, machine: None, splits: None },
            voided_at: None,
            voided_by: None,
            void_reason: None,
            refund_of: None,
            refund_reason: None,
            refunds: Vec::new(),
            lines,
            vat: t.vat,
            prints: Vec::new(),
            payment_changes: Vec::new(),
            shop: shop(),
            customer: Some(acme()),
            training: false,
            qr: None,
            aeat: None,
            bill: true,
            replaces: None,
            replaced_by: None,
            note: None,
            doc_title: String::new(),
            tax_label: String::new(),
            tax_note: String::new(),
        }
    }

    fn phone_sale() -> TicketRecord {
        let lines = vec![
            line("iPhone 15 128 GB Negro · IMEI 356789012345678", 1, 79_900, 2100),
            line("Funda de silicona con MagSafe para iPhone 15", 1, 1_990, 2100),
            line("Protector de pantalla cristal templado", 2, 995, 2100),
            line("Botella de agua 50 cl", 1, 120, 1000),
        ];
        record("sale", "TF2026-000123", lines)
    }

    fn many(n: usize) -> TicketRecord {
        let lines = (0..n).map(|i| line(&format!("Cable USB-C 1 m, artículo {}", i + 1), 1 + (i % 3) as i64, 690 + i as i64, 2100)).collect();
        record("sale", "TF2026-000124", lines)
    }

    fn texts(sheets: &[Sheet]) -> Vec<String> {
        sheets
            .iter()
            .flat_map(|s| &s.items)
            .filter_map(|m| match m {
                Mark::Text { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    fn has(pdf: &[u8], needle: &[u8]) -> bool {
        pdf.windows(needle.len()).any(|w| w == needle)
    }

    fn cents(s: &str) -> i64 {
        let v: i64 = s.chars().filter(|c| c.is_ascii_digit()).collect::<String>().parse().unwrap();
        if s.starts_with('-') {
            -v
        } else {
            v
        }
    }

    // a phone and its signal, 1-bit
    fn logo() -> Logo {
        let (w, h) = (300usize, 120usize);
        let row = w.div_ceil(8);
        let mut bits = vec![0u8; row * h];
        for y in 0..h {
            for x in 0..w {
                let phone = (10..70).contains(&x) && (5..115).contains(&y) && !((18..62).contains(&x) && (16..96).contains(&y));
                let (dx, dy) = (x as f32 - 40.0, y as f32 - 60.0);
                let r = (dx * dx + dy * dy).sqrt();
                let waves = dx > 40.0 && dy.abs() < dx * 0.8 && [70.0, 100.0, 130.0].iter().any(|k| (r - k).abs() < 6.0);
                let bar = (190..290).contains(&x) && [(30..44), (56..70), (82..96)].iter().any(|b| b.contains(&y));
                if phone || waves || bar {
                    bits[y * row + x / 8] |= 0x80 >> (x % 8);
                }
            }
        }
        Logo { w: w as u32, h: h as u32, bits: base64::engine::general_purpose::STANDARD.encode(&bits), png: String::new() }
    }

    #[test]
    fn a_bill_without_customer_data_is_a_simplified_invoice_on_a4() {
        let rec = TicketRecord { customer: None, number: "T2026-000045".into(), ..phone_sale() };
        let all = texts(&invoice(&rec, None, &InvoiceOpts::default()));
        // titled as what it is, made out to nobody, the VAT inside the total
        for s in ["FACTURA SIMPLIFICADA", "IVA incluido", "Forma de pago: Tarjeta", "TOTAL", "840,00 €"] {
            assert!(all.iter().any(|t| t == s), "missing {s}: {all:?}");
        }
        for s in ["Cliente", "Base imponible", "FACTURA"] {
            assert!(!all.iter().any(|t| t == s), "{s} should not be there");
        }
        // each line still says its rate
        assert!(all.iter().any(|t| t == "21%") && all.iter().any(|t| t == "10%"));
        // the table of VAT when the shop wants it
        let with = texts(&invoice(&rec, None, &InvoiceOpts { vat_table: true, ..InvoiceOpts::default() }));
        assert!(with.iter().any(|t| t == "Base imponible") && !with.iter().any(|t| t == "IVA incluido"));
        // a full invoice always has it, whatever Ajustes says
        let full = texts(&invoice(&phone_sale(), None, &InvoiceOpts::default()));
        assert!(full.iter().any(|t| t == "Base imponible") && full.iter().any(|t| t == "FACTURA"));
        // a shop with no NIF gives a ticket
        let plain = TicketRecord { shop: ShopInfo { nif: String::new(), ..shop() }, ..rec.clone() };
        assert!(texts(&invoice(&plain, None, &InvoiceOpts::default())).iter().any(|t| t == "TICKET"));
    }

    #[test]
    fn a_short_invoice_is_one_page_with_everything_a_factura_needs() {
        let rec = phone_sale();
        let sheets = invoice(&rec, None, &InvoiceOpts::default());
        assert_eq!(sheets.len(), 1);
        let pdf = to_pdf(&sheets, &rec.number);
        assert!(pdf.starts_with(b"%PDF-1."));
        assert!(pdf.ends_with(b"%%EOF\n"));
        assert!(has(&pdf, b"/Count 1"));
        for s in ["NIF: 12345678Z", "NIF: B12345674", "TF2026-000123", "TOTAL", "Acme Telecom SL", "17001 Girona", "Juan P"] {
            assert!(has(&pdf, s.as_bytes()), "missing {s}");
        }
        // the euro sign is WinAnsi's byte 0x80, accents their Latin-1 bytes
        assert_eq!(rec.total_cents, 84_000);
        assert!(has(&pdf, b"(840,00 \x80)"));
        assert!(has(&pdf, b"Descripci\xf3n"));
        assert!(has(&pdf, b"(N\xfamero)"));
        let all = texts(&sheets);
        for s in ["FACTURA", "Forma de pago: Tarjeta", "Base imponible"] {
            assert!(all.iter().any(|t| t == s), "missing {s}");
        }
        for s in ["Página 1 de 1", "Hora", "QR tributario:"] {
            assert!(!all.iter().any(|t| t == s), "should not have {s}");
        }
        // the unit price without VAT a full invoice must state: 799,00 / 1,21
        assert!(all.iter().any(|t| t == "660,33"), "{all:?}");
    }

    #[test]
    fn a_long_invoice_goes_on_with_the_heading_again_and_the_totals_last() {
        let rec = many(70);
        let sheets = invoice(&rec, None, &InvoiceOpts { terms: "Garantía de 3 años.\nDevoluciones en 15 días.".into(), copy: false, vat_table: false, ..InvoiceOpts::default() });
        let pdf = to_pdf(&sheets, &rec.number);
        assert!(has(&pdf, b"/Count 2"), "{} pages", sheets.len());
        for (i, s) in sheets.iter().enumerate() {
            let t = texts(std::slice::from_ref(s));
            assert!(t.iter().any(|x| x == "Descripción"), "page {}", i + 1);
            assert!(t.iter().any(|x| x == &format!("Página {} de 2", i + 1)));
            assert_eq!(t.iter().any(|x| x == "TOTAL"), i == 1, "page {}", i + 1);
        }
        // every row on one page or the other, once
        let rows = texts(&sheets).iter().filter(|t| t.starts_with("Cable USB-C")).count();
        assert_eq!(rows, 70);
        assert!(texts(&sheets[1..]).iter().any(|t| t == "FACTURA TF2026-000124"));
        // a hundred and fifty go on to more pages, numbered
        let sheets = invoice(&many(150), None, &InvoiceOpts::default());
        assert!(sheets.len() >= 4);
        assert!(texts(&sheets).iter().any(|t| t == &format!("Página {n} de {n}", n = sheets.len())));
    }

    // the amounts printed in the table and in the VAT breakdown, read back
    #[test]
    fn what_the_page_says_adds_up_to_the_total() {
        for rec in [phone_sale(), many(70)] {
            let sheets = invoice(&rec, None, &InvoiceOpts::default());
            let mut amounts = 0;
            let mut vat_rows = Vec::new();
            for s in &sheets {
                // the VAT table starts under its heading; rows are above it
                let vat_top = s.items.iter().find_map(|m| match m {
                    Mark::Text { text, y, .. } if text == "Base imponible" => Some(*y),
                    _ => None,
                });
                let mut by_y: Vec<(f32, Vec<(f32, String)>)> = Vec::new();
                for m in &s.items {
                    let Mark::Text { x, y, pt, bold: false, align: Align::Right, text, .. } = m else { continue };
                    if *pt > BODY || !text.chars().next().is_some_and(|c| c.is_ascii_digit() || c == '-') {
                        continue;
                    }
                    if vat_top.is_some_and(|v| *y > v) {
                        match by_y.iter_mut().find(|(k, _)| (*k - *y).abs() < 0.01) {
                            Some((_, cells)) => cells.push((*x, text.clone())),
                            None => by_y.push((*y, vec![(*x, text.clone())])),
                        }
                    } else if (*x - (COLS[6] - 2.0)).abs() < 0.01 {
                        amounts += cents(text);
                    }
                }
                vat_rows.extend(by_y.into_iter().map(|(_, cells)| cells));
            }
            assert_eq!(amounts, rec.total_cents, "{}", rec.number);
            assert_eq!(vat_rows.len(), rec.vat.len());
            let mut total = 0;
            for row in &vat_rows {
                let get = |i: usize| cents(&row[i].1);
                assert_eq!(row.len(), 4, "{row:?}");
                assert_eq!(get(0) + get(2), get(3), "{row:?}");
                total += get(3);
            }
            assert_eq!(total, rec.total_cents);
            let shown = texts(&sheets);
            assert!(shown.contains(&format!("{} €", fmt(rec.total_cents))));
        }
    }

    #[test]
    fn a_refund_is_a_rectifying_invoice_naming_the_one_it_corrects() {
        let mut rec = record("refund", "TFR2026-000007", vec![line("Cable USB-C 1 m", -2, 690, 2100)]);
        rec.refund_of = Some(TicketRef { id: 1, number: "TF2026-000100".into(), issued_at: "2026-11-05T10:00:00".into(), total_cents: 1380, voided: false });
        rec.refund_reason = Some("No funciona la carga rápida".into());
        rec.payment.method = "cash".into();
        let sheets = invoice(&rec, None, &InvoiceOpts::default());
        let all = texts(&sheets);
        for s in ["FACTURA RECTIFICATIVA", "Rectifica a: TF2026-000100 del 05/11/2026", "Motivo: No funciona la carga rápida", "-13,80 €", "-2", "Forma de devolución: Efectivo"] {
            assert!(all.iter().any(|t| t == s), "missing {s:?} in {all:?}");
        }
        let pdf = to_pdf(&sheets, &rec.number);
        assert!(has(&pdf, b"(FACTURA RECTIFICATIVA)") && has(&pdf, b"TF2026-000100"));
    }

    #[test]
    fn practice_voided_copies_and_no_customer_say_so() {
        let mut rec = many(70);
        rec.training = true;
        rec.customer = None;
        let sheets = invoice(&rec, None, &InvoiceOpts { terms: String::new(), copy: true, vat_table: false, ..InvoiceOpts::default() });
        assert!(sheets.len() > 1);
        for s in &sheets {
            assert!(texts(std::slice::from_ref(s)).iter().any(|t| t == "PRUEBA · SIN VALIDEZ"));
        }
        let all = texts(&sheets);
        assert!(all.iter().any(|t| t == "COPIA"));
        // made out to nobody: a simplified invoice, with no empty box
        assert!(all.iter().any(|t| t == "FACTURA SIMPLIFICADA") && !all.iter().any(|t| t.starts_with("Cliente")));
        assert!(all.iter().any(|t| t.ends_with(" · COPIA")));
        let mut voided = phone_sale();
        voided.voided_at = Some("2026-11-10T18:00:00".into());
        assert!(texts(&invoice(&voided, None, &InvoiceOpts::default())).iter().any(|t| t == "ANULADA"));
    }

    #[test]
    fn the_qr_goes_before_the_lines_at_30_to_40_mm() {
        let mut rec = phone_sale();
        rec.qr = Some("https://www2.agenciatributaria.gob.es/wlpl/TIKE-CONT/ValidarQR?nif=12345678Z&numserie=TF2026-000123&fecha=10-11-2026&importe=840.00".into());
        let sheets = invoice(&rec, None, &InvoiceOpts::default());
        let items = &sheets[0].items;
        let black: Vec<(f32, f32, f32, f32)> = items
            .iter()
            .filter_map(|m| match m {
                Mark::Rect { x, y, w, h, fill: Some(g), stroke: false, fill_rgb: None, .. } if *g == 0.0 => Some((*x, *y, *w, *h)),
                _ => None,
            })
            .collect();
        let (x0, y0) = black.iter().fold((f32::MAX, f32::MAX), |(a, b), r| (a.min(r.0), b.min(r.1)));
        let (x1, y1) = black.iter().fold((0f32, 0f32), |(a, b), r| (a.max(r.0 + r.2), b.max(r.1 + r.3)));
        assert!((30.0..=40.0).contains(&(x1 - x0)) && (30.0..=40.0).contains(&(y1 - y0)), "{} x {}", x1 - x0, y1 - y0);
        let heading = items.iter().find_map(|m| match m {
            Mark::Text { text, y, .. } if text == "Descripción" => Some(*y),
            _ => None,
        });
        assert!(heading.is_some_and(|h| h > y1));
        let all = texts(&sheets);
        assert!(all.iter().any(|t| t == "QR tributario:") && all.iter().any(|t| t == "VERI*FACTU"));
    }

    // nothing runs off the page, past the margins, or out of its column
    #[test]
    fn everything_stays_inside_the_page_and_its_column() {
        let mut long = phone_sale();
        long.lines.push(line(&"Supercalifragilisticoespialidoso".repeat(4), 999, 9_999_999, 2100));
        long.lines.push(line("Pantalla", -999, 9_999_999, 2100));
        long.shop.name = "Reparaciones y Accesorios de Telefonía Móvil del Alt Empordà, Sociedad Limitada".into();
        long.qr = Some("https://www2.agenciatributaria.gob.es/wlpl/TIKE-CONT/ValidarQR?nif=12345678Z&numserie=TF2026-000123&fecha=10-11-2026&importe=840.00".into());
        let terms = "Garantía: ".repeat(60);
        for rec in [phone_sale(), many(70), long] {
            for copy in [false, true] {
                let sheets = invoice(&rec, Some(&logo()), &InvoiceOpts { terms: terms.clone(), copy, vat_table: false, ..InvoiceOpts::default() });
                for s in &sheets {
                    for m in &s.items {
                        let (l, r, top, bottom) = match m {
                            Mark::Text { x, y, pt, bold, align, text, .. } => {
                                let w = text_width_mm(text, *pt, *bold);
                                let l = match align {
                                    Align::Left => *x,
                                    Align::Right => x - w,
                                    Align::Center => x - w / 2.0,
                                };
                                if *align == Align::Left && (*x - (COLS[0] + 2.0)).abs() < 0.01 && *pt == BODY {
                                    assert!(l + w <= COLS[1] - 1.0, "{text:?} runs into the next column");
                                }
                                (l, l + w, y - pt * PT, *y)
                            }
                            Mark::Line { x1, y1, x2, y2, .. } => (x1.min(*x2), x1.max(*x2), y1.min(*y2), y1.max(*y2)),
                            Mark::Rect { x, y, w, h, .. } | Mark::Image { x, y, w, h, .. } => (*x, x + w, *y, y + h),
                        };
                        assert!(l >= LEFT - 0.3 && r <= RIGHT + 0.3 && top >= TOP - 3.0 && bottom <= FOOT + 0.1, "{m:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn helvetica_widths_measure_the_text() {
        // "Total" is 2223 thousandths of an em: 22.23 pt at 10 pt
        let w = text_width_mm("Total", 10.0, false);
        assert!((w - 22.23 * PT).abs() < 0.001 && (7.5..8.2).contains(&w), "{w}");
        assert!(text_width_mm("Total", 10.0, true) > w);
        assert_eq!(text_width_mm("", 10.0, false), 0.0);
        // a letter Windows-1252 lacks is measured as what is drawn for it
        assert_eq!(text_width_mm("📱", 10.0, false), text_width_mm("?", 10.0, false));
        assert!((text_width_mm("€ñ", 10.0, false) - 11.12 * PT).abs() < 0.001);
        assert!((text_width_mm("€ñ", 10.0, true) - 11.67 * PT).abs() < 0.001);
    }

    #[test]
    fn names_wrap_on_words_and_imei_stays_with_its_number() {
        let f = font(BODY, false);
        let name = "Samsung Galaxy S24 Ultra 256 GB Titanio Negro · IMEI 356789012345678";
        // the description column: the break falls on the "·", which goes
        let lines = wrap(name, f, COLS[1] - COLS[0] - 4.0);
        assert_eq!(lines, vec!["Samsung Galaxy S24 Ultra 256 GB Titanio Negro", "IMEI 356789012345678"]);
        assert_eq!(wrap(name, f, 200.0), vec![name]);
        for l in wrap(name, f, 25.0) {
            assert!(f.width(&l) <= 25.0 && !l.ends_with("IMEI") && !l.starts_with('·'), "{l:?}");
        }
        // a word wider than the column is cut, nothing is lost
        let long = "Supercalifragilisticoespialidoso".repeat(3);
        let cut = wrap(&long, f, 30.0);
        assert!(cut.len() > 1 && cut.concat() == long && cut.iter().all(|l| f.width(l) <= 30.0));
        // right aligned lines come out even, the same number of them
        let why = "Motivo: No carga: defecto de fábrica, se devuelve el importe";
        let w = even(why, f, 80.0);
        assert!(w < 80.0 && wrap(why, f, w).len() == wrap(why, f, 80.0).len());
        assert!(wrap(why, f, w).iter().all(|l| f.width(l) <= w && l.contains(' ')), "{:?}", wrap(why, f, w));
        assert_eq!(wrap("uno\n\ndos", f, 50.0), vec!["uno", "", "dos"]);
        assert!(wrap("", f, 50.0).is_empty());
    }

    #[test]
    fn executive_full_page_and_custom_fonts_render_cleanly() {
        let rec = phone_sale();
        for (template, font_name, accent, expect_pdf) in [
            ("executive", "editorial", "#1e3a8a", b"/Times-Bold" as &[u8]),
            ("minimal", "serif", "#065f46", b"/Times-Roman"),
            ("classic", "mono", "#881337", b"/Courier"),
        ] {
            let opts = InvoiceOpts {
                terms: "Garantía legal de 3 años.".into(),
                copy: false,
                vat_table: true,
                template: template.into(),
                font: font_name.into(),
                accent: accent.into(),
                iban: "ES12 3456 7890 1234 5678 9012".into(),
                ..InvoiceOpts::default()
            };
            let sheets = invoice(&rec, None, &opts);
            assert_eq!(sheets.len(), 1);
            let all = texts(&sheets);
            assert!(all.iter().any(|t| t.contains("ES12 3456 7890")), "missing IBAN for {template}/{font_name}");
            let pdf = to_pdf(&sheets, &rec.number);
            assert!(pdf.starts_with(b"%PDF-1.") && pdf.ends_with(b"%%EOF\n"));
            assert!(has(&pdf, expect_pdf), "missing font {:?} for {template}/{font_name}", expect_pdf);
        }
        // Executive 1-line bill extends its architectural closure rule past the middle of the page
        let short = invoice(&phone_sale(), None, &InvoiceOpts::default());
        let max_line_y = short[0]
            .items
            .iter()
            .filter_map(|m| match m {
                Mark::Line { y1, y2, .. } if *y1 < BOTTOM - 10.0 => Some((*y1).max(*y2)),
                _ => None,
            })
            .fold(0.0f32, f32::max);
        assert!(max_line_y > 180.0, "expected full-page table balance, got {max_line_y}");
        if let Some(dir) = std::env::var_os("TIQUET_DUMP_BILL_DIR") {
            let dir = std::path::PathBuf::from(dir);
            let _ = std::fs::create_dir_all(&dir);
            let mut demo = phone_sale();
            demo.shop.tagline = "Telefonía · Servicio Técnico".into();
            demo.shop.email = "hola@mitiendamovil.es".into();
            demo.shop.website = "mitiendamovil.es".into();
            demo.note = Some("Garantía legal de 3 años. Equipo revisado en tienda.".into());
            let render_svg = |s: &Sheet| -> String {
                let esc = |t: &str| t.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;");
                let mut svg = String::from(r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 210 297" width="840" height="1188"><rect x="0" y="0" width="210" height="297" fill="#fff"/>"##);
                for m in &s.items {
                    match m {
                        Mark::Rect { x, y, w, h, fill, stroke, fill_rgb, stroke_rgb, radius } => {
                            let f = fill_rgb.clone().or_else(|| fill.map(|g| { let v = (g.clamp(0.0, 1.0) * 255.0).round() as u8; format!("rgb({v},{v},{v})") })).unwrap_or_else(|| "none".into());
                            let st = if *stroke || stroke_rgb.is_some() { stroke_rgb.clone().unwrap_or_else(|| "#000".into()) } else { "none".into() };
                            svg.push_str(&format!(r#"<rect x="{x:.2}" y="{y:.2}" width="{w:.2}" height="{h:.2}" rx="{radius:.2}" ry="{radius:.2}" fill="{f}" stroke="{st}" stroke-width="0.22"/>"#));
                        }
                        Mark::Line { x1, y1, x2, y2, width, color } => {
                            let st = color.as_deref().unwrap_or("#000");
                            svg.push_str(&format!(r#"<line x1="{x1:.2}" y1="{y1:.2}" x2="{x2:.2}" y2="{y2:.2}" stroke="{st}" stroke-width="{width:.2}"/>"#));
                        }
                        Mark::Text { x, y, pt, bold, align, text, face, invert, color } => {
                            let ff = match face { FontFace::Serif => "Georgia,serif", FontFace::Mono => "Consolas,monospace", FontFace::Sans => "Helvetica,Arial,sans-serif" };
                            let anc = match align { Align::Left => "start", Align::Right => "end", Align::Center => "middle" };
                            let fw = if *bold { 700 } else { 400 };
                            let col = color.as_deref().unwrap_or(if *invert { "#fff" } else { "#000" });
                            let fs = pt * PT;
                            svg.push_str(&format!(r#"<text x="{x:.2}" y="{y:.2}" font-family="{ff}" font-size="{fs:.2}" font-weight="{fw}" text-anchor="{anc}" fill="{col}">{}</text>"#, esc(text)));
                        }
                        Mark::Image { .. } => {}
                    }
                }
                svg.push_str("</svg>");
                svg
            };
            for (file, template, font_name, accent) in [
                ("bill-1-editorial-suizo.svg", "executive", "sans", "#111111"),
                ("bill-2-atelier-clasico.svg", "minimal", "editorial", "#111111"),
                ("bill-3-contemporaneo.svg", "classic", "sans", "#111111"),
                ("bill-4-color-esmeralda.svg", "executive", "editorial", "#065f46"),
            ] {
                let opts = InvoiceOpts {
                    terms: "Garantía legal de 3 años en productos nuevos. Conserve esta factura para garantías o devoluciones en 15 días.".into(),
                    copy: false,
                    vat_table: true,
                    template: template.into(),
                    font: font_name.into(),
                    accent: accent.into(),
                    iban: "ES12 3456 7890 1234 5678 9012".into(),
                    ..InvoiceOpts::default()
                };
                let s = &invoice(&demo, None, &opts)[0];
                std::fs::write(dir.join(file), render_svg(s)).unwrap();
            }
        }
    }

    #[test]
    fn the_pdf_is_well_formed() {
        let rec = phone_sale();
        let sheets = invoice(&rec, Some(&logo()), &InvoiceOpts { terms: "Funda (silicona) \\ 2".into(), copy: true, vat_table: false, ..InvoiceOpts::default() });
        let pdf = to_pdf(&sheets, "TF2026-000123");
        assert!(has(&pdf, br"(Funda \(silicona\) \\ 2)"));
        assert!(has(&pdf, b"/XObject << /Im1 7 0 R >>") && has(&pdf, b"/Subtype /Image /Width 300 /Height 120"));
        assert!(has(&pdf, b"/MediaBox [0 0 595.28 841.89]"));
        // every xref offset points at its object
        let at = pdf.windows(10).rposition(|w| w == b"startxref\n").unwrap() + 10;
        let digits: String = pdf[at..].iter().take_while(|b| b.is_ascii_digit()).map(|&b| b as char).collect();
        let table = String::from_utf8_lossy(&pdf[digits.parse::<usize>().unwrap()..]).to_string();
        let entries: Vec<usize> = table.lines().skip(3).take_while(|l| l.ends_with(" n ")).map(|l| l[..10].parse().unwrap()).collect();
        assert_eq!(entries.len(), 4 + 3 + 1);
        for (i, off) in entries.iter().enumerate() {
            assert!(pdf[*off..].starts_with(format!("{} 0 obj", i + 1).as_bytes()), "object {}", i + 1);
        }
        // nothing to print is still a PDF a reader opens
        assert!(has(&to_pdf(&[], "x"), b"/Count 1"));
    }

    // cargo test --lib invoice -- --ignored
    #[test]
    #[ignore = "writes sample PDFs to F:\\tiquet-check"]
    fn writes_samples() {
        let dir = std::path::Path::new(r"F:\tiquet-check");
        std::fs::create_dir_all(dir).unwrap();
        let terms = "Garantía de 3 años en productos nuevos (Real Decreto Legislativo 1/2007). Conserve esta factura: sin ella no se \
                     atienden garantías ni devoluciones.\nDevoluciones en 15 días con el embalaje original. Los terminales desprecintados \
                     solo se cambian por avería.";
        let mut rec = phone_sale();
        rec.qr = Some("https://www2.agenciatributaria.gob.es/wlpl/TIKE-CONT/ValidarQR?nif=12345678Z&numserie=TF2026-000123&fecha=10-11-2026&importe=840.00".into());
        let opts = InvoiceOpts { terms: terms.into(), copy: false, vat_table: false, ..InvoiceOpts::default() };
        let sheets = invoice(&rec, Some(&logo()), &opts);
        std::fs::write(dir.join("invoice-sample.pdf"), to_pdf(&sheets, &rec.number)).unwrap();

        let mut long = many(60);
        long.lines.insert(0, line("Samsung Galaxy S24 Ultra 256 GB Titanio Negro · IMEI 356789012345678", 1, 129_900, 2100));
        let t = compute(&long.lines);
        (long.total_cents, long.vat) = (t.total_cents, t.vat);
        let sheets = invoice(&long, Some(&logo()), &InvoiceOpts { terms: terms.into(), copy: true, vat_table: false, ..InvoiceOpts::default() });
        assert_eq!(sheets.len(), 2);
        std::fs::write(dir.join("invoice-sample-long.pdf"), to_pdf(&sheets, &long.number)).unwrap();

        let mut back = record("refund", "TFR2026-000007", vec![line("iPhone 15 128 GB Negro · IMEI 356789012345678", -1, 79_900, 2100)]);
        back.refund_of = Some(TicketRef { id: 1, number: "TF2026-000123".into(), issued_at: "2026-11-05T10:00:00".into(), total_cents: 84_000, voided: false });
        back.refund_reason = Some("No carga: defecto de fábrica, se devuelve el importe".into());
        back.training = true;
        let sheets = invoice(&back, None, &InvoiceOpts::default());
        std::fs::write(dir.join("invoice-sample-refund.pdf"), to_pdf(&sheets, &back.number)).unwrap();
    }

    // The same pages drawn through a real Windows driver, the PDF writer
    // every Windows has, given a file so it asks nothing. Only when asked:
    // TIQUET_INVOICE_GDI=<file.pdf> cargo test --lib invoice -- --ignored
    #[cfg(windows)]
    #[test]
    #[ignore = "talks to the Windows spooler"]
    fn draws_through_the_windows_pdf_writer() {
        let Some(out) = std::env::var_os("TIQUET_INVOICE_GDI").map(std::path::PathBuf::from) else { return };
        let _ = std::fs::remove_file(&out);
        let mut rec = phone_sale();
        rec.qr = Some("https://www2.agenciatributaria.gob.es/wlpl/TIKE-CONT/ValidarQR?nif=12345678Z&numserie=TF2026-000123&fecha=10-11-2026&importe=840.00".into());
        let sheets = invoice(&rec, Some(&logo()), &InvoiceOpts { terms: "Garantía de 3 años. Devoluciones en 15 días.".into(), copy: true, vat_table: false, ..InvoiceOpts::default() });
        win::draw("Microsoft Print to PDF", "Factura prueba", &sheets, 1, Some(&out)).unwrap();
        // the same sheets written directly, to lay one over the other
        std::fs::write(out.with_extension("direct.pdf"), to_pdf(&sheets, &rec.number)).unwrap();
        // the spooler writes the file a moment after the job ends
        for _ in 0..100 {
            if out.metadata().map(|m| m.len() > 0).unwrap_or(false) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        assert!(std::fs::read(&out).unwrap().starts_with(b"%PDF"));
    }

    #[test]
    fn all_five_templates_and_custom_overrides_render_cleanly() {
        let rec = sample(&Settings::default());
        for tpl in BUILTIN_TEMPLATES {
            let opts = InvoiceOpts {
                template: (*tpl).into(),
                accent: "#111111".into(),
                font: "editorial".into(),
                header_note_extra: "Distribuidor oficial".into(),
                footer_note_extra: "Condiciones especiales".into(),
                uppercase_name: true,
                ..InvoiceOpts::default()
            };
            let sheets = invoice(&rec, None, &opts);
            assert_eq!(sheets.len(), 1, "template {tpl} should fit on 1 page");
            let pdf = to_pdf(&sheets, &format!("TEST-{tpl}"));
            assert!(pdf.starts_with(b"%PDF-"), "valid PDF for {tpl}");
            let t = texts(&sheets);
            assert!(t.iter().any(|s| s.contains("Distribuidor oficial")));
            assert!(t.iter().any(|s| s.contains("Condiciones especiales")));
        }
    }

    #[test]
    fn name_only_albaran_a4_hides_shop_details_across_all_five_templates() {
        let mut rec = sample(&Settings {
            shop_name: "Tienda Demo".into(),
            shop_tagline: "Tagline Oculto".into(),
            legal_name: "Empresa Legal SL".into(),
            shop_nif: "B99887766".into(),
            shop_address: "Calle Secreta 99".into(),
            shop_phone: "911222333".into(),
            shop_email: "info@ejemplo.es".into(),
            shop_website: "www.ejemplo.es".into(),
            invoice_name_only: true,
            ..Settings::default()
        });
        rec.doc_title = "ALBARÁN".into();
        rec.shop.name_only = true;
        let lg = logo();
        for tpl in BUILTIN_TEMPLATES {
            let opts = InvoiceOpts {
                template: (*tpl).into(),
                header_note_extra: "Header Extra Oculto".into(),
                ..InvoiceOpts::default()
            };
            let sheets = invoice(&rec, Some(&lg), &opts);
            assert_eq!(sheets.len(), 1, "template {tpl} should fit on 1 page");
            assert!(!sheets[0].items.iter().any(|m| matches!(m, Mark::Image { .. })), "logo leaked in {tpl}");
            let t = texts(&sheets).join("\n");
            assert!(t.contains("Tienda Demo"), "missing shop name in {tpl}");
            assert!(t.contains("ALBAR"), "missing ALBARÁN title in {tpl}");
            for secret in ["Tagline Oculto", "Empresa Legal SL", "B99887766", "Calle Secreta 99", "911222333", "info@ejemplo.es", "www.ejemplo.es", "Header Extra Oculto"] {
                assert!(!t.contains(secret), "name_only leaked '{secret}' in {tpl}");
            }
        }
    }

    #[test]
    fn report_sheets_single_and_multipage_a4_render_cleanly() {
        let s = Settings { shop_name: "Tienda Demo".into(), shop_nif: "B12345674".into(), ..Settings::default() };
        let sum = crate::reports::Summary {
            total_cents: 60000,
            sales_cents: 60000,
            tickets: 60,
            items: 60,
            first_number: Some("T2026-000001".into()),
            last_number: Some("T2026-000060".into()),
            by_method: vec![crate::reports::MethodRow { method: "card".into(), count: 60, total_cents: 60000 }],
            vat: vec![VatRow { vat_bp: 2100, base_cents: 49587, vat_cents: 10413, total_cents: 60000 }],
            ..crate::reports::Summary::default()
        };
        let day = crate::book::Summary {
            card_cents: 60000,
            total_cents: 60000,
            net_cents: 60000,
            sale_count: 60,
            machines: vec![crate::book::MachineSum { id: 1, sales_cents: 60000, recharge_cents: 0, count: 60 }],
            ..crate::book::Summary::default()
        };
        let rows: Vec<crate::book::Row> = (1..=60)
            .map(|i| crate::book::Row {
                source: "ticket",
                id: i,
                at: format!("2026-12-28T{:02}:{:02}:00", 9 + (i / 10), (i * 5) % 60),
                concept: format!("Artículo prueba #{i}"),
                cents: 1000,
                method: "card".into(),
                by_name: "Ana".into(),
                supplier: String::new(),
                supplier_nif: String::new(),
                invoice_ref: String::new(),
                vat_bp: 2100,
                machine: Some(1),
                cost_cents: 0,
                number: Some(format!("T2026-{i:06}")),
                refund: false,
                invoice: false,
                printed: Some("printed".into()),
                gone: false,
                deleted_by: None,
                deleted_at: None,
                delete_reason: None,
                splits: None,
            })
            .collect();
        let sheets = report_sheets(&sum, &day, &rows, "2026-12-28", "2026-12-28", &s, "Ana", true);
        assert!(sheets.len() >= 2, "60 rows should paginate cleanly across >=2 A4 sheets, got {}", sheets.len());
        let all = texts(&sheets).join("\n");
        assert!(all.contains("HOJA DE VENTAS") && all.contains("T2026-000001") && all.contains("T2026-000060"));
        assert!(all.contains("Página 1 de"));
        let pdf = to_pdf(&sheets, "HOJA-VENTAS-2026-12-28");
        assert!(pdf.starts_with(b"%PDF-1.") && pdf.ends_with(b"%%EOF\n"));
    }
}
