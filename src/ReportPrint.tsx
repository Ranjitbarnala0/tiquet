import { useEffect, useState } from 'react';
import { FileDown, Printer } from 'lucide-react';
import { call } from './api';
import { shortDate } from './format';
import { errorText, tr, warningText } from './i18n';
import { Paper } from './Paper';
import { PrinterPick, type OneOff } from './PrinterPick';
import { SheetView, type Sheet } from './Sheets';
import { useToast } from './toast';
import type { PLine, Settings } from './types';
import { Modal, Segmented } from './ui';

type ReportFormat = 'auto' | 'a4' | 'ticket';

interface PreviewReply {
  format: 'a4' | 'ticket';
  sheets?: Sheet[];
  lines?: PLine[];
  count: number;
  totalCents: number;
}

interface Props {
  range: { from: string; to: string };
  settings: Settings;
  onClose: () => void;
  onSetupPrinter?: () => void;
}

export function ReportPrintModal({ range, settings, onClose, onSetupPrinter }: Props) {
  const toast = useToast();
  const [format, setFormat] = useState<ReportFormat>('auto');
  const [detail, setDetail] = useState(true);
  const [printer, setPrinter] = useState<OneOff | null>(null);
  const [preview, setPreview] = useState<PreviewReply | null>(null);
  const [loading, setLoading] = useState(false);
  const [busy, setBusy] = useState(false);

  const effectiveFormat: 'a4' | 'ticket' =
    format !== 'auto'
      ? format
      : preview?.format ?? (settings.invoicePrinter?.trim() ? 'a4' : 'ticket');

  useEffect(() => {
    let alive = true;
    setLoading(true);
    call<PreviewReply>('reports.preview', {
      from: range.from,
      to: range.to,
      format,
      detail,
      printer: printer ?? undefined,
    })
      .then((r) => alive && setPreview(r))
      .catch((e) => alive && toast.error(errorText(e)))
      .finally(() => alive && setLoading(false));
    return () => {
      alive = false;
    };
  }, [range.from, range.to, format, detail, printer, toast]);

  const doPrint = async () => {
    if (busy) return;
    setBusy(true);
    try {
      const r = await call<{ warning: string | null; format: 'a4' | 'ticket' }>('reports.print', {
        from: range.from,
        to: range.to,
        format: effectiveFormat,
        detail,
        printer: printer ?? undefined,
      });
      if (r.warning) toast.info(warningText(r.warning));
      else {
        toast.ok(
          r.format === 'a4'
            ? tr('Hoja de ventas enviada a la impresora A4', 'Sales sheet sent to A4 printer')
            : tr('Resumen enviado a la impresora de tickets', 'Summary sent to receipt printer'),
        );
      }
      onClose();
    } catch (e) {
      toast.error(errorText(e));
    } finally {
      setBusy(false);
    }
  };

  const doPdf = async () => {
    if (busy) return;
    setBusy(true);
    try {
      const r = await call<{ path: string; format: 'a4' | 'ticket' }>('reports.pdf', {
        from: range.from,
        to: range.to,
        format: effectiveFormat,
        detail,
      });
      const name = r.path.split(/[\\/]/).pop();
      toast.ok(`${tr('PDF guardado en', 'PDF saved to')} ${r.path}`, {
        sticky: true,
        action: {
          label: tr('Abrir carpeta', 'Open folder'),
          run: () => call('app.reveal', { what: 'exports', name }).catch((e) => toast.error(errorText(e))),
        },
      });
    } catch (e) {
      toast.error(errorText(e));
    } finally {
      setBusy(false);
    }
  };

  const titlePeriod = range.from === range.to ? shortDate(range.from) : `${shortDate(range.from)} – ${shortDate(range.to)}`;

  return (
    <Modal
      wide
      title={`${tr('Hoja de ventas', 'Sales sheet')} · ${titlePeriod}`}
      onClose={onClose}
      actions={
        <>
          <button className="btn btn-primary" onClick={doPrint} disabled={busy || loading}>
            <Printer size={16} />
            {effectiveFormat === 'a4' ? tr('Imprimir en A4', 'Print A4') : tr('Imprimir en ticket', 'Print receipt')}
          </button>
          <button className="btn" onClick={doPdf} disabled={busy || loading}>
            <FileDown size={16} />
            {tr('Guardar PDF', 'Save PDF')}
          </button>
          <button className="btn btn-ghost" onClick={onClose}>
            {tr('Cerrar', 'Close')}
          </button>
        </>
      }
    >
      <div className="report-modal">
        <div className="report-controls">
          <div className="report-ctrl">
            <span className="report-lbl">{tr('Formato', 'Format')}</span>
            <Segmented
              value={format}
              onChange={(v) => {
                setFormat(v as ReportFormat);
                setPrinter(null);
              }}
              options={[
                { value: 'auto', label: `${tr('Automático', 'Auto')} (${preview?.format === 'a4' ? 'A4' : tr('Ticket', 'Roll')})` },
                { value: 'a4', label: tr('Hoja A4', 'A4 sheet') },
                { value: 'ticket', label: tr('Ticket (rollo)', 'Receipt roll') },
              ]}
            />
          </div>
          <div className="report-ctrl">
            <span className="report-lbl">{tr('Detalle', 'Content')}</span>
            <Segmented
              value={detail ? 'full' : 'sum'}
              onChange={(v) => setDetail(v === 'full')}
              options={[
                { value: 'full', label: tr('Resumen + operaciones', 'Summary + transactions') },
                { value: 'sum', label: tr('Solo resumen', 'Summary only') },
              ]}
            />
          </div>
          <div className="report-ctrl">
            <span className="report-lbl">{tr('Impresora', 'Printer')}</span>
            <div className="report-printer-row">
              <PrinterPick format={effectiveFormat} value={printer} onChange={setPrinter} again={settings} />
              {onSetupPrinter && (
                <button type="button" className="link" onClick={() => { onClose(); onSetupPrinter(); }}>
                  {tr('Configurar', 'Set up')}
                </button>
              )}
            </div>
          </div>
        </div>
        <div className="report-preview">
          {preview?.format === 'a4' && preview.sheets && (
            <SheetView sheets={preview.sheets} busy={loading} />
          )}
          {preview?.format === 'ticket' && preview.lines && (
            <div className="report-ticket-wrap">
              <Paper
                lines={preview.lines}
                logo={null}
                cols={printer?.kind === 'windows' && printer.columns ? printer.columns : settings.columns}
                modern={settings.ticketStyle !== 'classic'}
              />
            </div>
          )}
          {!preview && loading && <p className="muted" style={{ textAlign: 'center', padding: 24 }}>{tr('Preparando vista previa…', 'Preparing preview…')}</p>}
        </div>
      </div>
    </Modal>
  );
}
