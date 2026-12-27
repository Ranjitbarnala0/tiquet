use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::error::{fail, Result};
use crate::tickets::MAX_PRICE;

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Product {
    #[serde(default)]
    pub id: i64,
    pub name: String,
    pub price_cents: i64,
    pub vat_bp: i64,
    #[serde(default)]
    pub barcode: String,
    #[serde(default)]
    pub favorite: bool,
    #[serde(default = "yes")]
    pub active: bool,
    #[serde(default)]
    pub sold_qty: i64,
    // Optional inventory tracking: None means untracked (zero friction)
    #[serde(default)]
    pub stock_qty: Option<i64>,
    #[serde(default)]
    pub min_stock: i64,
    #[serde(default)]
    pub cost_cents: i64,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub unit: String,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct StockMove {
    pub id: i64,
    pub product_id: i64,
    #[serde(default)]
    pub product_name: String,
    pub at: String,
    pub by_name: String,
    pub delta: i64,
    pub after_qty: i64,
    pub kind: String,
    pub ref_id: Option<i64>,
    pub note: String,
}

fn yes() -> bool {
    true
}

// What was sold lately, from the catalogue or typed by hand, newest first:
// one tap sells it again at the same price.
// A product never sold goes for good. One that is on tickets is archived
// instead, so those tickets and the reports keep its name. Returns whether it
// was really deleted.
pub fn delete(conn: &Connection, id: i64) -> Result<bool> {
    let sold: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM ticket_lines WHERE product_id = ?1)", [id], |r| r.get(0))?;
    let n = if sold {
        conn.execute("UPDATE products SET active = 0, favorite = 0 WHERE id = ?1", [id])?
    } else {
        conn.execute("DELETE FROM products WHERE id = ?1", [id])?
    };
    if n == 0 {
        return fail("E_NOT_FOUND");
    }
    Ok(!sold)
}

#[derive(Serialize, Debug, Default)]
pub struct Imported {
    pub inserted: usize,
    pub updated: usize,
}

pub fn list(conn: &Connection, all: bool) -> Result<Vec<Product>> {
    let mut stmt = conn.prepare(
        "SELECT id, name, price_cents, vat_bp, barcode, favorite, active, sold_qty,
                stock_qty, min_stock, cost_cents, category, unit
         FROM products
         WHERE active = 1 OR ?1 = 1
         ORDER BY active DESC, favorite DESC, sold_qty DESC, name COLLATE NOCASE",
    )?;
    let rows = stmt
        .query_map([all], row_product)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

fn row_product(r: &rusqlite::Row) -> rusqlite::Result<Product> {
    Ok(Product {
        id: r.get(0)?,
        name: r.get(1)?,
        price_cents: r.get(2)?,
        vat_bp: r.get(3)?,
        barcode: r.get(4)?,
        favorite: r.get(5)?,
        active: r.get(6)?,
        sold_qty: r.get(7)?,
        stock_qty: r.get(8)?,
        min_stock: r.get(9)?,
        cost_cents: r.get(10)?,
        category: r.get(11)?,
        unit: r.get(12)?,
    })
}

pub fn get(conn: &Connection, id: i64) -> Result<Product> {
    conn.query_row(
        "SELECT id, name, price_cents, vat_bp, barcode, favorite, active, sold_qty,
                stock_qty, min_stock, cost_cents, category, unit
         FROM products WHERE id = ?1",
        [id],
        row_product,
    )
    .optional()?
    .ok_or_else(|| crate::error::Error("E_NOT_FOUND".into()))
}

pub fn low_stock(conn: &Connection) -> Result<Vec<Product>> {
    let mut stmt = conn.prepare(
        "SELECT id, name, price_cents, vat_bp, barcode, favorite, active, sold_qty,
                stock_qty, min_stock, cost_cents, category, unit
         FROM products
         WHERE active = 1 AND stock_qty IS NOT NULL AND stock_qty <= min_stock
         ORDER BY (stock_qty - min_stock) ASC, name COLLATE NOCASE LIMIT 50",
    )?;
    let out = stmt.query_map([], row_product)?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(out)
}

pub fn stock_moves(conn: &Connection, product_id: Option<i64>, limit: i64) -> Result<Vec<StockMove>> {
    let lim = limit.clamp(1, 200);
    let map_row = |r: &rusqlite::Row| {
        Ok(StockMove {
            id: r.get(0)?,
            product_id: r.get(1)?,
            product_name: r.get(2)?,
            at: r.get(3)?,
            by_name: r.get(4)?,
            delta: r.get(5)?,
            after_qty: r.get(6)?,
            kind: r.get(7)?,
            ref_id: r.get(8)?,
            note: r.get(9)?,
        })
    };
    let rows = match product_id {
        Some(pid) => {
            let mut stmt = conn.prepare(
                "SELECT m.id, m.product_id, COALESCE(p.name, ''), m.at, m.by_name, m.delta, m.after_qty, m.kind, m.ref_id, m.note
                 FROM stock_moves m LEFT JOIN products p ON p.id = m.product_id
                 WHERE m.product_id = ?1 ORDER BY m.id DESC LIMIT ?2",
            )?;
            let out = stmt.query_map(params![pid, lim], map_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
            out
        }
        None => {
            let mut stmt = conn.prepare(
                "SELECT m.id, m.product_id, COALESCE(p.name, ''), m.at, m.by_name, m.delta, m.after_qty, m.kind, m.ref_id, m.note
                 FROM stock_moves m LEFT JOIN products p ON p.id = m.product_id
                 ORDER BY m.id DESC LIMIT ?1",
            )?;
            let out = stmt.query_map(params![lim], map_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
            out
        }
    };
    Ok(rows)
}

pub fn export_stock_csv(conn: &Connection) -> Result<std::path::PathBuf> {
    use crate::reports::{cell, plain};
    let items = list(conn, false)?;
    let mut out = String::from("\u{feff}Producto;Código;Categoría;Stock;Mínimo;Unidad;Coste;PVP;Valor coste;Valor PVP\r\n");
    for p in items {
        let stock = p.stock_qty.map(|q| q.to_string()).unwrap_or_default();
        let val_cost = p.stock_qty.map(|q| plain(q.max(0) * p.cost_cents)).unwrap_or_default();
        let val_pvp = p.stock_qty.map(|q| plain(q.max(0) * p.price_cents)).unwrap_or_default();
        let row = [
            cell(&p.name),
            cell(&p.barcode),
            cell(&p.category),
            stock,
            p.min_stock.to_string(),
            cell(&p.unit),
            plain(p.cost_cents),
            plain(p.price_cents),
            val_cost,
            val_pvp,
        ];
        out.push_str(&row.join(";"));
        out.push_str("\r\n");
    }
    let dir = crate::backup::documents().join("Exportaciones");
    std::fs::create_dir_all(&dir)?;
    let day = &crate::tickets::now()[..10];
    let path = dir.join(format!("stock_{day}.csv"));
    Ok(crate::share::write_free(&path, out.as_bytes())?)
}

// Adjust stock on a tracked product (or enable tracking by setting a quantity).
pub fn adjust_stock(conn: &Connection, id: i64, delta: Option<i64>, set_qty: Option<i64>, by_name: &str, note: &str) -> Result<Product> {
    let p = get(conn, id)?;
    let (new_qty, real_delta, kind) = match (set_qty, delta) {
        (Some(target), _) => {
            let clamped = target.clamp(-999_999, 999_999);
            let old = p.stock_qty.unwrap_or(0);
            (clamped, clamped - old, if p.stock_qty.is_none() { "restock" } else { "adjust" })
        }
        (None, Some(d)) => {
            let old = p.stock_qty.unwrap_or(0);
            let next = (old + d).clamp(-999_999, 999_999);
            (next, next - old, if d > 0 { "restock" } else { "adjust" })
        }
        (None, None) => return Ok(p),
    };
    conn.execute(
        "UPDATE products SET stock_qty = ?1, updated_at = strftime('%Y-%m-%dT%H:%M:%S', 'now', 'localtime') WHERE id = ?2",
        params![new_qty, id],
    )?;
    let clean_note: String = note.trim().chars().take(120).collect();
    conn.execute(
        "INSERT INTO stock_moves (product_id, at, by_name, delta, after_qty, kind, ref_id, note)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, ?7)",
        params![id, crate::tickets::now(), by_name, real_delta, new_qty, kind, clean_note],
    )?;
    get(conn, id)
}

// Called from tickets::insert / refund / void_in for tracked products only.
pub(crate) fn record_ticket_stock(tx: &Connection, product_id: i64, delta: i64, by_name: &str, kind: &str, ticket_id: i64) -> Result<()> {
    let cur: Option<i64> = tx
        .query_row("SELECT stock_qty FROM products WHERE id = ?1", [product_id], |r| r.get(0))
        .optional()?
        .flatten();
    let Some(qty) = cur else { return Ok(()) };
    if delta == 0 {
        return Ok(());
    }
    let after = (qty + delta).clamp(-999_999, 999_999);
    tx.execute("UPDATE products SET stock_qty = ?1 WHERE id = ?2", params![after, product_id])?;
    tx.execute(
        "INSERT INTO stock_moves (product_id, at, by_name, delta, after_qty, kind, ref_id, note)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, '')",
        params![product_id, crate::tickets::now(), by_name, after - qty, after, kind, ticket_id],
    )?;
    Ok(())
}

fn check(p: &mut Product) -> Result<()> {
    p.name = p.name.split_whitespace().collect::<Vec<_>>().join(" ");
    p.barcode = p.barcode.trim().to_string();
    if p.name.is_empty() || p.name.chars().count() > 120 {
        return fail("E_INVALID:name");
    }
    if !(0..=MAX_PRICE).contains(&p.price_cents) {
        return fail("E_INVALID:price");
    }
    if !(0..=10_000).contains(&p.vat_bp) {
        return fail("E_INVALID:vat");
    }
    if p.barcode.chars().count() > 40 {
        return fail("E_INVALID:barcode");
    }
    p.min_stock = p.min_stock.clamp(0, 999_999);
    p.cost_cents = p.cost_cents.clamp(0, MAX_PRICE);
    p.category = p.category.trim().chars().take(40).collect();
    p.unit = p.unit.trim().chars().take(16).collect();
    if let Some(q) = p.stock_qty.as_mut() {
        *q = (*q).clamp(-999_999, 999_999);
    }
    Ok(())
}

pub fn save(conn: &Connection, mut p: Product) -> Result<Product> {
    check(&mut p)?;
    if !p.barcode.is_empty() && p.active {
        let clash: Option<i64> = conn
            .query_row(
                "SELECT id FROM products WHERE barcode = ?1 AND active = 1 AND id <> ?2",
                params![p.barcode, p.id],
                |r| r.get(0),
            )
            .optional()?;
        if clash.is_some() {
            return fail("E_BARCODE");
        }
    }
    if p.id == 0 {
        conn.execute(
            "INSERT INTO products (name, price_cents, vat_bp, barcode, favorite, active, stock_qty, min_stock, cost_cents, category, unit)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![p.name, p.price_cents, p.vat_bp, p.barcode, p.favorite, p.active, p.stock_qty, p.min_stock, p.cost_cents, p.category, p.unit],
        )?;
        p.id = conn.last_insert_rowid();
    } else {
        let n = conn.execute(
            "UPDATE products SET name = ?1, price_cents = ?2, vat_bp = ?3, barcode = ?4, favorite = ?5, active = ?6,
             stock_qty = ?7, min_stock = ?8, cost_cents = ?9, category = ?10, unit = ?11,
             updated_at = strftime('%Y-%m-%dT%H:%M:%S', 'now', 'localtime') WHERE id = ?12",
            params![p.name, p.price_cents, p.vat_bp, p.barcode, p.favorite, p.active, p.stock_qty, p.min_stock, p.cost_cents, p.category, p.unit, p.id],
        )?;
        if n == 0 {
            return fail("E_NOT_FOUND");
        }
    }
    Ok(p)
}

// one row of an imported sheet; a column the sheet does not have is None
// and leaves that field of an existing product as it was
#[derive(Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ImportRow {
    pub name: String,
    pub price_cents: i64,
    #[serde(default)]
    pub vat_bp: Option<i64>,
    #[serde(default)]
    pub barcode: Option<String>,
    #[serde(default)]
    pub stock_qty: Option<i64>,
    #[serde(default)]
    pub min_stock: Option<i64>,
    #[serde(default)]
    pub cost_cents: Option<i64>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub unit: Option<String>,
}

// re-importing the same sheet updates prices instead of duplicating rows:
// a row matches by barcode when it has one, otherwise by name
pub fn import(conn: &mut Connection, rows: Vec<ImportRow>, default_vat: i64) -> Result<Imported> {
    let tx = conn.transaction()?;
    let mut out = Imported::default();
    for row in rows {
        let (vat, code) = (row.vat_bp, row.barcode.clone());
        let (stock, min_stock, cost, cat, unit) = (row.stock_qty, row.min_stock, row.cost_cents, row.category.clone(), row.unit.clone());
        let mut p = Product {
            id: 0,
            name: row.name,
            price_cents: row.price_cents,
            vat_bp: row.vat_bp.unwrap_or(default_vat),
            barcode: row.barcode.unwrap_or_default(),
            favorite: false,
            active: true,
            sold_qty: 0,
            stock_qty: row.stock_qty,
            min_stock: row.min_stock.unwrap_or(0),
            cost_cents: row.cost_cents.unwrap_or(0),
            category: row.category.unwrap_or_default(),
            unit: row.unit.unwrap_or_default(),
        };
        check(&mut p)?;
        let existing: Option<i64> = if p.barcode.is_empty() {
            tx.query_row(
                "SELECT id FROM products WHERE active = 1 AND name = ?1 COLLATE NOCASE",
                [&p.name],
                |r| r.get(0),
            )
            .optional()?
        } else {
            tx.query_row(
                "SELECT id FROM products WHERE active = 1 AND barcode = ?1",
                [&p.barcode],
                |r| r.get(0),
            )
            .optional()?
        };
        match existing {
            Some(id) => {
                let code = code.map(|_| p.barcode.clone());
                let cat = cat.map(|_| p.category.clone());
                let unit = unit.map(|_| p.unit.clone());
                tx.execute(
                    "UPDATE products SET name = ?1, price_cents = ?2, vat_bp = COALESCE(?3, vat_bp), barcode = COALESCE(?4, barcode),
                     stock_qty = COALESCE(?5, stock_qty), min_stock = COALESCE(?6, min_stock), cost_cents = COALESCE(?7, cost_cents),
                     category = COALESCE(?8, category), unit = COALESCE(?9, unit),
                     updated_at = strftime('%Y-%m-%dT%H:%M:%S', 'now', 'localtime') WHERE id = ?10",
                    params![p.name, p.price_cents, vat, code, stock, min_stock, cost, cat, unit, id],
                )?;
                out.updated += 1;
            }
            None => {
                tx.execute(
                    "INSERT INTO products (name, price_cents, vat_bp, barcode, favorite, stock_qty, min_stock, cost_cents, category, unit)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                    params![p.name, p.price_cents, p.vat_bp, p.barcode, p.favorite, p.stock_qty, p.min_stock, p.cost_cents, p.category, p.unit],
                )?;
                out.inserted += 1;
            }
        }
    }
    tx.commit()?;
    Ok(out)
}

pub fn seed(conn: &Connection) -> Result<()> {
    let rows: [(&str, i64, bool); 12] = [
        ("Cable USB-C a USB-C 1 m", 690, true),
        ("Cable Lightning 1 m", 790, true),
        ("Cargador USB-C 20 W", 1490, true),
        ("Funda de silicona", 995, true),
        ("Protector de pantalla cristal templado", 795, true),
        ("Instalación de protector", 300, true),
        ("Auriculares Bluetooth", 1990, true),
        ("Reparación", 0, true),
        ("Cargador de coche doble USB", 990, false),
        ("Batería externa 10.000 mAh", 2290, false),
        ("Soporte de móvil para coche", 1190, false),
        ("Tarjeta microSD 64 GB", 1290, false),
    ];
    for (name, price, fav) in rows {
        conn.execute(
            "INSERT INTO products (name, price_cents, vat_bp, favorite) VALUES (?1, ?2, 2100, ?3)",
            params![name, price, fav],
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_and_price_sheet_keeps_barcodes_and_vat() {
        let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let mut conn = crate::db::open(&std::env::temp_dir().join(format!("tiquet-prod-{n}")).join("t.db")).unwrap();
        let p = Product { id: 0, name: "Pilas AA".into(), price_cents: 450, vat_bp: 1000, barcode: "8410000000017".into(), favorite: true, active: true, sold_qty: 0, stock_qty: Some(10), min_stock: 3, cost_cents: 200, category: "Pilas".into(), unit: "pack".into() };
        save(&conn, p).unwrap();
        let row = |name: &str, price, vat, code: Option<&str>| ImportRow { name: name.into(), price_cents: price, vat_bp: vat, barcode: code.map(Into::into), stock_qty: None, min_stock: None, cost_cents: None, category: None, unit: None };
        let r = import(&mut conn, vec![row("pilas aa", 495, None, None), row("Funda", 995, None, None)], 2100).unwrap();
        assert_eq!((r.inserted, r.updated), (1, 1));
        let all = list(&conn, true).unwrap();
        let pilas = all.iter().find(|p| p.price_cents == 495).unwrap();
        assert_eq!((pilas.vat_bp, pilas.barcode.as_str(), pilas.favorite), (1000, "8410000000017", true));
        assert_eq!(all.iter().find(|p| p.name == "Funda").unwrap().vat_bp, 2100);
    }
}
