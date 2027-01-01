import { memo, useMemo, type CSSProperties } from 'react';
import { fmt } from './format';
import { tr } from './i18n';
import { cardMachines, machineName } from './machines';
import type { DayRow, Settings } from './types';

const sold = (r: DayRow) => r.source === 'ticket' || r.source === 'sale';
const as = (r: DayRow) => r.cents;
const cashPart = (r: DayRow) => (r.splits ? r.splits.cashCents : r.method === 'cash' ? r.cents : 0);
const cardPart = (r: DayRow) => (r.splits ? r.splits.cardCents : r.method === 'card' ? r.cents : 0);
const bizumPart = (r: DayRow) => (r.splits ? r.splits.bizumCents : r.method === 'bizum' ? r.cents : 0);
const otherPart = (r: DayRow) => (r.splits ? r.splits.transferCents : r.method === 'transfer' || r.method === 'mixed' ? r.cents : 0);
// among the expenses, what a recharge or a sale counts as one
const spent = (r: DayRow) => (r.source === 'expense' ? r.cents : -r.costCents);

// a column does not need more than the eye can take in; Hoy has them all
const MOST = 60;

interface Column {
  id: string;
  dot: string;
  label: string;
  rows: DayRow[];
  cents: (r: DayRow) => number;
}

function columns(rows: DayRow[], s: Settings): Column[] {
  const live = rows.filter((r) => !r.gone);
  const cashRows = live.filter((r) => sold(r) && cashPart(r) !== 0);
  const out: Column[] = [{ id: 'cash', dot: 'cash', label: tr('Efectivo', 'Cash'), rows: cashRows, cents: cashPart }];

  const cardRows = live.filter((r) => sold(r) && cardPart(r) !== 0);
  const cards = cardMachines(s);
  const distinctCardMachines = Array.from(new Set(cardRows.map((r) => r.machine || 0)));
  if (s.splitCardMachines !== false && (cards.length > 1 || distinctCardMachines.length > 1)) {
    const shown = new Set<number>();
    cards.forEach((m) => {
      shown.add(m.id);
      const mRows = cardRows.filter((r) => (r.machine || 0) === m.id);
      out.push({ id: `card-${m.id}`, dot: 'card', label: m.name, rows: mRows, cents: cardPart });
    });
    distinctCardMachines.forEach((id) => {
      if (shown.has(id)) return;
      const mRows = cardRows.filter((r) => (r.machine || 0) === id);
      if (mRows.length) {
        out.push({ id: `card-${id}`, dot: 'card', label: id ? machineName(s, id) : tr('Tarjeta', 'Card'), rows: mRows, cents: cardPart });
      }
    });
  } else {
    out.push({ id: 'card', dot: 'card', label: tr('Tarjeta', 'Card'), rows: cardRows, cents: cardPart });
  }

  const bizum = live.filter((r) => sold(r) && bizumPart(r) !== 0);
  if (s.payBizum || bizum.length) out.push({ id: 'bizum', dot: 'bizum', label: 'Bizum', rows: bizum, cents: bizumPart });
  const other = live.filter((r) => sold(r) && otherPart(r) !== 0);
  if (other.length) {
    const hasLegacyMixed = other.some((r) => !r.splits && r.method === 'mixed');
    out.push({ id: 'other', dot: 'other', label: hasLegacyMixed ? tr('Transf. / Mixto', 'Transf. / Mixed') : tr('Transferencia', 'Transfer'), rows: other, cents: otherPart });
  }
  const recharges = live.filter((r) => r.source === 'recharge');
  if (s.showRecharge || recharges.length) out.push({ id: 'recharge', dot: 'recharge', label: tr('Recargas', 'Recharges'), rows: recharges, cents: as });
  const expenses = live.filter((r) => r.source === 'expense' || r.costCents !== 0);
  if (s.showExpense || expenses.length) out.push({ id: 'expense', dot: 'expense', label: tr('Gastos', 'Expenses'), rows: expenses, cents: spent });
  return out;
}

// The day as it happens, each way of paying in its own stack with the newest on
// top. Nothing here can be tapped: it only shows, so it can never add anything
// to a sale.
export const Board = memo(function Board({ rows, settings }: { rows: DayRow[]; settings: Settings }) {
  const liveCount = useMemo(() => rows.filter((r) => !r.gone).length, [rows]);
  const stacks = useMemo(() => {
    const raw = columns(rows, settings);
    const cfg = (settings.boardColumns ?? '').trim();
    if (!cfg) return raw;
    if (cfg === 'none') return [];
    const allowed = new Set(cfg.split(',').map((x) => x.trim()).filter(Boolean));
    if (!allowed.size) return raw;
    return raw.filter(
      (c) =>
        allowed.has(c.id) ||
        (c.id.startsWith('card-') && allowed.has('card')) ||
        (c.id === 'expense' && c.rows.some((r) => r.source === 'expense')),
    );
  }, [rows, settings]);
  const showMachineTag = settings.machines.length > 1 && settings.splitCardMachines === false;
  if ((settings.boardColumns ?? '').trim() === 'none') return null;
  if (!liveCount) {
    return (
      <div className="board empty">
        <p>{tr('Aquí se irá apilando lo que hagas hoy, cada cosa en su sitio.', 'What you do today will stack up here, each thing in its place.')}</p>
      </div>
    );
  }
  const wrap = stacks.length >= 6;
  const style = { '--board-cols': Math.ceil(stacks.length / 2), '--board-total': Math.max(1, stacks.length) } as CSSProperties;
  return (
    <div className={`board${wrap ? ' board-wrap' : ''}`} style={style}>
      {stacks.map((c) => {
        const total = c.rows.reduce((sum, r) => sum + c.cents(r), 0);
        return (
          <section key={c.id} className="board-col" data-kind={c.dot}>
            <h3>
              <i className={`dot dot-${c.dot}`} aria-hidden="true" />
              <span>{c.label}</span>
              {c.rows.length > 0 && (
                <small>
                  {fmt(total)} € · {c.rows.length}
                </small>
              )}
            </h3>
            <ul>
              {c.rows.slice(0, MOST).map((r) => (
                <li key={`${r.source}-${r.id}`}>
                  <span>{r.concept}</span>
                  <b className={c.cents(r) < 0 ? 'neg' : ''}>{fmt(c.cents(r))}</b>
                  <small>
                    {r.at.slice(11, 16)}
                    {r.splits ? ` · ${tr('Mixto', 'Mixed')}` : ''}
                    {showMachineTag && r.machine && (c.id === 'card' || c.id.startsWith('card-')) ? ` · ${machineName(settings, r.machine)}` : ''}
                  </small>
                </li>
              ))}
            </ul>
          </section>
        );
      })}
    </div>
  );
});
