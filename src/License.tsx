import { useCallback, useEffect, useState } from 'react';
import { Check, Copy, LogOut, Phone, RefreshCw, ShieldAlert } from 'lucide-react';
import { call } from './api';
import { dateTime } from './format';
import { errorText, tr } from './i18n';
import { useToast } from './toast';
import type { CustomBillTemplate } from './types';

// What the control server says about this copy of Tiquet: locked, or not
// heard from for too long, it can look at everything but charges nothing;
// close to that it warns; it may also carry a message for the shop and ask
// for a newer version.
export interface LicenseState {
  server: boolean;
  status: 'ok' | 'locked' | 'lapsed' | 'expired' | 'new';
  message: string | null;
  blocked: boolean;
  warn: boolean;
  daysLeft: number | null;
  minVersion: string | null;
  updateNow: boolean;
  forceUpdate: boolean;
  device: string;
  checked: string | null;
  adsContact?: string | null;
  plan?: string | null;
  expiresAt?: string | null;
  lockMode?: 'soft' | 'hard';
  hiddenSections?: string[];
  billTemplates?: string[];
  defaultBillTemplate?: string | null;
  customTemplates?: CustomBillTemplate[];
  ticketStyles?: string[];
  error?: string;
}

const EVERY = 5 * 60_000;

export function useLicense(on: boolean) {
  const [state, setState] = useState<LicenseState | null>(null);
  const [checking, setChecking] = useState(false);
  const toast = useToast();

  const load = useCallback(() => {
    call<LicenseState>('license.state')
      .then(setState)
      .catch(() => {});
  }, []);

  useEffect(() => {
    if (!on) return;
    load();
    const t = window.setInterval(load, EVERY);
    return () => window.clearInterval(t);
  }, [on, load]);

  const check = useCallback(async () => {
    setChecking(true);
    try {
      const s = await call<LicenseState>('license.check');
      setState(s);
      if (s.error) toast.error(tr('No se ha podido llegar al servidor. Revisa que este PC tenga internet.', 'The server could not be reached. Check this PC has internet.'));
      else if (!s.blocked) toast.ok(tr('Comprobado: todo en orden', 'Checked: all in order'));
    } catch (e) {
      toast.error(errorText(e));
    } finally {
      setChecking(false);
    }
  }, [toast]);

  return { state, checking, check, reload: load };
}

export function LicenseBanner({ l }: { l: ReturnType<typeof useLicense> }) {
  const s = l.state;
  if (!s || !s.server || (!s.blocked && !s.warn && !s.message)) return null;
  const text = s.blocked
    ? s.status === 'locked'
      ? tr('Tiquet está bloqueado en este PC: se puede ver todo, pero no cobrar.', 'Tiquet is locked on this PC: everything can be seen, but nothing charged.')
      : s.status === 'expired'
        ? tr('La suscripción de Tiquet ha caducado en este PC: se puede ver todo, pero no cobrar.', 'The Tiquet subscription has expired on this PC: everything can be viewed, but nothing charged.')
        : s.status === 'lapsed'
          ? tr('Este PC lleva demasiado tiempo sin conectarse. Conéctalo a internet y pulsa Comprobar para seguir cobrando.', 'This PC has been offline for too long. Connect it to the internet and press Check to keep charging.')
          : tr('Este PC aún no ha podido comprobar su licencia. Conéctalo a internet y pulsa Comprobar.', 'This PC has not been able to check its licence yet. Connect it to the internet and press Check.')
    : s.warn
      ? s.expiresAt
        ? tr(
            `Atención: quedan ${s.daysLeft ?? 0} días de licencia/suscripción (${s.expiresAt}).`,
            `Notice: ${s.daysLeft ?? 0} days left on your licence/subscription (${s.expiresAt}).`,
          )
        : tr(
            `Conecta este PC a internet un momento: le quedan ${s.daysLeft ?? 0} días para comprobar su licencia.`,
            `Connect this PC to the internet for a moment: ${s.daysLeft ?? 0} days left to check its licence.`,
          )
      : '';
  return (
    <div className={`license-bar${s.blocked ? ' blocked' : s.warn ? ' warn' : ''}`} role={s.blocked ? 'alert' : 'status'}>
      <ShieldAlert size={18} />
      {s.blocked && <span className="license-pill">{tr('Solo lectura', 'Read-only')}</span>}
      <span>
        {text}
        {s.message ? (
          <b> {s.message}</b>
        ) : s.blocked && s.adsContact ? (
          <b> {s.adsContact}</b>
        ) : null}
        {s.checked && (s.blocked || s.warn) && (
          <small>
            {' '}
            · {tr('última comprobación', 'last checked')} {dateTime(s.checked)}
          </small>
        )}
      </span>
      {(s.blocked || s.warn) && (
        <button className="btn sm" onClick={l.check} disabled={l.checking}>
          <RefreshCw size={14} className={l.checking ? 'lan-spin' : undefined} />
          {tr('Comprobar', 'Check')}
        </button>
      )}
    </div>
  );
}

export function HardLockScreen({ l, shopName, onLogout }: { l: ReturnType<typeof useLicense>; shopName?: string; onLogout: () => void }) {
  const s = l.state;
  const [copied, setCopied] = useState(false);
  const pill =
    s?.status === 'expired'
      ? tr('Suscripción caducada', 'Subscription expired')
      : s?.status === 'lapsed'
        ? tr('Verificación necesaria', 'Verification required')
        : tr('Acceso suspendido', 'Access suspended');
  const heading =
    s?.status === 'expired'
      ? tr('Suscripción caducada', 'Subscription expired')
      : s?.status === 'lapsed'
        ? tr('Verificación de licencia necesaria', 'Licence check required')
        : tr('Tiquet está bloqueado en este equipo', 'Tiquet is locked on this device');
  const shopLabel = shopName?.trim();
  const desc =
    s?.status === 'expired'
      ? shopLabel
        ? tr(`La licencia de ${shopLabel} ha caducado. Ponte en contacto con soporte para reactivarla.`, `The licence for ${shopLabel} has expired. Contact support to reactivate it.`)
        : tr('La licencia de esta tienda ha caducado. Ponte en contacto con soporte para reactivarla.', 'This shop licence has expired. Contact support to reactivate it.')
      : s?.status === 'lapsed'
        ? tr('Este equipo lleva demasiado tiempo sin verificar su licencia. Conéctalo a internet y pulsa Comprobar.', 'This device has been offline too long to verify its licence. Connect to the internet and click Check.')
        : shopLabel
          ? tr(`El acceso a la caja y a los datos de ${shopLabel} ha sido desactivado temporalmente por el administrador.`, `Access to the till and data for ${shopLabel} has been temporarily disabled by the administrator.`)
          : tr('El acceso a este equipo está suspendido temporalmente. Contacta con soporte para desbloquearlo.', 'Access on this device is temporarily suspended. Contact support to unlock it.');
  const copyId = async () => {
    if (!s?.device) return;
    try {
      await navigator.clipboard?.writeText(s.device);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1800);
    } catch {
      // clipboard unavailable
    }
  };
  return (
    <div className="hard-lock" role="alert">
      <div className="hard-lock-card">
        <div className="hard-lock-icon">
          <ShieldAlert size={28} />
        </div>
        <div className="hard-lock-pill">
          <i aria-hidden="true" />
          {pill}
        </div>
        <h2>{heading}</h2>
        <p className="hard-lock-desc">{desc}</p>
        {s?.message && (
          <div className="hard-lock-msg">
            <b>{tr('Mensaje del administrador', 'Message from administrator')}</b>
            <span>{s.message}</span>
          </div>
        )}
        {s?.adsContact && (
          <div className="hard-lock-contact">
            <Phone size={15} />
            <span>{s.adsContact}</span>
          </div>
        )}
        <div className="hard-lock-meta">
          <span>
            {tr('Equipo', 'Device')}: <code className="mono">{s?.device || '—'}</code>
            {s?.plan ? ` · ${tr('Plan', 'Plan')}: ${s.plan}` : ''}
            {s?.expiresAt ? ` · ${tr('Vencimiento', 'Expires')}: ${s.expiresAt}` : ''}
          </span>
          {s?.device && (
            <button type="button" className="link" onClick={copyId}>
              {copied ? <Check size={13} /> : <Copy size={13} />}
              {copied ? tr('Copiado', 'Copied') : tr('Copiar ID', 'Copy ID')}
            </button>
          )}
        </div>
        <div className="hard-lock-actions">
          <button className="btn btn-primary" onClick={l.check} disabled={l.checking}>
            <RefreshCw size={15} className={l.checking ? 'lan-spin' : undefined} />
            {tr('Comprobar ahora', 'Check now')}
          </button>
          <button className="btn" onClick={onLogout}>
            <LogOut size={15} />
            {tr('Cerrar sesión', 'Sign out')}
          </button>
        </div>
        <p className="hard-lock-foot">
          {s?.checked ? `${tr('Última comprobación', 'Last checked')}: ${dateTime(s.checked)} · ` : ''}
          {tr('Se reactiva automáticamente en ≤ 5 min tras desbloquear.', 'Automatically unlocks within 5 min once reactivated.')}
        </p>
      </div>
    </div>
  );
}
