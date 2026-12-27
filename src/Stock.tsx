import { useCallback, useEffect, useMemo, useState } from 'react';
import { AlertTriangle, Boxes, FileSpreadsheet, Minus, PackageCheck, Plus, Search, SlidersHorizontal } from 'lucide-react';
import { call } from './api';
import { dateTime, eur, norm } from './format';
import { errorText, tr } from './i18n';
import { PartnerBanner } from './PartnerBanner';
import { useToast } from './toast';
import type { PartnerBundle, Product, StockMove } from './types';
import { Empty, Field, Modal } from './ui';

type Filter = 'all' | 'tracked' | 'low' | 'zero' | 'untracked';

interface Props {
  admin: boolean;
  products: Product[];
  partnerBundle: PartnerBundle;
  onChanged: () => void;
}

export function Stock({ admin, products, partnerBundle, onChanged }: Props) {
  const toast = useToast();
  const [filter, setFilter] = useState<Filter>('all');
  const [category, setCategory] = useState('');
  const [q, setQ] = useState('');
  const [moves, setMoves] = useState<StockMove[]>([]);
  const [adjusting, setAdjusting] = useState<Product | null>(null);
  const [adjMode, setAdjMode] = useState<'delta' | 'set'>('delta');
  const [adjQty, setAdjQty] = useState('1');
  const [adjNote, setAdjNote] = useState('');
  const [busy, setBusy] = useState(false);

  const loadMoves = useCallback(() => {
    call<StockMove[]>('products.stock.moves', { limit: 40 })
      .then((list) => Array.isArray(list) && setMoves(list))
      .catch(() => {});
  }, []);

  useEffect(() => {
    loadMoves();
  }, [loadMoves, products]);

  const active = useMemo(() => products.filter((p) => p.active), [products]);
  const categories = useMemo(
    () => Array.from(new Set(active.map((p) => (p.category ?? '').trim()).filter(Boolean))).sort((a, b) => a.localeCompare(b, 'es')),
    [active],
  );

  const stats = useMemo(() => {
    let tracked = 0;
    let units = 0;
    let low = 0;
    let zero = 0;
    let costValue = 0;
    let saleValue = 0;
    for (const p of active) {
      if (p.stockQty === null || p.stockQty === undefined) continue;
      tracked++;
      units += p.stockQty;
      if (p.stockQty <= 0) zero++;
      if (p.stockQty <= (p.minStock ?? 0)) low++;
      if (p.stockQty > 0) {
        costValue += p.stockQty * (p.costCents ?? 0);
        saleValue += p.stockQty * p.priceCents;
      }
    }
    return { tracked, units, low, zero, costValue, saleValue };
  }, [active]);

  const shown = useMemo(() => {
    const tokens = norm(q).split(/\s+/).filter(Boolean);
    return active.filter((p) => {
      const tracked = p.stockQty !== null && p.stockQty !== undefined;
      if (filter === 'tracked' && !tracked) return false;
      if (filter === 'untracked' && tracked) return false;
      if (filter === 'low' && (!tracked || (p.stockQty ?? 0) > (p.minStock ?? 0))) return false;
      if (filter === 'zero' && (!tracked || (p.stockQty ?? 0) > 0)) return false;
      if (category && (p.category ?? '').trim() !== category) return false;
      if (!tokens.length) return true;
      const hay = norm(`${p.name} ${p.barcode} ${p.category ?? ''}`);
      return tokens.every((t) => hay.includes(t));
    });
  }, [active, filter, category, q]);

  const quickAdjust = async (p: Product, delta: number, note?: string) => {
    if (busy) return;
    setBusy(true);
    try {
      await call('products.stock.adjust', {
        id: p.id,
        delta,
        note: note ?? (delta > 0 ? tr('Entrada rápida', 'Quick restock') : tr('Ajuste rápido', 'Quick adjust')),
      });
      onChanged();
      loadMoves();
    } catch (e) {
      toast.error(errorText(e));
    } finally {
      setBusy(false);
    }
  };

  const enableTracking = async (p: Product) => {
    await quickAdjust(p, 0, tr('Control de stock activado', 'Stock tracking enabled'));
  };

  const saveAdjust = async () => {
    if (!adjusting || busy) return;
    const n = Math.round(Number(adjQty.replace(',', '.')));
    if (!Number.isFinite(n)) {
      toast.error(tr('Cantidad no válida', 'Invalid quantity'));
      return;
    }
    setBusy(true);
    try {
      await call('products.stock.adjust', {
        id: adjusting.id,
        delta: adjMode === 'delta' ? n : undefined,
        setQty: adjMode === 'set' ? n : undefined,
        note: adjNote.trim() || (adjMode === 'set' ? tr('Recuento manual', 'Manual count') : tr('Ajuste manual', 'Manual adjust')),
      });
      toast.ok(tr('Stock actualizado', 'Stock updated'));
      setAdjusting(null);
      setAdjNote('');
      onChanged();
      loadMoves();
    } catch (e) {
      toast.error(errorText(e));
    } finally {
      setBusy(false);
    }
  };

  const exportCsv = async () => {
    try {
      const r = await call<{ path: string }>('products.stock.export');
      const name = r.path.split(/[\\/]/).pop();
      toast.ok(`${tr('Exportado a', 'Exported to')} ${r.path}`, {
        sticky: true,
        action: {
          label: tr('Abrir carpeta', 'Open folder'),
          run: () => call('app.reveal', { what: 'exports', name }).catch((e) => toast.error(errorText(e))),
        },
      });
    } catch (e) {
      toast.error(errorText(e));
    }
  };

  return (
    <div className="stock-page">
      <div className="stock-scroll">
        <div className="page-head">
          <div>
            <h1>{tr('Stock e inventario', 'Stock & inventory')}</h1>
            <p className="muted">
              {tr('Controla existencias, entradas rápidas, avisos de mínimo y valor del almacén.', 'Track quantities, quick restocks, low-stock alerts and inventory value.')}
            </p>
          </div>
          <div className="page-actions">
            <div className="search-sm">
              <Search size={16} />
              <input value={q} onChange={(e) => setQ(e.target.value)} placeholder={tr('Buscar producto, código o categoría', 'Search product, code or category')} />
            </div>
            <button className="btn" onClick={exportCsv}>
              <FileSpreadsheet size={16} />
              {tr('Exportar CSV', 'Export CSV')}
            </button>
          </div>
        </div>

        <div className="stock-kpis">
          <div className="stat">
            <span>{tr('Controlados', 'Tracked')}</span>
            <b>{stats.tracked}</b>
            <small className="muted">{active.length} {tr('activos en catálogo', 'active total')}</small>
          </div>
          <div className="stat">
            <span>{tr('Unidades totales', 'Total units')}</span>
            <b>{stats.units}</b>
          </div>
          <div className={`stat${stats.low > 0 ? ' stock-kpi-warn' : ''}`}>
            <span>{tr('Bajo stock', 'Low stock')}</span>
            <b>{stats.low}</b>
          </div>
          <div className={`stat${stats.zero > 0 ? ' stock-kpi-bad' : ''}`}>
            <span>{tr('Sin stock (0)', 'Out of stock')}</span>
            <b>{stats.zero}</b>
          </div>
          <div className="stat">
            <span>{tr('Valor almacén', 'Stock value')}</span>
            <b>{eur(stats.saleValue)}</b>
            <small className="muted">{tr('Coste', 'Cost')}: {eur(stats.costValue)}</small>
          </div>
        </div>

        <div className="filters">
          <div className="chips">
            {([
              ['all', tr('Todos', 'All')],
              ['tracked', tr('Con control', 'Tracked')],
              ['low', tr('Bajo stock', 'Low stock')],
              ['zero', tr('Agotados', 'Out of stock')],
              ['untracked', tr('Sin seguimiento', 'Untracked')],
            ] as [Filter, string][]).map(([id, label]) => (
              <button key={id} className={`chip${filter === id ? ' on' : ''}`} onClick={() => setFilter(id)}>
                {label}
              </button>
            ))}
          </div>
          {categories.length > 0 && (
            <select className="stock-cat-select" value={category} onChange={(e) => setCategory(e.target.value)} aria-label={tr('Categoría', 'Category')}>
              <option value="">{tr('Todas las categorías', 'All categories')}</option>
              {categories.map((c) => (
                <option key={c} value={c}>{c}</option>
              ))}
            </select>
          )}
        </div>

        <div className="stock-layout">
          <div className="table-card stock-table-wrap">
            {shown.length === 0 ? (
              <Empty
                icon={<Boxes size={28} />}
                title={tr('No hay artículos en esta vista', 'No items in this view')}
                text={tr('Prueba otro filtro o activa el control de stock en un producto.', 'Try another filter or enable stock tracking on a product.')}
              />
            ) : (
              <table className="table">
                <thead>
                  <tr>
                    <th>{tr('Producto', 'Product')}</th>
                    <th>{tr('Categoría', 'Category')}</th>
                    <th className="num">{tr('Stock', 'Stock')}</th>
                    <th className="num">{tr('Mín.', 'Min')}</th>
                    <th className="num">{tr('PVP', 'Price')}</th>
                    <th className="stock-actions-col">{tr('Acciones rápidas', 'Quick actions')}</th>
                  </tr>
                </thead>
                <tbody>
                  {shown.slice(0, 300).map((p) => {
                    const tracked = p.stockQty !== null && p.stockQty !== undefined;
                    const qty = p.stockQty ?? 0;
                    const isLow = tracked && qty <= (p.minStock ?? 0);
                    const isZero = tracked && qty <= 0;
                    return (
                      <tr key={p.id}>
                        <td>
                          <span className="strong">{p.name}</span>
                          {p.barcode && <div className="mono muted small">{p.barcode}</div>}
                        </td>
                        <td className="muted">{p.category || '—'}</td>
                        <td className="num">
                          {tracked ? (
                            <span className={`badge${isZero ? ' red' : isLow ? ' amber' : ' green'}`}>
                              {isZero ? <AlertTriangle size={12} /> : <PackageCheck size={12} />} {qty}{p.unit ? ` ${p.unit}` : ''}
                            </span>
                          ) : (
                            <span className="muted">—</span>
                          )}
                        </td>
                        <td className="num muted">{tracked ? (p.minStock ?? 0) : '—'}</td>
                        <td className="num">{eur(p.priceCents)}</td>
                        <td className="stock-actions-col">
                          {tracked ? (
                            <div className="stock-quick-btns">
                              <button type="button" onClick={() => quickAdjust(p, -1)} disabled={busy} title="−1">
                                <Minus size={12} />1
                              </button>
                              <button type="button" onClick={() => quickAdjust(p, 1)} disabled={busy} title="+1">
                                <Plus size={12} />1
                              </button>
                              <button type="button" onClick={() => quickAdjust(p, 5)} disabled={busy} title="+5">+5</button>
                              <button type="button" onClick={() => quickAdjust(p, 10)} disabled={busy} title="+10">+10</button>
                              <button
                                type="button"
                                className="adj"
                                onClick={() => {
                                  setAdjusting(p);
                                  setAdjMode('set');
                                  setAdjQty(String(qty));
                                  setAdjNote('');
                                }}
                                title={tr('Ajustar o fijar cantidad', 'Adjust or set quantity')}
                              >
                                <SlidersHorizontal size={12} />
                              </button>
                            </div>
                          ) : (
                            <button type="button" className="btn sm" onClick={() => enableTracking(p)} disabled={busy}>
                              {tr('Activar control', 'Track stock')}
                            </button>
                          )}
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            )}
          </div>

          <aside className="card stock-moves-card">
            <div className="card-head">
              <h2>{tr('Movimientos recientes', 'Recent moves')}</h2>
            </div>
            <div className="stock-moves-list">
              {moves.length === 0 ? (
                <p className="muted small">{tr('Aún no hay movimientos de stock registrados.', 'No stock movements recorded yet.')}</p>
              ) : (
                moves.slice(0, 25).map((m) => (
                  <div key={m.id} className="stock-move-row">
                    <span className={`stock-delta ${m.delta >= 0 ? 'pos' : 'neg'}`}>
                      {m.delta >= 0 ? `+${m.delta}` : m.delta}
                    </span>
                    <div className="stock-move-main">
                      <b>{m.productName || `#${m.productId}`}</b>
                      <small>{[m.note || m.kind, m.byName, dateTime(m.at)].filter(Boolean).join(' · ')}</small>
                    </div>
                    <span className="mono muted small">→ {m.afterQty}</span>
                  </div>
                ))
              )}
            </div>
          </aside>
        </div>
      </div>

      <div className="partner-foot">
        <PartnerBanner bundle={partnerBundle} variant="footer" screen="stock" admin={admin} />
      </div>

      {adjusting && (
        <Modal
          title={`${tr('Ajustar stock', 'Adjust stock')} · ${adjusting.name}`}
          onClose={() => setAdjusting(null)}
          actions={
            <>
              <button className="btn btn-ghost" onClick={() => setAdjusting(null)}>
                {tr('Cancelar', 'Cancel')}
              </button>
              <button className="btn btn-primary" onClick={saveAdjust} disabled={busy}>
                {tr('Guardar', 'Save')}
              </button>
            </>
          }
        >
          <div className="stack">
            <div className="row-gap">
              <button type="button" className={`chip${adjMode === 'delta' ? ' on' : ''}`} onClick={() => { setAdjMode('delta'); setAdjQty('1'); }}>
                {tr('Sumar / restar', 'Add / subtract')}
              </button>
              <button type="button" className={`chip${adjMode === 'set' ? ' on' : ''}`} onClick={() => { setAdjMode('set'); setAdjQty(String(adjusting.stockQty ?? 0)); }}>
                {tr('Fijar cantidad exacta', 'Set exact count')}
              </button>
            </div>
            <Field label={adjMode === 'delta' ? tr('Unidades (+ entrada, − salida)', 'Units (+ in, − out)') : tr('Nuevo stock actual', 'New current stock')}>
              <input type="number" autoFocus value={adjQty} onChange={(e) => setAdjQty(e.target.value)} />
            </Field>
            <Field label={tr('Nota / motivo (opcional)', 'Note / reason (optional)')}>
              <input value={adjNote} onChange={(e) => setAdjNote(e.target.value)} maxLength={120} placeholder={tr('Ej. Pedido proveedor, rotura, inventario…', 'e.g. Supplier order, damage, recount…')} />
            </Field>
          </div>
        </Modal>
      )}
    </div>
  );
}
