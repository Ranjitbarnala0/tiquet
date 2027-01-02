import { useCallback, useEffect, useMemo, useRef, useState, type KeyboardEvent } from 'react';
import { Ban, Building2, Check, FileDown, FilePlus2, FileText, Lock, Palette, Pencil, Plus, Printer, ReceiptText, Search, Share2, Tag, Trash2, TriangleAlert, Undo2, UserRound, Users } from 'lucide-react';
import { call, toError } from './api';
import { dateTime, eur, fmt, isoDate, parseMoney, parseVatRates, rate } from './format';
import { errorText, isPrinterSetup, isTransient, tr, warningText } from './i18n';
import type { LicenseState } from './License';
import { cardMachines } from './machines';
import { customerNif } from './nif';
import { Paper } from './Paper';
import { PartnerBanner } from './PartnerBanner';
import { PrinterPick, type OneOff } from './PrinterPick';
import { RefundModal } from './Refund';
import { ShareDialog } from './Share';
import { SheetView, type Sheet } from './Sheets';
import { useToast } from './toast';
import type { Customer, CustomerRow, Finalized, KnownCustomer, Logo, Method, PartnerBundle, PaymentSplits, PLine, Product, SaleLine, Settings, TicketRecord, User } from './types';
import { Empty, Field, Modal, Segmented } from './ui';

// Facturas: bills made on their own page. A simple bill needs nothing from
// the customer (a factura simplificada); with the customer's name and NIF it
// is a full invoice. Either comes out on A4 or as a ticket, on the printer
// chosen. A mistake is put right by editing the bill: the corrected one
// prints clean, and Tiquet keeps which one it replaced.

interface BillRow {
  id: number;
  kind: 'sale' | 'refund';
  number: string;
  issuedAt: string;
  userName: string;
  totalCents: number;
  paymentMethod: Method;
  voided: boolean;
  customerName: string;
  customerNif: string;
  voidReason: string | null;
  replaces: string | null;
}

interface LineDraft {
  key: number;
  name: string;
  imei: string;
  qty: string;
  price: string;
  vatBp: number;
  productId?: number;
  // a discount: what is typed is taken off, whatever its sign
  discount?: boolean;
  // the exact price with VAT the line came with (the catalogue, the bill
  // being corrected, or typed with VAT before switching), used while its box
  // still shows `exactFor`: going to prices without VAT and back, or opening
  // a bill to fix a NIF, never moves a cent
  exact?: number;
  exactFor?: string;
}

type Format = 'a4' | 'ticket';

const IMEI = ' · IMEI ';
const SIMPLIFIED_LIMIT = 300_000;

const newId = () => crypto.randomUUID?.() ?? `${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 12)}`;

let keys = 0;
const blank = (vatBp: number): LineDraft => ({ key: ++keys, name: '', imei: '', qty: '1', price: '', vatBp });

const METHOD: Record<Method, () => string> = {
  cash: () => tr('Efectivo', 'Cash'),
  card: () => tr('Tarjeta', 'Card'),
  bizum: () => 'Bizum',
  transfer: () => tr('Transferencia', 'Transfer'),
  mixed: () => tr('Pago mixto', 'Mixed'),
};

// the price with VAT a line is sold at, from what was typed
const gross = (cents: number, vatBp: number, net: boolean) => (net ? Math.round((cents * (10_000 + vatBp)) / 10_000) : cents);
const netOf = (cents: number, vatBp: number) => Math.round((cents * 10_000) / (10_000 + vatBp));
const unitOf = (l: LineDraft, cents: number, net: boolean) => {
  const unit = l.exact !== undefined && l.price === l.exactFor ? l.exact : gross(cents, l.vatBp, net);
  return l.discount ? -Math.abs(unit) : unit;
};
const nameOf = (l: LineDraft) => (l.imei.trim() ? `${l.name.trim()}${IMEI}${l.imei.trim()}` : l.name.trim());

// the format a bill starts in: the one chosen in Ajustes, or by itself A4
// when this PC has an A4 printer and a ticket when it has none
function startFormat(s: Settings): Format {
  if (s.invoiceFormat === 'a4' || s.invoiceFormat === 'ticket') return s.invoiceFormat;
  return (s.invoicePrinter ?? '').trim() ? 'a4' : 'ticket';
}

// A bill being typed, kept on this PC until it is issued: it comes back after
// an update, a restart or a power cut. Half a day old at most: yesterday's is
// nobody's bill any more.
interface Draft {
  at: number;
  // the bill's own id: sent again after a restart, a bill already saved is
  // answered with itself instead of being issued twice
  saleId?: string;
  full: boolean;
  customer: { name: string; nif: string; address: string };
  lines: LineDraft[];
  method: Method;
  showVat: boolean;
  // someone ticked or unticked the box: it no longer follows the bill type
  vatChosen?: boolean;
  net: boolean;
  note: string;
  nameOnly?: boolean;
  docTitle?: string;
  splitText?: { cash: string; card: string; bizum: string; transfer: string };
  machine?: number;
}

function readDraft(key?: string): Draft | null {
  if (!key) return null;
  try {
    const d = JSON.parse(localStorage.getItem(key) ?? 'null') as Draft | null;
    return d && Array.isArray(d.lines) && d.lines.length > 0 && Date.now() - d.at < 12 * 3_600_000 ? d : null;
  } catch {
    return null;
  }
}

// Whether a bill already issued shows its VAT. Since 1.13 it says so itself;
// before, an invoice with a customer did and a simple one followed Ajustes.
function shownVat(t: TicketRecord, s: Settings) {
  return t.shop.vat ? t.shop.vat === 'full' : (!!t.customer?.name.trim() && !!t.customer?.nif.trim()) || !!s.invoiceVatTable;
}

// A printer picked for an A4 bill on a PC that has none set up becomes that
// PC's A4 printer, so nobody has to find Ajustes for it.
async function keepA4(picked: OneOff | null, format: Format, settings: Settings, onSettings: ((s: Settings) => void) | undefined, say: (text: string) => void) {
  if (format !== 'a4' || !picked || (settings.invoicePrinter ?? '').trim()) return;
  try {
    const r = await call<{ applied: boolean; settings?: Settings }>('printers.a4', { name: picked.name });
    if (!r.applied || !r.settings) return;
    onSettings?.(r.settings);
    say(tr(`Desde ahora las facturas en A4 de este PC salen por «${picked.name}». Se cambia en Ajustes › Facturas.`, `From now on this PC's A4 invoices print on "${picked.name}". Change it in Settings › Invoices.`));
  } catch {
    // only a convenience: the bill itself is printed
  }
}

// What the core lets each one void (tickets.rs void_in): the owner any day
// while VERI*FACTU is off, otherwise today; a cashier their own of today
// when Ajustes lets them; never across practice and real.
function mayVoid(t: TicketRecord, user: User, settings: Settings) {
  if (t.voidedAt || !!t.training !== !!settings.training) return false;
  const today = t.issuedAt.slice(0, 10) === isoDate(new Date());
  if (user.role === 'admin') return today || settings.verifactu === 'off';
  return settings.bookStaffDelete && t.userName === user.name && today;
}

// and what a correction may replace (tickets.rs fixable): a live sale with
// no repair handed back and no live return on it. Previous-year bills can
// also be corrected during January by the owner while VERI*FACTU is off.
function canFix(t: TicketRecord, user: User, settings: Settings) {
  const now = new Date();
  const curYear = now.getFullYear();
  const ticketYear = Number(t.issuedAt.slice(0, 4));
  const inFixWindow = ticketYear === curYear || (now.getMonth() === 0 && ticketYear === curYear - 1 && user.role === 'admin' && settings.verifactu === 'off');
  return (
    mayVoid(t, user, settings) &&
    t.kind === 'sale' &&
    !t.lines.some((l) => l.repairId) &&
    !t.refunds.some((r) => !r.voided) &&
    inFixWindow
  );
}

interface PageProps {
  user: User;
  settings: Settings;
  products: Product[];
  logo: Logo | null;
  partnerBundle: PartnerBundle;
  onSetupPrinter?: () => void;
  // this PC's settings changed here (its A4 printer, kept from a pick)
  onSettings?: (s: Settings) => void;
  // where the bill being typed is kept
  draftKey?: string;
  // a bill to correct, sent from Hoy
  fix?: TicketRecord | null;
  onFixTaken?: () => void;
  // false while another screen shows: everything typed stays
  active?: boolean;
  licenseState?: LicenseState | null;
}

export function Invoices({ user, settings, products, logo, partnerBundle, onSetupPrinter, onSettings, draftKey, fix, onFixTaken, active = true, licenseState }: PageProps) {
  const [view, setView] = useState<'new' | 'list'>('new');
  const [fixing, setFixing] = useState<TicketRecord | null>(fix ?? null);
  useEffect(() => {
    if (!fix) return;
    setFixing(fix);
    setView('new');
    onFixTaken?.();
  }, [fix]);
  const [fresh, setFresh] = useState(0);
  const [selId, setSelId] = useState<number | null>(null);
  const [reload, setReload] = useState(0);
  const [count, setCount] = useState<number | null>(null);

  // back from another screen, the issued list is read again
  const wasActive = useRef(active);
  useEffect(() => {
    if (active && !wasActive.current) setReload((n) => n + 1);
    wasActive.current = active;
  }, [active]);

  const done = (t: TicketRecord) => {
    setFixing(null);
    setFresh((n) => n + 1);
    setSelId(t.id);
    setReload((n) => n + 1);
    setView('list');
  };

  return (
    <div className="bills" hidden={!active}>
      <div className="bills-head">
        <h1>{tr('Facturas', 'Invoices')}</h1>
        <div className="bills-views" role="tablist">
          <button role="tab" aria-selected={view === 'new'} className={view === 'new' ? 'on' : ''} onClick={() => setView('new')}>
            <FilePlus2 size={16} />
            {fixing ? tr(`Corrigiendo ${fixing.number}`, `Fixing ${fixing.number}`) : tr('Nueva factura', 'New invoice')}
          </button>
          <button role="tab" aria-selected={view === 'list'} className={view === 'list' ? 'on' : ''} onClick={() => setView('list')}>
            <FileText size={16} />
            {tr('Emitidas', 'Issued')}
            {count !== null && <span className="bills-count">{count}</span>}
          </button>
        </div>
      </div>
      <div className="bills-body">
        <div hidden={view !== 'new' || !!fixing} className="bills-pane">
          <BillEditor key={`new-${fresh}`} settings={settings} products={products} logo={logo} onDone={done} onSetupPrinter={onSetupPrinter} onSettings={onSettings} draftKey={draftKey} admin={user.role === 'admin'} licenseState={licenseState} />
        </div>
        {fixing && (
          <div hidden={view !== 'new'} className="bills-pane">
            <BillEditor
              key={`fix-${fixing.id}`}
              from={fixing}
              settings={settings}
              products={products}
              logo={logo}
              onDone={done}
              onCancel={() => {
                setFixing(null);
                setView('list');
              }}
              onSetupPrinter={onSetupPrinter}
              onSettings={onSettings}
              admin={user.role === 'admin'}
              licenseState={licenseState}
            />
          </div>
        )}
        <div hidden={view !== 'list'} className="bills-pane">
          <BillList
            user={user}
            settings={settings}
            logo={logo}
            partnerBundle={partnerBundle}
            selId={selId}
            setSelId={setSelId}
            reload={reload}
            onCount={setCount}
            onFix={(t) => {
              setFixing(t);
              setView('new');
            }}
            onNew={() => setView('new')}
            made={fresh}
            onSettings={onSettings}
            onSetupPrinter={onSetupPrinter}
          />
        </div>
      </div>
    </div>
  );
}

// ------------------------------------------------------------- the editor

interface EditorProps {
  settings: Settings;
  products: Product[];
  logo: Logo | null;
  from?: TicketRecord | null;
  onDone: (t: TicketRecord) => void;
  onCancel?: () => void;
  onSetupPrinter?: () => void;
  onSettings?: (s: Settings) => void;
  draftKey?: string;
  admin?: boolean;
  licenseState?: LicenseState | null;
}

function linesOf(t: TicketRecord, net: boolean): LineDraft[] {
  return t.lines
    .filter((l) => l.qty > 0)
    .map((l) => {
      const at = l.name.indexOf(IMEI);
      // a line that takes off shows its amount without the sign
      const shown = Math.abs(l.unitCents);
      const price = fmt(net ? netOf(shown, l.vatBp) : shown);
      return {
        key: ++keys,
        name: at < 0 ? l.name : l.name.slice(0, at),
        imei: at < 0 ? '' : l.name.slice(at + IMEI.length),
        qty: String(l.qty),
        price,
        vatBp: l.vatBp,
        productId: l.productId ?? undefined,
        discount: l.unitCents < 0 || undefined,
        exact: shown,
        exactFor: price,
      };
    });
}

function BillEditor({ settings, products, logo, from, onDone, onCancel, onSetupPrinter, onSettings, draftKey, admin, licenseState }: EditorProps) {
  const toast = useToast();
  const vat = settings.defaultVatBp;
  const [draft] = useState(() => (from ? null : readDraft(draftKey)));
  // The bill shows its VAT (base, rate and VAT of each rate) or says nothing
  // of it: then it is items, prices as typed and a total. Prices without VAT
  // only make sense on a bill that shows it.
  const [start] = useState(() => {
    if (draft) return { shown: !!draft.showVat, net: !!draft.showVat && !!draft.net };
    const shown = from ? shownVat(from, settings) : !!settings.invoiceShowVat;
    return { shown, net: shown && !!settings.invoiceNetPrices };
  });
  const [showVat, setShowVat] = useState(start.shown);
  // once someone has ticked or unticked the box, it is theirs
  const vatChosen = useRef(draft ? !!draft.vatChosen : !!from);
  const [net, setNet] = useState(start.net);
  const vatRates = useMemo(() => parseVatRates(settings.customVatRates), [settings.customVatRates]);
  const vfLocked = settings.verifactu !== 'off';
  const strictVf = settings.verifactu === 'prod';
  const [note, setNote] = useState(draft?.note ?? from?.note ?? '');
  const [docTitle, setDocTitle] = useState(draft?.docTitle ?? from?.docTitle ?? '');
  const [nameOnly, setNameOnly] = useState(draft?.nameOnly ?? from?.shop?.nameOnly ?? !!settings.invoiceNameOnly);
  const [customNumber, setCustomNumber] = useState('');
  const [customAt, setCustomAt] = useState('');
  const [taxLabel, setTaxLabel] = useState(from?.taxLabel ?? settings.taxLabel ?? 'IVA');
  const [taxNote, setTaxNote] = useState(from?.taxNote ?? '');
  const [customRate, setCustomRate] = useState('');
  const [splitText, setSplitText] = useState(() => {
    if (draft?.splitText) return draft.splitText;
    const sp = from?.payment.splits;
    if (sp) {
      return {
        cash: sp.cashCents ? fmt(sp.cashCents) : '',
        card: sp.cardCents ? fmt(sp.cardCents) : '',
        bizum: sp.bizumCents ? fmt(sp.bizumCents) : '',
        transfer: sp.transferCents ? fmt(sp.transferCents) : '',
      };
    }
    return { cash: '', card: '', bizum: '', transfer: '' };
  });
  const splitCashAuto = useRef(false);
  const [custDir, setCustDir] = useState(false);
  const [custList, setCustList] = useState<CustomerRow[]>([]);
  const [custQ, setCustQ] = useState('');
  const [designOpen, setDesignOpen] = useState(false);
  const [savingStyle, setSavingStyle] = useState(false);
  const saveStyle = async (patch: Partial<Settings>) => {
    if (savingStyle) return;
    setSavingStyle(true);
    try {
      const saved = await call<Settings>('settings.save', patch);
      onSettings?.(saved);
    } catch (e) {
      toast.error(errorText(e));
    } finally {
      setSavingStyle(false);
    }
  };
  const [full, setFull] = useState(draft ? !!draft.full : !!from?.customer);
  const [customer, setCustomer] = useState<Customer>(() => ({
    name: '',
    docType: 'DNI/NIE',
    nif: '',
    address: '',
    phone: '',
    email: '',
    ...(draft?.customer ?? from?.customer ?? {}),
  }));
  const [lines, setLines] = useState<LineDraft[]>(() => {
    const had = draft ? draft.lines.map((l) => ({ ...l, key: ++keys })) : from ? linesOf(from, start.net) : [];
    return had.length ? had : [blank(vat)];
  });
  const [method, setMethod] = useState<Method>(draft?.method ?? from?.payment.method ?? 'cash');
  const cards = useMemo(() => cardMachines(settings), [settings]);
  const [machine, setMachine] = useState<number>(() => draft?.machine ?? from?.payment.machine ?? (cards.some((m) => m.id === settings.cardMachine) ? settings.cardMachine : (cards[0]?.id ?? 0)));
  // A4 or ticket: what Ajustes says (by itself, A4 as soon as this PC has an
  // A4 printer) until someone chooses here
  const [formatPick, setFormatPick] = useState<Format | null>(null);
  const format = formatPick ?? startFormat(settings);
  const [printer, setPrinter] = useState<OneOff | null>(null);
  // a printer picked for one paper is not for the other
  useEffect(() => setPrinter(null), [format]);
  const [print, setPrint] = useState(true);
  const [busy, setBusy] = useState(false);
  // one id per bill, so a retry after a lost answer never issues it twice
  const saleId = useRef(draft?.saleId ?? newId());
  // goes up when the bill takes another id, so the draft is kept with it
  const [idTaken, setIdTaken] = useState(0);
  const [sheets, setSheets] = useState<Sheet[]>([]);
  const [ticket, setTicket] = useState<PLine[]>([]);
  const [number, setNumber] = useState('');
  const [previewing, setPreviewing] = useState(false);
  const [known, setKnown] = useState<KnownCustomer[]>([]);
  const [suggest, setSuggest] = useState(false);
  const seq = useRef(0);
  const form = useRef<HTMLDivElement>(null);

  const catalogue = useMemo(() => new Map(products.filter((p) => p.active).map((p) => [p.name.toLowerCase(), p])), [products]);
  const set = (key: number, patch: Partial<LineDraft>) => setLines((cur) => cur.map((l) => (l.key === key ? { ...l, ...patch } : l)));
  // Another line, with the cursor in it: the button under the lines, or
  // Enter on the last price.
  const [fresh, setFresh] = useState<{ key: number; field: 'name' | 'price' } | null>(null);
  const add = (line?: Partial<LineDraft>, field: 'name' | 'price' = 'name') => {
    const l = { ...blank(vat), ...line };
    setLines((cur) => [...cur, l]);
    setFresh({ key: l.key, field });
  };
  useEffect(() => {
    if (!fresh) return;
    focus(`line-${fresh.key}-${fresh.field}`);
    setFresh(null);
  }, [fresh]);
  // Enter walks a line (to its price) and from the last price to the next
  // line, making one when there is none
  const onKey = (e: KeyboardEvent, l: LineDraft, field: 'name' | 'imei' | 'qty' | 'price') => {
    if (e.key !== 'Enter' || e.nativeEvent.isComposing) return;
    e.preventDefault();
    if (field !== 'price') return focus(`line-${l.key}-price`);
    const next = lines[lines.findIndex((x) => x.key === l.key) + 1];
    if (next) focus(`line-${next.key}-name`);
    else if (l.name.trim() || l.price.trim()) add();
  };
  const named = (key: number, name: string) => {
    // A discount is a discount whatever it is called. Its words may pass
    // through a product's name while they are typed ("Funda gratis"): that
    // must not turn it into the product, at its price and with a plus.
    const p = lines.find((l) => l.key === key)?.discount ? undefined : catalogue.get(name.trim().toLowerCase());
    if (!p) return set(key, { name, productId: undefined });
    const price = fmt(net ? netOf(p.priceCents, p.vatBp) : p.priceCents);
    set(key, { name, productId: p.id, price, vatBp: p.vatBp, exact: p.priceCents, exactFor: price });
  };
  const remove = (key: number) => setLines((cur) => (cur.length > 1 ? cur.filter((l) => l.key !== key) : [blank(vat)]));

  // switching between prices with and without VAT keeps what each line
  // costs, to the cent
  const switchNet = (on: boolean) => {
    setLines((cur) =>
      cur.map((l) => {
        const c = parseMoney(l.price);
        if (c === null || !l.price.trim()) return l;
        // (a discount keeps showing its amount without the sign)
        const unit = unitOf(l, c, net);
        const exact = l.discount ? Math.abs(unit) : unit;
        const price = fmt(on ? netOf(exact, l.vatBp) : exact);
        return { ...l, price, exact, exactFor: price };
      }),
    );
    setNet(on);
  };
  const toggleVat = (on: boolean) => {
    if (!on && net) switchNet(false);
    setShowVat(on);
  };
  // An invoice made out to someone (a business, a self-employed customer)
  // starts with its VAT shown, which they need; a bill with no details
  // starts as Ajustes says. Only until the box is touched.
  const isAlbaran = nameOnly && docTitle.trim().toUpperCase().replace('Á', 'A') === 'ALBARAN';
  const setKind = (withCustomer: boolean) => {
    setFull(withCustomer);
    setNameOnly(!!settings.invoiceNameOnly);
    if (docTitle.trim().toUpperCase().replace('Á', 'A') === 'ALBARAN') setDocTitle('');
    if (!vatChosen.current) toggleVat(withCustomer || !!settings.invoiceShowVat);
  };
  const pickAlbaran = () => {
    setNameOnly(true);
    setDocTitle('ALBARÁN');
    vatChosen.current = true;
    toggleVat(false);
  };

  // a line can be a discount (a negative price), never zero
  const parsed = lines.map((l) => ({ l, qty: Number.parseInt(l.qty, 10), cents: parseMoney(l.price) }));
  const filled = parsed.filter((p) => p.l.name.trim() || p.l.price.trim());
  const long = (p: (typeof parsed)[number]) => [...nameOf(p.l)].length > 120;
  const bad = (p: (typeof parsed)[number]) => !p.l.name.trim() || !Number.isFinite(p.qty) || p.qty < 1 || p.qty > 999 || p.cents === null || p.cents === 0 || long(p);
  const out: SaleLine[] = filled
    .filter((p) => !bad(p))
    .map((p) => ({
      name: nameOf(p.l),
      qty: p.qty,
      unitCents: unitOf(p.l, p.cents ?? 0, net),
      vatBp: p.l.vatBp,
      productId: p.l.productId,
    }));
  const total = out.reduce((s, l) => s + l.qty * l.unitCents, 0);
  const splits: PaymentSplits = {
    cashCents: Math.max(0, parseMoney(splitText.cash || '0', 999_999_999) ?? 0),
    cardCents: Math.max(0, parseMoney(splitText.card || '0', 999_999_999) ?? 0),
    bizumCents: Math.max(0, parseMoney(splitText.bizum || '0', 999_999_999) ?? 0),
    transferCents: Math.max(0, parseMoney(splitText.transfer || '0', 999_999_999) ?? 0),
  };
  const splitSum = splits.cashCents + splits.cardCents + splits.bizumCents + splits.transferCents;
  const custClean: Customer = {
    name: customer.name.trim(),
    docType: customer.docType || 'DNI/NIE',
    nif: customer.nif.trim(),
    address: customer.address.trim(),
    phone: (customer.phone ?? '').trim(),
    email: (customer.email ?? '').trim(),
  };
  const hasCust = !!(custClean.name || custClean.nif || custClean.address || custClean.phone || custClean.email);
  const who = full && hasCust ? custClean : undefined;
  const customAtIso = customAt ? (customAt.length === 16 ? `${customAt}:00` : customAt) : undefined;
  const vatView = showVat ? 'full' : 'none';
  const loadCustDir = useCallback((queryText = custQ) => {
    call<CustomerRow[]>('customers.list', { q: queryText.trim() })
      .then(setCustList)
      .catch(() => setCustList([]));
  }, [custQ]);
  const saveCurrentCustomer = async () => {
    if (!custClean.name) {
      toast.error(tr('Escribe el nombre del cliente primero', 'Enter customer name first'));
      return;
    }
    try {
      await call('customers.save', { id: 0, name: custClean.name, docType: custClean.docType ?? 'DNI/NIE', nif: custClean.nif, address: custClean.address, phone: custClean.phone ?? '', email: custClean.email ?? '', notes: '' });
      toast.ok(tr('Cliente guardado en el directorio', 'Customer saved to directory'));
      if (custDir) loadCustDir();
    } catch (e) {
      toast.error(errorText(e));
    }
  };

  // what is typed is kept until the bill is issued
  const typed = lines.some((l) => l.name.trim() || l.price.trim() || l.imei.trim()) || (full && hasCust) || !!note.trim();
  useEffect(() => {
    if (!draftKey || from) return;
    try {
      if (typed) localStorage.setItem(draftKey, JSON.stringify({ at: Date.now(), saleId: saleId.current, full, customer, lines, method, showVat, vatChosen: vatChosen.current, net, note, nameOnly, docTitle, splitText, machine } satisfies Draft));
      else localStorage.removeItem(draftKey);
    } catch {
      // a full disk loses only the draft
    }
  }, [draftKey, from, typed, full, customer, lines, method, showVat, net, note, nameOnly, docTitle, splitText, machine, idTaken]);

  // what is still needed, said in words next to the button
  const issuerNif = ((settings.billIdentityMode !== 'shop' ? settings.billNif : '') ?? '').trim() || settings.shopNif.trim();
  const missing: { text: string; focus: string }[] = [];
  const needFiscal = total > SIMPLIFIED_LIMIT || !!custClean.nif;
  const nifWarn = !strictVf && !!custClean.nif && (!custClean.docType || custClean.docType === 'DNI/NIE') && !customerNif(custClean.nif);
  if (full) {
    if (needFiscal && !custClean.name) missing.push({ text: tr('el nombre del cliente', "the customer's name"), focus: 'bill-name' });
    if (strictVf && custClean.nif && !customerNif(custClean.nif)) missing.push({ text: tr('un NIF válido del cliente', 'a valid customer NIF'), focus: 'bill-nif' });
    if (total > SIMPLIFIED_LIMIT && !custClean.nif) missing.push({ text: tr('el NIF del cliente (pasa de 3.000 €)', "the customer's NIF (over 3,000 EUR)"), focus: 'bill-nif' });
    if (needFiscal && !nameOnly && !issuerNif) missing.push({ text: tr('el NIF de la tienda (Ajustes › Comercio)', "the shop's NIF (Settings › Shop)"), focus: '' });
  }
  if (method === 'mixed' && splitSum !== total) missing.push({ text: tr('repartir el pago mixto hasta el total', 'balance mixed payment to total'), focus: '' });
  if (filled.length === 0) missing.push({ text: tr('lo que se vende', 'what is sold'), focus: `line-${lines[0]?.key}-name` });
  filled.forEach((p, i) => {
    if (long(p)) missing.push({ text: tr(`la línea ${i + 1} más corta (nombre e IMEI, 120 letras)`, `line ${i + 1} shorter (name and IMEI, 120 letters)`), focus: `line-${p.l.key}-name` });
    else if (bad(p)) missing.push({ text: tr(`la línea ${i + 1} (nombre, cantidad y precio)`, `line ${i + 1} (name, quantity and price)`), focus: `line-${p.l.key}-${p.l.name.trim() ? 'price' : 'name'}` });
  });
  if (out.length > 0 && total <= 0) missing.push({ text: tr('un total mayor que cero', 'a total above zero'), focus: '' });
  if (!full && total > SIMPLIFIED_LIMIT) missing.push({ text: tr('los datos del cliente: pasa de 3.000 €', "the customer's details: over 3,000 EUR"), focus: '' });

  // the page as it will come out, a moment after each change
  const previewKey = JSON.stringify({
    format,
    out,
    who,
    method,
    splits: method === 'mixed' ? splits : undefined,
    replaces: from?.id,
    showVat,
    vatView,
    note: note.trim(),
    docTitle: docTitle.trim() || undefined,
    shopNameOnly: nameOnly,
    customNumber: !vfLocked && customNumber.trim() ? customNumber.trim() : undefined,
    customAt: !vfLocked && customAtIso ? customAtIso : undefined,
    taxLabel: taxLabel.trim() || undefined,
    taxNote: taxNote.trim() || undefined,
    billTemplate: settings.billTemplate ?? 'executive',
    billFont: settings.billFont ?? 'sans',
    billAccent: settings.billAccent ?? '#111111',
  });
  useEffect(() => {
    const n = ++seq.current;
    setPreviewing(true);
    const t = window.setTimeout(() => {
      const args = JSON.parse(previewKey);
      const body = {
        lines: args.out,
        customer: args.who,
        payment: { method: args.method, splits: args.splits },
        replaces: args.replaces,
        showVat: args.showVat,
        vatView: args.vatView,
        note: args.note,
        docTitle: args.docTitle,
        shopNameOnly: args.shopNameOnly,
        customNumber: args.customNumber,
        customAt: args.customAt,
        taxLabel: args.taxLabel,
        taxNote: args.taxNote,
      };
      const req =
        args.format === 'a4'
          ? call<{ sheets: Sheet[]; number: string }>('invoices.preview', body).then((r) => {
              if (n !== seq.current) return;
              setSheets(r.sheets);
              setNumber(r.number);
            })
          : call<{ lines: PLine[]; number: string }>('sale.preview', { ...body, bill: true }).then((r) => {
              if (n !== seq.current) return;
              setTicket(r.lines);
              setNumber(r.number);
            });
      req.catch(() => {}).finally(() => n === seq.current && setPreviewing(false));
    }, 250);
    return () => window.clearTimeout(t);
  }, [previewKey]);

  // earlier customers, as the name is typed
  useEffect(() => {
    if (!full || !suggest) return;
    const q = customer.name.trim();
    const t = window.setTimeout(() => {
      call<KnownCustomer[]>('invoices.customers', { q })
        .then(setKnown)
        .catch(() => setKnown([]));
    }, 150);
    return () => window.clearTimeout(t);
  }, [full, suggest, customer.name]);

  const focus = (id: string) => {
    if (!id) return;
    const el = form.current?.querySelector<HTMLInputElement>(`[data-id="${id}"]`);
    el?.focus();
    el?.select?.();
    el?.scrollIntoView({ block: 'center', behavior: 'smooth' });
  };

  const charge = async () => {
    if (busy) return;
    if (missing.length) {
      toast.error(`${tr('Falta', 'Missing')}: ${missing.map((m) => m.text).join(', ')}`);
      focus(missing.find((m) => m.focus)?.focus ?? '');
      return;
    }
    setBusy(true);
    try {
      const send = () =>
        call<Finalized>('sale.finalize', {
          lines: out,
          payment: {
            method,
            machine: method === 'card' || (method === 'mixed' && splits.cardCents > 0) ? machine : undefined,
            splits: method === 'mixed' ? splits : undefined,
          },
          customer: full && hasCust ? custClean : undefined,
          saleId: saleId.current,
          expectedCents: total,
          print,
          bill: true,
          format,
          printer: printer ?? undefined,
          replaces: from?.id,
          showVat,
          vatView,
          note: note.trim() || undefined,
          docTitle: docTitle.trim() || undefined,
          shopNameOnly: nameOnly,
          customNumber: !vfLocked && customNumber.trim() ? customNumber.trim() : undefined,
          customAt: !vfLocked && customAtIso ? customAtIso : undefined,
          taxLabel: taxLabel.trim() || undefined,
          taxNote: taxNote.trim() || undefined,
        });
      // changed after an answer that never came back: it is another bill,
      // and the one saved before is named so it can be voided if it is one
      // too many
      const r = await send().catch((e) => {
        const err = toError(e);
        if (err.code !== 'E_SALE_REUSED') throw e;
        saleId.current = newId();
        setIdTaken((n) => n + 1);
        toast.info(
          tr(
            `Antes se guardó ${err.detail || 'otra factura'} desde esta misma pantalla y su aviso no llegó. Mírala en Emitidas: si sobra, anúlala.`,
            `${err.detail || 'Another invoice'} was saved from this same screen earlier and its answer never arrived. Check it under Issued: void it if it is one too many.`,
          ),
          { sticky: true },
        );
        return send();
      });
      const what = from
        ? tr(`Guardada como ${r.ticket.number}. ${from.number} queda anotada en Tiquet como corregida.`, `Saved as ${r.ticket.number}. ${from.number} is noted in Tiquet as corrected.`)
        : r.duplicate
          ? tr(`Esta factura ya estaba guardada: ${r.ticket.number}`, `This invoice had already been saved: ${r.ticket.number}`)
          : `${tr('Factura', 'Invoice')} ${r.ticket.number}`;
      if (r.printError) {
        const e = toError(r.printError);
        const fix = isPrinterSetup(e) || e.code === 'E_NO_A4_PRINTER';
        toast.error(`${what} · ${tr('no se imprimió', 'not printed')}: ${errorText(e)}`, fix && onSetupPrinter ? { action: { label: tr('Configurar', 'Set up'), run: onSetupPrinter } } : undefined);
      } else if (r.printWarning) toast.info(`${what} · ${warningText(r.printWarning)}`);
      else toast.ok(`${what}${print && !from ? ` · ${tr('impresa', 'printed')}` : ''}`);
      if (print && !r.printError && !r.printWarning) void keepA4(printer, format, settings, onSettings, toast.info);
      if (draftKey && !from) {
        try {
          localStorage.removeItem(draftKey);
        } catch {
          // nothing to do
        }
      }
      onDone(r.ticket);
    } catch (e) {
      toast.error(errorText(e));
      setBusy(false);
    }
  };

  const showImei = settings.invoiceImei;
  return (
    <div className="bill">
      <div className="bill-form" ref={form}>
        {from && (
          <div className="bill-fixing">
            <Pencil size={16} />
            <span>
              {tr(
                `Corrigiendo ${from.number}. Al guardar, la corregida sale limpia, sin ninguna marca, y en Tiquet queda anotado que sustituye a ${from.number}.`,
                `Fixing ${from.number}. When saved, the corrected one prints clean, with no mark, and Tiquet notes that it replaces ${from.number}.`,
              )}
            </span>
          </div>
        )}

        <section className="bill-card">
          <h3>{tr('¿Con datos del cliente?', "With the customer's details?")}</h3>
          <div className="bill-types">
            <button type="button" className={!full && !isAlbaran ? 'on' : ''} onClick={() => setKind(false)}>
              <ReceiptText size={20} />
              <span>
                <b>{tr('Sin datos', 'No details')}</b>
                <small>{tr('Factura simplificada. No pide nada al cliente.', 'Simplified invoice. Asks the customer for nothing.')}</small>
              </span>
              {!full && !isAlbaran && <Check size={18} className="bill-tick" />}
            </button>
            <button type="button" className={full && !isAlbaran ? 'on' : ''} onClick={() => setKind(true)}>
              <Building2 size={20} />
              <span>
                <b>{tr('Con datos del cliente', 'With customer details')}</b>
                <small>{tr('Factura completa con NIF, o simplificada con datos opcionales.', 'Full invoice with NIF, or simplified with optional details.')}</small>
              </span>
              {full && !isAlbaran && <Check size={18} className="bill-tick" />}
            </button>
            <button type="button" className={isAlbaran ? 'on' : ''} onClick={pickAlbaran}>
              <FileText size={20} />
              <span>
                <b>{tr('Albarán', 'Albarán')}</b>
                <small>{tr('Solo nombre de la tienda, sin NIF ni datos fiscales.', 'Shop name only, no NIF or tax details.')}</small>
              </span>
              {isAlbaran && <Check size={18} className="bill-tick" />}
            </button>
          </div>
          {isAlbaran && !full && (
            <button type="button" className="link" style={{ marginTop: 8, alignSelf: 'flex-start' }} onClick={() => setFull(true)}>
              {tr('+ Añadir nombre o datos del cliente al albarán (opcional)', '+ Add customer name or details to albarán (optional)')}
            </button>
          )}
          {full && (
            <div className="bill-customer">
              <div className="grid2">
                <Field label={tr('Nombre o razón social (opcional bajo 3.000 €)', 'Name or company (optional under 3,000 EUR)')}>
                  <div className="bill-suggest">
                    <input
                      data-id="bill-name"
                      value={customer.name}
                      onChange={(e) => {
                        setCustomer({ ...customer, name: e.target.value });
                        setSuggest(true);
                      }}
                      onFocus={() => setSuggest(true)}
                      onBlur={() => window.setTimeout(() => setSuggest(false), 150)}
                      maxLength={120}
                      autoComplete="off"
                    />
                    {suggest && known.length > 0 && (
                      <div className="bill-known" role="listbox">
                        {known.map((k) => (
                          <button
                            key={`${k.nif}-${k.name}-${k.phone ?? ''}`}
                            type="button"
                            role="option"
                            aria-selected={false}
                            onMouseDown={(e) => e.preventDefault()}
                            onClick={() => {
                              setCustomer({ name: k.name, nif: k.nif, address: k.address, phone: k.phone ?? '', email: k.email ?? '' });
                              setSuggest(false);
                            }}
                          >
                            <UserRound size={15} />
                            <span>
                              <b>{k.name || k.phone || k.nif}</b>
                              <small>
                                {[k.nif, k.phone].filter(Boolean).join(' · ') || tr('sin NIF', 'no NIF')} · {tr('última', 'last')} {dateTime(k.last)}
                              </small>
                            </span>
                          </button>
                        ))}
                      </div>
                    )}
                  </div>
                </Field>
                <Field
                  label={tr('Documento (cualquier país)', 'ID document (any country)')}
                  error={strictVf && customer.nif.trim() && !customerNif(customer.nif) ? tr('Revisa el NIF: la letra no coincide', 'Check the NIF: the letter does not match') : undefined}
                  hint={nifWarn ? tr('Formato no español (se permite sin VERI*FACTU prod)', 'Non-Spanish format (allowed outside VERI*FACTU prod)') : undefined}
                >
                  <div className="doc-combo">
                    <select value={customer.docType || 'DNI/NIE'} onChange={(e) => setCustomer({ ...customer, docType: e.target.value })}>
                      <option value="DNI/NIE">DNI/NIE</option>
                      <option value="Pasaporte">{tr('Pasaporte', 'Passport')}</option>
                      <option value="CIF/VAT">CIF/VAT</option>
                      <option value="Otro">{tr('Otro', 'Other')}</option>
                    </select>
                    <input data-id="bill-nif" value={customer.nif} onChange={(e) => setCustomer({ ...customer, nif: e.target.value.toUpperCase() })} placeholder="B12345674 / AB-994021" maxLength={32} autoComplete="off" />
                  </div>
                </Field>
              </div>
              <div className="row-gap">
                <button type="button" className="btn sm" onClick={() => { setCustDir(true); loadCustDir(''); }}>
                  <Users size={14} />
                  {tr('Directorio de clientes', 'Saved customers')}
                </button>
                <button type="button" className="btn btn-ghost sm" onClick={saveCurrentCustomer} disabled={!custClean.name}>
                  {tr('Guardar cliente', 'Save customer')}
                </button>
              </div>
              <div className="grid2">
                <Field label={tr('Teléfono (opcional)', 'Phone (optional)')}>
                  <input value={customer.phone ?? ''} onChange={(e) => setCustomer({ ...customer, phone: e.target.value })} maxLength={30} inputMode="tel" />
                </Field>
                <Field label={tr('Email (opcional)', 'Email (optional)')}>
                  <input value={customer.email ?? ''} onChange={(e) => setCustomer({ ...customer, email: e.target.value })} maxLength={120} inputMode="email" />
                </Field>
              </div>
              <Field label={tr('Dirección (opcional)', 'Address (optional)')}>
                <textarea rows={2} value={customer.address} onChange={(e) => setCustomer({ ...customer, address: e.target.value })} />
              </Field>
            </div>
          )}
        </section>

        <section className="bill-card">
          <div className="bill-card-head">
            <h3>{tr('Qué se vende', 'What is sold')}</h3>
            <Segmented
              value={!showVat ? 'none' : net ? 'excl' : 'incl'}
              onChange={(mode) => {
                vatChosen.current = true;
                if (mode === 'none') {
                  toggleVat(false);
                } else {
                  setShowVat(true);
                  if ((mode === 'excl') !== net) switchNet(mode === 'excl');
                }
              }}
              options={[
                { value: 'incl', label: tr(`${taxLabel || 'IVA'} incluido`, `${taxLabel || 'VAT'} incl.`) },
                { value: 'excl', label: tr(`+ ${taxLabel || 'IVA'} aparte`, `+ ${taxLabel || 'VAT'} excl.`) },
                { value: 'none', label: tr(`Sin ${taxLabel || 'IVA'} / REBU`, `No ${taxLabel || 'VAT'} / REBU`) },
              ]}
            />
          </div>
          <datalist id="bill-products">
            {products
              .filter((p) => p.active)
              .slice(0, 400)
              .map((p) => (
                <option key={p.id} value={p.name} />
              ))}
          </datalist>
          <div className={`bill-lines${showImei ? ' imei' : ''}${showVat ? '' : ' novat'}`}>
            <div className="bill-line head">
              <span className="bl-name">{tr('Artículo', 'Item')}</span>
              <span className="bl-qty">{tr('Cant.', 'Qty')}</span>
              <span className="bl-price">{net ? tr('Precio sin IVA', 'Price excl. VAT') : tr('Precio', 'Price')}</span>
              {showVat && <span className="bl-vat">IVA</span>}
              <span className="bl-amount">{tr('Importe', 'Amount')}</span>
              <span className="bl-del" />
            </div>
            {lines.map((l, i) => {
              const p = parsed[i];
              const amount = p && !bad(p) ? p.qty * unitOf(l, p.cents ?? 0, net) : null;
              // the one line of an empty bill has nothing to remove
              const only = lines.length === 1 && !l.name.trim() && !l.price.trim() && !l.imei.trim();
              return (
                <div className="bill-line" key={l.key}>
                  <input
                    className="bl-name"
                    data-id={`line-${l.key}-name`}
                    list="bill-products"
                    value={l.name}
                    onChange={(e) => named(l.key, e.target.value)}
                    onKeyDown={(e) => onKey(e, l, 'name')}
                    placeholder={tr('Escribe o elige un artículo', 'Type or pick an item')}
                    maxLength={100}
                    aria-label={tr('Artículo', 'Item')}
                  />
                  {showImei && (
                    <input
                      className="bl-imei"
                      value={l.imei}
                      onChange={(e) => set(l.key, { imei: e.target.value.replace(/\s+/g, '') })}
                      onKeyDown={(e) => onKey(e, l, 'imei')}
                      placeholder={tr('IMEI o nº de serie (opcional)', 'IMEI or serial (optional)')}
                      maxLength={40}
                      aria-label="IMEI"
                    />
                  )}
                  <input className="num bl-qty" value={l.qty} onChange={(e) => set(l.key, { qty: e.target.value.replace(/\D/g, '') })} onKeyDown={(e) => onKey(e, l, 'qty')} inputMode="numeric" aria-label={tr('Cantidad', 'Quantity')} />
                  <div className="money-input bl-price">
                    <input data-id={`line-${l.key}-price`} className="num" value={l.price} onChange={(e) => set(l.key, { price: e.target.value })} onKeyDown={(e) => onKey(e, l, 'price')} inputMode="decimal" placeholder="0,00" aria-label={tr('Precio', 'Price')} />
                    <span>€</span>
                  </div>
                  {showVat && (
                    <select className="bl-vat" value={l.vatBp} onChange={(e) => set(l.key, { vatBp: Number(e.target.value), exact: undefined })} aria-label={taxLabel || 'IVA'}>
                      {[...new Set([...vatRates, l.vatBp])].map((v) => (
                        <option key={v} value={v}>
                          {rate(v)}
                        </option>
                      ))}
                    </select>
                  )}
                  <b className="num bl-amount">{amount === null ? (l.discount ? '−' : '') : fmt(amount)}</b>
                  {only ? (
                    <span className="bl-del" />
                  ) : (
                    <button type="button" className="icon-btn bl-del" onClick={() => remove(l.key)} aria-label={tr('Quitar la línea', 'Remove the line')} title={tr('Quitar la línea', 'Remove the line')}>
                      <Trash2 size={16} />
                    </button>
                  )}
                </div>
              );
            })}
          </div>
          <div className="bill-more">
            <button type="button" className="btn bill-add" data-id="bill-add" onClick={() => add()}>
              <Plus size={16} />
              {tr('Añadir artículo', 'Add item')}
            </button>
            <button
              type="button"
              className="btn btn-ghost"
              onClick={() => add({ name: tr('Descuento', 'Discount'), discount: true, vatBp: lines[lines.length - 1]?.vatBp ?? vat }, 'price')}
              title={tr('Una línea que resta: escribe cuánto', 'A line that takes off: type how much')}
            >
              <Tag size={15} />
              {tr('Descuento', 'Discount')}
            </button>
            {showVat && (
              <span className="bill-custom-rate">
                <input
                  value={customRate}
                  onChange={(e) => setCustomRate(e.target.value)}
                  inputMode="decimal"
                  placeholder={tr('% libre (ej. 3,78)', 'Custom % (3.78)')}
                  aria-label={tr('Tipo de impuesto personalizado', 'Custom tax rate')}
                />
                <button
                  type="button"
                  className="btn sm"
                  onClick={() => {
                    const n = Number(customRate.replace(',', '.').replace('%', '').trim());
                    if (!Number.isFinite(n) || n < 0 || n > 100) return;
                    const bp = Math.round(n * 100);
                    const last = lines[lines.length - 1];
                    if (last) set(last.key, { vatBp: bp, exact: undefined });
                    setCustomRate('');
                  }}
                >
                  {tr('Aplicar %', 'Apply %')}
                </button>
              </span>
            )}
          </div>
          {showVat && (
            <p className="bill-hint">
              {net
                ? tr(`Los precios se escriben sin IVA: se añade el de cada línea (${rate(vat)} si no se cambia).`, `Prices are typed without VAT: each line's rate is added (${rate(vat)} unless changed).`)
                : tr(`Los precios ya llevan el IVA: ${rate(vat)} si no se cambia en la línea.`, `Prices already include VAT: ${rate(vat)} unless the line says otherwise.`)}
            </p>
          )}
          {full && !showVat && <p className="bill-hint">{tr('Para una empresa o un autónomo, marca «Mostrar el IVA»: lo necesita para deducirlo.', 'For a business or a self-employed customer, tick "Show VAT": they need it to deduct it.')}</p>}
          <Field label={tr('Nota en la factura (opcional)', 'Note on the invoice (optional)')}>
            <textarea rows={2} value={note} onChange={(e) => setNote(e.target.value)} maxLength={400} placeholder={tr('Garantía, estado del teléfono, nombre del cliente…', "Warranty, the phone's condition, the customer's name…")} />
          </Field>
          <div className="bill-freedom">
            <label className="bill-check" style={{ marginBottom: 8 }}>
              <input type="checkbox" checked={nameOnly} onChange={(e) => setNameOnly(e.target.checked)} />
              {tr('Solo nombre del comercio (sin NIF, dirección, teléfono ni logo)', 'Shop name only (no NIF, address, phone or logo)')}
            </label>
            <div className="grid2">
              <Field label={tr('Título del documento (opcional)', 'Document title (optional)')}>
                <input list="doc-titles" value={docTitle} onChange={(e) => setDocTitle(e.target.value)} maxLength={48} placeholder={tr('Automático (Factura / Simplificada)', 'Automatic (Invoice / Simplified)')} />
                <datalist id="doc-titles">
                  <option value="Factura" />
                  <option value="Factura Simplificada" />
                  <option value="Presupuesto" />
                  <option value="Albarán" />
                  <option value="Nota de venta" />
                </datalist>
              </Field>
              <Field label={tr('Etiqueta impuesto', 'Tax label')}>
                <input value={taxLabel} onChange={(e) => setTaxLabel(e.target.value)} maxLength={16} placeholder="IVA / IGIC / REBU" />
              </Field>
            </div>
            <Field label={tr('Nota fiscal / exención (opcional)', 'Tax note / exemption (optional)')}>
              <input value={taxNote} onChange={(e) => setTaxNote(e.target.value)} maxLength={120} placeholder={tr('Ej. REBU incluido, Exento de IVA…', 'e.g. Margin scheme, VAT exempt…')} />
            </Field>
            {vfLocked ? (
              <p className="bill-lock-note">
                <Lock size={13} />
                {tr('VERI*FACTU activo: el número y la fecha se asignan automáticamente.', 'VERI*FACTU active: number and date are assigned automatically.')}
              </p>
            ) : (
              <div className="grid2">
                <Field label={tr('Nº personalizado (opcional)', 'Custom number (optional)')}>
                  <input value={customNumber} onChange={(e) => setCustomNumber(e.target.value)} maxLength={40} placeholder={tr('Automático', 'Automatic')} />
                </Field>
                <Field label={tr('Fecha y hora (opcional)', 'Date & time (optional)')}>
                  <input type="datetime-local" value={customAt} onChange={(e) => setCustomAt(e.target.value)} />
                </Field>
              </div>
            )}
          </div>
        </section>

        <section className="bill-card">
          <h3>{tr('Cómo se paga', 'How it is paid')}</h3>
          <Segmented
            value={method}
            onChange={(m) => {
              setMethod(m);
              if (m === 'mixed' && splitSum === 0) {
                splitCashAuto.current = true;
                setSplitText({ cash: fmt(total), card: '', bizum: '', transfer: '' });
              }
            }}
            options={(['cash', 'card', 'bizum', 'transfer', 'mixed'] as Method[])
              .filter((m) => m !== 'transfer' || settings.payTransfer !== false)
              .map((m) => ({ value: m, label: METHOD[m]() }))}
          />
          {method === 'mixed' && (
            <div className="split-box" style={{ marginTop: 10 }}>
              <div className="split-grid">
                {([
                  ['cash', tr('Efectivo', 'Cash')],
                  ['card', tr('Tarjeta', 'Card')],
                  ['bizum', 'Bizum'],
                  ['transfer', tr('Transferencia', 'Transfer')],
                ] as const).map(([key, label]) => {
                  const rem = total - splitSum;
                  const curVal = splits[`${key}Cents`];
                  const nextVal = curVal + rem;
                  return (
                    <div key={key} className="field">
                      <div className="split-field-head">
                        <span className="field-label">{label}</span>
                        {rem !== 0 && nextVal >= 0 && (
                          <button
                            type="button"
                            className="split-resto"
                            onClick={() => {
                              if (key === 'cash') splitCashAuto.current = false;
                              setSplitText((cur) => ({ ...cur, [key]: nextVal > 0 ? fmt(nextVal) : '' }));
                            }}
                          >
                            {tr('Resto', 'Rest')}
                          </button>
                        )}
                      </div>
                      <div className="money-input">
                        <input
                          value={splitText[key]}
                          onChange={(e) => {
                            const val = e.target.value;
                            if (key === 'cash') {
                              splitCashAuto.current = false;
                              setSplitText((cur) => ({ ...cur, cash: val }));
                            } else {
                              setSplitText((cur) => {
                                const next = { ...cur, [key]: val };
                                if (splitCashAuto.current) {
                                  const others =
                                    Math.max(0, parseMoney(next.card || '0', 999_999_999) ?? 0) +
                                    Math.max(0, parseMoney(next.bizum || '0', 999_999_999) ?? 0) +
                                    Math.max(0, parseMoney(next.transfer || '0', 999_999_999) ?? 0);
                                  next.cash = others >= total ? '' : fmt(total - others);
                                }
                                return next;
                              });
                            }
                          }}
                          placeholder="0,00"
                          inputMode="decimal"
                        />
                        <span>€</span>
                      </div>
                    </div>
                  );
                })}
              </div>
              <p className={`bill-hint${splitSum !== total ? ' field-error' : ''}`}>
                {splitSum === total ? tr('Pago mixto cuadrado.', 'Split payment balanced.') : `${tr('Diferencia', 'Difference')}: ${eur(total - splitSum)}`}
              </p>
            </div>
          )}
          {(method === 'card' || (method === 'mixed' && splits.cardCents > 0)) && cards.length > 1 && (
            <div className="picks">
              {cards.map((m) => (
                <button key={m.id} type="button" className={`pick${machine === m.id ? ' on' : ''}`} onClick={() => setMachine(m.id)}>
                  {m.name}
                </button>
              ))}
            </div>
          )}
        </section>
        {custDir && (
          <Modal
            title={tr('Directorio de clientes', 'Saved customers')}
            onClose={() => setCustDir(false)}
            actions={
              <button className="btn btn-ghost" onClick={() => setCustDir(false)}>
                {tr('Cerrar', 'Close')}
              </button>
            }
          >
            <div className="search-sm">
              <Search size={16} />
              <input
                value={custQ}
                onChange={(e) => {
                  setCustQ(e.target.value);
                  loadCustDir(e.target.value);
                }}
                placeholder={tr('Buscar por nombre, documento o teléfono', 'Search name, ID or phone')}
              />
            </div>
            <div className="cust-dir-list">
              {custList.map((c) => (
                <div key={c.id} className="cust-dir-row">
                  <div>
                    <b>{c.name}</b>
                    <small>{[c.docType, c.nif, c.phone].filter(Boolean).join(' · ') || tr('Sin documento', 'No ID')}</small>
                  </div>
                  <div className="row-gap">
                    <button
                      type="button"
                      className="btn btn-primary sm"
                      onClick={() => {
                        setCustomer({ name: c.name, docType: c.docType || 'DNI/NIE', nif: c.nif, address: c.address, phone: c.phone, email: c.email });
                        setCustDir(false);
                      }}
                    >
                      {tr('Usar', 'Use')}
                    </button>
                    <button
                      type="button"
                      className="icon-btn sm"
                      onClick={() => {
                        call('customers.delete', { id: c.id })
                          .then(() => loadCustDir())
                          .catch((e) => toast.error(errorText(e)));
                      }}
                      aria-label={tr('Eliminar', 'Delete')}
                    >
                      <Trash2 size={14} />
                    </button>
                  </div>
                </div>
              ))}
              {custList.length === 0 && <p className="muted small">{tr('No hay clientes guardados todavía.', 'No saved customers yet.')}</p>}
            </div>
          </Modal>
        )}
      </div>

      <aside className="bill-preview">
        <div className="bill-preview-head">
          <span>
            {tr('Así sale', 'This is how it comes out')}
            {number && <small className="mono"> · {number}</small>}
          </span>
          <div className="row-gap">
            {format === 'a4' && admin && (
              <button
                type="button"
                className={`btn sm${designOpen ? ' btn-primary' : ''}`}
                onClick={() => setDesignOpen((v) => !v)}
                title={tr('Cambiar plantilla, tipografía o color A4', 'Change A4 template, font or accent color')}
              >
                <Palette size={14} />
                {tr('Diseño', 'Design')}
              </button>
            )}
            <Segmented
              value={format}
              onChange={setFormatPick}
              options={[
                { value: 'a4', label: tr('Hoja A4', 'A4 page') },
                { value: 'ticket', label: tr('Ticket', 'Receipt') },
              ]}
            />
          </div>
        </div>
        {format === 'a4' && admin && designOpen && (
          <div className="bill-style-bar">
            <div className="bill-style-row">
              {[
                { value: 'executive', label: tr('Editorial Suizo', 'Swiss Editorial') },
                { value: 'minimal', label: tr('Atelier Clásico', 'Classic Atelier') },
                { value: 'classic', label: tr('Contemporáneo', 'Contemporary') },
                { value: 'nordic', label: tr('Nórdico Puro', 'Pure Nordic') },
                { value: 'monolith', label: tr('Corporativo', 'Corporate') },
                ...(licenseState?.customTemplates ?? []).map((ct) => ({ value: ct.id, label: ct.name })),
              ]
                .filter((o) => !licenseState?.billTemplates?.length || licenseState.billTemplates.includes(o.value))
                .map((o) => (
                  <button
                    key={o.value}
                    type="button"
                    disabled={savingStyle}
                    className={`pick${(settings.billTemplate ?? 'executive') === o.value ? ' on' : ''}`}
                    onClick={() => saveStyle({ billTemplate: o.value })}
                  >
                    {o.label}
                  </button>
                ))}
            </div>
            <div className="bill-style-row">
              {([
                ['sans', tr('Moderna', 'Sans')],
                ['editorial', 'Editorial'],
                ['serif', tr('Serif', 'Serif')],
                ['mono', tr('Mono', 'Mono')],
              ] as const).map(([f, lbl]) => (
                <button
                  key={f}
                  type="button"
                  disabled={savingStyle}
                  className={`pick${(settings.billFont ?? 'sans') === f ? ' on' : ''}`}
                  onClick={() => saveStyle({ billFont: f })}
                >
                  {lbl}
                </button>
              ))}
              <div className="accent-swatches">
                {([
                  ['#111111', tr('Blanco y negro', 'Black & white')],
                  ['#334155', tr('Grafito', 'Graphite')],
                  ['#1e3a8a', tr('Azul noche', 'Midnight navy')],
                  ['#065f46', tr('Esmeralda', 'Emerald')],
                  ['#7f1d1d', tr('Burdeos', 'Burgundy')],
                  ['#9a3412', tr('Terracota', 'Terracotta')],
                ] as const).map(([hex, lbl]) => (
                  <button
                    key={hex}
                    type="button"
                    disabled={savingStyle}
                    className={`accent-swatch${(settings.billAccent ?? '#111111').toLowerCase() === hex ? ' on' : ''}`}
                    style={{ background: hex }}
                    title={lbl}
                    aria-label={lbl}
                    onClick={() => saveStyle({ billAccent: hex })}
                  />
                ))}
                <input
                  type="color"
                  className="accent-picker"
                  disabled={savingStyle}
                  value={/^#[0-9a-f]{6}$/i.test(settings.billAccent ?? '') ? settings.billAccent : '#111111'}
                  onChange={(e) => saveStyle({ billAccent: e.target.value })}
                  title={tr('Color personalizado', 'Custom color')}
                  aria-label={tr('Color personalizado', 'Custom color')}
                />
              </div>
            </div>
          </div>
        )}
        <div className="bill-paper">{format === 'a4' ? <SheetView sheets={sheets} busy={previewing} /> : <Paper lines={ticket} logo={logo} cols={settings.columns} modern={settings.ticketStyle !== 'classic'} nameFont={settings.ticketFont} />}</div>
      </aside>

      <footer className="bill-foot">
        <div className="bill-total">
          <span>{tr('Total', 'Total')}</span>
          <b>{eur(total)}</b>
          {showVat && <small>{tr('IVA incluido', 'VAT included')}</small>}
        </div>
        <div className="bill-print">
          <label className="bill-check">
            <input type="checkbox" checked={print} onChange={(e) => setPrint(e.target.checked)} />
            <Printer size={15} />
            {format === 'a4' ? tr('Imprimir en A4 en', 'Print on A4 on') : tr('Imprimir ticket en', 'Print receipt on')}
          </label>
          <PrinterPick format={format} value={printer} onChange={setPrinter} again={settings} />
        </div>
        <div className="bill-go">
          {missing.length > 0 && (
            <span className="bill-missing">
              <TriangleAlert size={15} />
              {tr('Falta', 'Missing')}: {missing.map((m) => m.text).join(', ')}
            </span>
          )}
          {onCancel && (
            <button className="btn btn-ghost" onClick={onCancel} disabled={busy}>
              {tr('Cancelar', 'Cancel')}
            </button>
          )}
          <button className="btn btn-primary btn-lg" onClick={charge} disabled={busy}>
            <FileText size={18} />
            {busy ? tr('Guardando…', 'Saving…') : from ? tr('Guardar cambios', 'Save changes') : tr('Cobrar y emitir', 'Charge and issue')}
          </button>
        </div>
      </footer>
    </div>
  );
}

// ------------------------------------------------------------- issued bills

interface ListProps {
  user: User;
  settings: Settings;
  logo: Logo | null;
  partnerBundle: PartnerBundle;
  selId: number | null;
  setSelId: (id: number | null) => void;
  reload: number;
  onCount: (n: number) => void;
  onFix: (t: TicketRecord) => void;
  onNew: () => void;
  // goes up with each bill made here
  made: number;
  onSetupPrinter?: () => void;
  onSettings?: (s: Settings) => void;
}

function BillList({ user, settings, logo, partnerBundle, selId, setSelId, reload, onCount, onFix, onNew, onSetupPrinter, made, onSettings }: ListProps) {
  const toast = useToast();
  const [q, setQ] = useState('');
  // a bill just made always shows: a search typed before is cleared
  useEffect(() => {
    if (made) setQ('');
  }, [made]);
  const [list, setList] = useState<BillRow[] | null>(null);
  const [rec, setRec] = useState<TicketRecord | null>(null);
  const [paper, setPaper] = useState<{ lines: PLine[]; logo: Logo | null } | null>(null);
  const [sheets, setSheets] = useState<Sheet[]>([]);
  const [formatPick, setFormatPick] = useState<Format | null>(null);
  const format = formatPick ?? startFormat(settings);
  const [printer, setPrinter] = useState<OneOff | null>(null);
  useEffect(() => setPrinter(null), [format]);
  const [busy, setBusy] = useState('');
  const [sharing, setSharing] = useState(false);
  const [voiding, setVoiding] = useState(false);
  const [refunding, setRefunding] = useState(false);

  const load = useCallback(() => {
    call<BillRow[]>('invoices.list', { q: q.trim() })
      .then((l) => {
        setList(l);
        if (!q.trim()) onCount(l.length);
      })
      .catch((e) => toast.error(errorText(e)));
  }, [q, toast, onCount]);

  useEffect(() => {
    const t = window.setTimeout(load, 150);
    return () => window.clearTimeout(t);
  }, [load, reload]);

  // the newest is shown unless one is chosen; a bill just made is chosen
  // before the list that has it arrives, so only a fresh list decides
  const chosen = useRef(selId);
  chosen.current = selId;
  useEffect(() => {
    if (!list) return;
    const id = chosen.current;
    if (id === null || !list.some((r) => r.id === id)) setSelId(list[0]?.id ?? null);
  }, [list, setSelId]);

  // answers for a bill already left behind are dropped, and while the next
  // one loads nothing of the last stays on screen to be printed or voided
  const opened = useRef(selId);
  opened.current = selId;
  const recId = useRef<number | null>(null);
  recId.current = rec?.id ?? null;
  const open = useCallback(() => {
    if (selId === null) {
      setRec(null);
      return;
    }
    const id = selId;
    if (recId.current !== id) {
      setRec(null);
      setSheets([]);
      setPaper(null);
    }
    call<{ ticket: TicketRecord; lines: PLine[]; logo: Logo | null }>('tickets.get', { id })
      .then((r) => {
        if (opened.current !== id) return;
        setRec(r.ticket);
        setPaper({ lines: r.lines, logo: r.logo });
      })
      .catch((e) => opened.current === id && toast.error(errorText(e)));
    call<{ sheets: Sheet[] }>('invoices.sheets', { id })
      .then((r) => opened.current === id && setSheets(r.sheets))
      .catch(() => opened.current === id && setSheets([]));
  }, [selId, toast]);

  useEffect(() => {
    open();
  }, [open, reload]);

  const print = async () => {
    if (!rec || busy) return;
    setBusy('print');
    try {
      const r = await call<{ warning: string | null }>('tickets.print', { id: rec.id, format, printer: printer ?? undefined });
      if (r.warning) toast.info(warningText(r.warning));
      else {
        toast.ok(tr('Impresa', 'Printed'));
        void keepA4(printer, format, settings, onSettings, toast.info);
      }
      open();
    } catch (e) {
      const err = toError(e);
      if ((isPrinterSetup(err) || err.code === 'E_NO_A4_PRINTER') && onSetupPrinter) toast.error(errorText(err), { action: { label: tr('Configurar', 'Set up'), run: onSetupPrinter } });
      else if (isTransient(err)) toast.error(errorText(err), { action: { label: tr('Reintentar', 'Retry'), run: print } });
      else toast.error(errorText(err));
    } finally {
      setBusy('');
    }
  };

  const pdf = async () => {
    if (!rec || busy) return;
    setBusy('pdf');
    try {
      const r = await call<{ path: string }>('tickets.pdf', { id: rec.id, reveal: true });
      toast.ok(`${tr('Guardada en', 'Saved in')} ${r.path}`);
    } catch (e) {
      toast.error(errorText(e));
    } finally {
      setBusy('');
    }
  };

  const fixable = rec ? canFix(rec, user, settings) : false;
  const voidable = rec ? mayVoid(rec, user, settings) : false;
  return (
    <div className="split bills-split">
      <section className="list-pane">
        <div className="pane-head">
          <button className="btn btn-primary block" onClick={onNew}>
            <Plus size={16} />
            {tr('Nueva factura', 'New invoice')}
          </button>
          <div className="search-sm">
            <Search size={16} />
            <input value={q} onChange={(e) => setQ(e.target.value)} placeholder={tr('Nº, cliente, NIF o importe', 'Number, customer, NIF or amount')} />
          </div>
        </div>
        <div className="list">
          {list?.map((r) => (
            <button key={r.id} className={`ticket-row${selId === r.id ? ' on' : ''}${r.voided ? ' voided' : ''}`} onClick={() => setSelId(r.id)}>
              <div className="ticket-row-main">
                <b className="mono">{r.number}</b>
                <span>
                  {r.customerName ? (
                    <>
                      {r.customerName} · <span className="mono">{r.customerNif}</span>
                    </>
                  ) : (
                    tr('Factura simplificada', 'Simplified invoice')
                  )}
                </span>
                <span>
                  {dateTime(r.issuedAt)}
                  {r.replaces && <> · {tr(`corrige ${r.replaces}`, `fixes ${r.replaces}`)}</>}
                </span>
              </div>
              <div className="ticket-row-side">
                {r.voided && <span className="badge red">{r.voidReason?.startsWith('Corregida') ? tr('Corregida', 'Corrected') : tr('Anulada', 'Voided')}</span>}
                {r.kind === 'refund' && <span className="badge amber">{tr('Rectificativa', 'Credit note')}</span>}
                <b>{eur(r.totalCents)}</b>
              </div>
            </button>
          ))}
          {list && list.length === 0 && (
            <Empty
              icon={<FileText size={28} />}
              title={q ? tr('Ninguna factura con eso', 'No invoice matches') : tr('Aún no hay facturas', 'No invoices yet')}
              text={tr('Las que se hagan aquí, y las de Venta con datos del cliente, salen en esta lista.', 'The ones made here, and those from Sale with customer details, show up in this list.')}
            />
          )}
        </div>
        <div className="partner-foot">
          <PartnerBanner bundle={partnerBundle} variant="footer" screen="invoices" admin={user.role === 'admin'} />
        </div>
      </section>

      <section className="detail-pane">
        {rec ? (
          <div className="bill-detail">
            <div className="bill-detail-head">
              <div>
                <h2 className="mono">{rec.number}</h2>
                <p className="muted">
                  {dateTime(rec.issuedAt)} · {rec.userName} · {METHOD[rec.payment.method]()} · <b>{eur(rec.totalCents)}</b>
                </p>
                {rec.customer ? (
                  <p className="ref-note">
                    {rec.customer.name && <b>{rec.customer.name}</b>}
                    {rec.customer.name && rec.customer.nif && ' · '}
                    {rec.customer.nif && <span className="mono">{rec.customer.nif}</span>}
                    {(rec.customer.phone || rec.customer.email) && (
                      <>
                        {(rec.customer.name || rec.customer.nif) && ' · '}
                        {[rec.customer.phone, rec.customer.email].filter(Boolean).join(' · ')}
                      </>
                    )}
                  </p>
                ) : (
                  <p className="ref-note">{tr('Factura simplificada, sin datos del cliente', 'Simplified invoice, no customer details')}</p>
                )}
                {rec.replaces && <p className="print-note">{tr(`Corrige a ${rec.replaces}, que queda anulada en Tiquet.`, `Fixes ${rec.replaces}, which stays voided in Tiquet.`)}</p>}
                {rec.voidedAt && (
                  <p className="void-note">
                    {rec.replacedBy ? tr(`Corregida: la buena es ${rec.replacedBy}.`, `Corrected: the right one is ${rec.replacedBy}.`) : `${tr('Anulada', 'Voided')}: ${rec.voidReason ?? ''}`} ({rec.voidedBy}, {dateTime(rec.voidedAt)})
                  </p>
                )}
              </div>
            </div>
            <div className="bill-actions">
              <div className="bill-actions-print">
                <Segmented
                  value={format}
                  onChange={setFormatPick}
                  options={[
                    { value: 'a4', label: 'A4' },
                    { value: 'ticket', label: tr('Ticket', 'Receipt') },
                  ]}
                />
                <PrinterPick format={format} value={printer} onChange={setPrinter} again={settings} />
                <button className="btn btn-primary" onClick={print} disabled={!!busy || !!rec.voidedAt}>
                  <Printer size={16} />
                  {busy === 'print' ? tr('Imprimiendo…', 'Printing…') : tr('Imprimir', 'Print')}
                </button>
              </div>
              <div className="bill-actions-more">
                <button className="btn" onClick={pdf} disabled={!!busy}>
                  <FileDown size={16} />
                  PDF
                </button>
                <button className="btn" onClick={() => setSharing(true)} disabled={!!busy}>
                  <Share2 size={16} />
                  {tr('Enviar', 'Send')}
                </button>
                {!rec.voidedAt && rec.kind === 'sale' && (user.role === 'admin' || settings.staffRefund) && (
                  <button className="btn" onClick={() => setRefunding(true)} disabled={!!busy}>
                    <Undo2 size={16} />
                    {tr('Devolver', 'Return')}
                  </button>
                )}
                {fixable && (
                  <button className="btn" onClick={() => onFix(rec)} disabled={!!busy}>
                    <Pencil size={16} />
                    {tr('Editar', 'Edit')}
                  </button>
                )}
                {voidable && (
                  <button className="btn btn-danger-ghost" onClick={() => setVoiding(true)} disabled={!!busy}>
                    <Ban size={16} />
                    {tr('Anular', 'Void')}
                  </button>
                )}
              </div>
            </div>
            <p className="bill-reprint">{tr('Así la recibió el cliente. Si se vuelve a imprimir, sale con «COPIA», como pide la ley.', 'As the customer got it. Printed again, it says "COPIA", as the law asks.')}</p>
            <div className="bill-paper">
              {format === 'ticket' ? paper && <Paper lines={paper.lines} logo={paper.logo} cols={settings.columns} modern={settings.ticketStyle !== 'classic'} nameFont={settings.ticketFont} /> : <SheetView sheets={sheets} />}
            </div>
          </div>
        ) : (
          <Empty icon={<FileText size={28} />} title={tr('Elige una factura', 'Pick an invoice')} />
        )}
      </section>

      {sharing && rec && <ShareDialog ticketId={rec.id} number={rec.number} onClose={() => setSharing(false)} />}
      {refunding && rec && (
        <RefundModal
          ticket={rec}
          settings={settings}
          logo={paper?.logo ?? logo}
          onClose={() => setRefunding(false)}
          onDone={() => {
            setRefunding(false);
            load();
            open();
          }}
          onSetupPrinter={onSetupPrinter}
        />
      )}
      {voiding && rec && (
        <VoidBill
          rec={rec}
          onClose={() => setVoiding(false)}
          onDone={() => {
            setVoiding(false);
            load();
            open();
          }}
        />
      )}
    </div>
  );
}

function VoidBill({ rec, onClose, onDone }: { rec: TicketRecord; onClose: () => void; onDone: () => void }) {
  const toast = useToast();
  const [reason, setReason] = useState('');
  const [busy, setBusy] = useState(false);
  const go = async () => {
    setBusy(true);
    try {
      await call('tickets.void', { id: rec.id, reason: reason.trim() || tr('Anulada', 'Voided') });
      toast.ok(`${rec.number} ${tr('anulada', 'voided')}`);
      onDone();
    } catch (e) {
      toast.error(errorText(e));
      setBusy(false);
    }
  };
  return (
    <Modal
      title={`${tr('Anular', 'Void')} ${rec.number}`}
      onClose={onClose}
      actions={
        <>
          <button className="btn btn-ghost" onClick={onClose}>
            {tr('Cancelar', 'Cancel')}
          </button>
          <button className="btn btn-danger" onClick={go} disabled={busy}>
            <Ban size={16} />
            {tr('Anular', 'Void')}
          </button>
        </>
      }
    >
      <p>{tr('Sale de las listas y los totales. En Tiquet queda anotada, con quién y cuándo. Para cambiar algo de la factura usa mejor Editar.', 'It leaves every list and total. Tiquet keeps a note of it, with who and when. To change something on the invoice, use Edit instead.')}</p>
      <Field label={tr('Por qué (opcional)', 'Why (optional)')}>
        <input value={reason} onChange={(e) => setReason(e.target.value)} maxLength={200} autoFocus />
      </Field>
    </Modal>
  );
}
