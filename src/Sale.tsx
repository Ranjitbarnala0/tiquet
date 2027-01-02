import { memo, useCallback, useEffect, useMemo, useRef, useState, type KeyboardEvent as ReactKey, type MouseEvent as ReactMouse } from 'react';
import {
  ArrowLeftRight,
  Banknote,
  Check,
  CornerDownLeft,
  CreditCard,
  Eye,
  FileText,
  History,
  Minus,
  Package,
  Pencil,
  Plus,
  Printer,
  RotateCcw,
  Save,
  ScanBarcode,
  Search,
  Send,
  ShoppingCart,
  SlidersHorizontal,
  Smartphone,
  SmartphoneCharging,
  Star,
  Tag,
  Trash2,
  Undo2,
  UserRound,
  Wallet,
  Wrench,
  X,
} from 'lucide-react';
import { ApiError, call, toError } from './api';
import { Board } from './Board';
import { dateTime, eur, fmt, isoDate, norm, parseMoney, rate } from './format';
import { errorText, isPrinterSetup, isTransient, printerStateText, tr, warningText } from './i18n';
import { ClockModal } from './Clock';
import { ItemDialog, type ItemDraft } from './ItemDialog';
import { cardMachines, machineName, payOptions, payValue, type PayOption } from './machines';
import { customerNif } from './nif';
import { Paper } from './Paper';
import { PartnerBanner } from './PartnerBanner';
import { BIG, ExpenseModal, RechargeModal, useEntrySave } from './Quick';
import { ShareDialog } from './Share';
import { useToast } from './toast';
import type { CartLine, CashDrawer, CashSession, Customer, DayList, DaySummary, DeskSummary, Finalized, KnownCustomer, Logo, Machine, Method, PartnerBundle, PaymentSplits, Preview, Product, Settings, TicketRecord } from './types';

type Shown = Preview & { forLines: string };
import { printerLabel, usePrinterStatus } from './usePrinter';
import { Field, Modal, Segmented, useTrap } from './ui';

type Option =
  | { kind: 'product'; product: Product; qty: number }
  | { kind: 'custom'; name: string; cents: number; qty: number }
  | { kind: 'expense'; concept: string; cents: number }
  | { kind: 'recharge'; cents: number };

let seq = 0;
const uid = () => `l${Date.now().toString(36)}${(seq++).toString(36)}`;

// Lines stack by time: the one touched last goes to the end of the ticket, and
// the screen shows the ticket from its end, so the newest is always on top.
const toEnd = (lines: CartLine[], line: CartLine) => [...lines.filter((l) => l.key !== line.key), line];
const newSaleId = () => crypto.randomUUID?.() ?? `${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 12)}`;

// what `sale.status` says of a sale id
type Saved = { ticket: { number: string; totalCents?: number; voided?: boolean } | null };

// said when the core turns out to have kept a sale this screen never heard of
const savedBefore = (number: string) =>
  tr(
    `Antes se guardó ${number || 'otra venta'} desde este mismo ticket y su aviso no llegó. Mírala en Hoy: si sobra, bórrala.`,
    `${number || 'Another sale'} was saved from this same ticket earlier and its answer never arrived. Check it in Today: delete it if it is one too many.`,
  );

// the sale this cart corrects: charging it replaces that ticket
type Fixing = { id: number; number: string };

// what survives a crash: the lines, the sale they correct, the moment they last
// changed, and the id the core uses to tell a retry of this same cart from a
// new sale
function storedCart(key: string): { saleId: string; lines: CartLine[]; fixing?: Fixing | null; touched?: number; left?: string[]; lost?: string[] } {
  try {
    const v = JSON.parse(localStorage.getItem(key) ?? 'null');
    if (Array.isArray(v)) return { saleId: newSaleId(), lines: v };
    if (v && Array.isArray(v.lines) && typeof v.saleId === 'string') return v;
  } catch {
    // unreadable: start empty
  }
  return { saleId: newSaleId(), lines: [] };
}

// buttons that must not steal focus from the search box (barcode scanners
// type into whatever has focus)
const keep = (e: ReactMouse) => e.preventDefault();

function parseQuery(q: string) {
  const m = q.match(/^(\d{1,3})\s*[*x×]\s*(.*)$/i);
  return m ? { qty: Math.min(999, Math.max(1, Number(m[1]))), text: m[2] } : { qty: 1, text: q };
}

function parseCustom(text: string): { name: string; cents: number } | null {
  const t = text.trim();
  if (!t || /^\d{6,}$/.test(t)) return null;
  if (/^-?[\d.,]+\s*€?$/.test(t)) {
    const c = parseMoney(t);
    return c === null || c === 0 ? null : { name: c < 0 ? 'Descuento' : 'Varios', cents: c };
  }
  const m = t.match(/^(.*\S)\s+(-?[\d.,]+)\s*€?$/);
  if (!m) return null;
  const c = parseMoney(m[2]);
  return c === null ? null : { name: m[1].slice(0, 120), cents: c };
}

// "-pantalla 45" is something bought and "recarga 10" a recharge: both are
// saved at once from the same box, without leaving the sale
function parseEntry(text: string): Option | null {
  const t = text.trim();
  const bought = t.match(/^-\s*(\S.*?)\s+([\d.,]+)\s*€?$/);
  if (bought) {
    const cents = parseMoney(bought[2]);
    return cents && cents > 0 ? { kind: 'expense', concept: bought[1].slice(0, 120), cents } : null;
  }
  const topUp = t.match(/^rec(?:arga)?\.?\s+([\d.,]+)\s*€?$/i);
  if (topUp) {
    const cents = parseMoney(topUp[1]);
    return cents && cents > 0 ? { kind: 'recharge', cents } : null;
  }
  return null;
}

type Indexed = { p: Product; name: string; words: string[] };

function index(products: Product[]): Indexed[] {
  return products.map((p) => {
    const name = norm(p.name);
    return { p, name, words: name.split(/\s+/) };
  });
}

function byCode(items: Indexed[], code: string): Product | undefined {
  return items.find((i) => i.p.barcode && i.p.barcode === code)?.p;
}

function search(items: Indexed[], q: string): Option[] {
  const raw = q.trim();
  const entry = parseEntry(raw);
  if (entry?.kind === 'expense') return [entry];
  // a scanned code is matched exactly as read, before "10x..." is taken as
  // a quantity
  const whole = raw ? byCode(items, raw) : undefined;
  if (whole) return [{ kind: 'product', product: whole, qty: 1 }];
  const { qty, text } = parseQuery(raw);
  const t = text.trim();
  const out: Option[] = [];
  if (t) {
    const code = byCode(items, t);
    if (code) out.push({ kind: 'product', product: code, qty });
    // a long run of digits is a code: a partial match would sell the wrong item
    if (/^\d{6,}$/.test(t)) return out;
    const tokens = norm(t).split(/\s+/).filter(Boolean);
    const scored: [number, Product][] = [];
    for (const { p, name, words } of items) {
      if (p === code) continue;
      if (!tokens.every((tok) => name.includes(tok) || (p.barcode && p.barcode.startsWith(tok)))) continue;
      let s = 0;
      if (name.startsWith(tokens[0])) s += 40;
      else if (words.some((w) => w.startsWith(tokens[0]))) s += 20;
      if (p.favorite) s += 8;
      s += Math.min(p.soldQty, 200) / 10;
      scored.push([s, p]);
    }
    scored.sort((a, b) => b[0] - a[0] || a[1].name.localeCompare(b[1].name));
    // what was typed as money is money: "10" is ten euros, not the first
    // product with a 10 in its name
    const custom = parseCustom(t);
    if (custom) out.push({ kind: 'custom', qty, ...custom });
    for (const [, p] of scored.slice(0, code ? 6 : 7)) out.push({ kind: 'product', product: p, qty });
  }
  return entry ? [entry, ...out] : out;
}

// What Enter takes with nobody choosing, -1 for nothing: only what cannot be
// the wrong thing. A word that fits several products is the cashier's to choose.
function sure(options: Option[], q: string): number {
  const first = options[0];
  if (!first) return -1;
  const text = parseQuery(q.trim()).text.trim();
  const exact = options.findIndex((o) => o.kind === 'product' && (o.product.barcode === text || norm(o.product.name) === norm(text)));
  // "Funda iPhone 13", typed whole, is that product: not a free item called
  // "funda iphone" at 13 €, which is how a name and a number read otherwise
  if (first.kind === 'custom' && exact >= 0) return exact;
  if (first.kind !== 'product' || options.length === 1) return 0;
  return exact;
}

function quick(total: number, most = 4): number[] {
  const out = new Set<number>();
  for (const step of [100, 500, 1000, 2000, 5000, 10000]) {
    const v = Math.ceil(total / step) * step;
    if (v > total) out.add(v);
  }
  return [...out].sort((a, b) => a - b).slice(0, most);
}

// Enter again this soon after adding something is the same press, not "charge"
const AFTER_ADD = 700;
// a ticket left this long is probably not this customer's
const FORGOTTEN = 10 * 60_000;

// A barcode scanner types the whole code in a few milliseconds and ends it
// with Enter; a person cannot type six characters that fast.
const SCAN_GAP = 50;
const SCAN_MIN = 6;

const METHODS: { id: Method; key: string; icon: typeof Banknote; label: () => string }[] = [
  { id: 'cash', key: 'F1', icon: Banknote, label: () => tr('Efectivo', 'Cash') },
  { id: 'card', key: 'F2', icon: CreditCard, label: () => tr('Tarjeta', 'Card') },
  { id: 'bizum', key: 'F3', icon: Smartphone, label: () => 'Bizum' },
  { id: 'transfer', key: 'F5', icon: ArrowLeftRight, label: () => tr('Transferencia', 'Transfer') },
  { id: 'mixed', key: '', icon: Wallet, label: () => tr('Mixto', 'Mixed') },
];

function PriceInput({ cents, onDone }: { cents: number; onDone: (c: number | null) => void }) {
  const [v, setV] = useState(cents ? fmt(cents) : '');
  const ref = useRef<HTMLInputElement>(null);
  const done = useRef(false);
  useEffect(() => {
    ref.current?.focus();
    ref.current?.select();
  }, []);
  const parsed = parseMoney(v);
  const finish = (c: number | null) => {
    if (done.current) return;
    done.current = true;
    onDone(c);
  };
  return (
    <input
      ref={ref}
      className={`cell-input${v && parsed === null ? ' bad' : ''}`}
      data-pending="1"
      value={v}
      inputMode="decimal"
      aria-label={tr('Precio', 'Price')}
      onChange={(e) => setV(e.target.value)}
      onKeyDown={(e) => {
        if (e.key === 'Enter') {
          e.preventDefault();
          e.stopPropagation();
          finish(parsed);
        } else if (e.key === 'Escape') {
          e.preventDefault();
          e.stopPropagation();
          finish(null);
        }
      }}
      onBlur={() => finish(parsed)}
    />
  );
}

function QtyInput({ qty, onChange, onExit, onElse, disabled }: { qty: number; onChange: (n: number) => void; onExit: () => void; onElse: (text: string) => void; disabled?: boolean }) {
  const [v, setV] = useState(String(qty));
  const leaving = useRef(false);
  useEffect(() => setV(String(qty)), [qty]);
  return (
    <input
      className="qty-input"
      disabled={disabled}
      data-pending={v !== String(qty) ? '1' : undefined}
      value={v}
      inputMode="numeric"
      aria-label={tr('Cantidad', 'Quantity')}
      onFocus={(e) => e.target.select()}
      onChange={(e) => {
        const t = e.target.value;
        // more than a quantity was meant for the box: a name, or a scanner
        if (/\D/.test(t) || t.length > 3) {
          leaving.current = true;
          setV(String(qty));
          onElse(t);
        } else {
          setV(t);
        }
      }}
      onBlur={() => {
        if (leaving.current) {
          leaving.current = false;
          return;
        }
        const n = Number(v);
        if (n >= 1 && n !== qty) onChange(n);
        else setV(String(qty));
      }}
      onKeyDown={(e) => {
        if (e.key === 'Enter' || e.key === 'Escape') {
          e.preventDefault();
          e.stopPropagation();
          if (e.key === 'Escape') setV(String(qty));
          onExit();
        }
      }}
    />
  );
}

// printing is a switch by the pay buttons, remembered on this PC
const PRINT_KEY = 'tiquet.print';

function storedPrint(): boolean {
  try {
    return localStorage.getItem(PRINT_KEY) !== '0';
  } catch {
    return true;
  }
}
interface Props {
  cartKey: string;
  active: boolean;
  admin: boolean;
  // items handed over from another screen: a ticket repeated from Hoy, or one
  // to correct, which the new sale then replaces
  incoming: { lines: ItemDraft[]; from: string; n: number; replaces?: Fixing } | null;
  onCatalogue: () => void;
  settings: Settings;
  logo: Logo | null;
  products: Product[];
  partnerBundle: PartnerBundle;
  hiddenSections?: Set<string>;
  onGo?: (to: 'sale' | 'day' | 'invoices' | 'repairs' | 'stock' | 'products' | 'settings') => void;
  onSold: () => void;
  onSetupPrinter?: () => void;
  // whether a ticket is on the screen or being charged
  onBusy: (busy: boolean) => void;
}

type Charge = { method: Method; machine: number | null; tendered: number | null; splits?: PaymentSplits; print: boolean; invoice: boolean };

function Cell({ label, cents, dot, strong, minus }: { label: string; cents: number; dot?: 'cash' | 'card' | 'bizum' | 'other' | 'recharge' | 'expense'; strong?: boolean; minus?: boolean }) {
  return (
    <span className={`strip-cell${strong ? ' strong' : ''}`}>
      <small>
        {dot && <i className={`dot dot-${dot}`} aria-hidden="true" />}
        {label}
      </small>
      <b>{eur(minus ? -cents : cents)}</b>
    </span>
  );
}

// The day at a glance, over the box: each way of paying apart, the total of
// all, what went out and what is left.
const DayStrip = memo(function DayStrip({ s, settings }: { s: DaySummary; settings: Settings }) {
  const on = settings.dayCells.split(',').filter((c) => c && (c !== 'recharge' || settings.showRecharge));
  if (!on.length) return null;
  const cards = cardMachines(settings);
  const splitCards = settings.splitCardMachines !== false && cards.length > 1;
  const sumById = new Map(s.machines.map((m) => [m.id, m.salesCents]));
  const knownCardsSum = splitCards ? cards.reduce((acc, m) => acc + (sumById.get(m.id) ?? 0), 0) : 0;
  const otherCardCents = splitCards ? s.cardCents - knownCardsSum : 0;
  const showPayExtras = on.includes('card') || on.includes('cash') || on.includes('total');
  return (
    <div className="strip">
      {on.includes('cash') && <Cell label={tr('Efectivo', 'Cash')} cents={s.cashCents} dot="cash" />}
      {on.includes('card') &&
        (splitCards ? (
          <>
            {cards.map((m) => (
              <Cell key={m.id} label={m.name} cents={sumById.get(m.id) ?? 0} dot="card" />
            ))}
            {otherCardCents !== 0 && <Cell label={tr('Otras tarj.', 'Other card')} cents={otherCardCents} dot="card" />}
          </>
        ) : (
          <Cell label={tr('Tarjeta', 'Card')} cents={s.cardCents} dot="card" />
        ))}
      {s.bizumCents !== 0 && showPayExtras && <Cell label="Bizum" cents={s.bizumCents} dot="bizum" />}
      {s.otherCents !== 0 && showPayExtras && <Cell label={tr('Transf.', 'Transfer')} cents={s.otherCents} dot="other" />}
      {on.includes('recharge') && <Cell label={tr('Recargas', 'Recharges')} cents={s.rechargeCents} dot="recharge" />}
      {on.includes('total') && <Cell label={tr('Total', 'Total')} cents={s.totalCents} strong />}
      {on.includes('expense') && <Cell label={tr('Gastos', 'Expenses')} cents={s.expenseCents} dot="expense" minus />}
      {on.includes('net') && <Cell label={tr('Queda', 'Left')} cents={s.netCents} strong />}
    </div>
  );
});

// Which machine, right where the hand already is: a big button for each, a
// number or Enter for the keyboard.
function MachinePick({ machines, first, cents, onPick, onClose }: { machines: Machine[]; first: number; cents: number; onPick: (id: number) => void; onClose: () => void }) {
  const box = useRef<HTMLDivElement>(null);
  const pick = useRef(onPick);
  pick.current = onPick;
  useTrap(box);
  useEffect(() => {
    let last = 0;
    let waiting = 0;
    const k = (e: KeyboardEvent) => {
      const stop = () => {
        e.preventDefault();
        e.stopPropagation();
      };
      // a key held down chooses nothing: F10 kept pressed opened this, and
      // its repeats would charge on the first machine
      if (e.repeat) {
        stop();
        return;
      }
      if (e.key === 'Escape') {
        stop();
        onClose();
      } else if (e.key === 'F10') {
        stop();
        pick.current(first);
      } else if (/^\d$/.test(e.key)) {
        // a scanner types a whole code in a few milliseconds: only a key on
        // its own picks, so a code scanned here never charges the sale
        stop();
        const now = performance.now();
        const alone = now - last > SCAN_GAP;
        last = now;
        clearTimeout(waiting);
        const m = machines[Number(e.key) - 1];
        if (alone && m) waiting = window.setTimeout(() => pick.current(m.id), SCAN_GAP);
      } else if (e.key === 'Enter' && performance.now() - last < SCAN_GAP * 2) {
        stop();
      }
    };
    window.addEventListener('keydown', k, true);
    return () => {
      clearTimeout(waiting);
      window.removeEventListener('keydown', k, true);
    };
  }, [machines, first, onClose]);
  return (
    <div className="modal-back machine-back" onMouseDown={onClose}>
      <div ref={box} className="machine-pick" role="dialog" aria-modal="true" aria-label={tr('¿Con qué máquina?', 'Which machine?')} onMouseDown={(e) => e.stopPropagation()}>
        <div className="machine-pick-head">
          <h3>{tr('¿Con qué máquina?', 'Which machine?')}</h3>
          <strong>{eur(cents)}</strong>
        </div>
        {machines.map((m, i) => (
          <button key={m.id} autoFocus={m.id === first} className="machine-btn" onClick={() => onPick(m.id)}>
            <CreditCard size={22} />
            <span>{m.name}</span>
            {m.id === first && <small>Enter</small>}
            <kbd>{i + 1}</kbd>
          </button>
        ))}
      </div>
    </div>
  );
}

export function Sale({ cartKey, active, admin, incoming, onCatalogue, settings, logo, products, partnerBundle, hiddenSections, onGo, onSold, onSetupPrinter, onBusy }: Props) {
  const toast = useToast();
  const [restored] = useState(() => storedCart(cartKey));
  const [lines, setLines] = useState<CartLine[]>(restored.lines);
  const linesNow = useRef(lines);
  linesNow.current = lines;
  const [fixing, setFixing] = useState<Fixing | null>(restored.fixing ?? null);
  const saleId = useRef(restored.saleId);
  // The ids of charges that got no answer: whether the core kept them is not
  // known here. When this ticket is then charged under another id (emptied
  // and typed again, or its lines brought back next to others), the cashier
  // is told what the core kept under these.
  const unanswered = useRef<string[]>(Array.isArray(restored.lost) ? restored.lost.filter((id) => typeof id === 'string').slice(-5) : []);
  // goes up when they change and nothing else does, so they are stored too:
  // a restart right after a charge that got no answer must not forget it
  const [noted, setNoted] = useState(0);
  const [clock, setClock] = useState<{ last: string; charge: Charge } | null>(null);
  const history = useRef<CartLine[][]>([]);
  const [query, setQuery] = useState('');
  const [hi, setHi] = useState(0);
  const [sel, setSel] = useState<string | null>(null);
  const [priceEdit, setPriceEdit] = useState<string | null>(null);
  const [flash, setFlash] = useState<{ key: string; n: number } | null>(null);
  const [paying, setPaying] = useState(false);
  const [method, setMethod] = useState<Method>('cash');
  const [machine, setMachine] = useState(settings.cardMachine);
  const [choosing, setChoosing] = useState(false);
  const [given, setGiven] = useState('');
  const [splitText, setSplitText] = useState({ cash: '', card: '', bizum: '', transfer: '' });
  const splitCashAuto = useRef(false);
  const [discOpen, setDiscOpen] = useState(false);
  const [discVal, setDiscVal] = useState('');
  const [discMode, setDiscMode] = useState<'pct' | 'eur'>('pct');
  const [desk, setDesk] = useState<DeskSummary>({ lowStock: 0, readyRepairs: 0 });
  // customer / invoice details (all optional unless legally required or NIF filled)
  const [invoice, setInvoice] = useState(false);
  const [billA4, setBillA4] = useState(false);
  const [wantBill, setWantBill] = useState(false);
  const [saleVatView, setSaleVatView] = useState<'' | 'full' | 'note' | 'none'>('');
  const [saleDocTitle, setSaleDocTitle] = useState('');
  const [saleNameOnly, setSaleNameOnly] = useState(!!settings.ticketNameOnly);
  const [ticketOptsOpen, setTicketOptsOpen] = useState(false);
  const hasTicketOverrides = !!saleVatView || !!saleDocTitle.trim() || saleNameOnly !== !!settings.ticketNameOnly;
  const isAlbaran = saleNameOnly && saleDocTitle.trim().toUpperCase().replace('Á', 'A') === 'ALBARAN';
  const toggleAlbaran = () => {
    if (isAlbaran) {
      setSaleNameOnly(!!settings.ticketNameOnly);
      setSaleDocTitle('');
      if (saleVatView === 'none') setSaleVatView('');
    } else {
      setSaleNameOnly(true);
      setSaleDocTitle('ALBARÁN');
      if (settings.verifactu === 'off') setSaleVatView('none');
    }
  };
  const [customer, setCustomer] = useState<Customer>({ name: '', docType: 'DNI/NIE', nif: '', address: '', phone: '', email: '' });
  const [known, setKnown] = useState<KnownCustomer[]>([]);
  const [suggest, setSuggest] = useState(false);
  const [preview, setPreview] = useState<Shown | null>(null);
  const [previewErr, setPreviewErr] = useState('');
  const [busy, setBusy] = useState(false);
  // the last sale, shown until the next one starts
  const [last, setLast] = useState<{ ticket: TicketRecord; printed: boolean } | null>(null);
  const [sharing, setSharing] = useState<TicketRecord | null>(null);
  const [printOn, setPrintOn] = useState(storedPrint);
  const [today, setToday] = useState<DayList | null>(null);
  const day = today?.summary;
  const [recharge, setRecharge] = useState<number | null>(null);
  const [expense, setExpense] = useState<string | null>(null);
  const [seeTicket, setSeeTicket] = useState(false);
  // the add/change dialog: 'add', or the key of the line being changed
  const [item, setItem] = useState<string | null>(null);
  const searchRef = useRef<HTMLInputElement>(null);
  const givenRef = useRef<HTMLInputElement>(null);
  const linesRef = useRef<HTMLDivElement>(null);
  const payRef = useRef<HTMLDivElement>(null);
  const sureBig = useRef('');
  const lastAdd = useRef(0);
  // when the ticket last changed, and the lines left there for a long time:
  // whatever comes next is someone else's
  const touched = useRef(restored.touched ?? Date.now());
  const [left, setLeft] = useState<string[]>(restored.left ?? []);
  const reqSeq = useRef(0);
  const openedAt = useRef(0);
  const burst = useRef({ text: '', last: 0, fast: 0, given: '' });
  const pendingScans = useRef<string[]>([]);
  const printing = useRef(false);
  const noPrinter = !printerLabel(settings);
  const { status: printer, refresh: refreshPrinter } = usePrinterStatus(active, printerLabel(settings));
  // the till: undefined until known, null while closed
  const [till, setTill] = useState<CashSession | null | undefined>(undefined);
  const usualFloat = settings.floatCents ? fmt(settings.floatCents) : '';
  const [float, setFloat] = useState(usualFloat);
  useEffect(() => setFloat(usualFloat), [usualFloat]);
  const [opening, setOpening] = useState(false);

  const loadDay = useCallback(() => {
    const date = isoDate(new Date());
    call<DayList>('day.list', { from: date, to: date })
      .then(setToday)
      .catch(() => {});
    call<DeskSummary>('desk.summary')
      .then((d) => d && setDesk(d))
      .catch(() => {});
  }, []);

  useEffect(() => {
    if (!active) return;
    loadDay();
    const t = setInterval(loadDay, 30_000);
    return () => clearInterval(t);
  }, [active, loadDay]);

  const saveEntry = useEntrySave(loadDay);

  // survives a crash or a power cut mid-sale
  useEffect(() => {
    // the same empty list when there is nothing to clear: a new one would
    // run this again, and again, for as long as the ticket is empty
    if (!lines.length) setLeft((cur) => (cur.length ? [] : cur));
    try {
      localStorage.setItem(cartKey, JSON.stringify({ saleId: saleId.current, lines, fixing, touched: touched.current, left, lost: unanswered.current }));
    } catch {
      // storage unavailable: the cart simply isn't restored
    }
  }, [lines, fixing, left, cartKey, noted]);

  // a ticket nobody has touched for a while is marked, so the next customer's
  // things never end up on it unnoticed
  useEffect(() => {
    const look = () => {
      if (Date.now() - touched.current > FORGOTTEN) setLeft((cur) => (cur.length ? cur : linesNow.current.map((l) => l.key)));
    };
    look();
    const t = setInterval(look, 20_000);
    return () => clearInterval(t);
  }, []);

  // Tiquet closed between charging and clearing the screen: the cart came
  // back, but the core already has its ticket
  useEffect(() => {
    if (!restored.lines.length) return;
    call<Saved>('sale.status', { saleId: restored.saleId })
      .then((r) => {
        if (!r.ticket || saleId.current !== restored.saleId) return;
        // Deleted since: what is on the screen is still to be charged, as a
        // sale of its own.
        if (r.ticket.voided) {
          saleId.current = newSaleId();
          return;
        }
        // Something was added or changed after the charge that got no answer:
        // this is no longer that sale, and emptying it would say "charged" of
        // things that were not. It stays; charging it names the ticket the
        // core kept.
        const now = linesNow.current.reduce((sum, l) => sum + l.qty * l.unitCents, 0);
        if (typeof r.ticket.totalCents === 'number' && r.ticket.totalCents !== now) return;
        // (said right here, so not once more after the next charge)
        unanswered.current = unanswered.current.filter((id) => id !== restored.saleId);
        saleId.current = newSaleId();
        history.current = [];
        setLines([]);
        setFixing(null);
        toast.info(`${tr('Esta venta ya se había cobrado', 'This sale had already been charged')} (${r.ticket.number}). ${tr('Se ha vaciado el ticket.', 'The ticket has been cleared.')}`, {
          sticky: true,
        });
      })
      .catch(() => {});
  }, [restored, toast]);

  const loadTill = useCallback(() => {
    call<CashDrawer>('cash.state')
      .then((d) => setTill(d.session))
      .catch(() => {});
  }, []);

  useEffect(() => {
    if (!active) return;
    loadTill();
    const t = setInterval(loadTill, 30_000);
    return () => clearInterval(t);
  }, [active, loadTill]);

  useEffect(() => onBusy(lines.length > 0 || paying || busy), [lines.length, paying, busy, onBusy]);
  // "which machine?" belongs to Venta: on another screen its keys would
  // charge a ticket nobody is looking at
  useEffect(() => {
    if (!active) setChoosing(false);
  }, [active]);

  const cards = useMemo(() => cardMachines(settings), [settings]);
  const several = cards.length > 1;
  // the card machine used unless someone says otherwise
  const firstCard = cards.some((m) => m.id === settings.cardMachine) ? settings.cardMachine : (cards[0]?.id ?? 0);

  useEffect(() => {
    try {
      localStorage.setItem(PRINT_KEY, printOn ? '1' : '0');
    } catch {
      // the choice just will not be remembered
    }
  }, [printOn]);

  const catalogue = useMemo(() => index(products), [products]);
  const stacked = useMemo(() => [...lines].reverse(), [lines]);
  const options = useMemo(() => {
    // "-10%": that much off what is on the ticket
    const pct = query.trim().match(/^-\s*(\d{1,2}(?:[.,]\d)?)\s*%$/);
    const sum = lines.reduce((s, l) => s + l.qty * l.unitCents, 0);
    if (pct && sum > 0) {
      const off = Math.round((sum * Number(pct[1].replace(',', '.'))) / 100);
      return off > 0 ? [{ kind: 'custom' as const, name: `Descuento ${pct[1]}%`, cents: -off, qty: 1 }] : [];
    }
    return search(catalogue, query).filter((o) => (o.kind !== 'recharge' || settings.showRecharge) && (o.kind !== 'expense' || settings.showExpense));
  }, [catalogue, query, lines, settings.showRecharge, settings.showExpense]);
  useEffect(() => setHi(sure(options, query)), [options, query]);

  // the list hangs over the box, so what is chosen may need bringing into view
  useEffect(() => {
    document.getElementById(`opt-${hi}`)?.scrollIntoView({ block: 'nearest' });
  }, [hi]);

  const tendered = method === 'cash' ? parseMoney(given, 999_999_999) : null;
  const splits: PaymentSplits = {
    cashCents: Math.max(0, parseMoney(splitText.cash || '0', 999_999_999) ?? 0),
    cardCents: Math.max(0, parseMoney(splitText.card || '0', 999_999_999) ?? 0),
    bizumCents: Math.max(0, parseMoney(splitText.bizum || '0', 999_999_999) ?? 0),
    transferCents: Math.max(0, parseMoney(splitText.transfer || '0', 999_999_999) ?? 0),
  };
  const splitSum = splits.cashCents + splits.cardCents + splits.bizumCents + splits.transferCents;
  const payload = lines.map(({ productId, name, qty, unitCents, vatBp, repairId }) => ({ productId, name, qty, unitCents, vatBp, repairId }));
  const linesKey = JSON.stringify(payload);
  const hasCustomer = [customer.name, customer.nif, customer.address, customer.phone ?? '', customer.email ?? ''].some((v) => v.trim().length > 0);
  const nifTrim = customer.nif.trim();
  const strictVf = settings.verifactu === 'prod';
  const nifBad = strictVf && nifTrim.length > 0 && !customerNif(nifTrim);
  const nifWarn = !strictVf && nifTrim.length > 0 && (!customer.docType || customer.docType === 'DNI/NIE') && !customerNif(nifTrim);
  const floatCents = parseMoney(float || '0', 999_999_999);
  const sendCustomer = hasCustomer && !nifBad && (!nifTrim || customer.name.trim().length > 0);
  const isBillSale = billA4 || wantBill || nifTrim.length > 0;
  const previewArgs = JSON.stringify({
    lines: payload,
    payment: paying ? { method, tenderedCents: tendered ?? undefined, splits: method === 'mixed' ? splits : undefined } : undefined,
    customer: (paying && invoice) || hasCustomer ? (sendCustomer ? customer : undefined) : undefined,
    bill: isBillSale || undefined,
    vatView: saleVatView || undefined,
    docTitle: saleDocTitle.trim() || undefined,
    shopNameOnly: saleNameOnly,
    replaces: fixing?.id,
  });

  useEffect(() => {
    if (!paying || !invoice || !suggest) return;
    const q = customer.name.trim();
    const t = window.setTimeout(() => {
      call<KnownCustomer[]>('invoices.customers', { q })
        .then(setKnown)
        .catch(() => setKnown([]));
    }, 150);
    return () => window.clearTimeout(t);
  }, [paying, invoice, suggest, customer.name]);

  // totals, VAT and the ticket itself always come from the core; requests can
  // overtake each other, so only the newest answer is applied, and each one
  // remembers which cart it was worked out for
  useEffect(() => {
    const n = ++reqSeq.current;
    call<Preview>('sale.preview', JSON.parse(previewArgs))
      .then((p) => {
        if (n !== reqSeq.current) return;
        setPreview({ ...p, forLines: linesKey });
        setPreviewErr('');
      })
      .catch((e) => n === reqSeq.current && setPreviewErr(errorText(e)));
  }, [previewArgs, settings, logo]);

  // whatever was just added is on top: that is where the eye goes
  useEffect(() => {
    linesRef.current?.scrollTo({ top: 0, behavior: 'smooth' });
  }, [flash]);

  useEffect(() => {
    if (!active) setPaying(false);
  }, [active]);

  useTrap(payRef, paying);

  useEffect(() => {
    if (active && !paying) searchRef.current?.focus();
  }, [active, paying]);

  // The box is always ready for the next key: a click anywhere on the page,
  // coming back to the window or a window closing hands the focus back.
  useEffect(() => {
    if (!active || paying) return;
    const back = () =>
      requestAnimationFrame(() => {
        if (document.querySelector('.modal-back')) return;
        const el = document.activeElement;
        if (!el || el === document.body || el.tagName === 'BUTTON') searchRef.current?.focus();
      });
    window.addEventListener('focus', back);
    document.addEventListener('mouseup', back);
    document.addEventListener('focusout', back);
    return () => {
      window.removeEventListener('focus', back);
      document.removeEventListener('mouseup', back);
      document.removeEventListener('focusout', back);
    };
  }, [active, paying]);

  // the queue can look ready while the last ticket did not come out
  const lastFailed = !!printer && printer.state === 'ready' && (printer.last?.status === 'failed' || printer.last?.status === 'unknown');
  // the total on screen belongs to the cart on screen; until the core answers
  // it is worked out here, so the buttons never wait for it
  const fresh = !!preview && preview.forLines === linesKey;
  const total = fresh ? preview.totals.totalCents : lines.reduce((sum, l) => sum + l.qty * l.unitCents, 0);
  const count = fresh ? preview.totals.itemCount : lines.reduce((sum, l) => sum + (l.unitCents >= 0 ? l.qty : 0), 0);
  const short = method === 'cash' && tendered !== null && tendered < total;
  const badAmount = method === 'cash' && given.trim() !== '' && tendered === null;
  const tooMuch = method === 'cash' && !short && preview?.paymentError === 'E_TENDERED_HIGH';
  const negative = total < 0;
  // a simplified invoice stops at 3.000 EUR, or 400 EUR with a repair (a
  // service) on it; past that it needs the customer
  const service = lines.some((l) => l.repairId);
  const limit = service ? 40_000 : 300_000;
  const overLimit = total > limit;
  const needsFullCustomer = overLimit || nifTrim.length > 0;
  const customerOk = !invoice ? true : !nifBad && (!needsFullCustomer || (customer.name.trim().length > 0 && nifTrim.length > 0));
  const splitBad = method === 'mixed' && splitSum !== total;
  const blocked = short || badAmount || tooMuch || negative || splitBad || !customerOk || (overLimit && !invoice);

  const commit = (next: CartLine[]) => {
    history.current.push(lines);
    if (history.current.length > 60) history.current.shift();
    touched.current = Date.now();
    // A first line on an empty ticket starts another sale, with an id of its
    // own, however the ticket was emptied: it never passes for a retry of
    // the one before. Lines brought back with Deshacer keep theirs.
    if (!lines.length && next.length) saleId.current = newSaleId();
    setLines(next);
  };
  const pulse = (key: string) => {
    lastAdd.current = performance.now();
    setFlash((f) => ({ key, n: (f?.n ?? 0) + 1 }));
  };
  const target = () => lines.find((l) => l.key === sel) ?? lines[lines.length - 1];

  const undo = () => {
    const prev = history.current.pop();
    if (!prev) return;
    setLines(prev);
    setSel(prev[prev.length - 1]?.key ?? null);
  };

  const addProduct = (p: Product, qty = 1) => {
    const same = p.priceCents !== 0 ? lines.find((l) => l.productId === p.id && l.unitCents === p.priceCents && !left.includes(l.key)) : undefined;
    if (same) {
      commit(toEnd(lines, { ...same, qty: Math.min(999, same.qty + qty) }));
      setSel(same.key);
      pulse(same.key);
      return;
    }
    const line: CartLine = { key: uid(), productId: p.id, name: p.name, qty, unitCents: p.priceCents, vatBp: p.vatBp };
    commit([...lines, line]);
    setSel(line.key);
    pulse(line.key);
    if (p.priceCents === 0) setPriceEdit(line.key);
  };

  // adds items, merging with a line that is the same thing at the same price;
  // a repair is one line of its own and goes on the ticket once
  const addMany = (items: ItemDraft[]) => {
    let next = lines;
    let lastKey: string | null = null;
    for (const d of items) {
      const same = next.find((l) =>
        d.repairId
          ? l.repairId === d.repairId
          : !l.repairId && !left.includes(l.key) && l.name === d.name && l.unitCents === d.unitCents && l.vatBp === d.vatBp && (l.productId ?? null) === (d.productId ?? null),
      );
      if (same && d.repairId) {
        lastKey = same.key;
      } else if (same) {
        next = toEnd(next, { ...same, qty: Math.min(999, same.qty + d.qty) });
        lastKey = same.key;
      } else {
        const line: CartLine = { key: uid(), name: d.name, qty: d.qty, unitCents: d.unitCents, vatBp: d.vatBp, productId: d.productId, repairId: d.repairId };
        next = [...next, line];
        lastKey = line.key;
      }
    }
    if (!lastKey) return;
    commit(next);
    setSel(lastKey);
    pulse(lastKey);
  };

  const changeLine = (key: string, d: ItemDraft) => commit(lines.map((l) => (l.key === key ? { ...l, ...d } : l)));

  const toDraft = (l: { name: string; qty: number; unitCents: number; vatBp: number; productId?: number | null }): ItemDraft => ({
    name: l.name,
    qty: l.qty,
    unitCents: l.unitCents,
    vatBp: l.vatBp,
    productId: l.productId ?? undefined,
  });

  const handled = useRef(0);
  useEffect(() => {
    if (!incoming || incoming.n === handled.current) return;
    handled.current = incoming.n;
    const repair = incoming.lines.find((l) => l.repairId);
    if (repair && lines.some((l) => l.repairId === repair.repairId)) {
      // sent again, perhaps with another final price: its line takes it
      commit(lines.map((l) => (l.repairId === repair.repairId ? { ...l, name: repair.name, unitCents: repair.unitCents } : l)));
      toast.info(tr('Esa reparación ya está en el ticket', 'That repair is already on the ticket'));
      return;
    }
    if (incoming.replaces) {
      if (lines.length) {
        toast.error(tr('Termina o vacía la venta en curso para corregir otra.', 'Finish or clear the sale in progress to correct another one.'));
        return;
      }
      setFixing(incoming.replaces);
      addMany(incoming.lines);
      toast.info(`${tr('Cambia lo que haga falta y cóbrala: sustituirá a', 'Change what you need and charge it: it will replace')} ${incoming.from}`);
      return;
    }
    addMany(incoming.lines);
    toast.ok(
      repair
        ? `${tr('Reparación', 'Repair')} ${incoming.from} ${tr('en el ticket: cóbrala con F12', 'is on the ticket: charge it with F12')}`
        : `${tr('Añadidos los artículos de', 'Added the items from')} ${incoming.from}`,
    );
  }, [incoming]);

  const addCustom = (name: string, cents: number, qty: number) => {
    // a discount takes the VAT rate of the line it discounts
    const vatBp = cents < 0 ? (target()?.vatBp ?? settings.defaultVatBp) : settings.defaultVatBp;
    const line: CartLine = { key: uid(), name, qty, unitCents: cents, vatBp };
    commit([...lines, line]);
    setSel(line.key);
    pulse(line.key);
  };

  const pick = (o: Option) => {
    lastAdd.current = performance.now();
    if (o.kind === 'expense' || o.kind === 'recharge') {
      // a typo of 1000 for 10,00 is easy: a big amount takes a second Enter
      const key = `${o.kind}${o.cents}`;
      if (o.cents >= BIG && sureBig.current !== key) {
        sureBig.current = key;
        toast.info(`${tr('Importe alto', 'Large amount')}: ${eur(o.cents)}. ${tr('Pulsa Enter otra vez para apuntarlo.', 'Press Enter again to save it.')}`);
        return;
      }
      sureBig.current = '';
      saveEntry(
        o.kind === 'expense'
          ? { kind: 'expense', concept: o.concept, cents: o.cents, method: settings.expenseMethod }
          : { kind: 'recharge', cents: o.cents, method: 'cash', machine: settings.rechargeMachine || undefined },
      );
    } else if (o.kind === 'product') {
      addProduct(o.product, o.qty);
    } else {
      addCustom(o.name, o.cents, o.qty);
    }
    setQuery('');
  };

  // a repair is always one unit
  const setQty = (key: string, qty: number) =>
    commit(lines.map((l) => (l.key === key && !l.repairId ? { ...l, qty: Math.min(999, Math.max(1, Math.round(qty))) } : l)));

  const setPrice = (key: string, cents: number) => commit(lines.map((l) => (l.key === key ? { ...l, unitCents: cents } : l)));

  const remove = (key: string) => {
    const i = lines.findIndex((l) => l.key === key);
    commit(lines.filter((l) => l.key !== key));
    setSel(lines[i - 1]?.key ?? lines[i + 1]?.key ?? null);
  };

  const dropFix = () => {
    history.current = [];
    setFixing(null);
    setLines([]);
    setSel(null);
  };

  const clear = () => {
    if (fixing) {
      dropFix();
      return;
    }
    if (!lines.length) return;
    const cleared = lines;
    commit([]);
    setSel(null);
    setTicketOptsOpen(false);
    setSaleVatView('');
    setSaleDocTitle('');
    setSaleNameOnly(!!settings.ticketNameOnly);
    // brings back exactly what was cleared, ahead of anything added since
    const back = () => setLines((cur) => [...cleared, ...cur.filter((l) => !cleared.some((c) => c.key === l.key))]);
    toast.info(tr('Ticket vaciado', 'Ticket cleared'), { action: { label: tr('Deshacer', 'Undo'), run: back } });
  };

  const addScan = (code: string) => {
    const p = products.find((x) => x.barcode && x.barcode === code);
    if (p) addProduct(p);
    else toast.error(tr(`Ningún producto tiene el código ${code}`, `No product has the code ${code}`));
  };

  // scans that arrived while the last sale was printing start the next cart
  const cartFromScans = (codes: string[]): CartLine[] => {
    const out: CartLine[] = [];
    for (const code of codes) {
      const p = products.find((x) => x.barcode && x.barcode === code);
      if (!p) {
        toast.error(tr(`Ningún producto tiene el código ${code}`, `No product has the code ${code}`));
        continue;
      }
      const same = out.find((l) => l.productId === p.id && l.unitCents === p.priceCents);
      if (same) same.qty = Math.min(999, same.qty + 1);
      else out.push({ key: uid(), productId: p.id, name: p.name, qty: 1, unitCents: p.priceCents, vatBp: p.vatBp });
    }
    return out;
  };

  const moveSel = (d: number) => {
    if (!lines.length) return;
    const i = stacked.findIndex((l) => l.key === sel);
    const j = i < 0 ? (d > 0 ? 0 : stacked.length - 1) : Math.min(stacked.length - 1, Math.max(0, i + d));
    setSel(stacked[j].key);
  };

  const ready = () => {
    if (!lines.length || busy) return false;
    // A quantity or a price still being typed in a line is not on the
    // ticket yet (it goes in when its box is left). It goes in now, and the
    // next press charges the ticket as it then shows: never the old amount.
    const typing = document.activeElement;
    if (typing instanceof HTMLInputElement && typing.dataset.pending && typing.closest('.till-lines')) {
      typing.blur();
      toast.info(tr('Cambio anotado en el ticket: mira el total y pulsa otra vez para cobrar.', 'Change written on the ticket: check the total and press again to charge.'));
      return false;
    }
    if (negative) {
      toast.error(errorText(new ApiError('E_NEGATIVE', '')));
      return false;
    }
    const unpriced = lines.find((l) => l.unitCents === 0);
    if (unpriced) {
      toast.error(`${tr('Falta el precio de', 'Missing price for')} «${unpriced.name}»`);
      setSel(unpriced.key);
      setPriceEdit(unpriced.key);
      return false;
    }
    return true;
  };

  const openPay = (m: Method = 'cash', withInvoice = false) => {
    if (!ready()) return;
    searchRef.current?.blur();
    setQuery('');
    setMethod(m);
    setMachine(firstCard);
    setGiven('');
    setSplitText({ cash: '', card: '', bizum: '', transfer: '' });
    splitCashAuto.current = false;
    openedAt.current = performance.now();
    burst.current = { text: '', last: 0, fast: 0, given: '' };
    setInvoice(withInvoice || total > limit || hasCustomer);
    setPaying(true);
  };

  // one tap, one sale: printing is the only thing that differs, and that is
  // the switch above the buttons. Past the simplified invoice limit it takes
  // the customer's details, so the window opens.
  const payNow = (m: Method, tenderedCents?: number) => {
    if (!ready()) return;
    if (overLimit || nifBad || (nifTrim && !customer.name.trim())) openPay(m, true);
    else if (m === 'card' && several && settings.machineAsk) setChoosing(true);
    else finish({ method: m, machine: m === 'card' ? firstCard || null : null, tendered: tenderedCents ?? null, print: printOn && !noPrinter, invoice: hasCustomer || invoice });
  };

  const pickMachine = (id: number) => {
    setChoosing(false);
    searchRef.current?.focus();
    finish({ method: 'card', machine: id, tendered: null, print: printOn && !noPrinter, invoice: hasCustomer || invoice });
  };

  const noPick = useCallback(() => {
    setChoosing(false);
    searchRef.current?.focus();
  }, []);

  // it starts with an amount only if one was just typed in the box
  const openRecharge = () => {
    const typed = parseMoney(query.trim());
    setQuery('');
    setRecharge(typed && typed > 0 ? typed : 0);
  };

  const openExpense = () => {
    setExpense(query.trim().replace(/^-\s*/, ''));
    setQuery('');
  };

  // a printer that is not set up gets a way to set it up; a print that
  // failed in the spooler gets a retry; a job queued for an offline printer
  // gets neither, since retrying would print it twice
  const printFailed = (prefix: string, err: unknown, retry: () => void) => {
    const text = `${prefix}${errorText(err)}`;
    if (isTransient(err)) toast.error(text, { sticky: true, action: { label: tr('Reintentar', 'Retry'), run: retry } });
    else if (isPrinterSetup(err) && onSetupPrinter) toast.error(text, { action: { label: tr('Configurar', 'Set up'), run: onSetupPrinter } });
    else toast.error(text);
    refreshPrinter();
  };

  // atSale: the print of a sale that never reached the paper, so the drawer
  // opens with it as it would have
  const reprint = async (id: number, copy: boolean, atSale = false) => {
    if (printing.current) return;
    printing.current = true;
    try {
      const r = await call<{ warning: string | null }>('tickets.print', { id, copy, atSale });
      if (r.warning) toast.info(warningText(r.warning));
      else toast.ok(tr('Impreso', 'Printed'));
      refreshPrinter();
    } catch (e) {
      printFailed('', e, () => reprint(id, copy, atSale));
    } finally {
      printing.current = false;
    }
  };

  // a cash sale with the till closed: opened here with the float typed in,
  // and the sale carries on in the same window
  const openTill = async () => {
    if (opening || floatCents === null || floatCents < 0) return;
    setOpening(true);
    try {
      const d = await call<CashDrawer>('cash.open', { floatCents });
      setTill(d.session);
      setFloat(usualFloat);
      toast.ok(tr('Caja abierta', 'Till opened'));
      givenRef.current?.focus();
    } catch (e) {
      toast.error(errorText(e));
      loadTill();
    } finally {
      setOpening(false);
    }
  };

  // what the core kept under an id this ticket has left behind
  const tellLost = (id: string) => {
    call<Saved>('sale.status', { saleId: id })
      .then((r) => {
        if (r.ticket && !r.ticket.voided) toast.info(savedBefore(r.ticket.number), { sticky: true });
      })
      .catch(() => {
        // no answer now either: asked again after the next charge
        if (!unanswered.current.includes(id)) unanswered.current = [...unanswered.current, id].slice(-5);
        setNoted((n) => n + 1);
      });
  };

  const finish = async (c: Charge, clockOk = false) => {
    if (busy || !lines.length) return;
    setBusy(true);
    // what goes to the core now; anything added while it is on its way is
    // for the next ticket
    const sent = new Map(lines.map((l) => [l.key, l.qty]));
    // The id this charge goes under. While its answer is on its way the
    // ticket on the screen may be emptied and start another sale, under
    // another id: what happens to this charge is noted under this one.
    let sentId = saleId.current;
    const attachCust = (c.invoice || hasCustomer) && hasCustomer;
    const send = () =>
      call<Finalized>('sale.finalize', {
        lines: payload,
        payment: { method: c.method, tenderedCents: c.tendered ?? undefined, machine: c.machine ?? undefined, splits: c.method === 'mixed' ? c.splits : undefined },
        print: c.print && !noPrinter,
        saleId: sentId,
        clockOk,
        expectedCents: total,
        customer: attachCust ? customer : undefined,
        bill: isBillSale || overLimit || undefined,
        vatView: saleVatView || undefined,
        docTitle: saleDocTitle.trim() || undefined,
        shopNameOnly: saleNameOnly,
        format: billA4 ? 'a4' : undefined,
        replaces: fixing?.id,
      });
    try {
      // This cart's id may be that of a sale whose answer never came back
      // and which the cashier then cleared: the core says so, and this one
      // is charged under an id of its own.
      const r = await send().catch((e) => {
        if (!(e instanceof ApiError && e.code === 'E_SALE_REUSED')) throw e;
        // (named right here, so not once more after the charge)
        unanswered.current = unanswered.current.filter((id) => id !== sentId);
        const again = newSaleId();
        if (saleId.current === sentId) saleId.current = again;
        sentId = again;
        toast.info(savedBefore(e.detail), { sticky: true });
        return send();
      });
      history.current = [];
      // Charged under another id than one that got no answer: what the core
      // kept under that one is named, so nothing is paid or kept twice
      // without anyone knowing.
      const lost = unanswered.current.filter((id) => id !== sentId);
      unanswered.current = [];
      lost.forEach(tellLost);
      saleId.current = newSaleId();
      const next = cartFromScans(pendingScans.current.splice(0));
      touched.current = Date.now();
      // scanned or typed while the charge was on its way: it stays
      setLines((cur) => [...next, ...cur.flatMap((l) => (!sent.has(l.key) ? [l] : l.qty > (sent.get(l.key) ?? 0) ? [{ ...l, qty: l.qty - (sent.get(l.key) ?? 0) }] : []))]);
      setSel(next[next.length - 1]?.key ?? null);
      setPaying(false);
      setGiven('');
      setSplitText({ cash: '', card: '', bizum: '', transfer: '' });
      splitCashAuto.current = false;
      setInvoice(false);
      setBillA4(false);
      setWantBill(false);
      setTicketOptsOpen(false);
      setSaleVatView('');
      setSaleDocTitle('');
      setSaleNameOnly(!!settings.ticketNameOnly);
      setCustomer({ name: '', docType: 'DNI/NIE', nif: '', address: '', phone: '', email: '' });
      setLast({ ticket: r.ticket, printed: r.printed });
      if (fixing) toast.ok(`${fixing.number} ${tr('corregida', 'corrected')}: ${r.ticket.number}`);
      setFixing(null);
      if (r.duplicate) {
        toast.info(`${tr('Esta venta ya estaba cobrada', 'This sale had already been charged')}: ${r.ticket.number}`, { sticky: true });
      } else if (r.printError) {
        printFailed(`${r.ticket.number} ${tr('guardado, pero no se imprimió', 'saved, but not printed')}: `, toError(r.printError), () =>
          reprint(r.ticket.id, false, true),
        );
      } else {
        if (payload.some((l) => l.repairId)) toast.ok(`${r.ticket.number} · ${tr('reparación entregada', 'repair handed back')}`);
        if (r.printWarning) toast.info(warningText(r.printWarning));
        if (r.printed) refreshPrinter();
      }
      onSold();
      loadDay();
    } catch (e) {
      // whether the core kept it is not known here: remembered until this
      // ticket is charged
      if (!unanswered.current.includes(sentId)) unanswered.current = [...unanswered.current, sentId].slice(-5);
      setNoted((n) => n + 1);
      if (e instanceof ApiError && e.code === 'E_CLOCK') setClock({ last: e.detail, charge: c });
      else {
        if (e instanceof ApiError && (e.code === 'E_OVER_LIMIT' || e.code === 'E_OVER_LIMIT_SERVICE')) setInvoice(true);
        toast.error(errorText(e));
      }
    } finally {
      setBusy(false);
    }
  };

  // charged the wrong way: it is noticed right here, and put right on the
  // same ticket with one tap
  const changePay = async (o: PayOption) => {
    if (!last || payValue(last.ticket.payment) === o.value) return;
    try {
      const r = await call<{ ticket: TicketRecord }>('tickets.payment', { id: last.ticket.id, method: o.method, machine: o.machine ?? undefined });
      setLast((cur) => (cur ? { ...cur, ticket: r.ticket } : cur));
      loadDay();
    } catch (e) {
      toast.error(errorText(e));
    }
  };

  // charged by mistake: the sale goes, and what was on it comes back to the
  // ticket to be charged properly
  const undoSale = async (t: TicketRecord) => {
    if (busy) return;
    setBusy(true);
    try {
      await call('tickets.void', { id: t.id, reason: 'Cobrada por error' });
      setLast(null);
      touched.current = Date.now();
      // back as a sale of its own, never under an id the core already knows
      saleId.current = newSaleId();
      setLines(t.lines.map((l) => ({ key: uid(), productId: l.productId ?? undefined, name: l.name, qty: l.qty, unitCents: l.unitCents, vatBp: l.vatBp })));
      toast.info(`${t.number} ${tr('borrada: sus artículos vuelven al ticket', 'deleted: its items are back on the ticket')}`);
      onSold();
      loadDay();
    } catch (e) {
      toast.error(errorText(e));
    } finally {
      setBusy(false);
    }
  };

  // the window's Enter and its buttons, once everything in it adds up
  const confirmPay = (print: boolean) => {
    if (!blocked) {
      const m = method === 'card' || (method === 'mixed' && splits.cardCents > 0) ? machine || null : null;
      finish({ method, machine: m, tendered, splits: method === 'mixed' ? splits : undefined, print, invoice });
    }
  };

  const applyPctDiscount = (pct: number) => {
    const base = lines.reduce((s, l) => s + (l.unitCents > 0 ? l.qty * l.unitCents : 0), 0);
    const off = Math.round((base * pct) / 100);
    if (off > 0) addCustom(`Descuento ${pct}%`, -off, 1);
  };

  const applyCustomDiscount = () => {
    const raw = discVal.trim();
    if (!raw) return;
    if (discMode === 'pct') {
      const pct = Number(raw.replace(',', '.').replace('%', ''));
      if (Number.isFinite(pct) && pct > 0 && pct <= 100) {
        applyPctDiscount(pct);
        setDiscVal('');
        setDiscOpen(false);
      }
    } else {
      const cents = parseMoney(raw);
      if (cents && cents > 0) {
        addCustom('Descuento', -cents, 1);
        setDiscVal('');
        setDiscOpen(false);
      }
    }
  };

  const onSearchKey = (e: ReactKey<HTMLInputElement>) => {
    // the list opens upwards with the best match next to the box
    if (e.key === 'ArrowUp') {
      e.preventDefault();
      if (query) setHi((h) => Math.min(h + 1, options.length - 1));
      else moveSel(-1);
    } else if (e.key === 'ArrowDown') {
      e.preventDefault();
      if (query) setHi((h) => Math.max(h - 1, -1));
      else moveSel(1);
    } else if (e.key === 'Enter') {
      e.preventDefault();
      if (e.repeat) return;
      const q = query.trim();
      if (!q) {
        if (performance.now() - lastAdd.current > AFTER_ADD) openPay();
        return;
      }
      const o = options[hi];
      if (o) {
        pick(o);
        return;
      }
      if (options.length) return;
      // keep what was typed or scanned visible, but selected, so the next
      // scan replaces it instead of appending to it
      e.currentTarget.select();
      toast.error(
        /^\d{6,}$/.test(q)
          ? tr(`Ningún producto tiene el código ${q}`, `No product has the code ${q}`)
          : tr('Sin resultados. Para un artículo libre escribe nombre y precio: «funda 12,50»', 'No results. For a custom item type a name and a price: "case 12.50"'),
      );
    } else if (e.key === 'Escape' && query) {
      e.preventDefault();
      setQuery('');
    } else if (!query && e.key === 'Delete') {
      e.preventDefault();
      // one press, one line: a key held down does not empty the ticket
      const t = e.repeat ? null : target();
      if (t) remove(t.key);
    } else if (!query && e.ctrlKey && e.key.toLowerCase() === 'z') {
      e.preventDefault();
      undo();
    }
  };

  useEffect(() => {
    if (!active) return;
    const onKey = (e: KeyboardEvent) => {
      if (document.querySelector('.modal-back')) return;
      if (paying) {
        const now = performance.now();
        const b = burst.current;
        if (e.key.length === 1 && !e.ctrlKey && !e.altKey && !e.metaKey) {
          if (now - b.last < SCAN_GAP) {
            b.text += e.key;
            b.fast += 1;
          } else {
            burst.current = { text: e.key, last: now, fast: 0, given };
          }
          burst.current.last = now;
        }
        if (e.key === 'Enter') {
          e.preventDefault();
          // a code scanned while the dialog is open is an item, not money:
          // it never confirms a payment
          if (b.text.length >= SCAN_MIN && b.fast >= SCAN_MIN - 1 && now - b.last < SCAN_GAP * 2) {
            const code = b.text.trim();
            burst.current = { text: '', last: 0, fast: 0, given: '' };
            setGiven(b.given);
            if (busy) {
              pendingScans.current.push(code);
            } else {
              setPaying(false);
              addScan(code);
            }
            return;
          }
          // the Enter that opened the dialog, or a scanner's trailing one
          if (e.repeat || busy || now - openedAt.current < 500) return;
          confirmPay(e.shiftKey ? !printOn : printOn);
          return;
        }
        if (busy) {
          if (e.key === 'Escape') e.preventDefault();
          return;
        }
        if (e.key === 'Escape') {
          e.preventDefault();
          setPaying(false);
        } else if (e.key === 'F1' || e.key === 'F2' || e.key === 'F3') {
          e.preventDefault();
          setMethod(e.key === 'F1' ? 'cash' : e.key === 'F2' ? 'card' : 'bizum');
        } else if (e.key === 'F5' && settings.payTransfer !== false) {
          e.preventDefault();
          setMethod('transfer');
        } else if ((method === 'card' || (method === 'mixed' && splits.cardCents > 0)) && several && cards[Number(e.key) - 1] && !(e.target as HTMLElement).closest?.('input, textarea')) {
          e.preventDefault();
          setMachine(cards[Number(e.key) - 1].id);
        } else if (method === 'cash' && !(e.target as HTMLElement).closest?.('input, textarea') && /^[\d.,]$/.test(e.key)) {
          givenRef.current?.focus();
        }
        return;
      }
      if (e.key === 'F12' || (e.ctrlKey && e.key === 'Enter')) {
        e.preventDefault();
        openPay();
        return;
      }
      if (e.key === 'F4') {
        e.preventDefault();
        setItem('add');
        return;
      }
      if (e.key === 'F6') {
        e.preventDefault();
        setPrintOn((on) => !on);
        return;
      }
      if (e.key === 'F7') {
        e.preventDefault();
        if (settings.showRecharge) openRecharge();
        return;
      }
      if (e.key === 'F8') {
        e.preventDefault();
        if (settings.showExpense) openExpense();
        return;
      }
      if (e.key === 'F9' || e.key === 'F10') {
        e.preventDefault();
        payNow(e.key === 'F9' ? 'cash' : 'card');
        return;
      }
      if (e.key === 'F2') {
        e.preventDefault();
        searchRef.current?.focus();
        return;
      }
      const typing = !!(e.target as HTMLElement).closest?.('input, textarea, select');
      if (typing) return;
      if (e.ctrlKey && e.key.toLowerCase() === 'z') {
        e.preventDefault();
        undo();
      } else if (e.key.length === 1 && !e.ctrlKey && !e.altKey && !e.metaKey) {
        searchRef.current?.focus();
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  });

  const editing = item && item !== 'add' ? lines.find((l) => l.key === item) : undefined;

  const paid = last?.ticket;
  const change = paid && paid.payment.method === 'cash' ? paid.payment.changeCents : 0;
  const printerTrouble = !!printer && printer.state !== 'ready' && printer.state !== 'none';

  return (
    <div className="sale" hidden={!active}>
      <section className="sale-main">
        <Board rows={today?.rows ?? []} settings={settings} />

        {(today?.rows.length ?? 0) <= 10 ? (
          <div className="desk-dock">
            {settings.showCounterDesk !== false && (
              <div className="desk-card">
                <div className="desk-card-head">
                  <b>{tr('Mostrador · Resumen rápido', 'Counter · Quick desk')}</b>
                </div>
                <div className="desk-stats">
                  {!hiddenSections?.has('stock') && (
                    <button type="button" className={`desk-stat${desk.lowStock > 0 ? ' warn' : ''}`} onClick={() => onGo?.('stock')}>
                      <Package size={15} />
                      <span>{tr('Bajo stock', 'Low stock')}</span>
                      <b>{desk.lowStock}</b>
                    </button>
                  )}
                  {settings.showRepairs && !hiddenSections?.has('repairs') && (
                    <button type="button" className={`desk-stat${desk.readyRepairs > 0 ? ' ok' : ''}`} onClick={() => onGo?.('repairs')}>
                      <Wrench size={15} />
                      <span>{tr('Rep. listas', 'Ready repairs')}</span>
                      <b>{desk.readyRepairs}</b>
                    </button>
                  )}
                  <button type="button" className="desk-stat" onClick={() => onGo?.('day')}>
                    <RotateCcw size={15} />
                    <span>{tr('Devolver', 'Return')}</span>
                  </button>
                </div>
              </div>
            )}
            <PartnerBanner bundle={partnerBundle} variant="desk" screen="sale" admin={admin} />
          </div>
        ) : (
          <div className="desk-dock compact">
            {settings.showCounterDesk !== false && (
              <div className="desk-mini-stats">
                {!hiddenSections?.has('stock') && (
                  <button type="button" onClick={() => onGo?.('stock')}>
                    <Package size={13} /> {desk.lowStock}
                  </button>
                )}
                {settings.showRepairs && !hiddenSections?.has('repairs') && (
                  <button type="button" onClick={() => onGo?.('repairs')}>
                    <Wrench size={13} /> {desk.readyRepairs}
                  </button>
                )}
              </div>
            )}
            <PartnerBanner bundle={partnerBundle} variant="strip" screen="sale" admin={admin} />
          </div>
        )}

        {day && <DayStrip s={day} settings={settings} />}

        <div className="bar-row">
          <div className="bar">
            <div className="bar-box">
              <Search size={22} />
              <input
                ref={searchRef}
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                onKeyDown={onSearchKey}
                role="combobox"
                aria-expanded={!!query.trim()}
                aria-controls="search-options"
                aria-activedescendant={query.trim() && options[hi] ? `opt-${hi}` : undefined}
                aria-autocomplete="list"
                placeholder={`${tr('Escribe o escanea:  funda 10', 'Type or scan:  case 10')}${settings.showExpense ? `  ·  ${tr('-pantalla 45', '-screen 45')}` : ''}${settings.showRecharge ? '  ·  recarga 10' : ''}`}
                spellCheck={false}
                autoComplete="off"
                aria-label={tr('Buscar producto', 'Search product')}
              />
              {query && (
                <button className="icon-btn" onMouseDown={keep} onClick={() => setQuery('')} aria-label={tr('Borrar', 'Clear')}>
                  <X size={18} />
                </button>
              )}
            </div>
            {query.trim() && (
              <div className="dropdown up" role="listbox" id="search-options">
                {hi < 0 && options.length > 1 && <div className="opt-hint">{tr('Hay varios: toca el que sea, o usa ↑ y Enter.', 'Several match: tap one, or use ↑ and Enter.')}</div>}
                {options.length === 0 && (
                  <div className="opt-empty">
                    {/^\d{6,}$/.test(query.trim())
                      ? tr('Ningún producto con ese código', 'No product with that code')
                      : tr('Sin resultados. Añade un precio para venderlo: «funda 10»', 'No results. Add a price to sell it: "case 10"')}
                  </div>
                )}
                {options.map((o, i) => (
                  <div
                    key={o.kind === 'product' ? `p${o.product.id}` : o.kind}
                    id={`opt-${i}`}
                    role="option"
                    aria-selected={i === hi}
                    className={`opt${i === hi ? ' hi' : ''}`}
                    onMouseDown={keep}
                    onClick={() => pick(o)}
                  >
                    {o.kind === 'product' && (
                      <>
                        {o.qty > 1 && <span className="opt-qty">{o.qty}×</span>}
                        <span className="opt-name">{o.product.name}</span>
                        {o.product.favorite && <Star size={13} className="star" />}
                        {settings.showStock !== false && o.product.stockQty !== null && o.product.stockQty !== undefined && (
                          <span className={`opt-stock${o.product.stockQty <= (o.product.minStock ?? 0) ? ' low' : ''}`}>
                            {o.product.stockQty} {o.product.unit || 'ud'}
                          </span>
                        )}
                        {o.product.barcode && <span className="opt-meta mono">{o.product.barcode}</span>}
                        <span className="opt-price">{o.product.priceCents ? eur(o.product.priceCents) : tr('Precio libre', 'Open price')}</span>
                      </>
                    )}
                    {o.kind === 'custom' && (
                      <>
                        <span className="opt-plus">
                          <Plus size={14} />
                        </span>
                        <span className="opt-name">
                          {tr('Añadir', 'Add')} «{o.name}»{o.qty > 1 ? ` ×${o.qty}` : ''}
                        </span>
                        <span className="opt-price">{eur(o.cents)}</span>
                      </>
                    )}
                    {o.kind === 'expense' && (
                      <>
                        <span className="opt-plus expense">
                          <ShoppingCart size={14} />
                        </span>
                        <span className="opt-name">
                          {tr('Gasto', 'Expense')}: {o.concept}
                        </span>
                        <span className="opt-price">{eur(-o.cents)}</span>
                      </>
                    )}
                    {o.kind === 'recharge' && (
                      <>
                        <span className="opt-plus recharge">
                          <SmartphoneCharging size={14} />
                        </span>
                        <span className="opt-name">
                          {tr('Recarga', 'Recharge')}: {settings.rechargeMachine ? machineName(settings, settings.rechargeMachine) : tr('efectivo', 'cash')}
                        </span>
                        <span className="opt-price">{eur(o.cents)}</span>
                      </>
                    )}
                    <CornerDownLeft size={14} className="opt-enter" />
                  </div>
                ))}
              </div>
            )}
          </div>
          <button className="btn-add" onMouseDown={keep} onClick={() => setItem('add')} title={tr('Añadir un artículo a mano', 'Add an item by hand')}>
            <Plus size={20} />
            <span>{tr('Artículo', 'Item')}</span>
            <kbd>F4</kbd>
          </button>
        </div>
      </section>

      <aside className="till">
        <div className="till-head">
          <h2>{lines.length ? `${count} ${count === 1 ? tr('artículo', 'item') : tr('artículos', 'items')}` : tr('Venta', 'Sale')}</h2>
          <div className="till-tools">
            <button className="icon-btn" onMouseDown={keep} onClick={() => setSeeTicket(true)} disabled={!lines.length} title={tr('Ver el ticket', 'See the ticket')} aria-label={tr('Ver el ticket', 'See the ticket')}>
              <Eye size={17} />
            </button>
            <button className="icon-btn" onMouseDown={keep} onClick={undo} disabled={!history.current.length} title={`${tr('Deshacer', 'Undo')} (Ctrl+Z)`} aria-label={tr('Deshacer', 'Undo')}>
              <Undo2 size={17} />
            </button>
            <button className="icon-btn" onMouseDown={keep} onClick={clear} disabled={!lines.length} title={tr('Vaciar', 'Clear')} aria-label={tr('Vaciar', 'Clear')}>
              <Trash2 size={17} />
            </button>
          </div>
        </div>

        {left.length > 0 && (
          <div className="fixing left">
            <History size={15} />
            <span>{tr('Lo marcado es de antes, sin cobrar', 'What is marked is from earlier, unpaid')}</span>
            <button
              className="link"
              onMouseDown={keep}
              onClick={() => {
                commit(lines.filter((l) => !left.includes(l.key)));
                setLeft([]);
              }}
            >
              {tr('Quitar', 'Remove')}
            </button>
            <button
              className="link"
              onMouseDown={keep}
              onClick={() => {
                // kept on purpose: it is not "forgotten" again a moment later
                touched.current = Date.now();
                setLeft([]);
              }}
            >
              {tr('Seguir', 'Keep it')}
            </button>
          </div>
        )}

        {fixing && (
          <div className="fixing">
            <Pencil size={15} />
            <span>
              {tr('Corrigiendo', 'Correcting')} <b className="mono">{fixing.number}</b>
            </span>
            <button className="link" onMouseDown={keep} onClick={dropFix}>
              {tr('Cancelar', 'Cancel')}
            </button>
          </div>
        )}

        <div className="till-lines" ref={linesRef}>
          {lines.length === 0 && (
            <div className="till-ad-wrap">
              <PartnerBanner bundle={partnerBundle} variant="till" screen="sale" admin={admin} />
            </div>
          )}
          {stacked.map((l) => (
            <div key={l.key} className={`ln${sel === l.key ? ' sel' : ''}${left.includes(l.key) ? ' left' : ''}`} onMouseDown={() => setSel(l.key)}>
              {flash?.key === l.key && <i className="row-flash" key={flash.n} />}
              <button
                className="ln-name"
                onMouseDown={keep}
                onClick={() => (l.repairId ? setPriceEdit(l.key) : setItem(l.key))}
                title={l.repairId ? tr('Cambiar precio', 'Change price') : tr('Cambiar nombre, precio o IVA', 'Change name, price or VAT')}
              >
                <span>{l.name}</span>
                <Pencil size={12} aria-hidden="true" />
              </button>
              <b className="ln-total">{fmt(l.qty * l.unitCents)}</b>
              <button className="ln-x" onMouseDown={keep} onClick={() => remove(l.key)} aria-label={tr('Quitar', 'Remove')}>
                <X size={15} />
              </button>
              <div className="stepper">
                <button onMouseDown={keep} onClick={() => setQty(l.key, l.qty - 1)} disabled={l.qty <= 1 || !!l.repairId} aria-label={tr('Uno menos', 'One less')}>
                  <Minus size={15} />
                </button>
                <QtyInput
                  qty={l.qty}
                  onChange={(n) => setQty(l.key, n)}
                  onExit={() => searchRef.current?.focus()}
                  onElse={(text) => {
                    setQuery(text);
                    searchRef.current?.focus();
                  }}
                  disabled={!!l.repairId}
                />
                <button onMouseDown={keep} onClick={() => setQty(l.key, l.qty + 1)} disabled={l.qty >= 999 || !!l.repairId} aria-label={tr('Uno más', 'One more')}>
                  <Plus size={15} />
                </button>
              </div>
              <div className="ln-price">
                {priceEdit === l.key ? (
                  <PriceInput
                    cents={l.unitCents}
                    onDone={(c) => {
                      setPriceEdit(null);
                      if (c !== null && c !== l.unitCents) setPrice(l.key, c);
                      searchRef.current?.focus();
                    }}
                  />
                ) : (
                  <button className={`price-btn${l.unitCents === 0 ? ' zero' : ''}`} onClick={() => setPriceEdit(l.key)} title={tr('Toca para cambiar el precio', 'Tap to change the price')}>
                    {fmt(l.unitCents)}
                    <Pencil size={12} className="price-edit" aria-hidden="true" />
                  </button>
                )}
              </div>
              {(l.repairId || l.vatBp !== settings.defaultVatBp) && (
                <small className="ln-note">
                  {l.repairId && tr('Reparación', 'Repair')}
                  {l.repairId && l.vatBp !== settings.defaultVatBp && ' · '}
                  {l.vatBp !== settings.defaultVatBp && `IVA ${rate(l.vatBp)}`}
                </small>
              )}
            </div>
          ))}

          {!lines.length && paid && (
            <div className="done">
              <span className="done-check">
                <Check size={26} strokeWidth={3} />
              </span>
              <strong>{eur(paid.totalCents)}</strong>
              <span className="muted mono">{paid.number}</span>
              <div className="done-pay" role="radiogroup" aria-label={tr('Pagado con', 'Paid with')}>
                {payOptions(settings, paid.payment).map((o) => (
                  <button key={o.value} role="radio" aria-checked={payValue(paid.payment) === o.value} className={payValue(paid.payment) === o.value ? 'on' : ''} onMouseDown={keep} onClick={() => changePay(o)}>
                    {o.label}
                  </button>
                ))}
              </div>
              {change > 0 && (
                <div className="done-change">
                  <span>{tr('Cambio', 'Change')}</span>
                  <strong>{eur(change)}</strong>
                </div>
              )}
              <div className="done-actions">
                {!noPrinter && (
                  <button className="btn" onMouseDown={keep} onClick={() => reprint(paid.id, !!last?.printed).then(() => setLast((cur) => (cur ? { ...cur, printed: true } : cur)))}>
                    <Printer size={16} />
                    {last?.printed ? tr('Copia', 'Copy') : tr('Imprimir', 'Print')}
                  </button>
                )}
                <button className="btn" onMouseDown={keep} onClick={() => setSharing(paid)} title={tr('Enviar por WhatsApp, email o PDF', 'Send by WhatsApp, email or PDF')}>
                  <Send size={16} />
                  {tr('Enviar', 'Send')}
                </button>
                {(admin || settings.bookStaffDelete) && paid.kind === 'sale' && paid.lines.every((l) => !l.repairId) && (
                  <button className="btn" onMouseDown={keep} onClick={() => undoSale(paid)} disabled={busy} title={tr('Cobrada por error: se borra y sus artículos vuelven al ticket', 'Charged by mistake: it is deleted and its items come back to the ticket')}>
                    <Undo2 size={16} />
                    {tr('Deshacer', 'Undo')}
                  </button>
                )}
              </div>
            </div>
          )}

          {!lines.length && !paid && (
            <div className="till-empty">
              <ScanBarcode size={30} />
              <p>{tr('Escribe o escanea abajo.', 'Type or scan below.')}</p>
            </div>
          )}
        </div>

        <div className="till-foot">
          {lines.length > 0 && !negative && (
            <div className="discount-bar">
              <Tag size={13} />
              {[5, 10, 15].map((pct) => (
                <button key={pct} type="button" onMouseDown={keep} onClick={() => applyPctDiscount(pct)}>
                  −{pct}%
                </button>
              ))}
              {discOpen ? (
                <span className="discount-custom">
                  <button type="button" onMouseDown={keep} onClick={() => setDiscMode(discMode === 'pct' ? 'eur' : 'pct')}>
                    {discMode === 'pct' ? '%' : '€'}
                  </button>
                  <input
                    autoFocus
                    value={discVal}
                    inputMode="decimal"
                    placeholder={discMode === 'pct' ? '20' : '5,00'}
                    onChange={(e) => setDiscVal(e.target.value)}
                    onKeyDown={(e) => {
                      if (e.key === 'Enter') {
                        e.preventDefault();
                        applyCustomDiscount();
                      } else if (e.key === 'Escape') {
                        setDiscOpen(false);
                      }
                    }}
                  />
                  <button type="button" className="ok" onMouseDown={keep} onClick={applyCustomDiscount}>
                    <Check size={12} />
                  </button>
                </span>
              ) : (
                <button type="button" onMouseDown={keep} onClick={() => setDiscOpen(true)}>
                  {tr('Otro', 'Custom')}
                </button>
              )}
            </div>
          )}
          <div className="till-total">
            <span>{tr('Total', 'Total')}</span>
            <strong>{eur(total)}</strong>
          </div>
          {negative && <p className="form-error">{tr('El total es negativo: revisa los descuentos.', 'The total is negative: check the discounts.')}</p>}

          {noPrinter ? (
            <button className="print-row" onMouseDown={keep} onClick={onSetupPrinter} disabled={!onSetupPrinter}>
              <Printer size={17} />
              <span>{tr('Sin impresora: las ventas se guardan sin imprimir', 'No printer: sales are saved without printing')}</span>
            </button>
          ) : (
            <button className={`print-row${printOn ? ' on' : ''}`} role="switch" aria-checked={printOn} onMouseDown={keep} onClick={() => setPrintOn(!printOn)} title="F6">
              <Printer size={17} />
              <span>
                {printOn ? tr('Imprimir ticket', 'Print the ticket') : tr('Sin imprimir', 'No printing')}
                {(printerTrouble || lastFailed) && <small> · {lastFailed ? tr('el último no salió', 'the last one failed') : printerStateText(printer!.state)}</small>}
              </span>
              <i className="switch" aria-hidden="true" />
            </button>
          )}

          {lines.length > 0 && ticketOptsOpen && (
            <div className="ticket-quick-tray">
              <div className="ticket-opts-head">
                <span>{tr('Opciones de este ticket', 'This ticket options')}</span>
                <div className="row-gap">
                  {hasTicketOverrides && (
                    <button
                      type="button"
                      className="link"
                      onMouseDown={keep}
                      onClick={() => {
                        setSaleVatView('');
                        setSaleDocTitle('');
                        setSaleNameOnly(!!settings.ticketNameOnly);
                      }}
                    >
                      {tr('Restablecer', 'Reset')}
                    </button>
                  )}
                  <button
                    type="button"
                    className="icon-btn sm"
                    onMouseDown={keep}
                    onClick={() => setTicketOptsOpen(false)}
                    aria-label={tr('Cerrar', 'Close')}
                  >
                    <X size={14} />
                  </button>
                </div>
              </div>
              <Segmented
                value={saleVatView}
                onChange={(v) => {
                  if (settings.verifactu === 'off') setSaleVatView(v as '' | 'full' | 'note' | 'none');
                }}
                options={[
                  { value: '', label: tr('Ajustes', 'Default') },
                  { value: 'full', label: tr('Desglose', 'Full VAT') },
                  { value: 'note', label: tr('IVA incl.', 'VAT incl.') },
                  { value: 'none', label: tr('Sin IVA', 'No VAT') },
                ]}
              />
              {settings.verifactu !== 'off' && (
                <small className="muted">{tr('VERI*FACTU activo: el desglose de IVA es obligatorio.', 'VERI*FACTU active: VAT breakdown is required.')}</small>
              )}
              <input
                value={saleDocTitle}
                onChange={(e) => setSaleDocTitle(e.target.value)}
                maxLength={40}
                placeholder={tr('Título (Ticket, Recibo, Albarán, Presupuesto…)', 'Title (Ticket, Receipt, Albarán, Quote…)')}
              />
              <label className="bill-check">
                <input type="checkbox" checked={saleNameOnly} onChange={(e) => setSaleNameOnly(e.target.checked)} />
                {tr('Solo nombre de la tienda (sin NIF, dirección, teléfono ni logo)', 'Shop name only (no NIF, address, phone or logo)')}
              </label>
            </div>
          )}

          {lines.length > 0 && (
            <div className="till-client-row">
              {!hiddenSections?.has('invoices') && (
                <button
                  type="button"
                  className={`client-chip${hasCustomer || billA4 || wantBill ? ' on' : ''}`}
                  onMouseDown={keep}
                  onClick={() => openPay(method, true)}
                  disabled={busy}
                  title={tr('Añadir datos del cliente o emitir factura', 'Add customer details or issue an invoice')}
                >
                  <UserRound size={15} />
                  <span>
                    {hasCustomer
                      ? [customer.name.trim(), customer.nif.trim() || customer.phone?.trim()].filter(Boolean).join(' · ')
                      : wantBill || billA4
                        ? tr('Factura (empresa fiscal)', 'Invoice (billing company)')
                        : tr('Cliente / Factura (opcional)', 'Customer / Invoice (optional)')}
                    {billA4 && ' · A4'}
                  </span>
                </button>
              )}
              <button
                type="button"
                className={`client-chip compact${isAlbaran ? ' on' : ''}`}
                onMouseDown={keep}
                onClick={toggleAlbaran}
                disabled={busy}
                title={tr('Albarán: solo nombre de la tienda, sin datos fiscales ni de contacto', 'Delivery note: shop name only, no tax or contact details')}
              >
                <FileText size={15} />
                <span>{tr('Albarán', 'Albarán')}</span>
              </button>
              <button
                type="button"
                className={`client-chip compact${ticketOptsOpen || hasTicketOverrides ? ' on' : ''}`}
                onMouseDown={keep}
                onClick={() => setTicketOptsOpen((v) => !v)}
                disabled={busy}
                title={tr('Personalizar IVA, título o datos en este ticket', 'Customize VAT, title or details on this ticket')}
              >
                <SlidersHorizontal size={14} />
                <span>{tr('Ticket', 'Ticket')}</span>
              </button>
              {(hasCustomer || billA4 || wantBill) && !hiddenSections?.has('invoices') && (
                <button
                  type="button"
                  className="icon-btn sm"
                  onMouseDown={keep}
                  onClick={() => {
                    setCustomer({ name: '', nif: '', address: '', phone: '', email: '' });
                    setBillA4(false);
                    setWantBill(false);
                    setInvoice(false);
                  }}
                  title={tr('Quitar datos del cliente', 'Clear customer details')}
                  aria-label={tr('Quitar datos del cliente', 'Clear customer details')}
                >
                  <X size={14} />
                </button>
              )}
            </div>
          )}

          <div className={`tender${lines.length && !negative ? '' : ' off'}`}>
            <span>{tr('Entrega', 'Given')}</span>
            {quick(total, 3).map((c) => (
              <button key={c} onMouseDown={keep} onClick={() => payNow('cash', c)} disabled={!lines.length || busy || negative} title={tr('Con este billete: se ve el cambio', 'With this note: shows the change')}>
                {fmt(c).replace(',00', '')} €
              </button>
            ))}
            <button className="tender-more" onMouseDown={keep} onClick={() => openPay()} disabled={!lines.length || busy || negative} title={tr('Otra cantidad, factura con datos del cliente…', 'Another amount, invoice with customer details…')}>
              {tr('Más', 'More')}
              <kbd>F12</kbd>
            </button>
          </div>

          <div className={`pay-grid${settings.payBizum ? ' three' : ''}`}>
            <button className="pay-btn pay-cash" onMouseDown={keep} onClick={() => payNow('cash')} disabled={!lines.length || busy || negative}>
              <Banknote size={26} />
              <span>{tr('Efectivo', 'Cash')}</span>
              <kbd>F9</kbd>
            </button>
            <button className="pay-btn pay-card" onMouseDown={keep} onClick={() => payNow('card')} disabled={!lines.length || busy || negative}>
              <CreditCard size={26} />
              <span>{tr('Tarjeta', 'Card')}</span>
              <kbd>F10</kbd>
            </button>
            {settings.payBizum && (
              <button className="pay-btn pay-bizum" onMouseDown={keep} onClick={() => payNow('bizum')} disabled={!lines.length || busy || negative}>
                <Smartphone size={26} />
                <span>Bizum</span>
              </button>
            )}
          </div>
          {(settings.showRecharge || settings.showExpense) && (
            <div className={`pay-grid low${settings.showRecharge && settings.showExpense ? '' : ' one'}`}>
              {settings.showRecharge && (
                <button className="pay-btn pay-recharge" onMouseDown={keep} onClick={openRecharge}>
                  <SmartphoneCharging size={21} />
                  <span>{tr('Recarga', 'Recharge')}</span>
                  <kbd>F7</kbd>
                </button>
              )}
              {settings.showExpense && (
                <button className="pay-btn pay-expense" onMouseDown={keep} onClick={openExpense}>
                  <ShoppingCart size={21} />
                  <span>{tr('Gasto', 'Expense')}</span>
                  <kbd>F8</kbd>
                </button>
              )}
            </div>
          )}
        </div>
      </aside>

      {paying && (
        <div className="pay-back" onMouseDown={() => !busy && setPaying(false)}>
          <div className="pay" onMouseDown={(e) => e.stopPropagation()} role="dialog" aria-modal="true" aria-label={tr('Cobrar', 'Charge')} ref={payRef}>
            <div className="pay-head">
              <h2>{tr('Cobrar', 'Charge')}</h2>
              {method === 'cash' && till === null && (
                <div className="till-note">
                  <Wallet size={17} />
                  <span>{tr('Caja cerrada', 'Till closed')}</span>
                  <div className="money-input">
                    <input
                      value={float}
                      onChange={(e) => setFloat(e.target.value)}
                      onKeyDown={(e) => {
                        if (e.key !== 'Enter') return;
                        e.preventDefault();
                        e.stopPropagation();
                        openTill();
                      }}
                      inputMode="decimal"
                      placeholder={tr('Fondo', 'Float')}
                      aria-label={tr('Fondo inicial', 'Starting float')}
                    />
                    <span>€</span>
                  </div>
                  <button className="btn sm" onMouseDown={keep} onClick={openTill} disabled={opening || floatCents === null || floatCents < 0}>
                    {tr('Abrir caja', 'Open till')}
                  </button>
                </div>
              )}
              <button className="icon-btn" onMouseDown={keep} onClick={() => setPaying(false)} disabled={busy} aria-label={tr('Cerrar', 'Close')}>
                <X size={18} />
              </button>
            </div>
            <div className="pay-body">
              <div className="pay-total">
                <span>{tr('Total a cobrar', 'Amount due')}</span>
                <strong>{eur(total)}</strong>
              </div>
              <div className="methods">
                {METHODS.filter((m) => m.id !== 'transfer' || settings.payTransfer !== false).map((m) => (
                  <button key={m.id} className={`method${method === m.id ? ' on' : ''}`} onMouseDown={keep} onClick={() => {
                    setMethod(m.id);
                    if (m.id === 'mixed' && splitSum === 0) {
                      splitCashAuto.current = true;
                      setSplitText({ cash: fmt(total), card: '', bizum: '', transfer: '' });
                    }
                  }}>
                    <m.icon size={20} />
                    <span>{m.label()}</span>
                    {m.key && <kbd>{m.key}</kbd>}
                  </button>
                ))}
              </div>
              {method === 'cash' ? (
                <div className="cash">
                  <label className="field">
                    <span className="field-label">{tr('Entregado por el cliente', 'Received from the customer')}</span>
                    <div className="money-input big">
                      <input ref={givenRef} autoFocus value={given} onChange={(e) => setGiven(e.target.value)} placeholder={fmt(total)} inputMode="decimal" />
                      <span>€</span>
                    </div>
                  </label>
                  <div className="quick">
                    <button className={given === '' ? 'on' : ''} onMouseDown={keep} onClick={() => setGiven('')}>
                      {tr('Exacto', 'Exact')}
                    </button>
                    {quick(total).map((c) => (
                      <button key={c} className={tendered === c ? 'on' : ''} onMouseDown={keep} onClick={() => setGiven(fmt(c))}>
                        {eur(c)}
                      </button>
                    ))}
                  </div>
                  {badAmount || tooMuch ? (
                    <div className="change short">
                      <span>{tooMuch ? tr('Importe demasiado alto', 'Amount too high') : tr('Importe no válido', 'Invalid amount')}</span>
                      <strong>{given}</strong>
                    </div>
                  ) : (
                    <div className={`change${short ? ' short' : ''}`}>
                      <span>{short ? tr('Falta', 'Still due') : tr('Cambio', 'Change')}</span>
                      <strong>{eur(short ? total - (tendered ?? 0) : preview?.payment?.changeCents ?? 0)}</strong>
                    </div>
                  )}
                </div>
              ) : method === 'mixed' ? (
                <div className="split-box">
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
                                onMouseDown={keep}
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
                  <div className={`change${splitBad ? ' short' : ''}`}>
                    <span>{splitBad ? tr('Diferencia por repartir', 'Remaining') : tr('Cuadrado', 'Balanced')}</span>
                    <strong>{eur(total - splitSum)}</strong>
                  </div>
                  {splits.cardCents > 0 && several && (
                    <div className="ways" role="radiogroup" aria-label={tr('¿Con qué máquina?', 'Which machine?')}>
                      {cards.map((m, i) => (
                        <button key={m.id} role="radio" aria-checked={machine === m.id} className={`way${machine === m.id ? ' on' : ''}`} onMouseDown={keep} onClick={() => setMachine(m.id)}>
                          <CreditCard size={18} />
                          <span>{m.name}</span>
                          <kbd>{i + 1}</kbd>
                        </button>
                      ))}
                    </div>
                  )}
                </div>
              ) : (
                <>
                  <p className="pay-note">
                    {method === 'card'
                      ? tr('Cobra en el datáfono y confirma aquí.', 'Take the payment on the card terminal, then confirm here.')
                      : method === 'transfer'
                        ? tr('Confirma que el cliente ha hecho la transferencia bancaria.', 'Confirm the customer sent the bank transfer.')
                        : tr('Comprueba que el Bizum ha llegado y confirma.', 'Check that the Bizum payment has arrived, then confirm.')}
                  </p>
                  {method === 'card' && several && (
                    <div className="ways" role="radiogroup" aria-label={tr('¿Con qué máquina?', 'Which machine?')}>
                      {cards.map((m, i) => (
                        <button key={m.id} role="radio" aria-checked={machine === m.id} className={`way${machine === m.id ? ' on' : ''}`} onMouseDown={keep} onClick={() => setMachine(m.id)}>
                          <CreditCard size={18} />
                          <span>{m.name}</span>
                          <kbd>{i + 1}</kbd>
                        </button>
                      ))}
                    </div>
                  )}
                </>
              )}
              {invoice ? (
                <div className="customer">
                  <div className="customer-head">
                    <b>{tr('Cliente / Factura', 'Customer / Invoice')}</b>
                    {!overLimit && (
                      <button
                        className="link"
                        onMouseDown={keep}
                        onClick={() => {
                          setInvoice(false);
                          setBillA4(false);
                          setWantBill(false);
                          setCustomer({ name: '', nif: '', address: '', phone: '', email: '' });
                        }}
                      >
                        {tr('Quitar', 'Remove')}
                      </button>
                    )}
                  </div>
                  <p className="pay-hint">
                    {overLimit
                      ? service
                        ? tr('Con una reparación, más de 400 €: hace falta una factura con nombre y NIF.', 'With a repair, over 400 EUR: needs a full invoice with name and NIF.')
                        : tr('Más de 3.000 €: hace falta una factura con nombre y NIF.', 'Over 3,000 EUR: needs a full invoice with name and NIF.')
                      : tr('Todos los campos son opcionales. Pon NIF solo si el cliente pide factura completa.', 'All fields are optional. Add a NIF only if the customer requests a full invoice.')}
                  </p>
                  <div className="grid2">
                    <Field label={tr('Nombre / Razón social', 'Name / Company')}>
                      <div className="bill-suggest">
                        <input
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
                                  setCustomer({
                                    name: k.name,
                                    nif: k.nif,
                                    address: k.address,
                                    phone: k.phone ?? '',
                                    email: k.email ?? '',
                                  });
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
                    <Field label={tr('Documento (opcional)', 'ID document (optional)')} error={nifBad ? tr('Revisa el NIF', 'Check the NIF') : undefined} hint={nifWarn ? tr('Formato no español (se permite)', 'Non-Spanish format (allowed)') : undefined}>
                      <div className="doc-combo">
                        <select value={customer.docType || 'DNI/NIE'} onChange={(e) => setCustomer({ ...customer, docType: e.target.value })}>
                          <option value="DNI/NIE">DNI/NIE</option>
                          <option value="Pasaporte">{tr('Pasaporte', 'Passport')}</option>
                          <option value="CIF/VAT">CIF/VAT</option>
                          <option value="Otro">{tr('Otro', 'Other')}</option>
                        </select>
                        <input value={customer.nif} onChange={(e) => setCustomer({ ...customer, nif: e.target.value.toUpperCase() })} maxLength={32} placeholder="B12345674 / AB-994021" />
                      </div>
                    </Field>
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
                    <input value={customer.address} onChange={(e) => setCustomer({ ...customer, address: e.target.value })} maxLength={200} />
                  </Field>
                  {!overLimit && !nifTrim && !billA4 && !!(settings.billCompanyName?.trim() || settings.billLegalName?.trim() || settings.billNif?.trim()) && (
                    <label className="bill-check">
                      <input type="checkbox" checked={wantBill} onChange={(e) => setWantBill(e.target.checked)} />
                      {tr('Emitir como factura (con datos de empresa de facturación)', 'Issue as invoice (use billing company details)')}
                    </label>
                  )}
                  {settings.invoicePrinter && (
                    <label className="bill-check">
                      <input type="checkbox" checked={billA4} onChange={(e) => setBillA4(e.target.checked)} />
                      {tr('Imprimir como factura en hoja A4', 'Print as A4 invoice sheet')}
                    </label>
                  )}
                </div>
              ) : (
                <button className="link invoice-link" onMouseDown={keep} onClick={() => setInvoice(true)}>
                  {tr('+ Añadir cliente o factura (opcional)', '+ Add customer or invoice (optional)')}
                </button>
              )}
              <div className="ticket-opts-box">
                <div className="ticket-opts-head">
                  <span>{tr('Personalizar este ticket', 'Customize this ticket')}</span>
                </div>
                <Segmented
                  value={saleVatView}
                  onChange={(v) => {
                    if (settings.verifactu === 'off') setSaleVatView(v as '' | 'full' | 'note' | 'none');
                  }}
                  options={[
                    { value: '', label: tr('Ajustes', 'Default') },
                    { value: 'full', label: tr('Desglose', 'Full VAT') },
                    { value: 'note', label: tr('IVA incl.', 'VAT incl.') },
                    { value: 'none', label: tr('Sin IVA', 'No VAT') },
                  ]}
                />
                <input
                  value={saleDocTitle}
                  onChange={(e) => setSaleDocTitle(e.target.value)}
                  maxLength={40}
                  placeholder={tr('Título opcional (Ticket, Recibo, Albarán, Nota…)', 'Optional title (Ticket, Receipt, Albarán, Note…)')}
                />
                <div className="row-gap">
                  <button
                    type="button"
                    className={`btn sm${isAlbaran ? ' btn-primary' : ''}`}
                    onMouseDown={keep}
                    onClick={toggleAlbaran}
                  >
                    {tr('Albarán (solo nombre)', 'Albarán (name only)')}
                  </button>
                </div>
                <label className="bill-check">
                  <input type="checkbox" checked={saleNameOnly} onChange={(e) => setSaleNameOnly(e.target.checked)} />
                  {tr('Solo nombre de la tienda (sin NIF, dirección, teléfono ni logo)', 'Shop name only (no NIF, address, phone or logo)')}
                </label>
              </div>
            </div>
            <div className="pay-actions">
              {noPrinter ? (
                <>
                  <button className="btn btn-primary btn-xl" disabled={busy || blocked} onMouseDown={keep} onClick={() => confirmPay(false)}>
                    <Save size={20} />
                    {busy ? tr('Guardando…', 'Saving…') : tr('Guardar venta', 'Save the sale')}
                    <kbd className="on-dark">Enter</kbd>
                  </button>
                  <p className="pay-hint">
                    {tr('No hay impresora configurada: la venta se guarda y se puede imprimir después desde Hoy.', 'No printer is set up: the sale is saved and can be printed later from Today.')}
                    {onSetupPrinter && (
                      <>
                        {' '}
                        <button className="link" onMouseDown={keep} onClick={onSetupPrinter}>
                          {tr('Configurar impresora', 'Set up printer')}
                        </button>
                      </>
                    )}
                  </p>
                </>
              ) : (
                <>
                  <button className="btn btn-primary btn-xl" disabled={busy || blocked} onMouseDown={keep} onClick={() => confirmPay(printOn)}>
                    {printOn ? <Printer size={20} /> : <Save size={20} />}
                    {busy ? tr('Guardando…', 'Saving…') : printOn ? tr('Cobrar e imprimir', 'Charge and print') : tr('Cobrar sin imprimir', 'Charge without printing')}
                    <kbd className="on-dark">Enter</kbd>
                  </button>
                  <button className="btn btn-ghost" disabled={busy || blocked} onMouseDown={keep} onClick={() => confirmPay(!printOn)}>
                    {printOn ? tr('Cobrar sin imprimir', 'Charge without printing') : tr('Cobrar e imprimir', 'Charge and print')}
                    <kbd>Shift+Enter</kbd>
                  </button>
                </>
              )}
            </div>
          </div>
        </div>
      )}

      {choosing && <MachinePick machines={cards} first={firstCard} cents={total} onPick={pickMachine} onClose={noPick} />}
      {sharing && <ShareDialog ticketId={sharing.id} number={sharing.number} onClose={() => setSharing(null)} />}
      {seeTicket && preview && (
        <Modal title={tr('Así saldrá el ticket', 'This is how the ticket will look')} onClose={() => setSeeTicket(false)}>
          <div className="see-ticket">
            <Paper lines={preview.lines} logo={logo} cols={settings.columns} modern={settings.ticketStyle !== 'classic'} nameFont={settings.ticketFont} />
          </div>
          {previewErr && <p className="form-error">{previewErr}</p>}
        </Modal>
      )}
      {recharge !== null && (
        <RechargeModal
          settings={settings}
          cents={recharge}
          onSave={saveEntry}
          onClose={() => {
            setRecharge(null);
            searchRef.current?.focus();
          }}
        />
      )}
      {expense !== null && (
        <ExpenseModal
          initial={expense}
          settings={settings}
          onSave={saveEntry}
          onClose={() => {
            setExpense(null);
            searchRef.current?.focus();
          }}
        />
      )}
      {clock && (
        <ClockModal
          last={clock.last}
          onCancel={() => setClock(null)}
          onConfirm={() => {
            const c = clock.charge;
            setClock(null);
            finish(c, true);
          }}
        />
      )}
      {item && (item === 'add' || editing) && (
        <ItemDialog
          line={editing ? toDraft(editing) : undefined}
          products={products}
          defaultVat={settings.defaultVatBp}
          customVatRates={settings.customVatRates}
          admin={admin}
          onCatalogue={onCatalogue}
          onClose={() => {
            setItem(null);
            searchRef.current?.focus();
          }}
          onRemove={
            editing
              ? () => {
                  remove(editing.key);
                  setItem(null);
                  searchRef.current?.focus();
                }
              : undefined
          }
          onDone={(d) => {
            if (editing) changeLine(editing.key, d);
            else addMany([d]);
            setItem(null);
            searchRef.current?.focus();
          }}
        />
      )}
    </div>
  );
}
