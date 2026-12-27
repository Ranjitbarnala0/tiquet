use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::Local;
use rusqlite::{params, Connection, OpenFlags};

use crate::error::{fail, Result};
use crate::log;
use crate::money::split_vat;

const SCHEMA_V1: &str = r#"
CREATE TABLE settings (
  key   TEXT PRIMARY KEY,
  value TEXT NOT NULL
);

CREATE TABLE users (
  id         INTEGER PRIMARY KEY,
  name       TEXT NOT NULL,
  role       TEXT NOT NULL CHECK (role IN ('admin', 'cashier')),
  pass_hash  TEXT NOT NULL,
  active     INTEGER NOT NULL DEFAULT 1,
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%S', 'now', 'localtime'))
);
CREATE UNIQUE INDEX users_name ON users (name COLLATE NOCASE);

CREATE TABLE products (
  id          INTEGER PRIMARY KEY,
  name        TEXT NOT NULL,
  price_cents INTEGER NOT NULL,
  vat_bp      INTEGER NOT NULL DEFAULT 2100,
  barcode     TEXT NOT NULL DEFAULT '',
  favorite    INTEGER NOT NULL DEFAULT 0,
  active      INTEGER NOT NULL DEFAULT 1,
  sold_qty    INTEGER NOT NULL DEFAULT 0,
  updated_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%S', 'now', 'localtime'))
);
CREATE INDEX products_barcode ON products (barcode) WHERE barcode <> '';

CREATE TABLE tickets (
  id             INTEGER PRIMARY KEY,
  number         TEXT NOT NULL UNIQUE,
  series         TEXT NOT NULL,
  seq            INTEGER NOT NULL,
  issued_at      TEXT NOT NULL,
  user_id        INTEGER NOT NULL REFERENCES users (id),
  user_name      TEXT NOT NULL,
  total_cents    INTEGER NOT NULL,
  item_count     INTEGER NOT NULL,
  payment_method TEXT NOT NULL CHECK (payment_method IN ('cash', 'card', 'bizum')),
  tendered_cents INTEGER NOT NULL,
  change_cents   INTEGER NOT NULL,
  shop           TEXT NOT NULL,
  voided_at      TEXT,
  voided_by      TEXT,
  void_reason    TEXT,
  UNIQUE (series, seq)
);
CREATE INDEX tickets_issued ON tickets (issued_at);

CREATE TABLE ticket_lines (
  id          INTEGER PRIMARY KEY,
  ticket_id   INTEGER NOT NULL REFERENCES tickets (id),
  pos         INTEGER NOT NULL,
  product_id  INTEGER REFERENCES products (id),
  name        TEXT NOT NULL,
  qty         INTEGER NOT NULL,
  unit_cents  INTEGER NOT NULL,
  vat_bp      INTEGER NOT NULL,
  total_cents INTEGER NOT NULL
);
CREATE INDEX ticket_lines_ticket ON ticket_lines (ticket_id);

-- an issued ticket is a legal record: only the void columns may ever change
CREATE TRIGGER tickets_no_delete BEFORE DELETE ON tickets
BEGIN SELECT RAISE(ABORT, 'issued tickets cannot be deleted'); END;

CREATE TRIGGER tickets_frozen BEFORE UPDATE OF
  number, series, seq, issued_at, user_id, user_name, total_cents, item_count,
  payment_method, tendered_cents, change_cents, shop ON tickets
BEGIN SELECT RAISE(ABORT, 'issued tickets cannot be modified'); END;

CREATE TRIGGER ticket_lines_no_delete BEFORE DELETE ON ticket_lines
BEGIN SELECT RAISE(ABORT, 'issued tickets cannot be deleted'); END;

CREATE TRIGGER ticket_lines_frozen BEFORE UPDATE ON ticket_lines
BEGIN SELECT RAISE(ABORT, 'issued tickets cannot be modified'); END;
"#;

// v2: returns. A refund is a ticket of its own (a rectifying simplified
// invoice) that points at the sale it corrects, line by line.
const SCHEMA_V2: &str = r#"
ALTER TABLE tickets ADD COLUMN kind TEXT NOT NULL DEFAULT 'sale' CHECK (kind IN ('sale', 'refund'));
ALTER TABLE tickets ADD COLUMN refund_of INTEGER REFERENCES tickets (id);
ALTER TABLE tickets ADD COLUMN refund_reason TEXT;
ALTER TABLE ticket_lines ADD COLUMN refund_of_line INTEGER REFERENCES ticket_lines (id);
CREATE INDEX tickets_refund_of ON tickets (refund_of);
CREATE INDEX ticket_lines_refund_of ON ticket_lines (refund_of_line);

DROP TRIGGER tickets_frozen;
CREATE TRIGGER tickets_frozen BEFORE UPDATE OF
  number, series, seq, issued_at, user_id, user_name, total_cents, item_count,
  payment_method, tendered_cents, change_cents, shop, kind, refund_of, refund_reason ON tickets
BEGIN SELECT RAISE(ABORT, 'issued tickets cannot be modified'); END;
"#;

// v3: data safety. Lines and VAT rows can only be written while a ticket is
// still open (sealed = 0), a void is final, a cart is sold once (client_id),
// numbering never goes below what was already handed out (series_floor), and
// the VAT breakdown is stored exactly as printed.
const SCHEMA_V3: &str = r#"
ALTER TABLE tickets ADD COLUMN client_id TEXT;
ALTER TABLE tickets ADD COLUMN sealed INTEGER NOT NULL DEFAULT 1;
CREATE UNIQUE INDEX tickets_client ON tickets (client_id) WHERE client_id IS NOT NULL;

CREATE TABLE series_floor (
  series TEXT PRIMARY KEY,
  seq    INTEGER NOT NULL
);

CREATE TABLE ticket_vat (
  ticket_id   INTEGER NOT NULL REFERENCES tickets (id),
  vat_bp      INTEGER NOT NULL,
  base_cents  INTEGER NOT NULL,
  vat_cents   INTEGER NOT NULL,
  total_cents INTEGER NOT NULL,
  PRIMARY KEY (ticket_id, vat_bp)
);
"#;

const SCHEMA_V3_SEAL: &str = r#"
DROP TRIGGER tickets_frozen;
CREATE TRIGGER tickets_frozen BEFORE UPDATE OF
  id, number, series, seq, issued_at, user_id, user_name, total_cents, item_count, payment_method,
  tendered_cents, change_cents, shop, kind, refund_of, refund_reason, client_id ON tickets
BEGIN SELECT RAISE(ABORT, 'issued tickets cannot be modified'); END;

CREATE TRIGGER tickets_sealed BEFORE UPDATE OF sealed ON tickets WHEN OLD.sealed <> 0
BEGIN SELECT RAISE(ABORT, 'issued tickets cannot be modified'); END;

CREATE TRIGGER tickets_void_once BEFORE UPDATE OF voided_at, voided_by, void_reason ON tickets
WHEN OLD.voided_at IS NOT NULL
BEGIN SELECT RAISE(ABORT, 'a voided ticket stays voided'); END;

CREATE TRIGGER ticket_lines_open_only BEFORE INSERT ON ticket_lines
WHEN (SELECT sealed FROM tickets WHERE id = NEW.ticket_id) IS NOT 0
BEGIN SELECT RAISE(ABORT, 'issued tickets cannot be modified'); END;

CREATE TRIGGER ticket_vat_open_only BEFORE INSERT ON ticket_vat
WHEN (SELECT sealed FROM tickets WHERE id = NEW.ticket_id) IS NOT 0
BEGIN SELECT RAISE(ABORT, 'issued tickets cannot be modified'); END;

CREATE TRIGGER ticket_vat_frozen BEFORE UPDATE ON ticket_vat
BEGIN SELECT RAISE(ABORT, 'issued tickets cannot be modified'); END;

CREATE TRIGGER ticket_vat_no_delete BEFORE DELETE ON ticket_vat
BEGIN SELECT RAISE(ABORT, 'issued tickets cannot be deleted'); END;

CREATE TRIGGER series_floor_up BEFORE UPDATE ON series_floor WHEN NEW.seq < OLD.seq
BEGIN SELECT RAISE(ABORT, 'numbering never goes back'); END;
"#;

// tickets issued before v3 get the breakdown they printed with: the same
// per-rate rounding the layout uses
fn backfill_vat(conn: &Connection) -> Result<()> {
    let mut stmt = conn.prepare("SELECT ticket_id, vat_bp, SUM(total_cents) FROM ticket_lines GROUP BY ticket_id, vat_bp")?;
    let rows = stmt
        .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (ticket, bp, gross) in rows {
        let (base, vat) = split_vat(gross, bp);
        conn.execute(
            "INSERT INTO ticket_vat (ticket_id, vat_bp, base_cents, vat_cents, total_cents) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![ticket, bp, base, vat, gross],
        )?;
    }
    Ok(())
}

// v4: every attempt to print a ticket and how it ended, so the first print
// that may have reached the paper is the only unmarked original; and every
// logo ever used, so a reprint shows the one the ticket was issued with.
const SCHEMA_V4: &str = r#"
CREATE TABLE ticket_prints (
  id        INTEGER PRIMARY KEY,
  ticket_id INTEGER NOT NULL REFERENCES tickets (id),
  at        TEXT NOT NULL,
  copy      INTEGER NOT NULL,
  status    TEXT NOT NULL CHECK (status IN ('sent', 'printed', 'failed', 'unknown')),
  detail    TEXT
);
CREATE INDEX ticket_prints_ticket ON ticket_prints (ticket_id);

CREATE TABLE logos (
  id   INTEGER PRIMARY KEY,
  hash TEXT NOT NULL UNIQUE,
  logo TEXT NOT NULL
);
CREATE TRIGGER logos_frozen BEFORE UPDATE ON logos
BEGIN SELECT RAISE(ABORT, 'a logo used on tickets cannot change'); END;
CREATE TRIGGER logos_no_delete BEFORE DELETE ON logos
BEGIN SELECT RAISE(ABORT, 'a logo used on tickets cannot change'); END;
"#;

// v5: wrong passwords are counted in the database, so restarting the app
// does not reset a lockout; and a sale line keeps the catalogue price it was
// sold against, so price changes at the till show up in reports.
const SCHEMA_V5: &str = r#"
CREATE TABLE attempts (
  key          INTEGER PRIMARY KEY,
  failures     INTEGER NOT NULL,
  locked_until TEXT
);
ALTER TABLE ticket_lines ADD COLUMN list_cents INTEGER;
"#;

// v6: full invoices carry the customer's details; practice tickets (training
// mode) never count and are the only tickets that may be deleted; and the
// cash drawer gets its opening float, cash moves and the count at closing.
const SCHEMA_V6: &str = r#"
ALTER TABLE tickets ADD COLUMN customer_name TEXT;
ALTER TABLE tickets ADD COLUMN customer_nif TEXT;
ALTER TABLE tickets ADD COLUMN customer_address TEXT;
ALTER TABLE tickets ADD COLUMN training INTEGER NOT NULL DEFAULT 0;
CREATE INDEX tickets_training ON tickets (training);

DROP TRIGGER tickets_frozen;
CREATE TRIGGER tickets_frozen BEFORE UPDATE OF
  id, number, series, seq, issued_at, user_id, user_name, total_cents, item_count, payment_method,
  tendered_cents, change_cents, shop, kind, refund_of, refund_reason, client_id,
  customer_name, customer_nif, customer_address, training ON tickets
BEGIN SELECT RAISE(ABORT, 'issued tickets cannot be modified'); END;

DROP TRIGGER tickets_no_delete;
CREATE TRIGGER tickets_no_delete BEFORE DELETE ON tickets WHEN OLD.training = 0
BEGIN SELECT RAISE(ABORT, 'issued tickets cannot be deleted'); END;

DROP TRIGGER ticket_lines_no_delete;
CREATE TRIGGER ticket_lines_no_delete BEFORE DELETE ON ticket_lines
WHEN (SELECT training FROM tickets WHERE id = OLD.ticket_id) IS NOT 1
BEGIN SELECT RAISE(ABORT, 'issued tickets cannot be deleted'); END;

DROP TRIGGER ticket_vat_no_delete;
CREATE TRIGGER ticket_vat_no_delete BEFORE DELETE ON ticket_vat
WHEN (SELECT training FROM tickets WHERE id = OLD.ticket_id) IS NOT 1
BEGIN SELECT RAISE(ABORT, 'issued tickets cannot be deleted'); END;

CREATE TABLE cash_sessions (
  id             INTEGER PRIMARY KEY,
  opened_at      TEXT NOT NULL,
  opened_by      TEXT NOT NULL,
  float_cents    INTEGER NOT NULL,
  closed_at      TEXT,
  closed_by      TEXT,
  expected_cents INTEGER,
  counted_cents  INTEGER,
  note           TEXT
);

CREATE TABLE cash_moves (
  id         INTEGER PRIMARY KEY,
  session_id INTEGER NOT NULL REFERENCES cash_sessions (id),
  at         TEXT NOT NULL,
  by_name    TEXT NOT NULL,
  cents      INTEGER NOT NULL,
  reason     TEXT NOT NULL
);
CREATE INDEX cash_moves_session ON cash_moves (session_id);

CREATE TRIGGER cash_closed BEFORE UPDATE ON cash_sessions WHEN OLD.closed_at IS NOT NULL
BEGIN SELECT RAISE(ABORT, 'a closed till count cannot change'); END;
CREATE TRIGGER cash_sessions_no_delete BEFORE DELETE ON cash_sessions
BEGIN SELECT RAISE(ABORT, 'till counts cannot be deleted'); END;
CREATE TRIGGER cash_moves_frozen BEFORE UPDATE ON cash_moves
BEGIN SELECT RAISE(ABORT, 'cash moves cannot change'); END;
CREATE TRIGGER cash_moves_no_delete BEFORE DELETE ON cash_moves
BEGIN SELECT RAISE(ABORT, 'cash moves cannot change'); END;
"#;

// v7: VERI*FACTU (RD 1007/2023). Every real ticket, refund and void issued
// with it switched on leaves a billing record, written in the same
// transaction and chained to the one before by its huella. A record never
// changes and never goes; a correction is a record of its own. What the AEAT
// answered is kept apart, one row per record.
const SCHEMA_V7: &str = r#"
CREATE TABLE fiscal_records (
  id           INTEGER PRIMARY KEY,
  ticket_id    INTEGER NOT NULL,
  kind         TEXT NOT NULL CHECK (kind IN ('alta', 'anulacion')),
  env          TEXT NOT NULL CHECK (env IN ('test', 'prod')),
  issuer_nif   TEXT NOT NULL,
  number       TEXT NOT NULL,
  date         TEXT NOT NULL,
  invoice_type TEXT,
  vat_total    TEXT,
  total        TEXT,
  prev_hash    TEXT NOT NULL,
  generated_at TEXT NOT NULL,
  hash         TEXT NOT NULL UNIQUE,
  corrects     INTEGER REFERENCES fiscal_records (id),
  qr           TEXT,
  xml          TEXT NOT NULL
);
CREATE INDEX fiscal_records_ticket ON fiscal_records (ticket_id);

CREATE TRIGGER fiscal_records_frozen BEFORE UPDATE ON fiscal_records
BEGIN SELECT RAISE(ABORT, 'billing records cannot change'); END;
CREATE TRIGGER fiscal_records_no_delete BEFORE DELETE ON fiscal_records
BEGIN SELECT RAISE(ABORT, 'billing records cannot be deleted'); END;

CREATE TABLE fiscal_sends (
  record_id INTEGER PRIMARY KEY REFERENCES fiscal_records (id),
  at        TEXT NOT NULL,
  state     TEXT NOT NULL CHECK (state IN ('Correcto', 'AceptadoConErrores', 'Incorrecto')),
  code      TEXT,
  message   TEXT,
  csv       TEXT
);
CREATE TRIGGER fiscal_sends_frozen BEFORE UPDATE ON fiscal_sends
BEGIN SELECT RAISE(ABORT, 'billing records cannot change'); END;
CREATE TRIGGER fiscal_sends_no_delete BEFORE DELETE ON fiscal_sends
BEGIN SELECT RAISE(ABORT, 'billing records cannot be deleted'); END;
"#;

// v8: repair orders. A phone left at the shop gets a number of its own per
// year (REP2026-000001), and every change of status is kept with who and
// when. Repairs are never deleted, and one delivered or cancelled is frozen.
// The money stays in tickets: the deposit and the sale that delivered it are
// tickets the repair points at, and their lines say which repair they are for.
const SCHEMA_V8: &str = r#"
CREATE TABLE repairs (
  id             INTEGER PRIMARY KEY,
  number         TEXT NOT NULL UNIQUE,
  series         TEXT NOT NULL,
  seq            INTEGER NOT NULL,
  created_at     TEXT NOT NULL,
  created_by     TEXT NOT NULL,
  client_id      TEXT,
  customer_name  TEXT NOT NULL,
  customer_phone TEXT NOT NULL,
  brand          TEXT NOT NULL,
  model          TEXT NOT NULL,
  colour         TEXT NOT NULL,
  imei           TEXT NOT NULL,
  fault          TEXT NOT NULL,
  notes          TEXT NOT NULL,
  estimate_cents INTEGER CHECK (estimate_cents IS NULL OR estimate_cents >= 0),
  deposit_ticket INTEGER REFERENCES tickets (id),
  status         TEXT NOT NULL CHECK (status IN ('received', 'in_progress', 'ready', 'not_repaired', 'delivered', 'cancelled')),
  ticket_id      INTEGER REFERENCES tickets (id),
  closed_at      TEXT,
  closed_by      TEXT,
  cancel_reason  TEXT,
  shop           TEXT NOT NULL,
  terms          TEXT NOT NULL,
  UNIQUE (series, seq)
);
CREATE INDEX repairs_status ON repairs (status);
CREATE INDEX repairs_ticket ON repairs (ticket_id);
CREATE INDEX repairs_deposit ON repairs (deposit_ticket);
CREATE UNIQUE INDEX repairs_client ON repairs (client_id) WHERE client_id IS NOT NULL;

CREATE TABLE repair_events (
  id        INTEGER PRIMARY KEY,
  repair_id INTEGER NOT NULL REFERENCES repairs (id),
  at        TEXT NOT NULL,
  by_name   TEXT NOT NULL,
  kind      TEXT NOT NULL CHECK (kind IN ('created', 'status', 'edited', 'delivered', 'reopened', 'cancelled')),
  status    TEXT NOT NULL,
  detail    TEXT
);
CREATE INDEX repair_events_repair ON repair_events (repair_id);

ALTER TABLE ticket_lines ADD COLUMN repair_id INTEGER REFERENCES repairs (id);
CREATE INDEX ticket_lines_repair ON ticket_lines (repair_id) WHERE repair_id IS NOT NULL;

CREATE TRIGGER repairs_no_delete BEFORE DELETE ON repairs
BEGIN SELECT RAISE(ABORT, 'repairs cannot be deleted'); END;

CREATE TRIGGER repairs_fixed BEFORE UPDATE OF id, number, series, seq, created_at, created_by, client_id, shop, terms ON repairs
BEGIN SELECT RAISE(ABORT, 'a repair keeps its number'); END;

CREATE TRIGGER repairs_deposit_once BEFORE UPDATE OF deposit_ticket ON repairs WHEN OLD.deposit_ticket IS NOT NULL
BEGIN SELECT RAISE(ABORT, 'a repair keeps its deposit'); END;

-- delivered or cancelled is final; the one way back is a void of the ticket
-- that delivered it
CREATE TRIGGER repairs_closed BEFORE UPDATE ON repairs
WHEN OLD.status IN ('delivered', 'cancelled')
 AND NOT (OLD.status = 'delivered' AND NEW.status IN ('received', 'in_progress', 'ready', 'not_repaired')
          AND NEW.ticket_id IS NULL AND (SELECT voided_at FROM tickets WHERE id = OLD.ticket_id) IS NOT NULL)
BEGIN SELECT RAISE(ABORT, 'a delivered or cancelled repair cannot change'); END;

CREATE TRIGGER repair_events_frozen BEFORE UPDATE ON repair_events
BEGIN SELECT RAISE(ABORT, 'repair history cannot change'); END;
CREATE TRIGGER repair_events_no_delete BEFORE DELETE ON repair_events
BEGIN SELECT RAISE(ABORT, 'repair history cannot change'); END;
"#;

// The book: sales made without a ticket and expenses, typed in one line. An
// entry never changes and is never removed; a deletion is a mark with who
// made it, and every addition, deletion and undo is kept in book_events.
// Practice entries (training) are the only ones that can be wiped.
const SCHEMA_V9: &str = r#"
CREATE TABLE book (
  id            INTEGER PRIMARY KEY,
  kind          TEXT NOT NULL CHECK (kind IN ('sale', 'expense')),
  at            TEXT NOT NULL,
  concept       TEXT NOT NULL,
  cents         INTEGER NOT NULL CHECK (cents > 0),
  method        TEXT NOT NULL CHECK (method IN ('cash', 'card', 'bizum', 'transfer')),
  vat_bp        INTEGER NOT NULL CHECK (vat_bp BETWEEN 0 AND 10000),
  category      TEXT NOT NULL,
  supplier      TEXT NOT NULL,
  supplier_nif  TEXT NOT NULL,
  invoice_ref   TEXT NOT NULL,
  by_name       TEXT NOT NULL,
  training      INTEGER NOT NULL DEFAULT 0,
  client_id     TEXT,
  deleted_at    TEXT,
  deleted_by    TEXT,
  delete_reason TEXT
);
CREATE INDEX book_at ON book (at);
CREATE UNIQUE INDEX book_client ON book (client_id) WHERE client_id IS NOT NULL;

CREATE TABLE book_events (
  id       INTEGER PRIMARY KEY,
  entry_id INTEGER NOT NULL REFERENCES book (id),
  at       TEXT NOT NULL,
  by_name  TEXT NOT NULL,
  kind     TEXT NOT NULL CHECK (kind IN ('added', 'deleted', 'restored')),
  detail   TEXT
);
CREATE INDEX book_events_entry ON book_events (entry_id);

CREATE TRIGGER book_no_delete BEFORE DELETE ON book WHEN OLD.training = 0
BEGIN SELECT RAISE(ABORT, 'book entries are kept'); END;

CREATE TRIGGER book_fixed BEFORE UPDATE OF id, kind, at, concept, cents, method, vat_bp, category, supplier, supplier_nif,
  invoice_ref, by_name, training, client_id ON book
BEGIN SELECT RAISE(ABORT, 'a book entry does not change'); END;

CREATE TRIGGER book_events_frozen BEFORE UPDATE ON book_events
BEGIN SELECT RAISE(ABORT, 'book history cannot change'); END;
CREATE TRIGGER book_events_no_delete BEFORE DELETE ON book_events
WHEN (SELECT training FROM book WHERE id = OLD.entry_id) = 0
BEGIN SELECT RAISE(ABORT, 'book history cannot change'); END;
"#;

// A recharge is a sale in the book that also carries what the operator keeps
// of it: that part counts as an expense. NULL on every other entry.
const SCHEMA_V10: &str = r#"
ALTER TABLE book ADD COLUMN cost_cents INTEGER CHECK (cost_cents IS NULL OR cost_cents >= 0);

DROP TRIGGER book_fixed;
CREATE TRIGGER book_fixed BEFORE UPDATE OF id, kind, at, concept, cents, method, vat_bp, category, supplier, supplier_nif,
  invoice_ref, by_name, training, client_id, cost_cents ON book
BEGIN SELECT RAISE(ABORT, 'a book entry does not change'); END;
"#;

// How a sale was paid is in no billing record and can be put right: every
// change is kept, and the database refuses one that was not written down
// first. Everything else on a ticket stays frozen.
const SCHEMA_V11: &str = r#"
CREATE TABLE ticket_payments (
  id          INTEGER PRIMARY KEY,
  ticket_id   INTEGER NOT NULL REFERENCES tickets (id),
  at          TEXT NOT NULL,
  by_name     TEXT NOT NULL,
  from_method TEXT NOT NULL,
  to_method   TEXT NOT NULL
);
CREATE INDEX ticket_payments_ticket ON ticket_payments (ticket_id);

CREATE TRIGGER ticket_payments_frozen BEFORE UPDATE ON ticket_payments
BEGIN SELECT RAISE(ABORT, 'payment history cannot change'); END;
CREATE TRIGGER ticket_payments_no_delete BEFORE DELETE ON ticket_payments
WHEN (SELECT training FROM tickets WHERE id = OLD.ticket_id) IS NOT 1
BEGIN SELECT RAISE(ABORT, 'payment history cannot change'); END;

DROP TRIGGER tickets_frozen;
CREATE TRIGGER tickets_frozen BEFORE UPDATE OF
  id, number, series, seq, issued_at, user_id, user_name, total_cents, item_count,
  shop, kind, refund_of, refund_reason, client_id,
  customer_name, customer_nif, customer_address, training ON tickets
BEGIN SELECT RAISE(ABORT, 'issued tickets cannot be modified'); END;

CREATE TRIGGER tickets_payment BEFORE UPDATE OF payment_method, tendered_cents, change_cents ON tickets
WHEN OLD.voided_at IS NOT NULL OR NOT EXISTS (
  SELECT 1 FROM ticket_payments p
  WHERE p.ticket_id = OLD.id AND p.from_method = OLD.payment_method AND p.to_method = NEW.payment_method
    AND p.id = (SELECT MAX(id) FROM ticket_payments WHERE ticket_id = OLD.id))
BEGIN SELECT RAISE(ABORT, 'a change of payment is written down first'); END;
"#;

// Which machine took a card or made a recharge, and what a machine's takings
// added to the expenses. On a ticket that is part of how it was paid, so it
// changes the same way; on a book entry it never does.
const SCHEMA_V12: &str = r#"
ALTER TABLE tickets ADD COLUMN machine_id INTEGER;
ALTER TABLE tickets ADD COLUMN machine_cost_cents INTEGER NOT NULL DEFAULT 0;
ALTER TABLE ticket_payments ADD COLUMN from_machine INTEGER;
ALTER TABLE ticket_payments ADD COLUMN to_machine INTEGER;
ALTER TABLE book ADD COLUMN machine_id INTEGER;

DROP TRIGGER book_fixed;
CREATE TRIGGER book_fixed BEFORE UPDATE OF id, kind, at, concept, cents, method, vat_bp, category, supplier, supplier_nif,
  invoice_ref, by_name, training, client_id, cost_cents, machine_id ON book
BEGIN SELECT RAISE(ABORT, 'a book entry does not change'); END;

DROP TRIGGER tickets_payment;
CREATE TRIGGER tickets_payment BEFORE UPDATE OF payment_method, tendered_cents, change_cents, machine_id, machine_cost_cents ON tickets
WHEN OLD.voided_at IS NOT NULL OR NOT EXISTS (
  SELECT 1 FROM ticket_payments p
  WHERE p.ticket_id = OLD.id AND p.from_method = OLD.payment_method AND p.to_method = NEW.payment_method
    AND p.to_machine IS NEW.machine_id
    AND p.id = (SELECT MAX(id) FROM ticket_payments WHERE ticket_id = OLD.id))
BEGIN SELECT RAISE(ABORT, 'a change of payment is written down first'); END;
"#;

// 1.12: a bill made in Facturas (an A4 simplified invoice has no customer
// to tell it apart), and the ticket a correction took the place of
const SCHEMA_V13: &str = r#"
ALTER TABLE tickets ADD COLUMN bill INTEGER NOT NULL DEFAULT 0;
ALTER TABLE tickets ADD COLUMN replaces INTEGER;
"#;

// 1.13: a note on a bill (warranty, the state of a used phone, a name).
// The columns 1.12 added, and this one, cannot change once issued either.
const SCHEMA_V14: &str = r#"
ALTER TABLE tickets ADD COLUMN note TEXT;

DROP TRIGGER tickets_frozen;
CREATE TRIGGER tickets_frozen BEFORE UPDATE OF
  id, number, series, seq, issued_at, user_id, user_name, total_cents, item_count,
  shop, kind, refund_of, refund_reason, client_id,
  customer_name, customer_nif, customer_address, training, bill, replaces, note ON tickets
BEGIN SELECT RAISE(ABORT, 'issued tickets cannot be modified'); END;
"#;

// 1.14: optional phone/email on tickets, and optional DNI/NIE, passcode and
// approximate delivery date on repairs.
const SCHEMA_V15: &str = r#"
ALTER TABLE tickets ADD COLUMN customer_phone TEXT;
ALTER TABLE tickets ADD COLUMN customer_email TEXT;
ALTER TABLE repairs ADD COLUMN customer_dni TEXT NOT NULL DEFAULT '';
ALTER TABLE repairs ADD COLUMN passcode TEXT NOT NULL DEFAULT '';
ALTER TABLE repairs ADD COLUMN approx_delivery TEXT NOT NULL DEFAULT '';

DROP TRIGGER tickets_frozen;
CREATE TRIGGER tickets_frozen BEFORE UPDATE OF
  id, number, series, seq, issued_at, user_id, user_name, total_cents, item_count,
  shop, kind, refund_of, refund_reason, client_id,
  customer_name, customer_nif, customer_address, customer_phone, customer_email, training, bill, replaces, note ON tickets
BEGIN SELECT RAISE(ABORT, 'issued tickets cannot be modified'); END;
"#;

// 1.15: full freedom billing (custom title, tax label/note, free doc type,
// transfer & mixed split payments), optional stock/cost/category/unit on
// products with stock_moves audit log, saved customers directory, and
// idempotent cash_moves.
const SCHEMA_V16: &str = r#"
PRAGMA legacy_alter_table = 1;
CREATE TABLE tickets_v16 (
  id                   INTEGER PRIMARY KEY,
  number               TEXT NOT NULL UNIQUE,
  series               TEXT NOT NULL,
  seq                  INTEGER NOT NULL,
  issued_at            TEXT NOT NULL,
  user_id              INTEGER NOT NULL REFERENCES users (id),
  user_name            TEXT NOT NULL,
  total_cents          INTEGER NOT NULL,
  item_count           INTEGER NOT NULL,
  payment_method       TEXT NOT NULL CHECK (payment_method IN ('cash', 'card', 'bizum', 'transfer', 'mixed')),
  tendered_cents       INTEGER NOT NULL,
  change_cents         INTEGER NOT NULL,
  shop                 TEXT NOT NULL,
  voided_at            TEXT,
  voided_by            TEXT,
  void_reason          TEXT,
  kind                 TEXT NOT NULL DEFAULT 'sale' CHECK (kind IN ('sale', 'refund')),
  refund_of            INTEGER REFERENCES tickets (id),
  refund_reason        TEXT,
  client_id            TEXT,
  sealed               INTEGER NOT NULL DEFAULT 1,
  customer_name        TEXT,
  customer_nif         TEXT,
  customer_address     TEXT,
  training             INTEGER NOT NULL DEFAULT 0,
  machine_id           INTEGER,
  machine_cost_cents   INTEGER NOT NULL DEFAULT 0,
  bill                 INTEGER NOT NULL DEFAULT 0,
  replaces             INTEGER,
  note                 TEXT,
  customer_phone       TEXT,
  customer_email       TEXT,
  doc_title            TEXT NOT NULL DEFAULT '',
  tax_label            TEXT NOT NULL DEFAULT '',
  tax_note             TEXT NOT NULL DEFAULT '',
  customer_doc_type    TEXT NOT NULL DEFAULT '',
  split_cash_cents     INTEGER NOT NULL DEFAULT 0,
  split_card_cents     INTEGER NOT NULL DEFAULT 0,
  split_bizum_cents    INTEGER NOT NULL DEFAULT 0,
  split_transfer_cents INTEGER NOT NULL DEFAULT 0,
  UNIQUE (series, seq)
);

INSERT INTO tickets_v16 (
  id, number, series, seq, issued_at, user_id, user_name, total_cents, item_count,
  payment_method, tendered_cents, change_cents, shop, voided_at, voided_by, void_reason,
  kind, refund_of, refund_reason, client_id, sealed, customer_name, customer_nif,
  customer_address, training, machine_id, machine_cost_cents, bill, replaces, note,
  customer_phone, customer_email
)
SELECT
  id, number, series, seq, issued_at, user_id, user_name, total_cents, item_count,
  payment_method, tendered_cents, change_cents, shop, voided_at, voided_by, void_reason,
  kind, refund_of, refund_reason, client_id, sealed, customer_name, customer_nif,
  customer_address, training, machine_id, machine_cost_cents, bill, replaces, note,
  customer_phone, customer_email
FROM tickets;

DROP TABLE tickets;
ALTER TABLE tickets_v16 RENAME TO tickets;
PRAGMA legacy_alter_table = 0;

CREATE INDEX tickets_issued ON tickets (issued_at);
CREATE INDEX tickets_refund_of ON tickets (refund_of);
CREATE UNIQUE INDEX tickets_client ON tickets (client_id) WHERE client_id IS NOT NULL;
CREATE INDEX tickets_training ON tickets (training);

CREATE TRIGGER tickets_no_delete BEFORE DELETE ON tickets WHEN OLD.training = 0
BEGIN SELECT RAISE(ABORT, 'issued tickets cannot be deleted'); END;

CREATE TRIGGER tickets_frozen BEFORE UPDATE OF
  id, number, series, seq, issued_at, user_id, user_name, total_cents, item_count,
  shop, kind, refund_of, refund_reason, client_id,
  customer_name, customer_nif, customer_address, customer_phone, customer_email,
  training, bill, replaces, note, doc_title, tax_label, tax_note, customer_doc_type,
  split_cash_cents, split_card_cents, split_bizum_cents, split_transfer_cents ON tickets
BEGIN SELECT RAISE(ABORT, 'issued tickets cannot be modified'); END;

CREATE TRIGGER tickets_sealed BEFORE UPDATE OF sealed ON tickets WHEN OLD.sealed <> 0
BEGIN SELECT RAISE(ABORT, 'issued tickets cannot be modified'); END;

CREATE TRIGGER tickets_void_once BEFORE UPDATE OF voided_at, voided_by, void_reason ON tickets
WHEN OLD.voided_at IS NOT NULL
BEGIN SELECT RAISE(ABORT, 'a voided ticket stays voided'); END;

CREATE TRIGGER tickets_payment BEFORE UPDATE OF payment_method, tendered_cents, change_cents, machine_id, machine_cost_cents ON tickets
WHEN OLD.voided_at IS NOT NULL OR NOT EXISTS (
  SELECT 1 FROM ticket_payments p
  WHERE p.ticket_id = OLD.id AND p.from_method = OLD.payment_method AND p.to_method = NEW.payment_method
    AND p.to_machine IS NEW.machine_id
    AND p.id = (SELECT MAX(id) FROM ticket_payments WHERE ticket_id = OLD.id))
BEGIN SELECT RAISE(ABORT, 'a change of payment is written down first'); END;

ALTER TABLE products ADD COLUMN stock_qty INTEGER;
ALTER TABLE products ADD COLUMN min_stock INTEGER NOT NULL DEFAULT 0;
ALTER TABLE products ADD COLUMN cost_cents INTEGER NOT NULL DEFAULT 0;
ALTER TABLE products ADD COLUMN category TEXT NOT NULL DEFAULT '';
ALTER TABLE products ADD COLUMN unit TEXT NOT NULL DEFAULT '';

CREATE TABLE stock_moves (
  id         INTEGER PRIMARY KEY,
  product_id INTEGER NOT NULL REFERENCES products (id),
  at         TEXT NOT NULL,
  by_name    TEXT NOT NULL,
  delta      INTEGER NOT NULL,
  after_qty  INTEGER NOT NULL,
  kind       TEXT NOT NULL CHECK (kind IN ('sale', 'refund', 'void', 'adjust', 'restock')),
  ref_id     INTEGER,
  note       TEXT NOT NULL DEFAULT ''
);
CREATE INDEX stock_moves_product ON stock_moves (product_id, id DESC);

CREATE TABLE customers (
  id         INTEGER PRIMARY KEY,
  name       TEXT NOT NULL,
  doc_type   TEXT NOT NULL DEFAULT '',
  nif        TEXT NOT NULL DEFAULT '',
  address    TEXT NOT NULL DEFAULT '',
  phone      TEXT NOT NULL DEFAULT '',
  email      TEXT NOT NULL DEFAULT '',
  notes      TEXT NOT NULL DEFAULT '',
  updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%S', 'now', 'localtime'))
);

ALTER TABLE cash_moves ADD COLUMN client_id TEXT;
CREATE UNIQUE INDEX cash_moves_client ON cash_moves (client_id) WHERE client_id IS NOT NULL;
"#;

enum Step {
    Sql(&'static str),
    Code(fn(&Connection) -> Result<()>),
}

// one entry per schema version, run in order inside one transaction each
const MIGRATIONS: &[&[Step]] = &[
    &[Step::Sql(SCHEMA_V1)],
    &[Step::Sql(SCHEMA_V2)],
    &[Step::Sql(SCHEMA_V3), Step::Code(backfill_vat), Step::Sql(SCHEMA_V3_SEAL)],
    &[Step::Sql(SCHEMA_V4)],
    &[Step::Sql(SCHEMA_V5)],
    &[Step::Sql(SCHEMA_V6)],
    &[Step::Sql(SCHEMA_V7)],
    &[Step::Sql(SCHEMA_V8)],
    &[Step::Sql(SCHEMA_V9)],
    &[Step::Sql(SCHEMA_V10)],
    &[Step::Sql(SCHEMA_V11)],
    &[Step::Sql(SCHEMA_V12)],
    &[Step::Sql(SCHEMA_V13)],
    &[Step::Sql(SCHEMA_V14)],
    &[Step::Sql(SCHEMA_V15)],
    &[Step::Sql(SCHEMA_V16)],
];

pub const VERSION: i64 = MIGRATIONS.len() as i64;

pub fn open(path: &Path) -> Result<Connection> {
    let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
    fs::create_dir_all(&dir)?;
    let conn = Connection::open(path)?;
    conn.busy_timeout(Duration::from_secs(10))?;
    let _: String = conn.query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))?;
    // FULL: a sale that was answered as saved survives a power cut, so its
    // number can never be handed out twice
    conn.pragma_update(None, "synchronous", 2)?;
    conn.pragma_update(None, "foreign_keys", 1)?;
    // Keep temp sorts in RAM, give SQLite a 16 MB page cache, and checkpoint WAL steadily
    conn.pragma_update(None, "temp_store", "MEMORY")?;
    conn.pragma_update(None, "cache_size", -16000)?;
    conn.pragma_update(None, "wal_autocheckpoint", 1000)?;
    check(&conn)?;
    migrate(&conn, Some(&dir.join("migraciones")))?;
    Ok(conn)
}

// a consistent copy, safe while the app keeps running
pub fn copy_to(conn: &Connection, path: &Path) -> Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let quoted = path.to_string_lossy().replace('\'', "''");
    conn.execute_batch(&format!("VACUUM INTO '{quoted}'"))?;
    Ok(())
}

// <dir>/<stem>-<date>.db, with -2, -3... when two land in the same second
pub fn unique_path(dir: &Path, stem: &str) -> PathBuf {
    let base = format!("{stem}-{}", Local::now().format("%Y%m%d-%H%M%S"));
    let mut path = dir.join(format!("{base}.db"));
    let mut n = 2;
    while path.exists() {
        path = dir.join(format!("{base}-{n}.db"));
        n += 1;
    }
    path
}

// opens a file someone wants to restore without writing to it, and says
// whether it is a Tiquet database this version can read
pub fn inspect(path: &Path) -> Result<i64> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)
        .or_else(|_| fail("E_BACKUP_INVALID"))?;
    check(&conn).or_else(|_| fail("E_BACKUP_INVALID"))?;
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version > VERSION {
        return fail(format!("E_DB_NEWER:{version}"));
    }
    let users: rusqlite::Result<i64> = conn.query_row("SELECT COUNT(*) FROM users", [], |r| r.get(0));
    if version < 1 || !matches!(users, Ok(n) if n > 0) {
        return fail("E_BACKUP_INVALID");
    }
    Ok(version)
}

// a damaged file is reported before anything is written on top of it
pub fn check(conn: &Connection) -> Result<()> {
    let verdict: String = conn.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
    if verdict != "ok" {
        return fail(format!("E_DB_CORRUPT:{verdict}"));
    }
    Ok(())
}

pub fn migrate(conn: &Connection, keep_copy_in: Option<&Path>) -> Result<()> {
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    // data written by a newer Tiquet must not be touched by an older one
    if version > VERSION {
        return fail(format!("E_DB_NEWER:{version}"));
    }
    if version == VERSION {
        return Ok(());
    }
    // an upgrade of real data starts from a copy it can be rolled back to
    if let (Some(dir), true) = (keep_copy_in, version > 0) {
        let copy = unique_path(dir, &format!("tiquet-v{version}"));
        copy_to(conn, &copy)?;
        log::info(format!("database v{version} copied to {} before upgrading to v{VERSION}", copy.display()));
    }
    // rebuilding a table later needs foreign keys off, and the switch is
    // ignored inside a transaction
    conn.pragma_update(None, "foreign_keys", 0)?;
    let run = || -> Result<()> {
        for (i, steps) in MIGRATIONS.iter().enumerate().skip(version.max(0) as usize) {
            let tx = conn.unchecked_transaction()?;
            for step in steps.iter() {
                match step {
                    Step::Sql(sql) => tx.execute_batch(sql)?,
                    Step::Code(f) => f(&tx)?,
                }
            }
            tx.pragma_update(None, "user_version", (i + 1) as i64)?;
            let broken: Option<String> = tx.query_row("PRAGMA foreign_key_check", [], |r| r.get(0)).ok();
            if let Some(table) = broken {
                return fail(format!("E_DB:foreign key check failed in {table}"));
            }
            tx.commit()?;
        }
        Ok(())
    };
    let done = run();
    conn.pragma_update(None, "foreign_keys", 1)?;
    done
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v1_tickets_survive_the_upgrade_and_can_be_returned() {
        let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let path = std::env::temp_dir().join(format!("tiquet-mig-{n}")).join("t.db");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        {
            let c = Connection::open(&path).unwrap();
            c.execute_batch(SCHEMA_V1).unwrap();
            c.pragma_update(None, "user_version", 1).unwrap();
            c.execute_batch(
                "INSERT INTO users (name, role, pass_hash) VALUES ('Ana', 'admin', 'x');
                 INSERT INTO tickets (number, series, seq, issued_at, user_id, user_name, total_cents, item_count,
                                      payment_method, tendered_cents, change_cents, shop)
                 VALUES ('T2026-000001', 'T2026', 1, '2026-10-16T12:00:00', 1, 'Ana', 690, 1, 'cash', 690, 0, '{}');
                 INSERT INTO ticket_lines (ticket_id, pos, name, qty, unit_cents, vat_bp, total_cents)
                 VALUES (1, 0, 'Cable', 1, 690, 2100, 690);",
            )
            .unwrap();
        }
        let c = open(&path).unwrap();
        let v: i64 = c.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(v, VERSION);
        let sync: i64 = c.query_row("PRAGMA synchronous", [], |r| r.get(0)).unwrap();
        assert_eq!(sync, 2);
        let copies = fs::read_dir(path.parent().unwrap().join("migraciones")).unwrap().count();
        assert_eq!(copies, 1);
        let vat: (i64, i64, i64) = c
            .query_row("SELECT base_cents, vat_cents, total_cents FROM ticket_vat WHERE ticket_id = 1", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .unwrap();
        assert_eq!(vat, (570, 120, 690));
        // the upgraded ticket is sealed like any new one
        assert!(c.execute("INSERT INTO ticket_lines (ticket_id, pos, name, qty, unit_cents, vat_bp, total_cents) VALUES (1, 1, 'x', 1, 1, 0, 1)", []).is_err());
        let kind: String = c.query_row("SELECT kind FROM tickets WHERE id = 1", [], |r| r.get(0)).unwrap();
        assert_eq!(kind, "sale");
        // from before there were machines: none, and nothing added to the expenses
        let machine: (Option<i64>, i64) = c.query_row("SELECT machine_id, machine_cost_cents FROM tickets WHERE id = 1", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!(machine, (None, 0));
        assert!(c.execute("UPDATE tickets SET kind = 'refund' WHERE id = 1", []).is_err());
        let mut c = c;
        let user = crate::state::SessionUser { id: 1, name: "Ana".into(), role: "admin".into() };
        let line = crate::tickets::load(&c, 1).unwrap().lines[0].id.unwrap();
        let back = crate::tickets::RefundIn {
            id: 1,
            lines: vec![crate::tickets::RefundLine { line_id: line, qty: 1 }],
            method: "cash".into(),
            reason: String::new(),
            clock_ok: false,
            restock: true,
            client_id: None,
        };
        let r = crate::tickets::refund(&mut c, &user, &crate::settings::Settings::default(), &back).unwrap();
        assert_eq!((r.total_cents, r.refund_of.unwrap().number.as_str()), (-690, "T2026-000001"));
        drop(c);

        // a database from a newer Tiquet is left alone
        let c = Connection::open(&path).unwrap();
        c.pragma_update(None, "user_version", 99).unwrap();
        drop(c);
        assert_eq!(open(&path).unwrap_err().0, "E_DB_NEWER:99");
    }
}
