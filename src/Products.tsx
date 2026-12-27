import { useCallback, useEffect, useMemo, useRef, useState, type FormEvent } from 'react';
import { Archive, FileSpreadsheet, Minus, Package, Plus, Search, Star, Trash2 } from 'lucide-react';
import { call } from './api';
import { parseCsv, toProducts, type ProductIn } from './csv';
import { eur, fmt, norm, parseMoney, parseVatRates, productOrder, rate } from './format';
import { errorText, tr } from './i18n';
import { PartnerBanner } from './PartnerBanner';
import { useToast } from './toast';
import type { PartnerBundle, Product, Settings, StockMove } from './types';
import { Drawer, Empty, Field, Modal, Toggle } from './ui';

// a long catalogue is searched, not scrolled; drawing thousands of rows only
// slows the screen down
const SHOW = 300;

interface Draft {
  id: number;
  name: string;
  price: string;
  vatBp: number;
  barcode: string;
  favorite: boolean;
  active: boolean;
  trackStock: boolean;
  stockQty: string;
  minStock: string;
  cost: string;
  category: string;
  unit: string;
}

export function Products({ settings, partnerBundle, onChanged }: { settings: Settings; partnerBundle: PartnerBundle; onChanged: () => void }) {
  const toast = useToast();
  const [all, setAll] = useState<Product[] | null>(null);
  const [q, setQ] = useState('');
  const [archived, setArchived] = useState(false);
  const [lowOnly, setLowOnly] = useState(false);
  const [edit, setEdit] = useState<Draft | null>(null);
  const [moves, setMoves] = useState<StockMove[]>([]);
  const [opened, setOpened] = useState('');
  const [busy, setBusy] = useState(false);
  const [importing, setImporting] = useState<{ file: string; rows: ProductIn[]; skipped: number; columns: string[] } | null>(null);
  const fileRef = useRef<HTMLInputElement>(null);
  const vatRates = useMemo(() => parseVatRates(settings.customVatRates), [settings.customVatRates]);

  const load = useCallback(() => {
    call<Product[]>('products.list', { all: true })
      .then(setAll)
      .catch((e) => toast.error(errorText(e)));
  }, [toast]);

  useEffect(load, [load]);

  const shown = useMemo(() => {
    const tokens = norm(q).split(/\s+/).filter(Boolean);
    return (all ?? [])
      .filter((p) => {
        if (p.active === archived) return false;
        if (lowOnly && (p.stockQty === null || p.stockQty === undefined || p.stockQty > (p.minStock ?? 0))) return false;
        return tokens.every((t) => norm(p.name).includes(t) || p.barcode.includes(t) || norm(p.category ?? '').includes(t));
      })
      .sort(productOrder(settings.productOrder === 'az'));
  }, [all, q, archived, lowOnly, settings.productOrder]);

  const archivedCount = (all ?? []).filter((p) => !p.active).length;
  const lowCount = (all ?? []).filter((p) => p.active && p.stockQty !== null && p.stockQty !== undefined && p.stockQty <= (p.minStock ?? 0)).length;

  const open = (p?: Product) => {
    const d: Draft = p
      ? {
          id: p.id,
          name: p.name,
          price: fmt(p.priceCents),
          vatBp: p.vatBp,
          barcode: p.barcode,
          favorite: p.favorite,
          active: p.active,
          trackStock: p.stockQty !== null && p.stockQty !== undefined,
          stockQty: p.stockQty !== null && p.stockQty !== undefined ? String(p.stockQty) : '0',
          minStock: String(p.minStock ?? 0),
          cost: (p.costCents ?? 0) > 0 ? fmt(p.costCents ?? 0) : '',
          category: p.category ?? '',
          unit: p.unit ?? '',
        }
      : {
          id: 0,
          name: '',
          price: '',
          vatBp: settings.defaultVatBp,
          barcode: '',
          favorite: false,
          active: true,
          trackStock: false,
          stockQty: '0',
          minStock: '0',
          cost: '',
          category: '',
          unit: '',
        };
    setEdit(d);
    setOpened(JSON.stringify(d));
    setMoves([]);
    if (p?.id) {
      call<StockMove[]>('products.stock.moves', { productId: p.id, limit: 20 })
        .then(setMoves)
        .catch(() => setMoves([]));
    }
  };
  const dirty = !!edit && JSON.stringify(edit) !== opened;

  const price = edit ? parseMoney(edit.price || '0') : null;
  const costParsed = edit && edit.cost.trim() ? parseMoney(edit.cost) : 0;
  const valid = !!edit && edit.name.trim().length > 0 && price !== null && price >= 0 && costParsed !== null && costParsed >= 0;

  const save = async (d: Draft, patch: Partial<Draft> = {}) => {
    const next = { ...d, ...patch };
    const cents = parseMoney(next.price || '0');
    const costCents = next.cost.trim() ? parseMoney(next.cost) : 0;
    if (busy || !next.name.trim() || cents === null || cents < 0 || costCents === null || costCents < 0) return;
    setBusy(true);
    try {
      await call<Product>('products.save', {
        id: next.id,
        name: next.name,
        priceCents: cents,
        vatBp: next.vatBp,
        barcode: next.barcode,
        favorite: next.favorite,
        active: next.active,
        stockQty: next.trackStock ? Math.round(Number(next.stockQty) || 0) : null,
        minStock: Math.max(0, Math.round(Number(next.minStock) || 0)),
        costCents,
        category: next.category.trim(),
        unit: next.unit.trim(),
      });
      toast.ok(
        patch.active === false
          ? tr('Producto archivado', 'Product archived')
          : patch.active === true
            ? tr('Producto restaurado', 'Product restored')
            : tr('Producto guardado', 'Product saved'),
      );
      setEdit(null);
      load();
      onChanged();
    } catch (e) {
      toast.error(errorText(e));
    } finally {
      setBusy(false);
    }
  };

  const adjustStock = async (p: Product, delta: number) => {
    try {
      await call('products.stock.adjust', { id: p.id, delta, note: delta > 0 ? tr('Reposición rápida', 'Quick restock') : tr('Ajuste rápido', 'Quick adjust') });
      load();
      onChanged();
    } catch (e) {
      toast.error(errorText(e));
    }
  };

  // never sold: gone for good; on tickets already: archived, so those tickets
  // keep its name
  const del = async (d: Draft) => {
    if (busy || !d.id) return;
    setBusy(true);
    try {
      const r = await call<{ deleted: boolean }>('products.delete', { id: d.id });
      toast.ok(r.deleted ? tr('Producto eliminado', 'Product deleted') : tr('Ya tenía ventas: se ha archivado para conservar el historial', 'It had sales: archived to keep the history'));
      setEdit(null);
      load();
      onChanged();
    } catch (e) {
      toast.error(errorText(e));
    } finally {
      setBusy(false);
    }
  };

  const toggleFav = async (p: Product) => {
    try {
      await call('products.save', { ...p, favorite: !p.favorite });
      load();
      onChanged();
    } catch (e) {
      toast.error(errorText(e));
    }
  };

  const pickFile = async (f: File | undefined) => {
    if (!f) return;
    const text = await f.text();
    const r = toProducts(parseCsv(text));
    if (!r.rows.length) {
      toast.error(tr('No se encontraron productos en el archivo', 'No products found in the file'));
      return;
    }
    setImporting({ file: f.name, ...r });
  };

  const doImport = async () => {
    if (!importing || busy) return;
    setBusy(true);
    try {
      const r = await call<{ inserted: number; updated: number }>('products.import', { rows: importing.rows });
      toast.ok(tr(`${r.inserted} nuevos, ${r.updated} actualizados`, `${r.inserted} new, ${r.updated} updated`));
      setImporting(null);
      load();
      onChanged();
    } catch (e) {
      toast.error(errorText(e));
    } finally {
      setBusy(false);
    }
  };

  const submit = (e: FormEvent) => {
    e.preventDefault();
    if (edit && valid) save(edit);
  };

  return (
    <div className="page">
      <div className="page-head">
        <div>
          <h1>{tr('Productos', 'Products')}</h1>
          <p className="muted">
            {(all ?? []).length - archivedCount} {tr('activos', 'active')}
            {lowCount > 0 && (
              <>
                {' · '}
                <button className={`link${lowOnly ? ' strong' : ''}`} onClick={() => { setArchived(false); setLowOnly(!lowOnly); }}>
                  {lowOnly ? tr('ver todos', 'show all') : `${lowCount} ${tr('bajo stock', 'low stock')}`}
                </button>
              </>
            )}
            {archivedCount > 0 && (
              <>
                {' · '}
                <button className="link" onClick={() => { setLowOnly(false); setArchived(!archived); }}>
                  {archived ? tr('ver activos', 'show active') : `${archivedCount} ${tr('archivados', 'archived')}`}
                </button>
              </>
            )}
          </p>
        </div>
        <div className="page-actions">
          <div className="search-sm">
            <Search size={16} />
            <input value={q} onChange={(e) => setQ(e.target.value)} placeholder={tr('Buscar por nombre o código', 'Search by name or code')} />
          </div>
          <input ref={fileRef} type="file" accept=".csv,.txt,text/csv" hidden onChange={(e) => {
            pickFile(e.target.files?.[0]);
            e.target.value = '';
          }} />
          <button className="btn" onClick={() => fileRef.current?.click()}>
            <FileSpreadsheet size={16} />
            {tr('Importar CSV', 'Import CSV')}
          </button>
          <button className="btn btn-primary" onClick={() => open()}>
            <Plus size={16} />
            {tr('Nuevo producto', 'New product')}
          </button>
        </div>
      </div>

      <div className="table-card">
        {all && shown.length === 0 ? (
          <Empty
            icon={<Package size={28} />}
            title={q ? tr('Nada coincide con la búsqueda', 'Nothing matches the search') : tr('Aún no hay productos', 'No products yet')}
            text={q ? undefined : tr('Crea el primero o importa una hoja de cálculo con nombre y precio.', 'Create the first one or import a spreadsheet with name and price.')}
          />
        ) : (
          <table className="table">
            <thead>
              <tr>
                <th className="w-star" />
                <th>{tr('Nombre', 'Name')}</th>
                <th>{tr('Código', 'Code')}</th>
                <th className="num">Stock</th>
                <th className="num">IVA</th>
                <th className="num">{tr('Precio', 'Price')}</th>
                <th className="num">{tr('Vendidos', 'Sold')}</th>
              </tr>
            </thead>
            <tbody>
              {shown.slice(0, SHOW).map((p) => {
                const tracked = p.stockQty !== null && p.stockQty !== undefined;
                const low = tracked && (p.stockQty ?? 0) <= (p.minStock ?? 0);
                const margin = (p.costCents ?? 0) > 0 && p.priceCents > 0 ? Math.round(((p.priceCents - (p.costCents ?? 0)) / p.priceCents) * 100) : null;
                return (
                <tr key={p.id} onClick={() => open(p)} className="clickable">
                  <td className="w-star">
                    <button
                      className={`star-btn${p.favorite ? ' on' : ''}`}
                      onClick={(e) => {
                        e.stopPropagation();
                        toggleFav(p);
                      }}
                      aria-label={tr('Favorito', 'Favorite')}
                      title={tr('Favorito: sale el primero al buscar', 'Favourite: comes first when searching')}
                    >
                      <Star size={16} />
                    </button>
                  </td>
                  <td>
                    <span className="strong">{p.name}</span>
                    {p.category && <span className="badge prod-cat">{p.category}</span>}
                    {margin !== null && <span className="badge green prod-cat">{margin}%</span>}
                  </td>
                  <td className="mono muted">{p.barcode || '-'}</td>
                  <td className="num" onClick={(e) => e.stopPropagation()}>
                    {tracked ? (
                      <span className={`stock-inline${low ? ' low' : ''}`}>
                        <button type="button" onClick={() => adjustStock(p, -1)} aria-label={tr('Restar 1', 'Subtract 1')}>
                          <Minus size={12} />
                        </button>
                        <b>{p.stockQty}{p.unit ? ` ${p.unit}` : ''}</b>
                        <button type="button" onClick={() => adjustStock(p, 1)} aria-label={tr('Sumar 1', 'Add 1')}>
                          <Plus size={12} />
                        </button>
                      </span>
                    ) : (
                      <span className="muted">—</span>
                    )}
                  </td>
                  <td className="num muted">{rate(p.vatBp)}</td>
                  <td className="num strong">{p.priceCents ? eur(p.priceCents) : <span className="badge">{tr('Libre', 'Open')}</span>}</td>
                  <td className="num muted">{p.soldQty}</td>
                </tr>
                );
              })}
            </tbody>
          </table>
        )}
        {shown.length > SHOW && (
          <p className="cap-note">
            {tr(`Se muestran ${SHOW} de ${shown.length}. Busca por nombre o código para encontrar el resto.`, `Showing ${SHOW} of ${shown.length}. Search by name or code to find the rest.`)}
          </p>
        )}
      </div>

      {edit && (
        <Drawer
          title={edit.id ? tr('Editar producto', 'Edit product') : tr('Nuevo producto', 'New product')}
          dirty={dirty}
          onClose={() => setEdit(null)}
          footer={
            <>
              {edit.id ? (
                <div className="row-gap">
                  <button className="btn btn-danger-ghost" onClick={() => del(edit)} disabled={busy} title={tr('Si ya se vendió, se archiva', 'If it was sold, it is archived')}>
                    <Trash2 size={16} />
                    {tr('Eliminar', 'Delete')}
                  </button>
                  <button className="btn btn-ghost" onClick={() => save(edit, { active: !edit.active })} disabled={busy}>
                    <Archive size={16} />
                    {edit.active ? tr('Archivar', 'Archive') : tr('Restaurar', 'Restore')}
                  </button>
                </div>
              ) : (
                <span />
              )}
              <button className="btn btn-primary" onClick={() => save(edit)} disabled={!valid || busy}>
                {tr('Guardar', 'Save')}
              </button>
            </>
          }
        >
          <form onSubmit={submit} className="stack">
            <Field label={tr('Nombre', 'Name')}>
              <input autoFocus value={edit.name} onChange={(e) => setEdit({ ...edit, name: e.target.value })} maxLength={120} />
            </Field>
            <div className="grid2">
              <Field
                label={tr('Precio con IVA', 'Price incl. VAT')}
                hint={tr('0 = se pide el precio al vender', '0 = asks for the price at the till')}
                error={price === null ? tr('Precio no válido', 'Invalid price') : undefined}
              >
                <div className="money-input">
                  <input value={edit.price} onChange={(e) => setEdit({ ...edit, price: e.target.value })} inputMode="decimal" placeholder="0,00" />
                  <span>€</span>
                </div>
              </Field>
              <Field label="IVA">
                <select value={edit.vatBp} onChange={(e) => setEdit({ ...edit, vatBp: Number(e.target.value) })}>
                  {[...new Set([...vatRates, edit.vatBp])].map((r) => (
                    <option key={r} value={r}>
                      {rate(r)}
                    </option>
                  ))}
                </select>
              </Field>
            </div>
            <div className="grid2">
              <Field label={tr('Categoría (opcional)', 'Category (optional)')}>
                <input value={edit.category} onChange={(e) => setEdit({ ...edit, category: e.target.value })} maxLength={40} placeholder={tr('Fundas, Cables…', 'Cases, Cables…')} />
              </Field>
              <Field label={tr('Unidad (opcional)', 'Unit (optional)')}>
                <input value={edit.unit} onChange={(e) => setEdit({ ...edit, unit: e.target.value })} maxLength={16} placeholder="ud, h, pack…" />
              </Field>
            </div>
            <Field label={tr('Coste unitario (opcional)', 'Unit cost (optional)')} hint={tr('Solo para informes internos de margen', 'For internal margin reports only')}>
              <div className="money-input">
                <input value={edit.cost} onChange={(e) => setEdit({ ...edit, cost: e.target.value })} inputMode="decimal" placeholder="0,00" />
                <span>€</span>
              </div>
            </Field>
            <Toggle
              checked={edit.trackStock}
              onChange={(v) => setEdit({ ...edit, trackStock: v })}
              label={tr('Controlar stock', 'Track stock')}
              hint={tr('Descuenta al vender y repone al devolver o anular', 'Deducts on sale and restocks on return or void')}
            />
            {edit.trackStock && (
              <div className="grid2">
                <Field label={tr('Stock actual', 'Current stock')}>
                  <input type="number" value={edit.stockQty} onChange={(e) => setEdit({ ...edit, stockQty: e.target.value })} />
                </Field>
                <Field label={tr('Stock mínimo (aviso)', 'Low stock alert')}>
                  <input type="number" min={0} value={edit.minStock} onChange={(e) => setEdit({ ...edit, minStock: e.target.value })} />
                </Field>
              </div>
            )}
            {moves.length > 0 && (
              <div className="stock-history">
                <span className="field-label">{tr('Últimos movimientos de stock', 'Recent stock moves')}</span>
                <ul>
                  {moves.slice(0, 6).map((m) => (
                    <li key={m.id}>
                      <span className={m.delta >= 0 ? 'pos' : 'neg'}>{m.delta >= 0 ? `+${m.delta}` : m.delta}</span>
                      <span>{m.note || m.kind}</span>
                      <small className="muted">→ {m.afterQty}</small>
                    </li>
                  ))}
                </ul>
              </div>
            )}
            <Field label={tr('Código de barras', 'Barcode')} hint={tr('Opcional. Haz clic aquí y escanéalo.', 'Optional. Click here and scan it.')}>
              <input
                value={edit.barcode}
                onChange={(e) => setEdit({ ...edit, barcode: e.target.value })}
                className="mono"
                onKeyDown={(e) => e.key === 'Enter' && e.preventDefault()}
              />
            </Field>
            <Toggle
              checked={edit.favorite}
              onChange={(v) => setEdit({ ...edit, favorite: v })}
              label={tr('Favorito', 'Favourite')}
              hint={tr('Sale el primero al buscar', 'Comes first when searching')}
            />
            <button type="submit" hidden />
          </form>
        </Drawer>
      )}

      {importing && (
        <Modal
          wide
          title={tr('Importar productos', 'Import products')}
          onClose={() => setImporting(null)}
          actions={
            <>
              <button className="btn btn-ghost" onClick={() => setImporting(null)}>
                {tr('Cancelar', 'Cancel')}
              </button>
              <button className="btn btn-primary" onClick={doImport} disabled={busy}>
                {tr(`Importar ${importing.rows.length}`, `Import ${importing.rows.length}`)}
              </button>
            </>
          }
        >
          <p className="muted">
            {importing.file}: {importing.rows.length} {tr('productos', 'products')}
            {importing.skipped > 0 &&
              ` · ${tr(`se ignoran ${importing.skipped} fila(s) sin nombre o precio`, `${importing.skipped} row(s) without a name or price will be skipped`)}`}
            .{' '}
            {tr(
              'Si un producto ya existe (mismo código o nombre) se actualiza; lo que el archivo no trae, como el código o el IVA, se queda como estaba.',
              'Existing products (same code or name) are updated; anything the file does not have, such as the code or the VAT, stays as it was.',
            )}
          </p>
          {importing.columns.length > 0 && (
            <p className="muted small">
              {tr('Columnas usadas', 'Columns used')}: <b>{importing.columns.join(' · ')}</b>
            </p>
          )}
          <div className="table-card inset">
            <table className="table compact">
              <thead>
                <tr>
                  <th>{tr('Nombre', 'Name')}</th>
                  <th>{tr('Código', 'Code')}</th>
                  <th className="num">IVA</th>
                  <th className="num">{tr('Precio', 'Price')}</th>
                </tr>
              </thead>
              <tbody>
                {importing.rows.slice(0, 8).map((r, i) => (
                  <tr key={i}>
                    <td>{r.name}</td>
                    <td className="mono muted">{r.barcode ?? tr('sin cambio', 'unchanged')}</td>
                    <td className="num">{r.vatBp === undefined ? <span className="muted">{tr('sin cambio', 'unchanged')}</span> : rate(r.vatBp)}</td>
                    <td className="num">{eur(r.priceCents)}</td>
                  </tr>
                ))}
              </tbody>
            </table>
            {importing.rows.length > 8 && <p className="muted small pad">{tr(`y ${importing.rows.length - 8} más`, `and ${importing.rows.length - 8} more`)}</p>}
          </div>
        </Modal>
      )}
      <div className="partner-foot">
        <PartnerBanner bundle={partnerBundle} variant="footer" screen="products" admin />
      </div>
    </div>
  );
}
