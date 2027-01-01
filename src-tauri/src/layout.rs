// Turns a ticket into fixed-width lines. The same lines feed the on-screen
// preview and the ESC/POS encoder, so what the cashier sees is what prints.

use serde::{Deserialize, Serialize};

use crate::book;
use crate::cash::{Drawer, Session};
use crate::codepage::{printable, CodePage};
use crate::money::{div_round, fmt, fmt_rate};
use crate::repairs::Repair;
use crate::reports::Summary;
use crate::settings::Settings;
use crate::tickets::{compute, now, Customer, Payment, PaymentSplits, SaleLine, ShopInfo, TicketRecord, Totals, VatView};
use crate::verifactu;

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Size {
    Normal,
    Tall,
    Big,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "t", rename_all = "lowercase")]
pub enum Line {
    Text { text: String, bold: bool, size: Size },
    Logo,
    // the AEAT's QR: rows of modules ('1' dark) and the printer dots per module
    Qr { rows: Vec<String>, module: usize },
}

pub enum Visual<'a> {
    Blank,
    Logo,
    Qr { rows: &'a [String], module: usize },
    Rule { heavy: bool },
    Badge(&'a str),
    Pill(&'a str),
    Total { label: &'a str, amount: &'a str },
    Heading { text: &'a str, big: bool },
    TableHead(&'a str),
    TableRow { text: &'a str, bold: bool },
    Pair { left: &'a str, right: &'a str, bold: bool },
    Center { text: &'a str, bold: bool },
    Text { text: &'a str, bold: bool },
}

fn is_rule(s: &str, ch: char) -> bool {
    s.len() >= 8 && s.chars().all(|c| c == ch)
}

fn is_badge(s: &str) -> bool {
    matches!(
        s,
        "FACTURA"
            | "FACTURA SIMPLIFICADA"
            | "FACTURA RECTIFICATIVA"
            | "FACTURA SIMPLIFICADA RECTIFICATIVA"
            | "PRESUPUESTO"
            | "ALBARÁN"
            | "ALBARAN"
            | "NOTA DE VENTA"
            | "TICKET"
            | "TICKET DE DEVOLUCIÓN"
            | "RESGUARDO DE REPARACIÓN"
            | "JUSTIFICANTE DE ENTREGA"
            | "JUSTIFICANTE DE RECARGA"
            | "RESUMEN DE VENTAS"
            | "CIERRE DE CAJA"
            | "CÓDIGO DE RECUPERACIÓN"
            | "PRUEBA DE IMPRESIÓN"
    )
}

fn split_pair(text: &str) -> Option<(&str, &str)> {
    let body = text.trim_end();
    let trimmed = body.trim_start();
    let lead = body.len() - trimmed.len();
    if lead > 2 {
        return None;
    }
    let gap = trimmed.find("  ")?;
    let left = trimmed[..gap].trim_end();
    let rest = trimmed[gap..].trim_start();
    if left.is_empty() || rest.is_empty() || rest.contains("  ") {
        return None;
    }
    Some((&body[..lead + left.len()], rest))
}

fn is_total_line(l: &Line) -> bool {
    matches!(l, Line::Text { text, size: Size::Big, .. } if text.trim().starts_with("TOTAL"))
}

// Classifies fixed-width lines into visual elements for modern raster/GDI/PDF
// rendering while keeping the underlying plain text unchanged.
pub fn classify(lines: &[Line], cols: usize) -> Vec<Visual<'_>> {
    let mut out = Vec::with_capacity(lines.len());
    let mut in_table = false;
    for (i, line) in lines.iter().enumerate() {
        match line {
            Line::Logo => {
                in_table = false;
                out.push(Visual::Logo);
            }
            Line::Qr { rows, module } => {
                in_table = false;
                out.push(Visual::Qr { rows, module: *module });
            }
            Line::Text { text, bold, size } => {
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    out.push(Visual::Blank);
                    continue;
                }
                if is_rule(trimmed, '-') {
                    in_table = false;
                    out.push(Visual::Rule { heavy: false });
                    continue;
                }
                if is_rule(trimmed, '=') {
                    in_table = false;
                    let around_total = lines.get(i + 1).is_some_and(is_total_line) || i.checked_sub(1).and_then(|k| lines.get(k)).is_some_and(is_total_line);
                    if !around_total {
                        out.push(Visual::Rule { heavy: true });
                    }
                    continue;
                }
                if is_rule(trimmed, '_') {
                    in_table = false;
                    out.push(Visual::Rule { heavy: false });
                    continue;
                }
                if *size == Size::Big && trimmed.starts_with("TOTAL") {
                    in_table = false;
                    if let Some((l, r)) = split_pair(trimmed) {
                        out.push(Visual::Total { label: l.trim(), amount: r.trim() });
                    } else {
                        out.push(Visual::Total { label: "TOTAL", amount: trimmed.strip_prefix("TOTAL").unwrap_or(trimmed).trim() });
                    }
                    continue;
                }
                if *bold && ((trimmed.starts_with("*** ") && trimmed.ends_with(" ***")) || trimmed.starts_with("PENDIENTE:") || trimmed.starts_with("COBRAR ")) {
                    in_table = false;
                    let inner = trimmed.strip_prefix("*** ").and_then(|s| s.strip_suffix(" ***")).unwrap_or(trimmed);
                    out.push(Visual::Pill(inner));
                    continue;
                }
                if *size != Size::Normal {
                    in_table = false;
                    out.push(Visual::Heading { text: trimmed, big: *size == Size::Big });
                    continue;
                }
                if *bold && is_badge(trimmed) {
                    in_table = false;
                    out.push(Visual::Badge(trimmed));
                    continue;
                }
                if trimmed.len() >= 24 && trimmed.starts_with("1234567890") && trimmed.chars().all(|c| c.is_ascii_digit()) {
                    in_table = false;
                    out.push(Visual::TableRow { text: trimmed, bold: false });
                    continue;
                }
                if (trimmed.starts_with("UDS ") && trimmed.contains("DESCRIPCI")) || (trimmed.starts_with("IVA ") && trimmed.contains("BASE")) {
                    in_table = true;
                    out.push(Visual::TableHead(trimmed));
                    continue;
                }
                if in_table {
                    out.push(Visual::TableRow { text: text.trim_end(), bold: *bold });
                    continue;
                }
                if let Some((left, right)) = split_pair(text) {
                    out.push(Visual::Pair { left, right, bold: *bold });
                    continue;
                }
                let lead = text.chars().take_while(|c| *c == ' ').count();
                let center_pad = cols.saturating_sub(len(trimmed)) / 2;
                let indented = lead == 2 && (trimmed.starts_with("P.U. ") || trimmed.starts_with("IMEI "));
                if lead >= 1 && lead == center_pad && !indented {
                    out.push(Visual::Center { text: trimmed, bold: *bold });
                } else {
                    out.push(Visual::Text { text: trimmed, bold: *bold });
                }
            }
        }
    }
    out
}

pub fn len(s: &str) -> usize {
    s.chars().count()
}

fn pad_right(s: &str, w: usize) -> String {
    let n = len(s);
    if n >= w {
        s.chars().take(w).collect()
    } else {
        format!("{s}{}", " ".repeat(w - n))
    }
}

fn pad_left(s: &str, w: usize) -> String {
    let n = len(s);
    if n >= w {
        s.to_string()
    } else {
        format!("{}{s}", " ".repeat(w - n))
    }
}

pub fn wrap(s: &str, w: usize) -> Vec<String> {
    let mut out = Vec::new();
    for para in s.split('\n') {
        let mut cur = String::new();
        for word in para.split_whitespace() {
            let mut word = word.to_string();
            while len(&word) > w {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
                out.push(word.chars().take(w).collect());
                word = word.chars().skip(w).collect();
            }
            if word.is_empty() {
                continue;
            }
            if cur.is_empty() {
                cur = word;
            } else if len(&cur) + 1 + len(&word) <= w {
                cur.push(' ');
                cur.push_str(&word);
            } else {
                out.push(std::mem::replace(&mut cur, word));
            }
        }
        out.push(cur);
    }
    out
}

pub fn datetime(ts: &str) -> String {
    if ts.len() >= 16 && ts.is_char_boundary(16) {
        format!("{}/{}/{} {}", &ts[8..10], &ts[5..7], &ts[0..4], &ts[11..16])
    } else {
        ts.to_string()
    }
}

pub fn date(d: &str) -> String {
    if d.len() >= 10 && d.is_char_boundary(10) {
        format!("{}/{}/{}", &d[8..10], &d[5..7], &d[0..4])
    } else {
        d.to_string()
    }
}

pub fn method_label(m: &str) -> &'static str {
    match m {
        "cash" => "Efectivo",
        "card" => "Tarjeta",
        "bizum" => "Bizum",
        "transfer" => "Transferencia",
        "mixed" => "Pago mixto",
        _ => "Otro",
    }
}

// each machine apart, when the shop has more than one
fn machine_lines(d: &mut Doc, s: &Settings, machines: &[book::MachineSum]) {
    if machines.is_empty() || !(s.several_machines() || machines.len() > 1) {
        return;
    }
    d.rule('-');
    for m in machines {
        d.pair(&format!("{} ({})", s.machine_name(m.id), m.count), &fmt(m.sales_cents + m.recharge_cents), false, Size::Normal);
    }
}

fn refund_label(m: &str) -> &'static str {
    match m {
        "cash" => "Devuelto en efectivo",
        "card" => "Devuelto a la tarjeta",
        "bizum" => "Devuelto por Bizum",
        "transfer" => "Devuelto por transferencia",
        _ => "Devuelto",
    }
}

// The lines as plain text, for a ticket sent by WhatsApp or email. A double
// width line is laid out again at single width over the whole paper: a pair
// with its two ends apart, a title centred. Logo and QR have no text form.
pub fn plain(lines: &[Line], cols: usize) -> String {
    let mut out = Vec::new();
    for l in lines {
        let Line::Text { text, size, .. } = l else { continue };
        let t = text.trim_end();
        if *size != Size::Big {
            out.push(t.to_string());
            continue;
        }
        let body = t.trim_start();
        let gap = body.find("  ");
        let line = match gap {
            Some(i) => {
                let (left, right) = (body[..i].trim(), body[i..].trim());
                let n = len(left) + len(right);
                format!("{left}{}{right}", " ".repeat(cols.saturating_sub(n).max(1)))
            }
            // titles: the shop's name, a repair's number
            None => format!("{}{body}", " ".repeat(cols.saturating_sub(len(body)) / 2)),
        };
        out.push(line);
    }
    while out.last().is_some_and(|l| l.is_empty()) {
        out.pop();
    }
    out.join("\n")
}

pub struct Doc {
    pub cols: usize,
    cp: CodePage,
    pub lines: Vec<Line>,
}

impl Doc {
    pub fn new(s: &Settings) -> Doc {
        Doc { cols: s.columns as usize, cp: CodePage::parse(&s.codepage), lines: Vec::new() }
    }

    fn width(&self, size: Size) -> usize {
        if size == Size::Big {
            self.cols / 2
        } else {
            self.cols
        }
    }

    fn clean(&self, s: &str) -> String {
        printable(s, self.cp)
    }

    // every line goes through here; anything wider than the paper is split
    // so the printer never wraps on its own
    fn raw(&mut self, text: String, bold: bool, size: Size) {
        let w = self.width(size);
        if len(&text) <= w {
            self.lines.push(Line::Text { text, bold, size });
            return;
        }
        let chars: Vec<char> = text.chars().collect();
        for chunk in chars.chunks(w) {
            self.lines.push(Line::Text { text: chunk.iter().collect(), bold, size });
        }
    }

    pub fn blank(&mut self) {
        self.raw(String::new(), false, Size::Normal);
    }

    pub fn rule(&mut self, c: char) {
        self.raw(c.to_string().repeat(self.cols), false, Size::Normal);
    }

    pub fn logo(&mut self) {
        self.lines.push(Line::Logo);
    }

    // between 30 and 40 mm, with four modules of white around it
    pub fn qr(&mut self, rows: Vec<String>) {
        let paper = (self.cols * 12).min(576);
        let module = verifactu::module_dots(rows.len()).min(paper / (rows.len() + 8)).max(1);
        self.lines.push(Line::Qr { rows, module });
    }

    pub fn left(&mut self, s: &str, bold: bool, size: Size) {
        let w = self.width(size);
        for l in wrap(&self.clean(s), w) {
            self.raw(l, bold, size);
        }
    }

    pub fn center(&mut self, s: &str, bold: bool, size: Size) {
        let w = self.width(size);
        for l in wrap(&self.clean(s), w) {
            let pad = (w - len(&l)) / 2;
            self.raw(format!("{}{l}", " ".repeat(pad)), bold, size);
        }
    }

    pub fn pair(&mut self, l: &str, r: &str, bold: bool, size: Size) {
        let w = self.width(size);
        let (l, r) = (self.clean(l), self.clean(r));
        if len(&r) >= w {
            self.left(&l, bold, size);
            self.raw(r, bold, size);
            return;
        }
        let mut parts = wrap(&l, w);
        let last = parts.pop().unwrap_or_default();
        for p in parts {
            self.raw(p, bold, size);
        }
        if len(&last) + 1 + len(&r) <= w {
            self.raw(format!("{}{r}", pad_right(&last, w - len(&r))), bold, size);
        } else {
            self.raw(last, bold, size);
            self.raw(pad_left(&r, w), bold, size);
        }
    }
}

pub struct TicketView<'a> {
    pub shop: &'a ShopInfo,
    pub kind: &'a str,
    pub number: &'a str,
    pub issued_at: &'a str,
    pub user_name: &'a str,
    pub lines: &'a [SaleLine],
    pub totals: &'a Totals,
    pub payment: Option<&'a Payment>,
    // number and date of the sale a refund corrects
    pub refund_of: Option<(&'a str, &'a str)>,
    pub reason: Option<&'a str>,
    // how much the paper says about VAT
    pub vat: VatView,
    // free words of a bill, under what was sold
    pub note: Option<&'a str>,
    pub copy: bool,
    pub voided: bool,
    // a full invoice is made out to someone
    pub customer: Option<&'a Customer>,
    pub training: bool,
    // the address in the AEAT's QR, when VERI*FACTU recorded the ticket
    pub qr: Option<&'a str>,
    // customizable document header & tax labels (empty = standard defaults)
    pub doc_title: &'a str,
    pub tax_label: &'a str,
    pub tax_note: &'a str,
}

// What the shop chose to show; an invoice made out to a customer always
// shows the NIF and address
fn header(d: &mut Doc, shop: &ShopInfo, invoice: bool) {
    let name = shop.name.trim();
    if !name.is_empty() {
        let size = if len(name) <= d.cols / 2 { Size::Big } else { Size::Tall };
        d.center(name, true, size);
    }
    if shop.name_only {
        return;
    }
    let tag = shop.tagline.trim();
    if !tag.is_empty() && (invoice || shop.show_tagline.unwrap_or(true)) {
        d.center(tag, false, Size::Normal);
    }
    let legal = shop.legal_name.trim();
    let show_legal = !legal.is_empty() && !legal.eq_ignore_ascii_case(name) && (invoice || shop.show_legal.unwrap_or(true));
    let legal_bottom = shop.legal_bottom.unwrap_or(false);
    // by default, legal company sits directly under trade name; bottom mode places it after contact info
    if show_legal && !legal_bottom {
        d.center(legal, false, Size::Normal);
    }
    if invoice || shop.show_address.unwrap_or(true) {
        for l in shop.address.lines().map(str::trim).filter(|l| !l.is_empty()) {
            d.center(l, false, Size::Normal);
        }
    }
    if shop.show_phone.unwrap_or(true) && !shop.phone.trim().is_empty() {
        d.center(&format!("Tel. {}", shop.phone.trim()), false, Size::Normal);
    }
    if (invoice || shop.show_email.unwrap_or(true)) && !shop.email.trim().is_empty() {
        d.center(&format!("Email: {}", shop.email.trim()), false, Size::Normal);
    }
    if (invoice || shop.show_website.unwrap_or(true)) && !shop.website.trim().is_empty() {
        d.center(shop.website.trim(), false, Size::Normal);
    }
    if show_legal && legal_bottom {
        let line = if (invoice || shop.show_nif.unwrap_or(true)) && !shop.nif.trim().is_empty() {
            format!("{legal} · NIF: {}", shop.nif.trim())
        } else {
            legal.to_string()
        };
        d.center(&line, false, Size::Normal);
    } else if (invoice || shop.show_nif.unwrap_or(true)) && !shop.nif.trim().is_empty() {
        d.center(&format!("NIF: {}", shop.nif.trim()), false, Size::Normal);
    }
    for l in shop.header_note.lines().map(str::trim).filter(|l| !l.is_empty()) {
        d.center(l, false, Size::Normal);
    }
}

// a ticket is a factura simplificada only when it names the shop's NIF
fn fiscal(shop: &ShopInfo) -> bool {
    !shop.name_only && shop.show_nif.unwrap_or(true) && !shop.nif.trim().is_empty()
}

// a full invoice states each unit price without VAT
fn net_unit(l: &SaleLine) -> String {
    format!("P.U. sin IVA {}", fmt(div_round(l.unit_cents * 10_000, 10_000 + l.vat_bp)))
}

fn items(d: &mut Doc, lines: &[SaleLine], full: bool) {
    if lines.is_empty() {
        d.center("(sin artículos)", false, Size::Normal);
        return;
    }
    if d.cols < 42 {
        for l in lines {
            item_two_lines(d, l);
            if full {
                d.left(&format!("  {}", net_unit(l)), false, Size::Normal);
            }
        }
        return;
    }
    // returns carry negative quantities, so the column grows to fit "-999"
    let qw = lines.iter().map(|l| len(&l.qty.to_string())).max().unwrap_or(0).max(3);
    let desc = d.cols - qw - 1 - 9 - 9;
    let head = format!(
        "{} {}{}{}",
        pad_right("UDS", qw),
        pad_right(&d.clean("DESCRIPCIÓN"), desc),
        pad_left("PRECIO", 9),
        pad_left("IMPORTE", 9)
    );
    d.raw(head, false, Size::Normal);
    for l in lines {
        let price = fmt(l.unit_cents);
        let total = fmt(l.total());
        if len(&price) > 8 || len(&total) > 8 {
            item_two_lines(d, l);
            if full {
                d.left(&format!("  {}", net_unit(l)), false, Size::Normal);
            }
            continue;
        }
        let (item, imei) = split_imei(&l.name);
        let mut name = wrap(&d.clean(item), desc).into_iter();
        let first = name.next().unwrap_or_default();
        d.raw(
            format!("{:>qw$} {}{}{}", l.qty, pad_right(&first, desc), pad_left(&price, 9), pad_left(&total, 9)),
            false,
            Size::Normal,
        );
        for rest in name {
            d.raw(format!("{}{rest}", " ".repeat(qw + 1)), false, Size::Normal);
        }
        if let Some(n) = imei {
            for part in wrap(&d.clean(&format!("IMEI {n}")), d.cols - qw - 1) {
                d.raw(format!("{}{part}", " ".repeat(qw + 1)), false, Size::Normal);
            }
        }
        if full {
            d.raw(format!("{}{}", " ".repeat(qw + 1), net_unit(l)), false, Size::Normal);
        }
    }
}

// A phone's IMEI or serial number, written after its name on a bill as
// "name · IMEI 3567…", goes on a line of its own: a number of 15 digits is
// never cut in two by the edge of the paper.
fn split_imei(name: &str) -> (&str, Option<&str>) {
    match name.split_once(" · IMEI ") {
        Some((item, number)) if !item.trim().is_empty() && !number.trim().is_empty() => (item.trim(), Some(number.trim())),
        _ => (name, None),
    }
}

fn item_two_lines(d: &mut Doc, l: &SaleLine) {
    let (name, imei) = split_imei(&l.name);
    d.left(name, false, Size::Normal);
    if let Some(n) = imei {
        d.left(&format!("IMEI {n}"), false, Size::Normal);
    }
    d.pair(&format!("  {} x {}", l.qty, fmt(l.unit_cents)), &fmt(l.total()), false, Size::Normal);
}

fn vat_table(d: &mut Doc, t: &Totals, label: &str) {
    let w = ((d.cols - 6) / 3).min(12);
    let first = d.cols - 3 * w;
    let cells: Vec<[String; 4]> = t.vat.iter().map(|r| [fmt_rate(r.vat_bp), fmt(r.base_cents), fmt(r.vat_cents), fmt(r.total_cents)]).collect();
    // On 58 mm paper a column holds 8 characters: 1.199,00 would touch the
    // amount before it, and 10.000,00 would break the line. Amounts that
    // need the room get a line each.
    if cells.iter().any(|c| len(&c[0]) >= first || c[1..].iter().any(|a| len(a) >= w)) {
        for c in &cells {
            d.left(&format!("{label} {}", c[0]), false, Size::Normal);
            for (name, amount) in ["Base", "Cuota", "Total"].iter().zip(&c[1..]) {
                d.pair(name, amount, false, Size::Normal);
            }
        }
        return;
    }
    let row = |a: &str, b: &str, c: &str, e: &str| {
        format!("{}{}{}{}", pad_right(a, first), pad_left(b, w), pad_left(c, w), pad_left(e, w))
    };
    d.raw(row(&label.to_uppercase(), "BASE", "CUOTA", "TOTAL"), false, Size::Normal);
    for c in &cells {
        d.raw(row(&c[0], &c[1], &c[2], &c[3]), false, Size::Normal);
    }
}

pub fn ticket(v: &TicketView, s: &Settings, logo: bool) -> Vec<Line> {
    let mut d = Doc::new(s);
    if logo && !v.shop.name_only {
        d.logo();
    }
    if v.training {
        d.center("*** PRUEBA · SIN VALIDEZ ***", true, Size::Normal);
    }
    // RD 1007/2023: the QR comes before the invoice itself, labelled above
    // and, since every record goes to the AEAT, with the legend below
    if let Some(rows) = v.qr.and_then(verifactu::qr_rows) {
        d.center("QR tributario:", true, Size::Normal);
        d.qr(rows);
        d.center("VERI*FACTU", true, Size::Normal);
        d.blank();
    }
    let fiscal_customer = v.customer.is_some_and(Customer::is_fiscal);
    // each price without VAT too: only an invoice that shows its VAT
    let detail = fiscal_customer && v.vat == VatView::Full;
    header(&mut d, v.shop, fiscal_customer);
    d.blank();
    let refund = v.kind == "refund";
    let custom_title = if !v.doc_title.trim().is_empty() {
        v.doc_title.trim()
    } else if !fiscal_customer && !refund {
        v.shop.custom_title.trim()
    } else {
        ""
    };
    let title_owned;
    let title = if !custom_title.is_empty() {
        title_owned = custom_title.to_uppercase();
        title_owned.as_str()
    } else {
        match (fiscal_customer, refund, fiscal(v.shop)) {
            (true, false, _) => "FACTURA",
            (true, true, _) => "FACTURA RECTIFICATIVA",
            (false, false, true) => "FACTURA SIMPLIFICADA",
            (false, true, true) => "FACTURA SIMPLIFICADA RECTIFICATIVA",
            (false, false, false) => "TICKET",
            (false, true, false) => "TICKET DE DEVOLUCIÓN",
        }
    };
    if fiscal_customer || v.qr.is_some() || v.shop.show_title.unwrap_or(true) {
        d.center(title, true, Size::Normal);
    }
    d.pair(&format!("Nº {}", v.number), &datetime(v.issued_at), false, Size::Normal);
    if let Some(c) = v.customer {
        if !c.name.trim().is_empty() {
            d.left(&format!("Cliente: {}", c.name.trim()), false, Size::Normal);
        }
        if !c.nif.trim().is_empty() {
            let doc_lbl = match c.doc_type.trim() {
                "" | "DNI/NIE" | "NIF" => "NIF",
                other => other,
            };
            d.left(&format!("{doc_lbl}: {}", c.nif.trim()), false, Size::Normal);
        }
        if !c.phone.trim().is_empty() {
            d.left(&format!("Tel.: {}", c.phone.trim()), false, Size::Normal);
        }
        if !c.email.trim().is_empty() {
            d.left(&format!("Email: {}", c.email.trim()), false, Size::Normal);
        }
        for l in c.address.lines().map(str::trim).filter(|l| !l.is_empty()) {
            d.left(l, false, Size::Normal);
        }
    }
    if let Some((number, at)) = v.refund_of {
        d.left(&format!("Rectifica a: {number} del {}", date(at)), false, Size::Normal);
    }
    if let Some(r) = v.reason.map(str::trim).filter(|r| !r.is_empty()) {
        d.left(&format!("Motivo: {r}"), false, Size::Normal);
    }
    if v.shop.show_cashier.unwrap_or(true) && !v.user_name.trim().is_empty() {
        d.left(&format!("Le atendió: {}", v.user_name.trim()), false, Size::Normal);
    }
    if v.copy {
        d.center("*** COPIA ***", true, Size::Normal);
    }
    if v.voided {
        d.center("*** TICKET ANULADO ***", true, Size::Normal);
    }
    d.rule('-');
    items(&mut d, v.lines, detail);
    // the total stands apart between two heavier rules
    d.rule('=');
    d.pair("TOTAL", &format!("{} €", fmt(v.totals.total_cents)), true, Size::Big);
    d.rule('=');
    let show_pay = v.shop.show_payment.unwrap_or(true) || fiscal_customer;
    if show_pay {
        if let Some(p) = v.payment {
            let card_lbl_owned;
            let card_lbl = if let Some(m) = p.machine.filter(|_| s.several_machines()) {
                card_lbl_owned = format!("Tarjeta ({})", s.machine_name(m));
                card_lbl_owned.as_str()
            } else {
                "Tarjeta"
            };
            if refund {
                let lbl = if p.method == "card" {
                    if let Some(m) = p.machine.filter(|_| s.several_machines()) {
                        format!("Devuelto en {}", s.machine_name(m))
                    } else {
                        refund_label(&p.method).to_string()
                    }
                } else {
                    refund_label(&p.method).to_string()
                };
                d.pair(&lbl, &fmt(p.tendered_cents.abs()), false, Size::Normal);
            } else if p.method == "mixed" {
                d.pair(method_label(&p.method), &fmt(p.tendered_cents), false, Size::Normal);
                if let Some(sp) = p.splits {
                    let mixed_card_lbl = format!("  {card_lbl}");
                    for (lbl, c) in [
                        ("  Efectivo", sp.cash_cents),
                        (mixed_card_lbl.as_str(), sp.card_cents),
                        ("  Bizum", sp.bizum_cents),
                        ("  Transferencia", sp.transfer_cents),
                    ] {
                        if c != 0 {
                            d.pair(lbl, &fmt(c), false, Size::Normal);
                        }
                    }
                }
            } else {
                let lbl = if p.method == "card" { card_lbl } else { method_label(&p.method) };
                d.pair(lbl, &fmt(p.tendered_cents), false, Size::Normal);
                // the change, when there was any to give
                if p.method == "cash" && p.change_cents != 0 {
                    d.pair("Cambio", &fmt(p.change_cents), false, Size::Normal);
                }
            }
        }
    }
    let tax_lbl = if v.tax_label.trim().is_empty() { "IVA" } else { v.tax_label.trim() };
    let table = v.vat == VatView::Full && !v.totals.vat.is_empty();
    if table {
        if show_pay && v.payment.is_some() {
            d.rule('-');
        }
        vat_table(&mut d, v.totals, tax_lbl);
    }
    if table || (show_pay && v.payment.is_some()) {
        d.rule('-');
    }
    let show_count = v.shop.show_items_count.unwrap_or(true);
    let count = if refund {
        format!("Artículos devueltos: {}", -v.totals.item_count)
    } else {
        format!("Artículos: {}", v.totals.item_count)
    };
    // Without the table the rate is still printed, as a simplified invoice
    // asks; a shop that wants nothing about VAT on its paper gets just that.
    let rates: Vec<String> = v.totals.vat.iter().map(|r| fmt_rate(r.vat_bp)).collect();
    let custom_tax_note = v.tax_note.trim();
    let words = if !custom_tax_note.is_empty() {
        custom_tax_note.to_string()
    } else {
        match v.vat {
            VatView::None => String::new(),
            VatView::Note if !rates.is_empty() => format!("{tax_lbl} {} incluido", rates.join(" y ")),
            _ => format!("{tax_lbl} incluido"),
        }
    };
    if show_count {
        d.pair(&count, &words, false, Size::Normal);
    } else if !words.is_empty() {
        d.center(&words, false, Size::Normal);
    }
    if let Some(n) = v.note.map(str::trim).filter(|n| !n.is_empty()) {
        d.blank();
        for l in n.lines() {
            d.left(l.trim(), false, Size::Normal);
        }
    }
    let footer = v.shop.footer.trim();
    if !footer.is_empty() {
        d.blank();
        for l in footer.lines() {
            if l.trim().is_empty() {
                d.blank();
            } else {
                d.center(l.trim(), false, Size::Normal);
            }
        }
    }
    if v.training {
        d.blank();
        d.center("*** PRUEBA · SIN VALIDEZ ***", true, Size::Normal);
    }
    d.lines
}

// a reprint shows the totals and VAT stored when the ticket was issued
pub fn record(r: &TicketRecord, s: &Settings, logo: bool, copy: bool) -> Vec<Line> {
    let vat = if r.vat.is_empty() { compute(&r.lines).vat } else { r.vat.clone() };
    let totals = Totals { total_cents: r.total_cents, item_count: r.item_count, vat };
    let v = TicketView {
        shop: &r.shop,
        kind: &r.kind,
        number: &r.number,
        issued_at: &r.issued_at,
        user_name: &r.user_name,
        lines: &r.lines,
        totals: &totals,
        payment: Some(&r.payment),
        refund_of: r.refund_of.as_ref().map(|t| (t.number.as_str(), t.issued_at.as_str())),
        reason: r.refund_reason.as_deref(),
        vat: r.shop.vat_view(r.customer.as_ref().is_some_and(Customer::is_fiscal), s.show_vat),
        note: r.note.as_deref(),
        copy,
        voided: r.voided_at.is_some(),
        customer: r.customer.as_ref(),
        training: r.training,
        qr: r.qr.as_deref(),
        doc_title: &r.doc_title,
        tax_label: &r.tax_label,
        tax_note: &r.tax_note,
    };
    ticket(&v, s, logo)
}

fn device(r: &Repair) -> String {
    let colour = r.data.colour.trim();
    if colour.is_empty() {
        r.data.device()
    } else {
        format!("{} · {colour}", r.data.device())
    }
}

// the fault as the customer told it, line by line
fn fault(d: &mut Doc, r: &Repair) {
    for (i, l) in r.data.fault.lines().map(str::trim).filter(|l| !l.is_empty()).enumerate() {
        let l = if i == 0 { format!("Avería: {l}") } else { l.to_string() };
        d.left(&l, false, Size::Normal);
    }
}

// What the customer takes home while the phone stays in the shop.
pub fn resguardo(r: &Repair, s: &Settings, logo: bool) -> Vec<Line> {
    let mut d = Doc::new(s);
    let name_only = s.repair_name_only || r.shop.name_only;
    if logo && !name_only {
        d.logo();
    }
    let shop = if name_only && !r.shop.name_only {
        ShopInfo { name_only: true, ..r.shop.clone() }
    } else {
        r.shop.clone()
    };
    header(&mut d, &shop, !name_only && s.repair_show_legal);
    d.blank();
    d.center("RESGUARDO DE REPARACIÓN", true, Size::Normal);
    d.pair(&format!("Nº {}", r.number), &datetime(&r.created_at), false, Size::Normal);
    if r.shop.show_cashier.unwrap_or(true) && !r.created_by.trim().is_empty() {
        d.left(&format!("Le atendió: {}", r.created_by.trim()), false, Size::Normal);
    }
    match (r.status.as_str(), r.closed_at.as_deref()) {
        ("delivered", Some(at)) => d.center(&format!("*** ENTREGADO EL {} ***", date(at)), true, Size::Normal),
        ("cancelled", _) => d.center("*** CANCELADO ***", true, Size::Normal),
        _ => {}
    }
    d.rule('-');
    let x = &r.data;
    // what was not given is left out, not printed empty
    for (label, value) in [
        ("Cliente", x.customer_name.clone()),
        ("Teléfono", x.customer_phone.clone()),
        ("DNI/NIE", x.customer_dni.clone()),
        ("Equipo", device(r)),
    ] {
        if !value.trim().is_empty() {
            d.left(&format!("{label}: {}", value.trim()), false, Size::Normal);
        }
    }
    if !x.imei.is_empty() {
        d.left(&format!("IMEI/N.º serie: {}", x.imei), false, Size::Normal);
    }
    fault(&mut d, r);
    if !x.approx_delivery.trim().is_empty() {
        d.left(&format!("Entrega aprox.: {}", x.approx_delivery.trim()), false, Size::Normal);
    }
    if s.repair_passcode_on_receipt && !x.passcode.trim().is_empty() {
        d.left(&format!("Contraseña: {}", x.passcode.trim()), false, Size::Normal);
    }
    d.rule('-');
    let eur = |c: i64| format!("{} €", fmt(c));
    match x.estimate_cents {
        Some(e) => d.pair("Presupuesto", &eur(e), false, Size::Normal),
        None => d.pair("Presupuesto", "pendiente", false, Size::Normal),
    }
    if r.deposit_cents > 0 {
        d.pair("Anticipo", &eur(r.deposit_cents), false, Size::Normal);
        if let (Some(due), true) = (r.due_cents, r.open()) {
            d.pair("A pagar al recoger", &eur(due.max(0)), true, Size::Normal);
        }
    }
    if x.estimate_cents.is_some() || r.deposit_cents > 0 {
        d.left("Precios con IVA incluido", false, Size::Normal);
    }
    // paid or not, as big as the paper allows: nobody has to work it out
    if r.open() {
        d.blank();
        match (r.pay.as_str(), r.due_cents) {
            ("paid", _) => d.center("*** PAGADO ***", true, Size::Tall),
            ("partial" | "unpaid", Some(due)) => d.center(&format!("PENDIENTE: {}", eur(due.max(0))), true, Size::Tall),
            _ => {}
        }
    }
    let terms = r.terms.trim();
    if !terms.is_empty() {
        d.rule('-');
        for l in terms.lines() {
            if l.trim().is_empty() {
                d.blank();
            } else {
                d.left(l.trim(), false, Size::Normal);
            }
        }
    }
    d.rule('-');
    d.center("Presente este resguardo para recoger", true, Size::Normal);
    d.center(&r.number, true, Size::Tall);
    d.lines
}

// Printed when the phone goes back to its owner: the shop keeps it, signed,
// with the resguardo the customer hands back.
pub fn repair_delivery(r: &Repair, s: &Settings, logo: bool) -> Vec<Line> {
    let mut d = Doc::new(s);
    let name_only = s.repair_name_only || r.shop.name_only;
    if logo && !name_only {
        d.logo();
    }
    let shop = if name_only && !r.shop.name_only {
        ShopInfo { name_only: true, ..r.shop.clone() }
    } else {
        r.shop.clone()
    };
    header(&mut d, &shop, !name_only && s.repair_show_legal);
    d.blank();
    d.center("JUSTIFICANTE DE ENTREGA", true, Size::Normal);
    let at = r.closed_at.clone().filter(|_| r.status == "delivered").unwrap_or_else(now);
    d.pair(&format!("Nº {}", r.number), &datetime(&at), false, Size::Normal);
    d.rule('-');
    let x = &r.data;
    // what was not given is left out, not printed empty
    for (label, value) in [("Cliente", x.customer_name.clone()), ("Teléfono", x.customer_phone.clone()), ("Equipo", device(r))] {
        if !value.trim().is_empty() {
            d.left(&format!("{label}: {}", value.trim()), false, Size::Normal);
        }
    }
    if !x.imei.is_empty() {
        d.left(&format!("IMEI/N.º serie: {}", x.imei), false, Size::Normal);
    }
    d.left(&format!("Recibido el {}", date(&r.created_at)), false, Size::Normal);
    if let Some(t) = &r.ticket {
        d.left(&format!("Cobrado en el ticket {} ({} €)", t.number, fmt(t.total_cents)), false, Size::Normal);
    }
    d.rule('-');
    d.left("El cliente recoge el equipo y devuelve el resguardo.", false, Size::Normal);
    d.blank();
    d.left("Recibí el equipo conforme.", false, Size::Normal);
    d.left("Firma:", false, Size::Normal);
    d.blank();
    d.blank();
    d.rule('_');
    d.lines
}

// The small one that stays with the phone in the workshop.
pub fn repair_slip(r: &Repair, s: &Settings) -> Vec<Line> {
    let mut d = Doc::new(s);
    d.center(&r.number, true, Size::Big);
    d.center(&datetime(&r.created_at), false, Size::Normal);
    d.rule('-');
    if !r.data.customer_name.trim().is_empty() {
        d.left(&r.data.customer_name, true, Size::Normal);
    }
    if !r.data.customer_phone.trim().is_empty() {
        d.left(&format!("Tel. {}", r.data.customer_phone), false, Size::Normal);
    }
    if !device(r).trim().is_empty() {
        d.left(&device(r), true, Size::Normal);
    }
    if !r.data.passcode.trim().is_empty() {
        d.left(&format!("Contraseña: {}", r.data.passcode.trim()), true, Size::Normal);
    }
    if !r.data.approx_delivery.trim().is_empty() {
        d.left(&format!("Entrega: {}", r.data.approx_delivery.trim()), false, Size::Normal);
    }
    fault(&mut d, r);
    // whoever hands it back sees at once whether there is money to take
    if r.open() {
        let eur = |c: i64| format!("{} €", fmt(c));
        match (r.pay.as_str(), r.due_cents) {
            ("paid", _) => {
                d.rule('-');
                d.center("PAGADO", true, Size::Big);
            }
            ("partial" | "unpaid", Some(due)) => {
                d.rule('-');
                d.center(&format!("COBRAR {}", eur(due.max(0))), true, Size::Tall);
            }
            _ => {}
        }
    }
    d.lines
}

pub fn summary(sum: &Summary, day: &book::Summary, from: &str, to: &str, s: &Settings, user: &str) -> Vec<Line> {
    summary_detailed(sum, day, &[], from, to, s, user, false)
}

pub fn mixed_summary(s: &Settings, sp: &PaymentSplits, machine: Option<i64>) -> String {
    let card_name = machine.filter(|_| s.several_machines()).map(|m| s.machine_name(m)).unwrap_or("Tarj.");
    let mut parts = Vec::new();
    if sp.cash_cents != 0 {
        parts.push(format!("Ef. {}", fmt(sp.cash_cents)));
    }
    if sp.card_cents != 0 {
        parts.push(format!("{card_name} {}", fmt(sp.card_cents)));
    }
    if sp.bizum_cents != 0 {
        parts.push(format!("Bizum {}", fmt(sp.bizum_cents)));
    }
    if sp.transfer_cents != 0 {
        parts.push(format!("Transf. {}", fmt(sp.transfer_cents)));
    }
    if parts.is_empty() {
        method_label("mixed").to_string()
    } else {
        format!("Mixto: {}", parts.join(" + "))
    }
}

fn short_pay(s: &Settings, r: &book::Row) -> String {
    if let Some(sp) = r.splits {
        return mixed_summary(s, &sp, r.machine);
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

#[allow(clippy::too_many_arguments)]
pub fn summary_detailed(
    sum: &Summary,
    day: &book::Summary,
    rows: &[book::Row],
    from: &str,
    to: &str,
    s: &Settings,
    user: &str,
    detail: bool,
) -> Vec<Line> {
    let mut d = Doc::new(s);
    if !s.shop_name.trim().is_empty() {
        d.center(s.shop_name.trim(), true, Size::Tall);
    }
    d.center("RESUMEN DE VENTAS", true, Size::Normal);
    if from == to {
        d.center(&date(from), false, Size::Normal);
    } else {
        d.center(&format!("Del {} al {}", date(from), date(to)), false, Size::Normal);
    }
    d.rule('-');
    d.pair("Tickets", &sum.tickets.to_string(), false, Size::Normal);
    if let (Some(a), Some(b)) = (&sum.first_number, &sum.last_number) {
        d.pair("Primero", a, false, Size::Normal);
        d.pair("Último", b, false, Size::Normal);
    }
    d.pair("Artículos", &sum.items.to_string(), false, Size::Normal);
    if sum.voided > 0 {
        d.pair("Anulados", &sum.voided.to_string(), false, Size::Normal);
    }
    if sum.refunds > 0 {
        d.rule('-');
        d.pair("Ventas", &fmt(sum.sales_cents), false, Size::Normal);
        d.pair(&format!("Devoluciones ({})", sum.refunds), &fmt(sum.refund_cents), false, Size::Normal);
    }
    if sum.discounts > 0 || sum.changed > 0 {
        d.rule('-');
        if sum.discounts > 0 {
            d.pair(&format!("Descuentos ({})", sum.discounts), &fmt(sum.discount_cents), false, Size::Normal);
        }
        if sum.changed > 0 {
            d.pair(&format!("Precios cambiados ({})", sum.changed), &fmt(sum.changed_cents), false, Size::Normal);
        }
    }
    if !sum.by_method.is_empty() {
        d.rule('-');
        for m in &sum.by_method {
            d.pair(&format!("{} ({})", method_label(&m.method), m.count), &fmt(m.total_cents), false, Size::Normal);
        }
    }
    machine_lines(&mut d, s, &day.machines);
    d.rule('-');
    d.pair("TOTAL", &format!("{} €", fmt(sum.total_cents)), true, Size::Big);
    if !sum.vat.is_empty() {
        d.rule('-');
        vat_table(
            &mut d,
            &Totals { total_cents: sum.total_cents, item_count: sum.items, vat: sum.vat.clone() },
            "IVA",
        );
    }
    if day.recharge_count > 0 || day.expense_cents != 0 {
        d.rule('-');
        if day.recharge_count > 0 {
            d.pair(&format!("Recargas ({})", day.recharge_count), &fmt(day.recharge_cents), false, Size::Normal);
        }
        d.pair("Gastos", &fmt(-day.expense_cents), false, Size::Normal);
        d.pair("Queda", &fmt(day.net_cents), true, Size::Normal);
    }
    if detail {
        let mut live: Vec<&book::Row> = rows.iter().filter(|r| !r.gone).collect();
        live.sort_by(|a, b| a.at.cmp(&b.at).then_with(|| a.id.cmp(&b.id)));
        const MAX_THERMAL_ROWS: usize = 500;
        let total_ops = live.len();
        d.rule('=');
        d.center(&format!("OPERACIONES ({total_ops})"), true, Size::Normal);
        d.rule('-');
        let one_day = from == to;
        for r in live.iter().take(MAX_THERMAL_ROWS) {
            let when = if one_day {
                if r.at.len() >= 16 && r.at.is_char_boundary(16) { r.at[11..16].to_string() } else { String::new() }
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
            let pay = short_pay(s, r);
            let amt = fmt(r.cents);
            let concept = r.concept.trim();
            let title_line = if concept.is_empty() {
                format!("{when} {tag}")
            } else {
                format!("{when} {concept}")
            };
            d.left(&title_line, false, Size::Normal);
            d.pair(&format!(" {tag} · {pay}"), &amt, r.refund || r.source == "expense", Size::Normal);
        }
        if total_ops > MAX_THERMAL_ROWS {
            d.rule('-');
            d.center(&format!("Mostrando {MAX_THERMAL_ROWS} de {total_ops} (use A4/PDF para todas)"), false, Size::Normal);
        }
        d.rule('-');
        d.pair("Operaciones", &total_ops.to_string(), true, Size::Normal);
        d.pair("TOTAL NETO", &format!("{} €", fmt(day.net_cents)), true, Size::Normal);
    }
    d.rule('-');
    d.left(&format!("Impreso: {} · {}", datetime(&now()), user), false, Size::Normal);
    d.lines
}

// a recharge is the operator's sale, not the shop's: a receipt, not an invoice
pub fn recharge_slip(e: &book::Entry, s: &Settings) -> Vec<Line> {
    let mut d = Doc::new(s);
    if !s.shop_name.trim().is_empty() {
        d.center(s.shop_name.trim(), true, Size::Tall);
    }
    d.center("JUSTIFICANTE DE RECARGA", true, Size::Normal);
    d.rule('-');
    d.left(&datetime(&e.at), false, Size::Normal);
    if !e.supplier.is_empty() {
        d.pair("Operador", &e.supplier, false, Size::Normal);
    }
    d.pair("Pago", method_label(&e.method), false, Size::Normal);
    if let Some(m) = e.machine {
        d.pair("Máquina", s.machine_name(m), false, Size::Normal);
    }
    d.rule('-');
    d.pair("TOTAL", &format!("{} €", fmt(e.cents)), true, Size::Big);
    d.rule('-');
    d.center("No es una factura", false, Size::Normal);
    d.lines
}

// the Z report: what the drawer should hold against what was counted
pub fn cash_close(s: &Settings, session: &Session, drawer: &Drawer, sum: &Summary, machines: &[book::MachineSum], user: &str) -> Vec<Line> {
    let mut d = Doc::new(s);
    if !s.shop_name.trim().is_empty() {
        d.center(s.shop_name.trim(), true, Size::Tall);
    }
    d.center("CIERRE DE CAJA", true, Size::Normal);
    d.rule('-');
    d.pair("Abierta", &format!("{} · {}", datetime(&session.opened_at), session.opened_by), false, Size::Normal);
    if let (Some(at), Some(by)) = (&session.closed_at, &session.closed_by) {
        d.pair("Cerrada", &format!("{} · {by}", datetime(at)), false, Size::Normal);
    }
    d.rule('-');
    d.pair("Tickets", &sum.tickets.to_string(), false, Size::Normal);
    if let (Some(a), Some(b)) = (&sum.first_number, &sum.last_number) {
        d.pair("Primero", a, false, Size::Normal);
        d.pair("Último", b, false, Size::Normal);
    }
    if sum.refunds > 0 {
        d.pair(&format!("Devoluciones ({})", sum.refunds), &fmt(sum.refund_cents), false, Size::Normal);
    }
    if sum.voided > 0 {
        d.pair("Anulados", &sum.voided.to_string(), false, Size::Normal);
    }
    for m in &sum.by_method {
        d.pair(&format!("{} ({})", method_label(&m.method), m.count), &fmt(m.total_cents), false, Size::Normal);
    }
    machine_lines(&mut d, s, machines);
    d.rule('-');
    d.pair("TOTAL", &format!("{} €", fmt(sum.total_cents)), true, Size::Big);
    if !sum.vat.is_empty() {
        d.rule('-');
        vat_table(&mut d, &Totals { total_cents: sum.total_cents, item_count: sum.items, vat: sum.vat.clone() }, "IVA");
    }
    d.rule('=');
    d.center("EFECTIVO", true, Size::Normal);
    d.pair("Fondo inicial", &fmt(session.float_cents), false, Size::Normal);
    d.pair("Ventas en efectivo", &fmt(drawer.cash_cents), false, Size::Normal);
    if drawer.recharge_cents != 0 {
        d.pair("Recargas en efectivo", &fmt(drawer.recharge_cents), false, Size::Normal);
    }
    if drawer.expense_cents != 0 {
        d.pair("Gastos en efectivo", &fmt(-drawer.expense_cents), false, Size::Normal);
    }
    for m in &drawer.moves {
        d.pair(&m.reason, &fmt(m.cents), false, Size::Normal);
    }
    d.pair("Debería haber", &fmt(drawer.expected_cents), true, Size::Normal);
    if let Some(counted) = session.counted_cents {
        d.pair("Contado", &fmt(counted), true, Size::Normal);
        let diff = counted - drawer.expected_cents;
        let label = match diff {
            0 => "Cuadra",
            x if x > 0 => "Sobra",
            _ => "Falta",
        };
        d.pair(label, &fmt(diff.abs()), true, Size::Normal);
    }
    if let Some(note) = session.note.as_deref().filter(|n| !n.trim().is_empty()) {
        d.left(&format!("Nota: {note}"), false, Size::Normal);
    }
    d.rule('-');
    d.left(&format!("Impreso: {} · {}", datetime(&now()), user), false, Size::Normal);
    d.lines
}

pub fn recovery_slip(s: &Settings, code: &str, user: &str) -> Vec<Line> {
    let mut d = Doc::new(s);
    if !s.shop_name.trim().is_empty() {
        d.center(s.shop_name.trim(), true, Size::Tall);
    }
    d.center("CÓDIGO DE RECUPERACIÓN", true, Size::Normal);
    d.rule('=');
    let size = if len(code) <= d.cols / 2 { Size::Big } else { Size::Tall };
    d.center(code, true, size);
    d.rule('=');
    d.left(
        "Sirve para poner una contraseña nueva de administrador en Tiquet si se olvida. Guárdalo fuera de la tienda y no lo enseñes.",
        false,
        Size::Normal,
    );
    d.blank();
    d.left("Al usarlo, Tiquet da un código nuevo y este deja de valer.", false, Size::Normal);
    d.blank();
    d.center(&format!("{} · {}", datetime(&now()), user), false, Size::Normal);
    d.lines
}

pub fn test_page(s: &Settings, user: &str, logo: bool) -> Vec<Line> {
    let mut d = Doc::new(s);
    if logo {
        d.logo();
    }
    d.center("PRUEBA DE IMPRESIÓN", true, Size::Big);
    d.blank();
    d.pair("Impresora", &crate::printer::label(s), false, Size::Normal);
    let mm = if s.columns == 32 { 58 } else { 80 };
    let how = if s.paper_auto { ", automático" } else { "" };
    d.pair("Papel", &format!("{mm} mm, {} col.{how}", s.columns), false, Size::Normal);
    d.pair("Caracteres", &s.codepage.to_uppercase(), false, Size::Normal);
    d.rule('=');
    let ruler: String = (1..=d.cols).map(|i| char::from(b'0' + (i % 10) as u8)).collect();
    d.raw(ruler, false, Size::Normal);
    d.left("Los números caben en una línea si el papel es el correcto. Si se parten, elija 58 mm en Ajustes > Impresora > Papel.", false, Size::Normal);
    d.left("Acentos: áéíóú ÁÉÍÓÚ ñÑ çÇ üÜ", false, Size::Normal);
    d.left("Signos: € ¿? ¡! ºª", false, Size::Normal);
    d.rule('-');
    d.left("Texto en negrita", true, Size::Normal);
    d.left("Doble alto", false, Size::Tall);
    d.left("Grande", true, Size::Big);
    d.rule('-');
    d.center("Si las tildes y el símbolo € salen bien,", false, Size::Normal);
    d.center("la impresora está lista.", false, Size::Normal);
    d.blank();
    d.center(&format!("{} · {}", datetime(&now()), user), false, Size::Normal);
    d.lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repairs::{sketch, RepairIn};
    use crate::tickets::sample_lines;

    fn texts(lines: &[Line]) -> Vec<(String, Size)> {
        lines
            .iter()
            .filter_map(|l| match l {
                Line::Text { text, size, .. } => Some((text.clone(), *size)),
                Line::Logo | Line::Qr { .. } => None,
            })
            .collect()
    }

    fn shop() -> ShopInfo {
        ShopInfo {
            name: "Mi Tienda Móvil".into(),
            address: "Plaça Major, 1\n17600 Figueres (Girona)".into(),
            phone: "972 000 000".into(),
            nif: "B00000000".into(),
            footer: "¡Gracias por su visita!\n\nCambios con ticket en 15 días".into(),
            ..ShopInfo::default()
        }
    }

    fn render(cols: u32, codepage: &str, lines: &[SaleLine]) -> Vec<Line> {
        let s = Settings { columns: cols, codepage: codepage.into(), ..Settings::default() };
        let totals = compute(lines);
        let pay = Payment { method: "cash".into(), tendered_cents: 5000, change_cents: 5000 - totals.total_cents, machine: None, splits: None };
        let shop = shop();
        let v = TicketView {
            shop: &shop,
            kind: "sale",
            number: "T2026-000124",
            issued_at: "2026-10-16T17:00:12",
            user_name: "Ana",
            lines,
            totals: &totals,
            payment: Some(&pay),
            refund_of: None,
            reason: None,
            vat: VatView::of(&s),
            note: None,
            copy: true,
            voided: false,
            customer: None,
            training: false,
            qr: None,
            doc_title: "",
            tax_label: "",
            tax_note: "",
        };
        ticket(&v, &s, true)
    }

    #[test]
    fn a_phone_bill_reads_well_on_any_roll() {
        let phone = SaleLine { name: "iPhone 15 Pro 256 GB Titanio Natural · IMEI 356789012345678".into(), qty: 1, unit_cents: 119_900, vat_bp: 2100, ..SaleLine::default() };
        for cols in [32, 42, 48] {
            let out = texts(&render(cols, "cp858", std::slice::from_ref(&phone)));
            let lines: Vec<&str> = out.iter().map(|(t, _)| t.as_str()).collect();
            // nothing wider than the paper, and the IMEI whole on a line of its own
            assert!(out.iter().all(|(t, size)| len(t) <= if *size == Size::Big { cols as usize / 2 } else { cols as usize }), "{cols}: {lines:#?}");
            assert!(lines.iter().any(|l| l.trim() == "IMEI 356789012345678"), "{cols}: {lines:#?}");
            assert!(!lines.iter().any(|l| l.contains("·")), "{cols}: {lines:#?}");
            // 1.199,00 does not fit a column of 8: each amount gets its line
            if cols == 32 {
                assert!(lines.iter().any(|l| l.starts_with("Base") && l.ends_with("990,91")) && lines.iter().any(|l| l.starts_with("Total") && l.ends_with("1.199,00")), "{lines:#?}");
            } else {
                assert!(lines.iter().any(|l| l.starts_with("IVA") && l.contains("BASE")), "{cols}: {lines:#?}");
            }
        }
        // paid with the exact money: no line for a change of 0,00
        let s = Settings { columns: 48, ..Settings::default() };
        let totals = compute(std::slice::from_ref(&phone));
        let pay = Payment { method: "cash".into(), tendered_cents: totals.total_cents, change_cents: 0, machine: None, splits: None };
        let shop = shop();
        let v = TicketView {
            shop: &shop,
            kind: "sale",
            number: "T2026-000125",
            issued_at: "2026-10-16T17:00:12",
            user_name: "Ana",
            lines: std::slice::from_ref(&phone),
            totals: &totals,
            payment: Some(&pay),
            refund_of: None,
            reason: None,
            vat: VatView::None,
            note: Some("Garantía 1 año"),
            copy: false,
            voided: false,
            customer: None,
            training: false,
            qr: None,
            doc_title: "",
            tax_label: "",
            tax_note: "",
        };
        let out = plain(&ticket(&v, &s, false), 48);
        assert!(out.contains("Efectivo") && !out.lines().any(|l| l.starts_with("Cambio ")) && !out.contains("IVA") && out.contains("Garantía 1 año"), "{out}");
    }

    fn render_refund(cols: u32, lines: &[SaleLine]) -> Vec<Line> {
        let s = Settings { columns: cols, ..Settings::default() };
        let totals = compute(lines);
        let pay = Payment { method: "cash".into(), tendered_cents: totals.total_cents, change_cents: 0, machine: None, splits: None };
        let shop = shop();
        let v = TicketView {
            shop: &shop,
            kind: "refund",
            number: "TR2026-000003",
            issued_at: "2026-10-17T10:30:00",
            user_name: "Ana",
            lines,
            totals: &totals,
            payment: Some(&pay),
            refund_of: Some(("T2026-000124", "2026-10-16T17:00:12")),
            reason: Some("No funciona la carga rápida"),
            vat: VatView::Full,
            note: None,
            copy: false,
            voided: false,
            customer: None,
            training: false,
            qr: None,
            doc_title: "",
            tax_label: "",
            tax_note: "",
        };
        ticket(&v, &s, false)
    }

    #[test]
    fn a_full_invoice_names_the_customer_and_states_net_prices() {
        let s = Settings { show_vat: false, ..Settings::default() };
        let lines = sample_lines(2100);
        let totals = compute(&lines);
        let pay = Payment { method: "card".into(), tendered_cents: totals.total_cents, change_cents: 0, machine: None, splits: None };
        let shop = ShopInfo { legal_name: "Juan Pérez García".into(), ..shop() };
        let acme = Customer { name: "Acme Telecom SL".into(), nif: "B12345674".into(), address: "Rambla 5\n17001 Girona".into(), ..Customer::default() };
        let v = TicketView {
            shop: &shop,
            kind: "sale",
            number: "TF2026-000001",
            issued_at: "2026-10-17T12:00:00",
            user_name: "Ana",
            lines: &lines,
            totals: &totals,
            payment: Some(&pay),
            refund_of: None,
            reason: None,
            vat: VatView::Full,
            note: None,
            copy: false,
            voided: false,
            customer: Some(&acme),
            training: false,
            qr: None,
            doc_title: "",
            tax_label: "",
            tax_note: "",
        };
        let body: Vec<String> = texts(&ticket(&v, &s, false)).into_iter().map(|(t, _)| t).collect();
        let has = |x: &str| assert!(body.iter().any(|l| l.contains(x)), "missing {x:?} in\n{}", body.join("\n"));
        has("Juan Pérez García");
        has("FACTURA");
        has("Cliente: Acme Telecom SL");
        has("NIF: B12345674");
        has("17001 Girona");
        has("P.U. sin IVA 5,70");
        // the VAT table prints even with the breakdown switched off
        assert!(body.iter().any(|l| l.starts_with("21%")), "{}", body.join("\n"));
        assert!(!body.iter().any(|l| l.contains("SIMPLIFICADA")));
    }

    #[test]
    fn a_simplified_ticket_without_the_table_still_states_the_rate() {
        let s = Settings { show_vat: false, ..Settings::default() };
        let body: Vec<String> = texts(&render(48, "cp858", &sample_lines(2100))).into_iter().map(|(t, _)| t).collect();
        let _ = s;
        assert!(body.iter().any(|l| l.ends_with("IVA incluido")));
        let mut lines = sample_lines(2100);
        lines.push(SaleLine { name: "Pilas".into(), qty: 1, unit_cents: 450, vat_bp: 1000, ..SaleLine::default() });
        let totals = compute(&lines);
        let shop = shop();
        let v = TicketView {
            shop: &shop,
            kind: "sale",
            number: "T2026-000009",
            issued_at: "2026-10-17T12:00:00",
            user_name: "Ana",
            lines: &lines,
            totals: &totals,
            payment: None,
            refund_of: None,
            reason: None,
            vat: VatView::Note,
            note: None,
            copy: false,
            voided: false,
            customer: None,
            training: true,
            qr: None,
            doc_title: "",
            tax_label: "",
            tax_note: "",
        };
        let body: Vec<String> = texts(&ticket(&v, &Settings { show_vat: false, ..Settings::default() }, false)).into_iter().map(|(t, _)| t).collect();
        assert!(body.iter().any(|l| l.ends_with("IVA 21% y 10% incluido")), "{}", body.join("\n"));
        assert_eq!(body.iter().filter(|l| l.contains("PRUEBA")).count(), 2);
    }

    #[test]
    fn no_line_is_wider_than_the_paper() {
        let mut lines = sample_lines(2100);
        lines.push(SaleLine {
            name: "Funda con un nombre larguísimo que no cabe en una sola línea del ticket de ningún modo".into(),
            qty: 12,
            unit_cents: 1250,
            vat_bp: 1000,
            ..SaleLine::default()
        });
        lines.push(SaleLine { name: "Pantalla".into(), qty: 999, unit_cents: 9_999_999, vat_bp: 2100, ..SaleLine::default() });
        lines.push(SaleLine {
            name: "Supercalifragilisticoespialidoso".repeat(3),
            qty: 1,
            unit_cents: -100,
            vat_bp: 0,
            ..SaleLine::default()
        });
        let back: Vec<SaleLine> = lines.iter().map(|l| SaleLine { qty: -l.qty, ..l.clone() }).collect();
        for cols in [32, 42, 48] {
            let mut pages = Vec::new();
            for cp in ["cp858", "cp1252", "cp850", "ascii"] {
                pages.push(render(cols, cp, &lines));
            }
            pages.push(render_refund(cols, &back));
            for page in pages {
                for (text, size) in texts(&page) {
                    let w = if size == Size::Big { cols as usize / 2 } else { cols as usize };
                    assert!(len(&text) <= w, "{cols}: {text:?} is {} > {w}", len(&text));
                }
            }
        }
    }

    #[test]
    fn ticket_reads_like_a_receipt() {
        let out = texts(&render(48, "cp858", &sample_lines(2100)));
        let body: Vec<String> = out.iter().map(|(t, _)| t.clone()).collect();
        let has = |s: String| assert!(body.contains(&s), "missing {s:?} in\n{}", body.join("\n"));
        let sp = |n: usize| " ".repeat(n);

        assert_eq!(out[0], (format!("{}Mi Tienda Móvil", sp(4)), Size::Big));
        has(format!("{}NIF: B00000000", sp(17)));
        has(format!("Nº T2026-000124{}16/10/2026 17:00", sp(17)));
        has(format!("{}*** COPIA ***", sp(17)));
        has(format!("Efectivo{}50,00", sp(35)));
        has(format!("Cambio{}28,25", sp(37)));
        has(format!("Artículos: 3{}IVA incluido", sp(24)));
        has(format!("TOTAL{}21,75 €", sp(12)));
        has("    cristal templado".into());

        let row = |start: &str| body.iter().find(|l| l.starts_with(start)).cloned().unwrap();
        let cable = row("  2 Cable USB-C 1 m ");
        assert!(cable.ends_with("     6,90    13,80") && len(&cable) == 48, "{cable:?}");
        let prot = row("  1 Protector de pantalla ");
        assert!(prot.ends_with("     7,95     7,95") && len(&prot) == 48, "{prot:?}");
        let vat = row("21%");
        assert!(vat.contains("17,98") && vat.contains("3,77") && vat.ends_with("21,75") && len(&vat) == 48, "{vat:?}");
        assert!(!body.iter().any(|l| l.to_uppercase().contains("ABARROTES")));
    }

    #[test]
    fn refund_names_the_ticket_it_corrects() {
        let lines = vec![SaleLine { name: "Cable USB-C 1 m".into(), qty: -2, unit_cents: 690, vat_bp: 2100, ..SaleLine::default() }];
        let body: Vec<String> = texts(&render_refund(48, &lines)).into_iter().map(|(t, _)| t).collect();
        let has = |s: &str| assert!(body.iter().any(|l| l.contains(s)), "missing {s:?} in\n{}", body.join("\n"));
        has("FACTURA SIMPLIFICADA RECTIFICATIVA");
        has("Nº TR2026-000003");
        has("Rectifica a: T2026-000124 del 16/10/2026");
        has("Motivo: No funciona la carga rápida");
        has("Devuelto en efectivo");
        has("Artículos devueltos: 2");
        has("-13,80 €");
        let row = body.iter().find(|l| l.starts_with(" -2 Cable")).unwrap();
        assert!(row.ends_with("     6,90   -13,80") && len(row) == 48, "{row:?}");
        assert!(!body.iter().any(|l| l.starts_with("Cambio ")));
    }

    #[test]
    fn ascii_page_has_no_accents_and_spells_euro() {
        let out = texts(&render(48, "ascii", &sample_lines(2100)));
        let all: String = out.iter().map(|(t, _)| t.as_str()).collect::<Vec<_>>().join("\n");
        assert!(all.is_ascii(), "{all}");
        assert!(all.contains(&format!("TOTAL{}21,75 EUR", " ".repeat(10))), "{all}");
        assert!(all.contains("No T2026-000124"));
    }

    fn phone() -> RepairIn {
        RepairIn {
            customer_name: "Joan García".into(),
            customer_phone: "600 123 456".into(),
            brand: "Apple".into(),
            model: "iPhone 12".into(),
            colour: "Negro".into(),
            imei: "356789012345678".into(),
            fault: "No carga\nPantalla rota".into(),
            notes: "Código de desbloqueo 1234".into(),
            estimate_cents: Some(8000),
            ..RepairIn::default()
        }
    }

    fn repair(s: &Settings, input: &RepairIn, deposit: i64) -> Repair {
        Repair { shop: shop(), ..sketch("REP2026-000001", "2026-10-18T17:05:00", "Ana", s, input, deposit) }
    }

    #[test]
    fn a_resguardo_has_what_the_customer_needs_to_pick_the_phone_up() {
        let s = Settings::default();
        let body: Vec<String> = texts(&resguardo(&repair(&s, &phone(), 2000), &s, true)).into_iter().map(|(t, _)| t).collect();
        let has = |x: &str| assert!(body.iter().any(|l| l.contains(x)), "missing {x:?} in\n{}", body.join("\n"));
        let sp = |n: usize| " ".repeat(n);
        assert_eq!(body[0], format!("{}Mi Tienda Móvil", sp(4)));
        for x in ["Tel. 972 000 000", "NIF: B00000000", "RESGUARDO DE REPARACIÓN", "Le atendió: Ana", "Cliente: Joan García"] {
            has(x);
        }
        for x in ["Teléfono: 600 123 456", "Equipo: Apple iPhone 12 · Negro", "IMEI/N.º serie: 356789012345678", "Avería: No carga"] {
            has(x);
        }
        has(&format!("Nº REP2026-000001{}18/10/2026 17:05", sp(15)));
        assert!(body.contains(&"Pantalla rota".to_string()));
        has(&format!("Presupuesto{}80,00 €", sp(30)));
        has(&format!("Anticipo{}20,00 €", sp(33)));
        has(&format!("A pagar al recoger{}60,00 €", sp(23)));
        has("Si el equipo no se recoge en 3 meses");
        has("Presente este resguardo para recoger");
        // the shop's own notes never go to the customer
        assert!(!body.iter().any(|l| l.contains("desbloqueo")), "{}", body.join("\n"));

        // no price yet, no deposit; and a reprint after it was handed back says so
        let open = RepairIn { estimate_cents: None, ..phone() };
        let mut r = repair(&s, &open, 0);
        r.status = "delivered".into();
        r.closed_at = Some("2026-10-25T11:00:00".into());
        let body: Vec<String> = texts(&resguardo(&r, &s, false)).into_iter().map(|(t, _)| t).collect();
        assert!(body.iter().any(|l| l.starts_with("Presupuesto") && l.ends_with("pendiente")), "{}", body.join("\n"));
        assert!(!body.iter().any(|l| l.contains("Anticipo") || l.contains("A pagar")));
        assert!(body.iter().any(|l| l.contains("*** ENTREGADO EL 25/10/2026 ***")));
        // once it is handed back nothing is left to pay
        let mut r = repair(&s, &phone(), 2000);
        r.status = "delivered".into();
        r.closed_at = Some("2026-10-25T11:00:00".into());
        let body: Vec<String> = texts(&resguardo(&r, &s, false)).into_iter().map(|(t, _)| t).collect();
        assert!(body.iter().any(|l| l.starts_with("Anticipo")) && !body.iter().any(|l| l.contains("A pagar")), "{}", body.join("\n"));
    }

    #[test]
    fn the_slip_names_the_repair_the_customer_and_the_fault() {
        let s = Settings { columns: 32, ..Settings::default() };
        let out = texts(&repair_slip(&repair(&s, &phone(), 0), &s));
        assert_eq!(out[0], (" REP2026-000001".to_string(), Size::Big));
        let body: Vec<String> = out.into_iter().map(|(t, _)| t).collect();
        for x in ["Joan García", "Tel. 600 123 456", "Apple iPhone 12 · Negro", "Avería: No carga", "Pantalla rota"] {
            assert!(body.iter().any(|l| l.contains(x)), "missing {x:?} in\n{}", body.join("\n"));
        }
        assert!(!body.iter().any(|l| l.contains("desbloqueo") || l.contains("Mi Tienda")), "{}", body.join("\n"));
    }

    #[test]
    fn repair_papers_fit_the_paper() {
        let long = "Supercalifragilisticoespialidoso".repeat(4);
        let input = RepairIn {
            customer_name: format!("María de los Ángeles {long}"),
            customer_phone: "600 123 456 / 972 000 000 / 699 999 999".into(),
            brand: long.clone(),
            model: format!("Galaxy {long}"),
            colour: "Azul medianoche".into(),
            imei: "356789012345678 / SN-ABCDEFGH-1234567890-XYZ".into(),
            fault: format!("No enciende {long}\n\n{long} después de caerse al agua"),
            notes: String::new(),
            estimate_cents: Some(9_999_999),
            ..RepairIn::default()
        };
        for cols in [32, 42, 48] {
            for cp in ["cp858", "cp1252", "cp850", "ascii"] {
                let s = Settings { columns: cols, codepage: cp.into(), repair_terms: format!("{long} {long}\n\nOtra línea más"), ..Settings::default() };
                let mut r = repair(&s, &input, 9_999_999);
                let mut pages = vec![resguardo(&r, &s, true), repair_slip(&r, &s)];
                r.status = "delivered".into();
                r.closed_at = Some("2026-10-25T11:00:00".into());
                pages.push(resguardo(&r, &s, false));
                for page in pages {
                    for (text, size) in texts(&page) {
                        let w = if size == Size::Big { cols as usize / 2 } else { cols as usize };
                        assert!(len(&text) <= w, "{cols} {cp}: {text:?} is {} > {w}", len(&text));
                    }
                }
            }
        }
    }

    #[test]
    fn wrap_keeps_words_and_splits_long_ones() {
        assert_eq!(wrap("uno dos tres", 7), vec!["uno dos", "tres"]);
        assert_eq!(wrap("abcdefghij", 4), vec!["abcd", "efgh", "ij"]);
        assert_eq!(wrap("a\n\nb", 10), vec!["a", "", "b"]);
        assert_eq!(wrap("", 10), vec![""]);
    }

    #[test]
    fn classify_handles_repair_pills_test_ruler_and_narrow_centering() {
        let s32 = Settings { columns: 32, ..Settings::default() };
        let rep = repair(&s32, &phone(), 2000);
        let rl = resguardo(&rep, &s32, false);
        let rv = classify(&rl, 32);
        assert!(rv.iter().any(|v| matches!(v, Visual::Pill(t) if t.starts_with("PENDIENTE:"))));
        let sl = repair_slip(&rep, &s32);
        let sv = classify(&sl, 32);
        assert!(sv.iter().any(|v| matches!(v, Visual::Pill(t) if t.starts_with("COBRAR "))));
        let tl = test_page(&s32, "Ana", false);
        let tp = classify(&tl, 32);
        assert!(tp.iter().any(|v| matches!(v, Visual::TableRow { text, .. } if text.starts_with("1234567890"))));
        // 29-char centered line on 32 cols has 1 leading space and must stay centered
        let narrow = vec![Line::Text { text: " C/Ejemplo 37, Local 3, 176000".into(), bold: false, size: Size::Normal }];
        assert!(matches!(classify(&narrow, 32).first(), Some(Visual::Center { .. })));
    }

    #[test]
    fn name_only_albaran_hides_all_shop_details_and_logo() {
        let s = Settings {
            shop_name: "Tienda Demo".into(),
            shop_tagline: "Reparaciones Rapidas".into(),
            legal_name: "Empresa Legal SL".into(),
            shop_nif: "B12345674".into(),
            shop_address: "Calle Secreta 99".into(),
            shop_phone: "911222333".into(),
            shop_email: "info@ejemplo.es".into(),
            shop_website: "www.ejemplo.es".into(),
            ticket_name_only: true,
            ..Settings::default()
        };
        let shop = ShopInfo::from_settings_for(&s, false);
        assert!(shop.name_only);
        let lines_vec = vec![SaleLine { name: "Funda".into(), qty: 1, unit_cents: 1000, vat_bp: 2100, ..SaleLine::default() }];
        let totals = compute(&lines_vec);
        let v = TicketView {
            shop: &shop,
            kind: "sale",
            number: "T2026-000010",
            issued_at: "2026-12-28T20:00:00",
            user_name: "Ana",
            lines: &lines_vec,
            totals: &totals,
            payment: None,
            refund_of: None,
            reason: None,
            vat: VatView::None,
            note: None,
            copy: false,
            voided: false,
            customer: None,
            training: false,
            qr: None,
            doc_title: "ALBARÁN",
            tax_label: "",
            tax_note: "",
        };
        let rendered = ticket(&v, &s, true);
        assert!(!rendered.iter().any(|l| matches!(l, Line::Logo)));
        let text = plain(&rendered, s.columns as usize);
        assert!(text.contains("Tienda Demo"));
        assert!(text.contains("ALBAR"));
        for secret in ["Reparaciones Rapidas", "Empresa Legal SL", "B12345674", "Calle Secreta 99", "911222333", "info@ejemplo.es", "www.ejemplo.es"] {
            assert!(!text.contains(secret), "name_only leaked '{secret}' in:\n{text}");
        }
    }

    #[test]
    fn summary_detailed_fits_58mm_and_80mm_with_batch_rows() {
        let sum = Summary { total_cents: 1500, sales_cents: 1500, tickets: 2, items: 2, ..Summary::default() };
        let day = book::Summary { cash_cents: 1000, card_cents: 500, total_cents: 1500, net_cents: 1500, sale_count: 2, ..book::Summary::default() };
        let rows = vec![
            book::Row {
                source: "ticket", id: 1, at: "2026-12-28T09:15:00".into(), concept: "Funda silicona".into(),
                cents: 1000, method: "cash".into(), by_name: "Ana".into(), supplier: String::new(),
                supplier_nif: String::new(), invoice_ref: String::new(), vat_bp: 2100, machine: None,
                cost_cents: 0, number: Some("T2026-000001".into()), refund: false, invoice: false,
                printed: Some("printed".into()), gone: false, deleted_by: None, deleted_at: None,
                delete_reason: None, splits: None,
            },
            book::Row {
                source: "ticket", id: 2, at: "2026-12-28T10:30:00".into(), concept: "Cable USB-C".into(),
                cents: 500, method: "card".into(), by_name: "Ana".into(), supplier: String::new(),
                supplier_nif: String::new(), invoice_ref: String::new(), vat_bp: 2100, machine: Some(1),
                cost_cents: 0, number: Some("T2026-000002".into()), refund: false, invoice: false,
                printed: Some("printed".into()), gone: false, deleted_by: None, deleted_at: None,
                delete_reason: None, splits: None,
            },
        ];
        for cols in [32u32, 48] {
            let s = Settings { shop_name: "Tienda Demo".into(), columns: cols, ..Settings::default() };
            let out = summary_detailed(&sum, &day, &rows, "2026-12-28", "2026-12-28", &s, "Ana", true);
            let txt = plain(&out, cols as usize);
            assert!(txt.contains("OPERACIONES (2)"));
            assert!(txt.contains("T2026-000001") && txt.contains("T2026-000002"));
            assert!(txt.contains("TOTAL NETO"));
            for l in &out {
                if let Line::Text { text, size, .. } = l {
                    let lim = if *size == Size::Big { cols as usize / 2 } else { cols as usize };
                    assert!(len(text) <= lim, "col {cols} overflow: '{text}' ({} > {lim})", len(text));
                }
            }
        }
    }
}
