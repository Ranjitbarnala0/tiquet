import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { BadgeCheck, CreditCard, Download, FileText, FolderOpen, HardDrive, History, ImagePlus, LifeBuoy, Mail, Network, Printer, ReceiptText, RefreshCw, ScanSearch, ShoppingBag, Store, Trash2, Users as UsersIcon, Wrench } from 'lucide-react';
import { call, native } from './api';
import { dateTime, fmt, parseMoney, parseVatRates, rate } from './format';
import { errorText, printerStateText, tr, warningText, type Lang } from './i18n';
import type { LicenseState } from './License';
import { LanTab } from './Lan';
import { loadImage, rasterize, type LogoMode } from './logo';
import { DayCells, MachinesTab } from './MachinesTab';
import { Paper } from './Paper';
import { SheetView, type Sheet } from './Sheets';
import { useToast } from './toast';
import type { SettingsTab } from './Shell';
import type { Logo, MailConfig, PLine, PortEntry, PrinterEntry, Preview, Settings, User, UserRow } from './types';
import { spanishNif } from './nif';
import type { Updates } from './Update';
import { printerLabel, usePrinterStatus } from './usePrinter';
import { Field, Modal, Segmented, Toggle } from './ui';
import { Users } from './Users';
import { VerifactuTab } from './Verifactu';

interface BackupStatus {
  dir: string;
  defaultDir: string;
  last: string | null;
  lastPath: string | null;
  error: string | null;
  dataDir: string;
  logPath: string | null;
}

interface BackupFile {
  path: string;
  name: string;
  bytes: number;
  modified: string;
}

interface Restored {
  safetyCopy: string;
  missing: { first: string; last: string }[];
}

const size = (b: number) => (b < 1_000_000 ? `${Math.max(1, Math.round(b / 1000))} KB` : `${(b / 1_000_000).toLocaleString('es-ES', { maximumFractionDigits: 1 })} MB`);

const CODEPAGES = [
  { id: 'cp858', label: () => tr('PC858 · Europa con € (recomendado)', 'PC858 · Western Europe with € (recommended)') },
  { id: 'cp1252', label: () => 'Windows-1252' },
  { id: 'cp850', label: () => tr('PC850 · sin símbolo €', 'PC850 · no € sign') },
  { id: 'ascii', label: () => tr('Sin acentos (máxima compatibilidad)', 'No accents (works everywhere)') },
];

interface Props {
  onRestored: () => void;
  onDirty: (dirty: boolean) => void;
  request: { tab: SettingsTab; n: number };
  settings: Settings;
  onSaved: (s: Settings) => void;
  logo: Logo | null;
  onLogo: () => void;
  lang: Lang;
  onLang: (l: Lang) => void;
  version: string;
  updates: Updates;
  me: User;
  onMe: (u: User) => void;
  licenseState?: LicenseState | null;
}

export function SettingsScreen({ onRestored, onDirty, request, settings, onSaved, logo, onLogo, lang, onLang, version, updates, me, onMe, licenseState }: Props) {
  const toast = useToast();
  const [d, setD] = useState<Settings>(settings);
  const [tab, setTab] = useState<SettingsTab>(request.tab);
  const [preview, setPreview] = useState<PLine[] | null>(null);
  const [printers, setPrinters] = useState<PrinterEntry[] | null>(null);
  const [ports, setPorts] = useState<PortEntry[] | null>(null);
  const [users, setUsers] = useState<UserRow[] | null>(null);
  const { status: printerStatus, refresh: refreshStatus } = usePrinterStatus(tab === 'printer', printerLabel(settings));

  useEffect(() => setTab(request.tab), [request]);
  const [backup, setBackup] = useState<BackupStatus | null>(null);
  const [files, setFiles] = useState<BackupFile[] | null>(null);
  const [restoring, setRestoring] = useState<BackupFile | null>(null);
  const [restored, setRestored] = useState<Restored | null>(null);
  const [busy, setBusy] = useState('');
  const [img, setImg] = useState<HTMLImageElement | null>(null);
  const [logoSize, setLogoSize] = useState(55);
  const [logoMode, setLogoMode] = useState<LogoMode>('logo');
  const [logoLight, setLogoLight] = useState(0);
  const [floatText, setFloatText] = useState(settings.floatCents ? fmt(settings.floatCents) : '');
  useEffect(() => {
    if (parseMoney(floatText || '0', 999_999_999) !== d.floatCents) setFloatText(d.floatCents ? fmt(d.floatCents) : '');
  }, [d.floatCents]);
  const fileRef = useRef<HTMLInputElement>(null);

  const dirty = JSON.stringify(d) !== JSON.stringify(settings);
  useEffect(() => onDirty(dirty), [dirty, onDirty]);
  useEffect(() => () => onDirty(false), [onDirty]);
  const set = <K extends keyof Settings>(k: K, v: Settings[K]) => setD((prev) => ({ ...prev, [k]: v }));

  useEffect(() => {
    const t = setTimeout(() => {
      call<Preview>('sale.preview', { sample: true, settings: d })
        .then((p) => setPreview(p.lines))
        .catch((e) => toast.error(errorText(e)));
    }, 120);
    return () => clearTimeout(t);
  }, [d, logo, toast]);

  // on the Reparaciones tab, the receipt a customer gets for a repair
  const [resguardo, setResguardo] = useState<PLine[] | null>(null);
  const [shopPreview, setShopPreview] = useState<'ticket' | 'a4'>('ticket');
  useEffect(() => {
    if (tab !== 'repairs') return;
    const t = setTimeout(() => {
      call<{ resguardo: PLine[] }>('repairs.preview', { sample: true, settings: d })
        .then((p) => setResguardo(p.resguardo))
        .catch(() => {});
    }, 150);
    return () => clearTimeout(t);
  }, [tab, d, logo]);

  // on the Facturas tab (or Comercio when viewing A4) the sample is an A4 bill
  const [sheets, setSheets] = useState<Sheet[]>([]);
  useEffect(() => {
    if (tab !== 'bills' && !(tab === 'shop' && shopPreview === 'a4')) return;
    const t = setTimeout(() => {
      call<{ sheets: Sheet[] }>('invoices.preview', { sample: true, settings: d, payment: { method: 'card' } })
        .then((p) => setSheets(p.sheets))
        .catch(() => {});
    }, 150);
    return () => clearTimeout(t);
  }, [tab, shopPreview, d, logo]);

  // looks for the receipt printer among those installed; the choice still
  // has to be saved
  const detect = async () => {
    try {
      const r = await call<{ best: string | null; columns: number; candidates: string[] }>('printers.detect');
      loadPrinters();
      if (r.best) {
        set('printerName', r.best);
        set('printerKind', 'windows');
        toast.ok(`${tr('Encontrada', 'Found')}: ${r.best}. ${tr('Guarda los ajustes para usarla.', 'Save the settings to use it.')}`);
      } else if (r.candidates.length > 1) {
        toast.info(`${tr('Hay varias que podrían ser de tickets', 'Several could be receipt printers')}: ${r.candidates.join(', ')}. ${tr('Elige una en la lista.', 'Pick one from the list.')}`);
      } else {
        toast.info(tr('No se encontró ninguna impresora de tickets. Conéctala, enciéndela e instala su driver en Windows.', 'No receipt printer found. Connect it, switch it on and install its driver in Windows.'));
      }
    } catch (e) {
      toast.error(errorText(e));
    }
  };

  const loadPrinters = useCallback(() => {
    call<{ printers: PrinterEntry[]; ports: PortEntry[] }>('printers.list')
      .then((r) => {
        setPrinters(r.printers);
        setPorts(r.ports);
      })
      .catch((e) => toast.error(errorText(e)));
  }, [toast]);

  // a receipt printer gets raw tickets; any other prints them as a document
  const pickPrinter = (name: string) => {
    const p = printers?.find((x) => x.name === name);
    setD((prev) => ({ ...prev, printerName: name, printerKind: p ? (p.receipt ? 'windows' : 'document') : prev.printerKind }));
  };

  // Papel automático, worked out as the core does on saving: a USB receipt
  // printer's paper from its driver or name, a network or Bluetooth one
  // 58 mm, which prints right on any roll; a page keeps its width
  const autoColumns = useCallback(
    (s: Settings): number => {
      if (s.printerKind === 'windows') {
        const p = printers?.find((x) => x.name === s.printerName);
        return p ? (p.columns ?? 32) : s.columns;
      }
      if (s.printerKind === 'network') return s.printerHost.trim() ? 32 : s.columns;
      if (s.printerKind === 'serial') return s.printerCom.trim() ? 32 : s.columns;
      return s.columns;
    },
    [printers],
  );

  useEffect(() => {
    if (!d.paperAuto) return;
    const c = autoColumns(d);
    if (c !== d.columns) setD((prev) => ({ ...prev, columns: c }));
  }, [d, autoColumns]);

  useEffect(() => {
    if (tab !== 'data') return;
    call<UserRow[]>('users.list')
      .then(setUsers)
      .catch(() => setUsers([]));
  }, [tab]);

  const loadBackup = useCallback(() => {
    call<BackupStatus>('backup.status')
      .then(setBackup)
      .catch((e) => toast.error(errorText(e)));
    call<BackupFile[]>('backup.list')
      .then(setFiles)
      .catch((e) => toast.error(errorText(e)));
  }, [toast]);

  const wipe = async () => {
    if (busy) return;
    setBusy('wipe');
    try {
      const r = await call<{ deleted: number }>('training.wipe');
      toast.ok(tr(`${r.deleted} tickets de prueba borrados`, `${r.deleted} practice tickets deleted`));
    } catch (e) {
      toast.error(errorText(e));
    } finally {
      setBusy('');
    }
  };

  const reveal = (what: 'data' | 'backups') => call('app.reveal', { what }).catch((e) => toast.error(errorText(e)));

  const restore = async () => {
    if (!restoring || busy) return;
    setBusy('restore');
    try {
      setRestored(await call<Restored>('backup.restore', { path: restoring.path }));
      setRestoring(null);
    } catch (e) {
      toast.error(errorText(e));
    } finally {
      setBusy('');
    }
  };

  useEffect(() => {
    loadPrinters();
    loadBackup();
  }, [loadPrinters, loadBackup]);

  const save = useCallback(async () => {
    if (busy) return;
    setBusy('save');
    try {
      const s = await call<Settings>('settings.save', d);
      onSaved(s);
      setD(s);
      toast.ok(tr('Ajustes guardados', 'Settings saved'));
    } catch (e) {
      toast.error(errorText(e));
    } finally {
      setBusy('');
    }
  }, [busy, d, onSaved, toast]);

  useEffect(() => {
    const k = (e: KeyboardEvent) => {
      if (e.ctrlKey && e.key.toLowerCase() === 's') {
        e.preventDefault();
        if (dirty) save();
      }
    };
    window.addEventListener('keydown', k);
    return () => window.removeEventListener('keydown', k);
  }, [dirty, save]);

  const test = async (kind: 'page' | 'charset' | 'drawer' | 'a4') => {
    setBusy(kind);
    try {
      const r = await call<{ warning: string | null }>('printers.test', { settings: d, kind });
      if (r.warning) toast.info(warningText(r.warning));
      else toast.ok(kind === 'drawer' ? tr('Orden de apertura enviada', 'Open command sent') : tr('Prueba enviada a la impresora', 'Test sent to the printer'));
    } catch (e) {
      toast.error(errorText(e));
    } finally {
      setBusy('');
      refreshStatus();
    }
  };

  const draftLogo = useMemo(
    () => (img ? rasterize(img, (Math.min(d.columns * 12, 576) * logoSize) / 100, logoMode, logoLight) : null),
    [img, d.columns, logoSize, logoMode, logoLight],
  );

  const saveLogo = async () => {
    if (!draftLogo) return;
    setBusy('logo');
    try {
      await call('logo.set', draftLogo);
      setImg(null);
      onLogo();
      toast.ok(tr('Logo guardado', 'Logo saved'));
    } catch (e) {
      toast.error(errorText(e));
    } finally {
      setBusy('');
    }
  };

  const clearLogo = async () => {
    try {
      await call('logo.clear');
      onLogo();
    } catch (e) {
      toast.error(errorText(e));
    }
  };

  const diagnose = async () => {
    setBusy('diag');
    try {
      const r = await call<{ path: string }>('diagnostics.save');
      toast.ok(`${tr('Diagnóstico guardado en', 'Diagnostics saved to')} ${r.path}`);
    } catch (e) {
      toast.error(errorText(e));
    } finally {
      setBusy('');
    }
  };

  const backupNow = async () => {
    setBusy('backup');
    try {
      const r = await call<{ path: string }>('backup.now');
      toast.ok(`${tr('Copia guardada en', 'Backup saved to')} ${r.path}`);
      loadBackup();
    } catch (e) {
      toast.error(errorText(e));
    } finally {
      setBusy('');
    }
  };

  const hidden = new Set(licenseState?.hiddenSections ?? []);
  const tabs: { id: SettingsTab; label: string; icon: typeof Store }[] = [
    { id: 'shop', label: tr('Comercio', 'Shop'), icon: Store },
    { id: 'sale', label: tr('Venta', 'Sale'), icon: ShoppingBag },
    { id: 'machines', label: tr('Máquinas', 'Machines'), icon: CreditCard },
    { id: 'ticket', label: tr('Ticket', 'Ticket'), icon: ReceiptText },
    { id: 'printer', label: tr('Impresora', 'Printer'), icon: Printer },
    ...(!hidden.has('invoices') ? [{ id: 'bills' as SettingsTab, label: tr('Facturas', 'Invoices'), icon: FileText }] : []),
    ...(!hidden.has('repairs') ? [{ id: 'repairs' as SettingsTab, label: tr('Reparaciones', 'Repairs'), icon: Wrench }] : []),
    { id: 'mail', label: tr('Enviar tickets', 'Send tickets'), icon: Mail },
    { id: 'users', label: tr('Usuarios', 'Users'), icon: UsersIcon },
    ...(!hidden.has('lan') ? [{ id: 'lan' as SettingsTab, label: tr('Cajas', 'Tills'), icon: Network }] : []),
    { id: 'data', label: tr('Datos y copias', 'Data & backups'), icon: HardDrive },
    ...(!hidden.has('verifactu') ? [{ id: 'verifactu' as SettingsTab, label: 'VERI*FACTU', icon: BadgeCheck }] : []),
  ];

  const selected = printers?.find((p) => p.name === d.printerName);
  const selectedVirtual = d.printerKind === 'windows' && !!selected && (selected.virtual || !selected.receipt);
  const network = d.printerKind === 'network';
  const serial = d.printerKind === 'serial';
  const doc = d.printerKind === 'document';
  // fax and OneNote open windows of their own for every job
  const opensWindows = (p: PrinterEntry) => /fax|onenote/i.test(`${p.name} ${p.port} ${p.driver}`);
  const target = printerLabel(d);

  return (
    <div className="settings">
      <section className="settings-main">
        <div className="page-head">
          <div>
            <h1>{tr('Ajustes', 'Settings')}</h1>
            <p className="muted">{tr('La vista previa de la derecha cambia mientras escribes.', 'The preview on the right updates as you type.')}</p>
          </div>
        </div>
        <div className="tabs">
          {tabs.map((t) => (
            <button key={t.id} className={tab === t.id ? 'on' : ''} onClick={() => setTab(t.id)}>
              <t.icon size={16} />
              {t.label}
            </button>
          ))}
        </div>

        <div className="settings-body">
          {tab === 'users' && <Users me={me} onMe={onMe} />}

          {tab === 'lan' && <LanTab />}

          {tab === 'machines' && <MachinesTab d={d} set={set} />}

          {tab === 'sale' && (
            <div className="stack">
              <h3 className="settings-title first">{tr('Pantalla de venta', 'Sale page')}</h3>
              <Toggle
                checked={d.payBizum}
                onChange={(v) => set('payBizum', v)}
                label={tr('Botón de Bizum', 'Bizum button')}
                hint={tr('Junto a Efectivo y Tarjeta. Sin él, Bizum sigue en Más.', 'Beside Cash and Card. Without it, Bizum stays under More.')}
              />
              <Toggle
                checked={d.payTransfer ?? true}
                onChange={(v) => set('payTransfer', v)}
                label={tr('Permitir pago por Transferencia', 'Allow Bank Transfer payments')}
                hint={tr('Disponible en la ventana de cobro (Más / F12) y en Facturas.', 'Available inside the checkout modal (More / F12) and Invoices.')}
              />
              <Toggle
                checked={d.showStock ?? true}
                onChange={(v) => set('showStock', v)}
                label={tr('Mostrar stock en el buscador de Venta', 'Show stock badge in Sale search')}
                hint={tr('Solo para productos que tengan el control de stock activado.', 'Only for products with stock tracking turned on.')}
              />
              <Toggle
                checked={d.showCounterDesk ?? true}
                onChange={(v) => set('showCounterDesk', v)}
                label={tr('Mostrar resumen rápido bajo el tablero de Venta', 'Show quick counter desk below the Sale board')}
                hint={tr('Bajo stock, reparaciones listas y acceso rápido a devoluciones.', 'Low stock alerts, ready repairs and 1-click returns.')}
              />
              <div className="grid2">
                <Field label={tr('Nombre del impuesto', 'Tax label')} hint={tr('Ej. IVA, IGIC, REBU…', 'e.g. IVA, IGIC, REBU…')}>
                  <input value={d.taxLabel ?? 'IVA'} onChange={(e) => set('taxLabel', e.target.value)} maxLength={16} />
                </Field>
                <Field label={tr('Tipos de impuesto personalizados (%)', 'Custom tax rates (%)')} hint={tr('Separados por comas, admite decimales (ej. 21, 10, 5, 3.78, 0)', 'Comma-separated, supports decimals (e.g. 21, 10, 5, 3.78, 0)')}>
                  <input value={d.customVatRates ?? '21, 10, 5, 4, 0'} onChange={(e) => set('customVatRates', e.target.value)} maxLength={80} />
                </Field>
              </div>
              <Toggle
                checked={d.showExpense}
                onChange={(v) => set('showExpense', v)}
                label={tr('Botón de Gasto', 'Expense button')}
                hint={tr('Para apuntar lo que se compra. Apagado, solo no se ve: lo apuntado sigue contando.', 'To note what is bought. Off, it just is not shown: what was noted still counts.')}
              />
              <Toggle
                checked={d.showRepairs}
                onChange={(v) => set('showRepairs', v)}
                label={tr('Reparaciones', 'Repairs')}
                hint={tr('Apagado, desaparece de la barra de la izquierda, para tiendas que solo venden.', 'Off, it leaves the bar on the left, for shops that only sell.')}
              />
              <Field label={tr('Orden de los productos', 'Order of the products')} hint={tr('En la lista de Productos', 'In the Products list')}>
                <Segmented
                  value={d.productOrder}
                  onChange={(v) => set('productOrder', v)}
                  options={[
                    { value: 'new', label: tr('Lo último primero', 'Newest first') },
                    { value: 'az', label: tr('Alfabético', 'Alphabetical') },
                  ]}
                />
              </Field>
              <Field label={tr('Totales que se ven abajo', 'Totals shown at the bottom')} hint={tr('Toca para poner o quitar. Sin ninguno, la barra desaparece.', 'Tap to add or remove. With none, the bar goes away.')}>
                <DayCells value={d.dayCells} onChange={(v) => set('dayCells', v)} />
              </Field>
              <Field label={tr('Columnas del tablero de Venta', 'Sale board columns')} hint={tr('Por defecto se muestran todas las activas. Toca para ocultar o fijar columnas.', 'All active columns show by default. Tap to hide or customize.')}>
                <div className="picks">
                  {(
                    [
                      ['cash', tr('Efectivo', 'Cash')],
                      ['card', tr('Tarjeta', 'Card')],
                      ['bizum', 'Bizum'],
                      ['other', tr('Transferencia', 'Transfer')],
                      ['recharge', tr('Recargas', 'Recharges')],
                      ['expense', tr('Gastos', 'Expenses')],
                    ] as const
                  ).map(([id, label]) => {
                    const all = ['cash', 'card', 'bizum', 'other', 'recharge', 'expense'];
                    const cur = (d.boardColumns ?? '').trim();
                    const activeSet = !cur ? all : cur === 'none' ? [] : cur.split(',').map((x) => x.trim()).filter(Boolean);
                    const on = activeSet.includes(id);
                    return (
                      <button
                        key={id}
                        type="button"
                        className={`pick${on ? ' on' : ''}`}
                        onClick={() => {
                          const next = on ? activeSet.filter((x) => x !== id) : all.filter((x) => activeSet.includes(x) || x === id);
                          set('boardColumns', next.length === 0 ? 'none' : next.length === all.length ? '' : next.join(','));
                        }}
                      >
                        {label}
                      </button>
                    );
                  })}
                </div>
              </Field>
              <Toggle
                checked={d.splitCardMachines ?? true}
                onChange={(v) => set('splitCardMachines', v)}
                label={tr('Separar cada máquina de tarjetas en la pantalla de venta', 'Show each card machine separately on the sale screen')}
                hint={tr('Muestra una columna y su total para cada datáfono.', 'Shows a column and total for each card terminal.')}
              />

              <h3 className="settings-title">{tr('Gastos y caja', 'Expenses and till')}</h3>
              <Field label={tr('Compras habituales (opcional)', 'Usual purchases (optional)')} hint={tr('Botones en la ventana de Gasto, separados por comas', 'Buttons in the Expense window, separated by commas')}>
                <input value={d.expenseConcepts} onChange={(e) => set('expenseConcepts', e.target.value)} placeholder={tr('Pantallas, Baterías, Fundas, Cables', 'Screens, Batteries, Cases, Cables')} maxLength={200} />
              </Field>
              <div className="grid2">
                <Field label={tr('Las compras se pagan normalmente', 'Purchases are usually paid')} hint={tr('Con lo que empieza la ventana de Gasto', 'What the Expense window starts on')}>
                  <Segmented
                    value={d.expenseMethod}
                    onChange={(v) => set('expenseMethod', v)}
                    options={[
                      { value: 'cash', label: tr('Efectivo', 'Cash') },
                      { value: 'card', label: tr('Tarjeta', 'Card') },
                    ]}
                  />
                </Field>
                <Field label={tr('Fondo de caja habitual', 'Usual till float')} hint={tr('Ya escrito al abrir la caja', 'Already typed when opening the till')}>
                  <div className="money-input">
                    <input
                      value={floatText}
                      onChange={(e) => {
                        setFloatText(e.target.value);
                        const c = parseMoney(e.target.value || '0', 999_999_999);
                        if (c !== null && c >= 0) set('floatCents', c);
                      }}
                      onBlur={() => setFloatText(d.floatCents ? fmt(d.floatCents) : '')}
                      inputMode="decimal"
                      placeholder="0,00"
                    />
                    <span>€</span>
                  </div>
                </Field>
              </div>

              <h3 className="settings-title">{tr('Cajeros', 'Cashiers')}</h3>
              <Toggle
                checked={d.bookStaffDelete}
                onChange={(v) => set('bookStaffDelete', v)}
                label={tr('Los cajeros pueden corregir y borrar lo que hicieron hoy', 'Cashiers can correct and delete what they did today')}
                hint={tr('Sus ventas, recargas y gastos de hoy. El administrador siempre puede, y ve lo que se borró.', 'Their sales, recharges and expenses of today. The administrator always can, and sees what was deleted.')}
              />
              <Toggle
                checked={d.staffTotals}
                onChange={(v) => set('staffTotals', v)}
                label={tr('Los cajeros ven los totales del día', 'Cashiers see the day’s totals')}
                hint={tr('Efectivo, tarjeta, recargas, gastos y lo que queda.', 'Cash, card, recharges, expenses and what is left.')}
              />
              <Toggle
                checked={d.staffRefund}
                onChange={(v) => set('staffRefund', v)}
                label={tr('Los cajeros pueden hacer devoluciones', 'Cashiers can give returns')}
                hint={tr('Apagado, solo el administrador.', 'Off, only the administrator.')}
              />
            </div>
          )}

          {tab === 'shop' && (
            <div className="stack">
              <div className="grid2">
                <Field label={tr('Nombre del comercio (tienda)', 'Shop name')} hint={tr('En grande, arriba de los tickets y resguardos', 'Large, at the top of tickets and repair receipts')}>
                  <input value={d.shopName} onChange={(e) => set('shopName', e.target.value)} maxLength={60} />
                </Field>
                <Field label={tr('Subtítulo / lema (opcional)', 'Tagline / subtitle (optional)')} hint={tr('Ej. telefonía, accesorios, informática…', 'e.g. phones, accessories, repairs…')}>
                  <input value={d.shopTagline ?? ''} onChange={(e) => set('shopTagline', e.target.value)} maxLength={120} />
                </Field>
              </div>
              <Field
                label={tr('Titular o razón social en tickets y reparaciones', 'Owner or company name on tickets and repairs')}
                hint={tr('Debajo del nombre comercial (o al pie de la cabecera, configurable en Ticket)', 'Shown under the trade name (or at the bottom of the header, set in Ticket)')}
              >
                <input value={d.legalName} onChange={(e) => set('legalName', e.target.value)} maxLength={80} />
              </Field>
              <Field label={tr('Dirección del local', 'Shop address')} hint={tr('Cada renglón es una línea del ticket', 'Each line here is one ticket line')}>
                <textarea rows={3} value={d.shopAddress} onChange={(e) => set('shopAddress', e.target.value)} />
              </Field>
              <div className="grid3">
                <Field label={tr('Teléfono', 'Phone')}>
                  <input value={d.shopPhone} onChange={(e) => set('shopPhone', e.target.value)} />
                </Field>
                <Field label={tr('Correo electrónico (opcional)', 'Email (optional)')}>
                  <input value={d.shopEmail ?? ''} onChange={(e) => set('shopEmail', e.target.value)} maxLength={120} />
                </Field>
                <Field label={tr('Web / red social (opcional)', 'Website / social (optional)')}>
                  <input value={d.shopWebsite ?? ''} onChange={(e) => set('shopWebsite', e.target.value)} maxLength={120} />
                </Field>
              </div>
              <Field
                label={tr('NIF / CIF (opcional)', 'NIF / CIF (optional)')}
                error={d.shopNif.trim() && !spanishNif(d.shopNif) ? tr('Revisa el NIF: la letra no coincide', 'Check the NIF: the letter does not match') : undefined}
                hint={!d.shopNif.trim() ? tr('Sin NIF los tickets salen como ticket sencillo, no como factura.', 'Without a NIF, tickets print as simple tickets, not invoices.') : undefined}
              >
                <input value={d.shopNif} onChange={(e) => set('shopNif', e.target.value.toUpperCase())} />
              </Field>
              <section className="form-section">
                <h2>{tr('Empresa fiscal para facturas (cuando es distinta de la tienda)', 'Billing company for invoices (when different from the shop)')}</h2>
                <p className="muted small">
                  {tr(
                    'Si tu tienda usa un nombre comercial en mostrador y las facturas legales van con otra sociedad o datos del sello, configúralos aquí. Puedes elegir si la factura muestra solo la sociedad o ambos nombres.',
                    'If your storefront uses one trade name and legal invoices are issued under another company or stamp, configure them here. Choose whether invoices show only the company or both.',
                  )}
                </p>
                <Field label={tr('Qué empresa aparece en facturas y A4', 'Identity shown on bills and A4')}>
                  <Segmented
                    value={d.billIdentityMode ?? 'separate'}
                    onChange={(v) => set('billIdentityMode', v)}
                    options={[
                      { value: 'separate', label: tr('Empresa de facturación', 'Billing company') },
                      { value: 'both', label: tr('Empresa + nombre tienda', 'Company + shop name') },
                      { value: 'shop', label: tr('Siempre datos de tienda', 'Always shop details') },
                    ]}
                  />
                </Field>
                {d.billIdentityMode !== 'shop' && (
                  <>
                    <div className="grid2">
                      <Field label={tr('Nombre principal en facturas', 'Main company name on bills')}>
                        <input value={d.billCompanyName ?? ''} onChange={(e) => set('billCompanyName', e.target.value)} maxLength={80} />
                      </Field>
                      <Field label={tr('Razón social / subtítulo en facturas', 'Legal subtitle on bills')}>
                        <input value={d.billLegalName ?? ''} onChange={(e) => set('billLegalName', e.target.value)} maxLength={80} />
                      </Field>
                    </div>
                    <div className="grid2">
                      <Field
                        label={tr('NIF / CIF de facturación', 'Billing NIF / CIF')}
                        error={(d.billNif ?? '').trim() && !spanishNif(d.billNif ?? '') ? tr('Revisa el NIF: la letra no coincide', 'Check the NIF: the letter does not match') : undefined}
                      >
                        <input value={d.billNif ?? ''} onChange={(e) => set('billNif', e.target.value.toUpperCase())} maxLength={20} />
                      </Field>
                      <Field label={tr('Teléfono en facturas', 'Billing phone')}>
                        <input value={d.billPhone ?? ''} onChange={(e) => set('billPhone', e.target.value)} maxLength={40} />
                      </Field>
                    </div>
                    <div className="grid2">
                      <Field label={tr('Email en facturas', 'Billing email')}>
                        <input value={d.billEmail ?? ''} onChange={(e) => set('billEmail', e.target.value)} maxLength={120} />
                      </Field>
                      <Field label={tr('Web en facturas (opcional)', 'Billing website (optional)')}>
                        <input value={d.billWebsite ?? ''} onChange={(e) => set('billWebsite', e.target.value)} maxLength={120} />
                      </Field>
                    </div>
                    <Field label={tr('Dirección fiscal en facturas', 'Billing fiscal address')}>
                      <textarea rows={2} value={d.billAddress ?? ''} onChange={(e) => set('billAddress', e.target.value)} maxLength={240} />
                    </Field>
                  </>
                )}
              </section>
            </div>
          )}

          {tab === 'ticket' && (
            <div className="stack">
              <Field
                label={tr('Estilo de impresión del ticket', 'Ticket print style')}
                hint={tr('El diseño moderno usa tipografía suave, líneas nítidas y recuadros; ambos conservan el mismo ancho de rollo.', 'Modern style uses crisp typography, solid dividers and badges; both keep the same roll width.')}
              >
                <Segmented
                  value={d.ticketStyle === 'classic' ? 'classic' : 'modern'}
                  onChange={(v) => set('ticketStyle', v as 'modern' | 'classic')}
                  options={(
                    [
                      { value: 'modern' as const, label: tr('Moderno (diseño limpio)', 'Modern (clean design)') },
                      { value: 'classic' as const, label: tr('Clásico (texto)', 'Classic (text)') },
                    ]
                  ).filter((o) => !licenseState?.ticketStyles?.length || licenseState.ticketStyles.includes(o.value))}
                />
              </Field>
              <Field
                label={tr('Tipografía del nombre del comercio', 'Shop name font')}
                hint={tr('Cambia cómo se imprime el nombre de tu tienda en la cabecera del ticket moderno y su vista previa.', 'Changes how your shop name prints in the header of modern tickets and preview.')}
              >
                <Segmented
                  value={d.ticketFont ?? 'sans'}
                  onChange={(v) => set('ticketFont', v)}
                  options={[
                    { value: 'sans', label: tr('Moderna', 'Sans') },
                    { value: 'serif', label: tr('Clásica (Serif)', 'Serif') },
                    { value: 'display', label: tr('Destacada', 'Display') },
                    { value: 'mono', label: tr('Técnica', 'Mono') },
                  ]}
                />
              </Field>
              <Field
                label={tr('Título por defecto del ticket (opcional)', 'Default ticket title (optional)')}
                hint={tr('Vacío: «FACTURA SIMPLIFICADA» (con NIF) o «TICKET». Puedes poner «RECIBO», «NOTA», etc.', 'Empty: "FACTURA SIMPLIFICADA" (with NIF) or "TICKET". E.g. "RECIBO", "NOTA".')}
              >
                <input value={d.ticketCustomTitle ?? ''} onChange={(e) => set('ticketCustomTitle', e.target.value)} maxLength={40} placeholder={tr('Factura simplificada / Ticket', 'Simplified invoice / Ticket')} />
              </Field>
              <div className="grid2">
                <Toggle checked={d.ticketShowTitle ?? true} onChange={(v) => set('ticketShowTitle', v)} label={tr('Mostrar título', 'Show title')} />
                <Toggle checked={d.ticketShowItemsCount ?? true} onChange={(v) => set('ticketShowItemsCount', v)} label={tr('Contador artículos', 'Item count')} />
                <Toggle checked={d.ticketShowPayment ?? true} onChange={(v) => set('ticketShowPayment', v)} label={tr('Desglose de pago', 'Payment block')} />
              </div>
              <Toggle
                checked={!!d.ticketNameOnly}
                onChange={(v) => set('ticketNameOnly', v)}
                label={tr('Solo nombre del comercio (sin datos)', 'Shop name only (no shop details)')}
                hint={tr('Imprime únicamente el nombre de la tienda, ocultando NIF, dirección, teléfono, email y logo. Ideal para albaranes o tickets simples.', 'Prints only the shop name, hiding NIF, address, phone, email and logo. Ideal for albarán or simple slips.')}
              />
              <Field label={tr('Pie del ticket', 'Ticket footer')} hint={tr('Agradecimiento, horario, política de cambios…', 'Thank-you note, opening hours, returns policy…')}>
                <textarea rows={3} value={d.footer} onChange={(e) => set('footer', e.target.value)} />
              </Field>
              <p className="muted small">
                {tr('El pie de las facturas está en ', 'The invoice footer is in ')}
                <button className="link" onClick={() => setTab('bills')}>
                  {tr('Ajustes › Facturas', 'Settings › Invoices')}
                </button>
                {tr(', y las condiciones del resguardo en ', ', and the repair receipt conditions in ')}
                <button className="link" onClick={() => setTab('repairs')}>
                  {tr('Ajustes › Reparaciones', 'Settings › Repairs')}
                </button>
                .
              </p>

              <div className="field">
                <span className="field-label">Logo</span>
                <div className="logo-box">
                  {img && draftLogo ? (
                    <>
                      <div className="logo-stage">
                        <img src={draftLogo.png} alt="" style={{ width: `${(draftLogo.w / Math.min(d.columns * 12, 576)) * 100}%` }} />
                      </div>
                      <div className="logo-controls">
                        <Segmented
                          value={logoMode}
                          onChange={setLogoMode}
                          options={[
                            { value: 'logo', label: tr('Logo o texto', 'Logo or text') },
                            { value: 'photo', label: tr('Foto', 'Photo') },
                          ]}
                        />
                        <label className="range">
                          <span>{tr('Tamaño', 'Size')}</span>
                          <input type="range" min={20} max={100} value={logoSize} onChange={(e) => setLogoSize(Number(e.target.value))} />
                        </label>
                        <label className="range">
                          <span>{tr('Brillo', 'Brightness')}</span>
                          <input type="range" min={-80} max={80} value={logoLight} onChange={(e) => setLogoLight(Number(e.target.value))} />
                        </label>
                        <div className="row-gap">
                          <button className="btn btn-ghost" onClick={() => setImg(null)}>
                            {tr('Cancelar', 'Cancel')}
                          </button>
                          <button className="btn btn-primary" onClick={saveLogo} disabled={busy === 'logo'}>
                            {tr('Usar este logo', 'Use this logo')}
                          </button>
                        </div>
                      </div>
                    </>
                  ) : (
                    <>
                      <div className="logo-stage">
                        {logo ? (
                          <img src={logo.png} alt="" style={{ width: `${(logo.w / Math.min(d.columns * 12, 576)) * 100}%` }} />
                        ) : (
                          <span className="muted">{tr('Sin logo', 'No logo')}</span>
                        )}
                      </div>
                      <div className="row-gap">
                        <button className="btn" onClick={() => fileRef.current?.click()}>
                          <ImagePlus size={16} />
                          {logo ? tr('Cambiar imagen', 'Change image') : tr('Subir imagen', 'Upload image')}
                        </button>
                        {logo && (
                          <button className="btn btn-ghost" onClick={clearLogo}>
                            <Trash2 size={16} />
                            {tr('Quitar', 'Remove')}
                          </button>
                        )}
                      </div>
                    </>
                  )}
                  <input
                    ref={fileRef}
                    type="file"
                    accept="image/*"
                    hidden
                    onChange={async (e) => {
                      const f = e.target.files?.[0];
                      e.target.value = '';
                      if (!f) return;
                      try {
                        setImg(await loadImage(f));
                        setLogoMode(f.type === 'image/jpeg' ? 'photo' : 'logo');
                        setLogoLight(0);
                      } catch {
                        toast.error(tr('No se pudo leer la imagen', 'The image could not be read'));
                      }
                    }}
                  />
                </div>
                <span className="field-hint">{tr('PNG con fondo blanco o transparente queda mejor. Se imprime en blanco y negro.', 'A PNG on white or transparent works best. It prints in black and white.')}</span>
              </div>

              <div className="grid2">
                <Field
                  label={tr('Prefijo de numeración', 'Numbering prefix')}
                  hint={`${tr('Ejemplo', 'Example')}: ${d.ticketPrefix || 'T'}${new Date().getFullYear()}-000001`}
                  error={['RE', 'REP'].includes(d.ticketPrefix) ? tr('RE y REP son de las reparaciones: elige otro', 'RE and REP belong to repairs: choose another') : undefined}
                >
                  <input value={d.ticketPrefix} onChange={(e) => set('ticketPrefix', e.target.value.toUpperCase().replace(/[^A-Z0-9]/g, '').slice(0, 6))} />
                </Field>
                <Field label={tr('IVA por defecto', 'Default VAT')} hint={tr('Para artículos libres y productos nuevos', 'For custom items and new products')}>
                  <select value={d.defaultVatBp} onChange={(e) => set('defaultVatBp', Number(e.target.value))}>
                    {[...new Set([...parseVatRates(d.customVatRates), d.defaultVatBp])].map((r) => (
                      <option key={r} value={r}>
                        {rate(r)}
                      </option>
                    ))}
                  </select>
                </Field>
              </div>
              <Field
                label={tr('IVA en el ticket', 'VAT on the receipt')}
                hint={
                  d.showVat
                    ? tr('Base, cuota y total por cada tipo de IVA.', 'Net, VAT and total for each rate.')
                    : (d.vatNote ?? true)
                      ? tr('Solo las palabras «IVA incluido» y el tipo.', 'Only the words "IVA incluido" and the rate.')
                      : tr('Artículos, precios y total: el ticket no nombra el IVA.', 'Items, prices and the total: the receipt does not mention VAT.')
                }
              >
                <Segmented
                  value={d.showVat ? 'full' : (d.vatNote ?? true) ? 'note' : 'none'}
                  onChange={(v) => setD((cur) => ({ ...cur, showVat: v === 'full', vatNote: v !== 'none' }))}
                  options={[
                    { value: 'full', label: tr('Desglose', 'Breakdown') },
                    { value: 'note', label: tr('«IVA incluido»', '"VAT included"') },
                    { value: 'none', label: tr('Nada', 'Nothing') },
                  ]}
                />
              </Field>
              <Field label={tr('Texto extra en cabecera (opcional)', 'Extra header text (optional)')} hint={tr('Debajo de los datos de la tienda (horario, aviso…)', 'Under the shop details (hours, notice…)')}>
                <textarea rows={2} value={d.ticketHeaderNote ?? ''} onChange={(e) => set('ticketHeaderNote', e.target.value)} maxLength={200} />
              </Field>
              <Field label={tr('Datos del comercio en el ticket', 'Shop details on the ticket')} hint={tr('Quita lo que no quieras imprimir. Sin NIF, el ticket sale como «TICKET» en vez de factura simplificada. Las facturas con datos del cliente siempre llevan NIF y dirección.', 'Leave out what you do not want printed. Without the NIF the ticket says "TICKET" instead of simplified invoice. Invoices with customer details always carry the NIF and address.')}>
                <div className="grid2">
                  <Toggle checked={d.ticketNif || d.verifactu !== 'off'} onChange={(v) => set('ticketNif', v)} label={tr('NIF', 'NIF')} hint={d.verifactu !== 'off' ? tr('Obligatorio con VERI*FACTU', 'Required with VERI*FACTU') : undefined} />
                  <Toggle checked={d.ticketLegalName ?? true} onChange={(v) => set('ticketLegalName', v)} label={tr('Razón social / empresa', 'Legal company name')} />
                  <Toggle checked={d.ticketTagline ?? true} onChange={(v) => set('ticketTagline', v)} label={tr('Subtítulo / lema', 'Tagline / subtitle')} />
                  <Toggle checked={d.ticketAddress} onChange={(v) => set('ticketAddress', v)} label={tr('Dirección', 'Address')} />
                  <Toggle checked={d.ticketPhone} onChange={(v) => set('ticketPhone', v)} label={tr('Teléfono', 'Phone')} />
                  <Toggle checked={d.ticketEmail ?? true} onChange={(v) => set('ticketEmail', v)} label={tr('Correo electrónico', 'Email')} />
                  <Toggle checked={d.ticketWebsite ?? true} onChange={(v) => set('ticketWebsite', v)} label={tr('Web / red social', 'Website / social')} />
                  <Toggle checked={d.ticketCashier} onChange={(v) => set('ticketCashier', v)} label={tr('«Le atendió» (cajero)', '"Served by" (cashier)')} />
                </div>
                <Toggle
                  checked={!!d.ticketLegalBottom}
                  onChange={(v) => set('ticketLegalBottom', v)}
                  label={tr('Poner empresa + NIF al final de la cabecera', 'Place legal name + NIF at the bottom of the header')}
                  hint={tr('Encendido: nombre arriba, dirección y teléfono en medio, y razón social + NIF debajo.', 'On: shop name first, address and phone in the middle, legal name + NIF underneath.')}
                />
              </Field>
            </div>
          )}

          {tab === 'printer' && (
            <div className="stack">
              <Field label={tr('Cómo está conectada', 'How it is connected')}>
                <Segmented
                  value={d.printerKind}
                  onChange={(v) => set('printerKind', v)}
                  options={[
                    { value: 'windows', label: tr('De tickets (USB)', 'Receipt (USB)') },
                    { value: 'document', label: tr('Normal o PDF', 'Office or PDF') },
                    { value: 'network', label: tr('Red (IP)', 'Network (IP)') },
                    { value: 'serial', label: 'Bluetooth / COM' },
                  ]}
                />
              </Field>
              {network ? (
                <div className="grid-host">
                  <Field
                    label={tr('Dirección IP de la impresora', 'Printer IP address')}
                    hint={tr('La imprime la propia impresora en su hoja de configuración (en muchas, encendiéndola con el botón FEED pulsado).', 'The printer prints it on its own configuration sheet (on many, by switching it on with FEED held down).')}
                  >
                    <input value={d.printerHost} onChange={(e) => set('printerHost', e.target.value.trim())} placeholder="192.168.1.100" className="mono" spellCheck={false} />
                  </Field>
                  <Field label={tr('Puerto', 'Port')} hint={tr('Casi siempre 9100', 'Almost always 9100')}>
                    <input
                      type="number"
                      min={1}
                      max={65535}
                      value={d.printerPort}
                      onChange={(e) => set('printerPort', Math.max(1, Math.min(65535, Math.round(Number(e.target.value)) || 9100)))}
                    />
                  </Field>
                </div>
              ) : serial ? (
                <div className="grid-host">
                  <Field
                    label={tr('Puerto COM', 'COM port')}
                    hint={tr(
                      'Empareja antes la impresora en Configuración de Windows > Bluetooth. Windows le da un puerto COM «saliente»: es ese.',
                      'Pair the printer first in Windows Settings > Bluetooth. Windows gives it an "outgoing" COM port: that is the one.',
                    )}
                  >
                    <div className="row-gap">
                      <select value={d.printerCom} onChange={(e) => set('printerCom', e.target.value)} className="grow">
                        <option value="">{tr('Elige el puerto', 'Choose the port')}</option>
                        {d.printerCom && ports && !ports.some((p) => p.name === d.printerCom) && (
                          <option value={d.printerCom}>
                            {d.printerCom} ({tr('no conectado ahora', 'not connected now')})
                          </option>
                        )}
                        {ports?.map((p) => (
                          <option key={p.name} value={p.name}>
                            {p.name} · {p.kind === 'bluetooth' ? 'Bluetooth' : p.kind === 'usb' ? 'USB' : tr('serie', 'serial')}
                          </option>
                        ))}
                        {['COM1', 'COM2', 'COM3', 'COM4', 'COM5', 'COM6', 'COM7', 'COM8', 'COM9']
                          .filter((c) => c !== d.printerCom && !ports?.some((p) => p.name === c))
                          .map((c) => (
                            <option key={c} value={c}>
                              {c}
                            </option>
                          ))}
                      </select>
                      <button className="btn btn-ghost" onClick={loadPrinters} title={tr('Volver a buscar puertos', 'Look for ports again')} aria-label={tr('Volver a buscar puertos', 'Look for ports again')}>
                        <RefreshCw size={16} />
                      </button>
                    </div>
                  </Field>
                  <Field label={tr('Velocidad', 'Speed')} hint={tr('Solo cuenta por cable; Bluetooth la ignora', 'Only matters on a cable; Bluetooth ignores it')}>
                    <select value={d.printerBaud} onChange={(e) => set('printerBaud', Number(e.target.value))}>
                      {[9600, 19200, 38400, 57600, 115200].map((b) => (
                        <option key={b} value={b}>
                          {b}
                        </option>
                      ))}
                    </select>
                  </Field>
                </div>
              ) : (
                <Field
                  label={doc ? tr('Impresora', 'Printer') : tr('Impresora de tickets', 'Receipt printer')}
                  hint={tr('Todas las impresoras instaladas en Windows. Al elegir una, Tiquet sabe si es de tickets o normal.', 'Every printer installed in Windows. Pick one and Tiquet knows whether it is a receipt printer or a normal one.')}
                >
                  <div className="row-gap">
                    <select value={d.printerName} onChange={(e) => pickPrinter(e.target.value)} className="grow">
                      <option value="">{tr('Ninguna (guardar tickets sin imprimir)', 'None (save tickets without printing)')}</option>
                      {d.printerName && printers && !selected && (
                        <option value={d.printerName}>
                          {d.printerName} ({tr('no encontrada', 'not found')})
                        </option>
                      )}
                      {printers?.map((p) => (
                        <option key={p.name} value={p.name} disabled={opensWindows(p) && p.name !== d.printerName}>
                          {p.name}
                          {p.receipt ? ` · ${tr('tickets', 'receipt')}${p.columns ? ` ${p.columns === 32 ? '58' : '80'} mm` : ''}` : p.virtual ? ` · ${tr('guarda archivos', 'saves files')}` : ''}
                          {p.default ? ` (${tr('predeterminada', 'default')})` : ''}
                        </option>
                      ))}
                    </select>
                    <button className="btn btn-ghost" onClick={loadPrinters} title={tr('Volver a buscar impresoras', 'Look for printers again')} aria-label={tr('Volver a buscar impresoras', 'Look for printers again')}>
                      <RefreshCw size={16} />
                    </button>
                    <button className="btn" onClick={detect} title={tr('Detectar y elegir sola la impresora de tickets', 'Detect and select the receipt printer automatically')}>
                      <ScanSearch size={16} />
                      {tr('Auto-detectar ahora', 'Auto-detect now')}
                    </button>
                  </div>
                </Field>
              )}
              <p className="field-hint">
                {d.printerKind === 'windows'
                  ? tr(
                      'Impresora de tickets: corta el papel, abre el cajón y usa su juego de caracteres. Si se conecta otra, Tiquet la toma sola.',
                      'Receipt printer: cuts the paper, opens the drawer and uses its character set. If another one is plugged in, Tiquet takes it on its own.',
                    )
                  : doc
                    ? tr(
                        'Se imprime como documento con el driver de Windows: vale cualquier impresora (A4, etiquetas…). Con «Microsoft Print to PDF» cada ticket se guarda en PDF en Documentos\\Tiquet\\PDF.',
                        'Printed as a document through the Windows driver: any printer works (A4, labels…). With "Microsoft Print to PDF" each ticket is saved as a PDF in Documents\\Tiquet\\PDF.',
                      )
                    : network
                      ? tr('Impresora de tickets con su propio cable de red o wifi.', 'A receipt printer on its own network cable or wifi.')
                      : tr('Impresoras de tickets Bluetooth o con cable serie/USB-serie.', 'Bluetooth receipt printers, or on a serial / USB-serial cable.')}
              </p>
              {target === printerLabel(settings) && printerStatus && printerStatus.state !== 'none' && (
                <div className={`printer-pill static ${printerStatus.state}`}>
                  <i aria-hidden="true" />
                  <span>{printerStateText(printerStatus.state)}</span>
                  {(network || serial) && <small>{target}</small>}
                  {printerStatus.jobs > 0 && (
                    <small>
                      {printerStatus.jobs} {tr('trabajos en la cola de Windows', 'jobs in the Windows queue')}
                    </small>
                  )}
                </div>
              )}
              {selectedVirtual && (
                <div className="info-card">
                  <div>
                    <b>{tr('No parece una impresora de tickets', 'This does not look like a receipt printer')}</b>
                    <span className="muted">{tr('Si es una impresora normal o de PDF, imprime los tickets como documento.', 'If it is a normal or PDF printer, print tickets as a document.')}</span>
                  </div>
                  <button className="btn" onClick={() => set('printerKind', 'document')}>
                    {tr('Imprimir como documento', 'Print as a document')}
                  </button>
                </div>
              )}
              <Field
                label={doc ? tr('Ancho del ticket', 'Ticket width') : tr('Papel', 'Paper')}
                hint={
                  doc
                    ? undefined
                    : tr(
                        'Automático: el que dice el driver o el nombre de la impresora; si no dice nada, 58 mm, que sale bien en cualquier rollo.',
                        'Automatic: what the printer’s driver or name says; if nothing says, 58 mm, which prints right on any roll.',
                      )
                }
              >
                <Segmented
                  // 0 is Automático
                  value={!doc && d.paperAuto ? 0 : d.columns}
                  onChange={(v) => setD((prev) => (v === 0 ? { ...prev, paperAuto: true, columns: autoColumns(prev) } : { ...prev, paperAuto: false, columns: v }))}
                  options={[
                    ...(doc ? [] : [{ value: 0, label: `${tr('Automático', 'Automatic')} · ${autoColumns(d) === 32 ? '58' : '80'} mm` }]),
                    { value: 48, label: '80 mm · 48' },
                    { value: 42, label: '80 mm · 42' },
                    { value: 32, label: '58 mm · 32' },
                  ]}
                />
              </Field>
              {doc ? (
                <Field label={tr('Copias por venta', 'Copies per sale')}>
                  <Segmented value={d.copies} onChange={(v) => set('copies', v)} options={[1, 2, 3].map((n) => ({ value: n, label: String(n) }))} />
                </Field>
              ) : (
                <>
                  <Field label={tr('Juego de caracteres', 'Character set')} hint={tr('Si salen símbolos raros en vez de tildes, imprime la prueba de caracteres y elige la línea que se lea bien.', 'If accents print as odd symbols, print the character test and pick the line that reads correctly.')}>
                    <div className="row-gap">
                      <select value={d.codepage} onChange={(e) => set('codepage', e.target.value)} className="grow">
                        {CODEPAGES.map((c) => (
                          <option key={c.id} value={c.id}>
                            {c.label()}
                          </option>
                        ))}
                      </select>
                      <button className="btn" onClick={() => test('charset')} disabled={!target || !!busy}>
                        {tr('Prueba de caracteres', 'Character test')}
                      </button>
                    </div>
                  </Field>
                  <div className="grid2">
                    <Field label={tr('Cajón portamonedas', 'Cash drawer')}>
                      <select value={d.drawer} onChange={(e) => set('drawer', e.target.value as Settings['drawer'])}>
                        <option value="cash">{tr('Abrir al cobrar en efectivo', 'Open on cash sales')}</option>
                        <option value="always">{tr('Abrir en cada venta', 'Open on every sale')}</option>
                        <option value="never">{tr('No abrir', 'Never open')}</option>
                      </select>
                    </Field>
                    <Field label={tr('Copias por venta', 'Copies per sale')}>
                      <Segmented value={d.copies} onChange={(v) => set('copies', v)} options={[1, 2, 3].map((n) => ({ value: n, label: String(n) }))} />
                    </Field>
                  </div>
                  <div className="grid2">
                    <Toggle checked={d.cut} onChange={(v) => set('cut', v)} label={tr('Cortar el papel', 'Cut the paper')} />
                    <Field label={tr('Avance antes del corte', 'Feed before cut')} hint={tr('Líneas en blanco al final', 'Blank lines at the end')}>
                      <input type="number" min={0} max={12} value={d.feedLines} onChange={(e) => set('feedLines', Math.max(0, Math.min(12, Number(e.target.value) || 0)))} />
                    </Field>
                  </div>
                  <Toggle
                    checked={d.cancelChinese}
                    onChange={(v) => set('cancelChinese', v)}
                    label={tr('Desactivar modo chino al imprimir', 'Turn off Chinese mode when printing')}
                    hint={tr('Necesario en la mayoría de impresoras genéricas (salen ideogramas en vez de tildes)', 'Needed by most generic printers (accents print as ideograms otherwise)')}
                  />
                </>
              )}
              <div className="row-gap">
                <button className="btn btn-primary" onClick={() => test('page')} disabled={!target || !!busy}>
                  <Printer size={16} />
                  {tr('Imprimir página de prueba', 'Print test page')}
                </button>
                {!doc && (
                  <button className="btn" onClick={() => test('drawer')} disabled={!target || !!busy}>
                    {tr('Abrir cajón', 'Open drawer')}
                  </button>
                )}
              </div>
              {dirty && <p className="field-hint">{tr('Las pruebas usan estos ajustes aunque aún no estén guardados.', 'Tests use these settings even before you save them.')}</p>}

              <p className="muted small a4-section">
                {tr('La impresora de hojas A4 para las facturas está en ', 'The A4 printer for invoices is in ')}
                <button className="link" onClick={() => setTab('bills')}>
                  {tr('Ajustes › Facturas', 'Settings › Invoices')}
                </button>
                .
              </p>
            </div>
          )}

          {tab === 'bills' && (
            <div className="stack">
              <section className="form-section">
                <h2>{tr('Cómo salen', 'How they come out')}</h2>
                <p className="muted small">
                  {tr(
                    'Todo lo de las facturas está aquí. Una factura sin datos del cliente es una factura simplificada; con nombre y NIF, una completa. Las dos pueden salir en hoja A4 o como ticket, y al imprimir se puede elegir otra impresora.',
                    'Everything about invoices is here. An invoice without customer details is a simplified invoice; with name and NIF, a full one. Both can come out on an A4 page or as a receipt, and another printer can be picked when printing.',
                  )}
                </p>
                <Field
                  label={tr('Al emitir en Facturas, salen como', 'Issued in Invoices, they come out as')}
                  hint={
                    d.invoiceFormat === 'auto'
                      ? tr('En hoja A4 si este PC tiene impresora A4; si no, como ticket. En cada factura se puede cambiar.', 'On an A4 page if this PC has an A4 printer; if not, as a receipt. It can be changed on each invoice.')
                      : tr('En cada factura se puede cambiar.', 'It can be changed on each invoice.')
                  }
                >
                  <Segmented
                    value={d.invoiceFormat}
                    onChange={(v) => set('invoiceFormat', v)}
                    options={[
                      { value: 'auto', label: tr('Automático', 'Automatic') },
                      { value: 'a4', label: tr('Hoja A4', 'A4 page') },
                      { value: 'ticket', label: tr('Ticket', 'Receipt') },
                    ]}
                  />
                </Field>
                <div className="a4-row">
                  <Field
                    label={tr('Impresora A4 de este PC', 'This PC’s A4 printer')}
                    hint={tr(
                      'Tiquet la elige sola cuando está claro cuál es: la predeterminada de Windows si imprime hojas, o la única que lo hace. Es de este PC; sin ella, las facturas salen por la de tickets.',
                      'Tiquet picks it by itself when it is clear which one it is: Windows\' default printer if it prints pages, or the only one that does. It belongs to this PC; without one, invoices come out of the receipt printer.',
                    )}
                  >
                    <select value={d.invoicePrinter} onChange={(e) => set('invoicePrinter', e.target.value)}>
                      <option value="">{tr('Ninguna: por la impresora de tickets', 'None: the receipt printer')}</option>
                      {printers
                        ?.filter((p) => !p.virtual && !p.receipt)
                        .map((p) => (
                          <option key={p.name} value={p.name}>
                            {p.name}
                          </option>
                        ))}
                      {d.invoicePrinter && !printers?.some((p) => p.name === d.invoicePrinter && !p.virtual && !p.receipt) && <option value={d.invoicePrinter}>{d.invoicePrinter}</option>}
                    </select>
                  </Field>
                  <button className="btn" onClick={() => test('a4')} disabled={!d.invoicePrinter || !!busy}>
                    <Printer size={16} />
                    {tr('Imprimir factura de prueba', 'Print a test invoice')}
                  </button>
                </div>
              </section>
              <section className="form-section">
                <h2>{tr('Al hacer una factura', 'When making an invoice')}</h2>
                <Toggle
                  checked={!!d.invoiceShowVat}
                  onChange={(v) => set('invoiceShowVat', v)}
                  label={tr('Las facturas muestran el IVA', 'Invoices show the VAT')}
                  hint={tr(
                    'Apagado, una factura lleva los artículos, sus precios y el total, sin nombrar el IVA. Encendido, lleva la base, el tipo y la cuota. En cada factura se puede cambiar con una casilla.',
                    'Off, an invoice carries the items, their prices and the total, and does not mention VAT. On, it carries the net amount, the rate and the VAT. A box on each invoice can change it.',
                  )}
                />
                {d.invoiceShowVat && (
                  <Toggle
                    checked={!d.invoiceNetPrices}
                    onChange={(v) => set('invoiceNetPrices', !v)}
                    label={tr('Los precios se escriben con el IVA incluido', 'Prices are typed with VAT included')}
                    hint={tr('Apagado, se escriben sin IVA y se añade solo. En cada factura se puede cambiar.', 'Off, they are typed without VAT and it is added by itself. It can be changed on each invoice.')}
                  />
                )}
                <Toggle
                  checked={d.invoiceImei}
                  onChange={(v) => set('invoiceImei', v)}
                  label={tr('Casilla de IMEI o nº de serie en cada línea', 'IMEI or serial box on each line')}
                  hint={tr('Para vender teléfonos: sale en la factura junto al artículo. Se puede dejar vacía.', 'For selling phones: it prints next to the item. It can be left empty.')}
                />
                <Toggle
                  checked={!!d.invoiceNameOnly}
                  onChange={(v) => set('invoiceNameOnly', v)}
                  label={tr('Solo nombre del comercio en facturas A4 (sin datos)', 'Shop name only on A4 bills (no shop details)')}
                  hint={tr('Por defecto en Facturas muestra solo el nombre del comercio. También se puede cambiar en cada documento o con Albarán.', 'Defaults bills to showing only the shop name. Can also be toggled per document or with Albarán.')}
                />
              </section>
              <section className="form-section">
                <h2>{tr('Diseño y tipografía A4', 'A4 design & typography')}</h2>
                <Field
                  label={tr('Diseño de hoja A4', 'A4 sheet design')}
                  hint={tr('Diseños limpios de página completa en blanco y negro por defecto (color opcional abajo).', 'Clean full-page designs in black & white by default (optional color below).')}
                >
                  <div className="segmented" style={{ flexWrap: 'wrap', gap: 4 }}>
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
                          className={(d.billTemplate ?? 'executive') === o.value ? 'on' : ''}
                          onClick={() => set('billTemplate', o.value)}
                        >
                          {o.label}
                        </button>
                      ))}
                  </div>
                </Field>
                <Field
                  label={tr('Tipografía de facturas A4', 'A4 invoice font')}
                  hint={tr('Se aplica al nombre de tu empresa y al diseño en PDF y en la impresora A4.', 'Applied to your company name and layout in both PDF and A4 printing.')}
                >
                  <Segmented
                    value={d.billFont ?? 'sans'}
                    onChange={(v) => set('billFont', v)}
                    options={[
                      { value: 'sans', label: tr('Moderna', 'Sans') },
                      { value: 'editorial', label: 'Editorial' },
                      { value: 'serif', label: tr('Clásica (Serif)', 'Serif') },
                      { value: 'mono', label: tr('Técnica', 'Mono') },
                    ]}
                  />
                </Field>
                <Field
                  label={tr('Color de acento (opcional)', 'Accent color (optional)')}
                  hint={tr('Por defecto negro y blanco editorial. Si quieres color en tu marca, elige un tono.', 'Editorial black & white by default. Pick a tone if you want brand color.')}
                >
                  <div className="accent-swatches">
                    {[
                      ['#111111', tr('Blanco y negro', 'Black & white')],
                      ['#334155', tr('Grafito', 'Graphite')],
                      ['#1e3a8a', tr('Azul noche', 'Midnight navy')],
                      ['#065f46', tr('Esmeralda', 'Emerald')],
                      ['#7f1d1d', tr('Burdeos', 'Burgundy')],
                      ['#9a3412', tr('Terracota', 'Terracotta')],
                    ].map(([hex, label]) => (
                      <button
                        key={hex}
                        type="button"
                        className={`accent-swatch${(d.billAccent ?? '#111111').toLowerCase() === hex ? ' on' : ''}`}
                        style={{ background: hex }}
                        title={label}
                        aria-label={label}
                        onClick={() => set('billAccent', hex)}
                      />
                    ))}
                    <input
                      type="color"
                      className="accent-picker"
                      value={/^#[0-9a-f]{6}$/i.test(d.billAccent ?? '') ? d.billAccent : '#111111'}
                      onChange={(e) => set('billAccent', e.target.value)}
                      title={tr('Color personalizado', 'Custom color')}
                      aria-label={tr('Color personalizado', 'Custom color')}
                    />
                  </div>
                </Field>
                <Field
                  label={tr('Cuenta bancaria / IBAN en facturas A4 (opcional)', 'Bank account / IBAN on A4 invoices (optional)')}
                  hint={tr('Aparece junto al total en un recuadro de pago limpio.', 'Shown beside the total inside a clean payment box.')}
                >
                  <input value={d.billIban ?? ''} onChange={(e) => set('billIban', e.target.value)} maxLength={120} placeholder="ES00 0000 0000 0000 0000 0000" />
                </Field>
              </section>
              <section className="form-section">
                <h2>{tr('Pie de las facturas', 'Invoice footer')}</h2>
                <Field label={tr('Texto', 'Text')} hint={tr('Debajo del total de cada factura en A4: garantía, devoluciones…', 'Under the total of every A4 invoice: guarantee, returns…')}>
                  <textarea rows={4} value={d.invoiceTerms} onChange={(e) => set('invoiceTerms', e.target.value)} maxLength={800} />
                </Field>
              </section>
            </div>
          )}

          {tab === 'repairs' && (
            <div className="stack">
              <section className="form-section">
                <h2>{tr('Qué hay que poner al recibir un equipo', 'What must be filled in when taking a device in')}</h2>
                <p className="muted small">
                  {tr(
                    'Lo que no se marque se puede dejar en blanco: si el cliente no da su nombre o su teléfono, se recibe igual, y el número del resguardo basta para encontrarlo.',
                    'Whatever is not ticked can be left blank: if the customer gives no name or phone it is taken in anyway, and the number on the receipt is enough to find it.',
                  )}
                </p>
                {(
                  [
                    ['name', tr('Nombre del cliente', 'Customer name')],
                    ['phone', tr('Teléfono', 'Phone')],
                    ['dni', tr('DNI / NIE', 'ID / NIE')],
                    ['device', tr('Marca o modelo', 'Make or model')],
                    ['fault', tr('Avería', 'Fault')],
                  ] as const
                ).map(([k, label]) => {
                  const list = (d.repairRequired ?? '').split(',').map((x) => x.trim()).filter(Boolean);
                  const on = list.includes(k);
                  return (
                    <Toggle
                      key={k}
                      checked={on}
                      onChange={(v) => set('repairRequired', (v ? [...list, k] : list.filter((x) => x !== k)).join(','))}
                      label={label}
                      hint={on ? tr('Obligatorio', 'Required') : tr('Opcional', 'Optional')}
                    />
                  );
                })}
                <Toggle
                  checked={!!d.repairPasscodeOnReceipt}
                  onChange={(v) => set('repairPasscodeOnReceipt', v)}
                  label={tr('Imprimir contraseña/PIN de desbloqueo en el resguardo del cliente', 'Print device passcode on customer receipt')}
                  hint={tr('Siempre sale en la etiqueta interna de taller.', 'Always printed on the internal workshop tag.')}
                />
                <Toggle
                  checked={d.repairShowLegal ?? true}
                  onChange={(v) => set('repairShowLegal', v)}
                  label={tr('Mostrar razón social, dirección y NIF en el resguardo', 'Show legal company name, address and NIF on receipt')}
                  hint={tr('Encendido: siempre aparecen en reparaciones aunque estén ocultos en tickets rápidos.', 'On: always shown on repair receipts even if hidden on counter tickets.')}
                />
                <Toggle
                  checked={!!d.repairNameOnly}
                  onChange={(v) => set('repairNameOnly', v)}
                  label={tr('Solo nombre del comercio en resguardos (sin datos)', 'Shop name only on repair slips (no shop details)')}
                  hint={tr('Oculta NIF, dirección, teléfono y logo en los resguardos de reparación.', 'Hides NIF, address, phone and logo on repair receipts.')}
                />
              </section>
              <section className="form-section">
                <h2>{tr('Condiciones del resguardo', 'Receipt conditions')}</h2>
                <Field label={tr('Texto', 'Text')} hint={tr('Salen en el resguardo que se lleva el cliente al dejar un equipo', 'Printed on the receipt customers get when they leave a device')}>
                  <textarea rows={4} value={d.repairTerms} onChange={(e) => set('repairTerms', e.target.value)} maxLength={600} />
                </Field>
              </section>
            </div>
          )}

          {tab === 'mail' && <MailTab />}

          {tab === 'verifactu' && <VerifactuTab d={d} set={set} onShop={() => setTab('shop')} />}

          {tab === 'data' && (
            <div className="stack">
              <Field label={tr('Idioma de la aplicación', 'App language')} hint={tr('El ticket siempre se imprime en español', 'Tickets always print in Spanish')}>
                <Segmented
                  value={lang}
                  onChange={(v) => {
                    onLang(v);
                    set('lang', v);
                  }}
                  options={[
                    { value: 'es', label: 'Español' },
                    { value: 'en', label: 'English' },
                  ]}
                />
              </Field>
              <Toggle
                checked={d.training}
                onChange={(v) => set('training', v)}
                label={tr('Modo prueba', 'Training mode')}
                hint={tr(
                  'Para aprender o enseñar: las ventas llevan su propia numeración, salen marcadas como prueba y no cuentan en informes ni en la caja.',
                  'For learning or teaching: sales get their own numbering, print marked as practice and never count in reports or the till.',
                )}
              />
              {settings.training && (
                <div className="info-card">
                  <div>
                    <b>{tr('Ventas de prueba', 'Practice sales')}</b>
                    <span className="muted">{tr('Se pueden borrar todas al terminar de practicar.', 'They can all be deleted when practice is over.')}</span>
                  </div>
                  <button className="btn btn-danger-ghost" onClick={wipe} disabled={busy === 'wipe'}>
                    {tr('Borrar ventas de prueba', 'Delete practice sales')}
                  </button>
                </div>
              )}
              <div className="grid2">
                <Field
                  label={tr('Al abrir Tiquet', 'When Tiquet opens')}
                  hint={tr('Entrar directamente, sin escribir la contraseña. «Bloquear» la sigue pidiendo.', 'Go straight in, with no password typed. "Lock" still asks for it.')}
                >
                  <select value={d.autoLogin} onChange={(e) => set('autoLogin', Number(e.target.value))}>
                    <option value={0}>{tr('Pedir contraseña', 'Ask for the password')}</option>
                    {(users ?? [])
                      .filter((u) => u.active || u.id === d.autoLogin)
                      .map((u) => (
                        <option key={u.id} value={u.id}>
                          {tr('Entrar como', 'Sign in as')} {u.name}
                        </option>
                      ))}
                  </select>
                </Field>
                <Field
                  label={tr('Bloquear la caja si no se usa', 'Lock the till when not in use')}
                  hint={tr('Mientras alguien use la pantalla no se bloquea nunca.', 'It never locks while someone is using the screen.')}
                >
                  <select value={d.autoLockMin} onChange={(e) => set('autoLockMin', Number(e.target.value))}>
                    {[0, 5, 10, 15, 30, 60, 120, 240].map((m) => (
                      <option key={m} value={m}>
                        {m === 0 ? tr('Nunca', 'Never') : m < 60 ? `${tr('Tras', 'After')} ${m} min` : `${tr('Tras', 'After')} ${m / 60} h`}
                      </option>
                    ))}
                    {![0, 5, 10, 15, 30, 60, 120, 240].includes(d.autoLockMin) && <option value={d.autoLockMin}>{`${tr('Tras', 'After')} ${d.autoLockMin} min`}</option>}
                  </select>
                </Field>
              </div>
              <Toggle
                checked={d.autoUpdate}
                onChange={(v) => set('autoUpdate', v)}
                label={tr('Actualizar Tiquet solo', 'Update Tiquet by itself')}
                hint={tr('Las versiones nuevas se descargan solas y se instalan cuando nadie está usando la caja.', 'New versions download by themselves and install when nobody is using the till.')}
              />
              <Toggle
                checked={d.autostart}
                onChange={(v) => set('autostart', v)}
                label={tr('Abrir Tiquet al encender el ordenador', 'Open Tiquet when the computer starts')}
                hint={tr('Se abre solo al entrar en Windows con este usuario.', 'It opens by itself when this user signs in to Windows.')}
              />
              <Toggle
                checked={d.fullscreen}
                onChange={(v) => set('fullscreen', v)}
                label={tr('Pantalla completa', 'Full screen')}
                hint={tr('Tiquet ocupa toda la pantalla, también la barra de Windows. Se sale con el botón de arriba a la derecha.', 'Tiquet fills the whole screen, Windows taskbar included. The button at the top right leaves it.')}
              />
              <Toggle
                checked={d.autoBackup}
                onChange={(v) => set('autoBackup', v)}
                label={tr('Copia de seguridad diaria', 'Daily backup')}
                hint={tr('Una al día, al entrar o con la primera venta. Se guardan las últimas 60.', 'One a day, at sign-in or with the first sale. The last 60 are kept.')}
              />
              <Field label={tr('Carpeta de copias', 'Backup folder')} hint={tr('Vacío = carpeta por defecto. Puede ser un USB o una carpeta de OneDrive.', 'Empty = default folder. Can be a USB drive or a OneDrive folder.')}>
                <input value={d.backupDir} onChange={(e) => set('backupDir', e.target.value)} placeholder={backup?.defaultDir} className="mono small-text" />
              </Field>
              <div className="info-card">
                <div>
                  <span className="muted">{tr('Última copia', 'Last backup')}</span>
                  <b>{backup?.last ? dateTime(backup.last) : tr('Ninguna todavía', 'None yet')}</b>
                  {backup?.lastPath && <span className="mono small-text muted">{backup.lastPath}</span>}
                  {backup?.error && <span className="form-error">{backup.error}</span>}
                </div>
                <div className="info-actions">
                  <button className="btn" onClick={backupNow} disabled={busy === 'backup'}>
                    <HardDrive size={16} />
                    {tr('Hacer copia ahora', 'Back up now')}
                  </button>
                  <button className="btn btn-ghost sm" onClick={() => reveal('backups')}>
                    <FolderOpen size={15} />
                    {tr('Abrir carpeta', 'Open folder')}
                  </button>
                </div>
              </div>

              <div className="info-card">
                <div>
                  <span className="muted">{tr('Versión de Tiquet', 'Tiquet version')}</span>
                  <b>{version}</b>
                  {updates.found ? (
                    <span className="ok-text">{tr(`Hay una versión nueva: ${updates.found}`, `A new version is out: ${updates.found}`)}</span>
                  ) : (
                    updates.upToDate && <span className="muted">{tr('Es la versión más reciente.', 'This is the latest version.')}</span>
                  )}
                  {updates.failed && !updates.found && <span className="form-error">{tr('No se pudo buscar. Revisa la conexión a internet.', 'Could not check. Look at the internet connection.')}</span>}
                </div>
                <div className="info-actions">
                  {updates.found ? (
                    <button className="btn btn-primary" onClick={updates.install} disabled={updates.installing}>
                      <Download size={16} />
                      {updates.installing ? tr('Actualizando…', 'Updating…') : tr('Actualizar ahora', 'Update now')}
                    </button>
                  ) : (
                    <button className="btn" onClick={() => updates.check(true)} disabled={!native || updates.checking}>
                      <RefreshCw size={16} />
                      {updates.checking ? tr('Buscando…', 'Checking…') : tr('Buscar actualización', 'Check for updates')}
                    </button>
                  )}
                </div>
              </div>

              <div className="info-card">
                <div>
                  <b>{tr('Diagnóstico para soporte', 'Diagnostics for support')}</b>
                  <span className="muted">
                    {tr(
                      'Un .zip con el registro de actividad, los ajustes y el estado de Tiquet, para enviarlo a quien te da soporte. No lleva la base de datos ni contraseñas.',
                      'A .zip with the activity log, the settings and the state of Tiquet, to send to whoever gives you support. It holds no database and no passwords.',
                    )}
                  </span>
                </div>
                <div className="info-actions">
                  <button className="btn" onClick={diagnose} disabled={busy === 'diag'}>
                    <LifeBuoy size={16} />
                    {tr('Guardar diagnóstico', 'Save diagnostics')}
                  </button>
                </div>
              </div>

              <div className="field">
                <span className="field-label">{tr('Restaurar una copia', 'Restore a backup')}</span>
                {files && files.length > 0 ? (
                  <div className="backup-list">
                    {files.map((f) => (
                      <div key={f.path} className="backup-row">
                        <div>
                          <b>{dateTime(f.modified)}</b>
                          <span title={f.path}>
                            {f.name} · {size(f.bytes)}
                          </span>
                        </div>
                        <button className="btn btn-ghost sm" onClick={() => setRestoring(f)}>
                          <History size={15} />
                          {tr('Restaurar', 'Restore')}
                        </button>
                      </div>
                    ))}
                  </div>
                ) : (
                  <span className="field-hint">{tr('Todavía no hay copias en la carpeta.', 'There are no backups in the folder yet.')}</span>
                )}
              </div>

              {backup && (
                <>
                  <div className="path-row">
                    <span>
                      {tr('Datos', 'Data')}: <span className="mono">{backup.dataDir}</span>
                    </span>
                    <button className="btn btn-ghost sm" onClick={() => reveal('data')}>
                      <FolderOpen size={15} />
                      {tr('Abrir carpeta', 'Open folder')}
                    </button>
                  </div>
                  {backup.logPath && (
                    <p className="field-hint">
                      {tr('Registro de actividad', 'Activity log')}: <span className="mono">{backup.logPath}</span>
                    </p>
                  )}
                </>
              )}
            </div>
          )}
        </div>

        {dirty && (
          <div className="savebar">
            <span>{tr('Cambios sin guardar', 'Unsaved changes')}</span>
            <div className="row-gap">
              <button className="btn btn-ghost" onClick={() => setD(settings)}>
                {tr('Descartar', 'Discard')}
              </button>
              <button className="btn btn-primary" onClick={save} disabled={busy === 'save'}>
                {tr('Guardar cambios', 'Save changes')}
                <kbd className="on-dark">Ctrl+S</kbd>
              </button>
            </div>
          </div>
        )}
      </section>

      {restoring && (
        <Modal
          title={tr('¿Restaurar esta copia?', 'Restore this backup?')}
          onClose={() => setRestoring(null)}
          actions={
            <>
              <button className="btn btn-ghost" onClick={() => setRestoring(null)}>
                {tr('Cancelar', 'Cancel')}
              </button>
              <button className="btn btn-danger" onClick={restore} disabled={busy === 'restore'}>
                <History size={16} />
                {tr('Restaurar', 'Restore')}
              </button>
            </>
          }
        >
          <p>
            {tr('Los datos actuales se sustituyen por la copia del', 'The current data is replaced by the backup from')} <b>{dateTime(restoring.modified)}</b>.
          </p>
          <p className="muted">
            {tr(
              'Antes se guarda una copia de los datos actuales, por si hay que volver atrás. Después habrá que volver a entrar.',
              'The current data is copied first, in case you need to go back. You will have to sign in again afterwards.',
            )}
          </p>
        </Modal>
      )}

      {restored && (
        <Modal locked title={tr('Copia restaurada', 'Backup restored')} onClose={onRestored} actions={<button className="btn btn-primary" onClick={onRestored}>{tr('Volver a entrar', 'Sign in again')}</button>}>
          {restored.missing.length > 0 && (
            <div className="clock-note">
              <History size={20} />
              <p>
                {tr('La copia no tiene los tickets o reparaciones', 'The backup does not have the tickets or repairs')}{' '}
                {restored.missing.map((m, i) => (
                  <span key={m.first}>
                    {i > 0 && ', '}
                    <b className="mono">
                      {m.first} – {m.last}
                    </b>
                  </span>
                ))}
                .{' '}
                {tr(
                  'Ya se entregaron, así que la numeración sigue después del último para no repetir ninguno.',
                  'They were already handed out, so numbering carries on after the last one so none is repeated.',
                )}
              </p>
            </div>
          )}
          <p className="muted">
            {tr('Los datos de antes de restaurar están en', 'The data from before the restore is in')} <span className="mono small-text">{restored.safetyCopy}</span>
          </p>
        </Modal>
      )}

      <aside className="side settings-side">
        <div className="side-head">
          <span>
            {tab === 'bills' || (tab === 'shop' && shopPreview === 'a4')
              ? tr('Factura de ejemplo (A4)', 'Sample invoice (A4)')
              : tab === 'repairs'
                ? tr('Resguardo de ejemplo', 'Sample repair receipt')
                : tr('Ticket de ejemplo', 'Sample ticket')}
          </span>
          {tab === 'shop' && (
            <Segmented
              value={shopPreview}
              onChange={setShopPreview}
              options={[
                { value: 'ticket', label: tr('Ticket', 'Receipt') },
                { value: 'a4', label: tr('Factura A4', 'A4 bill') },
              ]}
            />
          )}
        </div>
        {tab === 'bills' || (tab === 'shop' && shopPreview === 'a4') ? (
          <div className="paper-scroll">
            <SheetView sheets={sheets} />
          </div>
        ) : tab === 'repairs' ? (
          <div className="paper-scroll">{resguardo && <Paper lines={resguardo} logo={logo} cols={d.columns} modern={d.ticketStyle !== 'classic'} nameFont={d.ticketFont} />}</div>
        ) : (
          <div className="paper-scroll">{preview && <Paper lines={preview} logo={logo} cols={d.columns} modern={d.ticketStyle !== 'classic'} nameFont={d.ticketFont} />}</div>
        )}
      </aside>
    </div>
  );
}

const MAIL_PRESETS: { label: string; host: string; port: number; security: MailConfig['security'] }[] = [
  { label: 'Gmail', host: 'smtp.gmail.com', port: 587, security: 'starttls' },
  { label: 'Outlook / Microsoft 365', host: 'smtp.office365.com', port: 587, security: 'starttls' },
  { label: 'Yahoo', host: 'smtp.mail.yahoo.com', port: 465, security: 'tls' },
  { label: 'IONOS', host: 'smtp.ionos.es', port: 587, security: 'starttls' },
];

// The shop's own mail account, so tickets go out by email straight from
// Tiquet with the PDF attached. Saved apart from the other settings: the
// password is encrypted for this Windows user and never comes back here.
function MailTab() {
  const toast = useToast();
  const [cfg, setCfg] = useState<MailConfig | null>(null);
  const [hasPassword, setHasPassword] = useState(false);
  const [pass, setPass] = useState('');
  const [testTo, setTestTo] = useState('');
  const [busy, setBusy] = useState('');

  useEffect(() => {
    call<{ config: MailConfig; hasPassword: boolean }>('email.get')
      .then((r) => {
        setCfg(r.config);
        setHasPassword(r.hasPassword);
        setTestTo(r.config.from || r.config.user);
      })
      .catch((e) => toast.error(errorText(e)));
  }, [toast]);

  if (!cfg) return null;
  const put = <K extends keyof MailConfig>(k: K, v: MailConfig[K]) => setCfg({ ...cfg, [k]: v });

  const store = async () => {
    const r = await call<{ config: MailConfig; hasPassword: boolean }>('email.save', { config: cfg, password: pass || undefined });
    setCfg(r.config);
    setHasPassword(r.hasPassword);
    setPass('');
    if (!testTo) setTestTo(r.config.from || r.config.user);
  };

  const run = async (what: string, f: () => Promise<void>) => {
    setBusy(what);
    try {
      await f();
    } catch (e) {
      toast.error(errorText(e));
    } finally {
      setBusy('');
    }
  };

  const save = () => run('save', async () => {
    await store();
    toast.ok(tr('Correo guardado', 'Mail saved'));
  });

  const test = () => run('test', async () => {
    await store();
    await call('email.test', { to: testTo });
    toast.ok(`${tr('Correo de prueba enviado a', 'Test email sent to')} ${testTo}`);
  });

  return (
    <div className="stack">
      <p className="muted">
        {tr(
          'Con el correo de la tienda configurado, «Enviar» en un ticket lo manda por email con el PDF adjunto, sin abrir ningún otro programa. Sin configurar, se abre el programa de correo del equipo.',
          'With the shop’s mail set up, "Send" on a ticket emails it with the PDF attached, with no other program opened. Without it, the computer’s mail app opens.',
        )}
      </p>
      <Field label={tr('Tu proveedor de correo', 'Your mail provider')}>
        <div className="row-gap">
          {MAIL_PRESETS.map((p) => (
            <button key={p.label} className={`btn${cfg.host === p.host ? ' btn-primary' : ''}`} onClick={() => setCfg({ ...cfg, host: p.host, port: p.port, security: p.security })}>
              {p.label}
            </button>
          ))}
        </div>
      </Field>
      <div className="grid-host">
        <Field label={tr('Servidor de salida (SMTP)', 'Outgoing server (SMTP)')}>
          <input value={cfg.host} onChange={(e) => put('host', e.target.value.trim())} placeholder="smtp.gmail.com" className="mono" spellCheck={false} />
        </Field>
        <Field label={tr('Puerto', 'Port')}>
          <input type="number" min={1} max={65535} value={cfg.port} onChange={(e) => put('port', Math.max(1, Math.min(65535, Math.round(Number(e.target.value)) || 587)))} />
        </Field>
      </div>
      <Field label={tr('Seguridad', 'Security')}>
        <Segmented
          value={cfg.security}
          onChange={(v) => put('security', v)}
          options={[
            { value: 'starttls', label: 'STARTTLS · 587' },
            { value: 'tls', label: 'SSL/TLS · 465' },
            { value: 'none', label: tr('Ninguna', 'None') },
          ]}
        />
      </Field>
      <div className="grid2">
        <Field label={tr('Usuario (el email de la tienda)', 'User (the shop’s email)')}>
          <input value={cfg.user} onChange={(e) => put('user', e.target.value.trim())} placeholder="tienda@gmail.com" spellCheck={false} autoComplete="off" />
        </Field>
        <Field
          label={tr('Contraseña', 'Password')}
          hint={
            hasPassword
              ? tr('Guardada. Escribe otra solo para cambiarla.', 'Saved. Type another only to change it.')
              : tr('Gmail y Outlook piden una «contraseña de aplicación» (se crea en la seguridad de la cuenta, con la verificación en dos pasos activada).', 'Gmail and Outlook need an "app password" (made in the account’s security page, with two-step verification on).')
          }
        >
          <input type="password" value={pass} onChange={(e) => setPass(e.target.value)} placeholder={hasPassword ? '••••••••' : ''} autoComplete="new-password" />
        </Field>
      </div>
      <Field label={tr('Remitente (opcional)', 'Sender (optional)')} hint={tr('Solo si los clientes deben ver otra dirección', 'Only if customers should see another address')}>
        <input value={cfg.from} onChange={(e) => put('from', e.target.value.trim())} placeholder={cfg.user || 'tienda@gmail.com'} spellCheck={false} />
      </Field>
      <div className="row-gap">
        <button className="btn btn-primary" onClick={save} disabled={!!busy}>
          {busy === 'save' ? tr('Guardando…', 'Saving…') : tr('Guardar correo', 'Save mail')}
        </button>
        <input className="grow" type="email" value={testTo} onChange={(e) => setTestTo(e.target.value)} placeholder={tr('email para la prueba', 'email for the test')} />
        <button className="btn" onClick={test} disabled={!!busy || !cfg.host || !cfg.user || !testTo.trim() || (!hasPassword && !pass)}>
          <Mail size={16} />
          {busy === 'test' ? tr('Enviando…', 'Sending…') : tr('Enviar prueba', 'Send a test')}
        </button>
      </div>
    </div>
  );
}
