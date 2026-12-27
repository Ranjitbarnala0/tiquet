import { memo, useEffect, useMemo, useRef, useState } from 'react';
import { Check, Copy, ExternalLink, Mail, Phone } from 'lucide-react';
import { call } from './api';
import { tr } from './i18n';
import type { PartnerBundle, PartnerCampaign } from './types';
import { Modal } from './ui';

export type PartnerVariant = 'rail' | 'desk' | 'till' | 'footer' | 'strip';

interface Props {
  bundle: PartnerBundle;
  variant: PartnerVariant;
  screen: string;
  admin?: boolean;
}

// Offline-safe inline SVG creatives locked to the exact aspect-ratio of each
// container (zero cropping, generous inner margins, zero "AD" labels).
function svgRail(): string {
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 240 180">
    <defs>
      <linearGradient id="gr" x1="0" y1="0" x2="1" y2="1">
        <stop offset="0%" stop-color="#0f2347"/>
        <stop offset="100%" stop-color="#1d4ed8"/>
      </linearGradient>
    </defs>
    <rect width="240" height="180" rx="14" fill="url(#gr)"/>
    <circle cx="206" cy="34" r="52" fill="#60a5fa" opacity="0.18"/>
    <circle cx="34" cy="158" r="44" fill="#ffffff" opacity="0.08"/>
    <rect x="20" y="22" width="76" height="22" rx="6" fill="#2563eb"/>
    <text x="58" y="37" font-family="system-ui,Segoe UI,sans-serif" font-size="11" font-weight="700" fill="#ffffff" text-anchor="middle">B2B 24H</text>
    <text x="20" y="96" font-family="system-ui,Segoe UI,sans-serif" font-size="28" font-weight="800" fill="#ffffff">Stock hoy</text>
    <text x="20" y="124" font-family="system-ui,Segoe UI,sans-serif" font-size="14" font-weight="600" fill="#bfdbfe">Pantallas y baterías</text>
    <rect x="20" y="144" width="118" height="6" rx="3" fill="#93c5fd" opacity="0.45"/>
  </svg>`;
  return `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`;
}

function svgDesk(): string {
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 320 180">
    <defs>
      <linearGradient id="gd" x1="0" y1="0" x2="1" y2="1">
        <stop offset="0%" stop-color="#064e3b"/>
        <stop offset="100%" stop-color="#047857"/>
      </linearGradient>
    </defs>
    <rect width="320" height="180" rx="14" fill="url(#gd)"/>
    <circle cx="284" cy="38" r="68" fill="#34d399" opacity="0.18"/>
    <circle cx="40" cy="162" r="56" fill="#ffffff" opacity="0.08"/>
    <rect x="24" y="24" width="102" height="24" rx="6" fill="#10b981"/>
    <text x="75" y="40" font-family="system-ui,Segoe UI,sans-serif" font-size="11.5" font-weight="700" fill="#ffffff" text-anchor="middle">OFERTA B2B</text>
    <text x="24" y="102" font-family="system-ui,Segoe UI,sans-serif" font-size="34" font-weight="800" fill="#ffffff">Hasta -20%</text>
    <text x="24" y="130" font-family="system-ui,Segoe UI,sans-serif" font-size="15" font-weight="600" fill="#a7f3d0">Fundas, cargadores y audio</text>
    <rect x="24" y="148" width="140" height="6" rx="3" fill="#6ee7b7" opacity="0.45"/>
  </svg>`;
  return `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`;
}

function svgTill(): string {
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 480 160">
    <defs>
      <linearGradient id="gt" x1="0" y1="0" x2="1" y2="1">
        <stop offset="0%" stop-color="#2e1065"/>
        <stop offset="100%" stop-color="#6d28d9"/>
      </linearGradient>
    </defs>
    <rect width="480" height="160" rx="14" fill="url(#gt)"/>
    <circle cx="430" cy="80" r="88" fill="#a78bfa" opacity="0.2"/>
    <circle cx="38" cy="148" r="56" fill="#ffffff" opacity="0.07"/>
    <rect x="26" y="24" width="104" height="24" rx="6" fill="#8b5cf6"/>
    <text x="78" y="40" font-family="system-ui,Segoe UI,sans-serif" font-size="11.5" font-weight="700" fill="#ffffff" text-anchor="middle">DISTRI 24H</text>
    <text x="26" y="96" font-family="system-ui,Segoe UI,sans-serif" font-size="36" font-weight="800" fill="#ffffff">Envío urgente 24h</text>
    <text x="26" y="128" font-family="system-ui,Segoe UI,sans-serif" font-size="16" font-weight="600" fill="#ddd6fe">Recambios y accesorios para tu tienda</text>
  </svg>`;
  return `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`;
}

function svgFooter(): string {
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 300 100">
    <defs>
      <linearGradient id="gf" x1="0" y1="0" x2="1" y2="1">
        <stop offset="0%" stop-color="#0f172a"/>
        <stop offset="100%" stop-color="#1e40af"/>
      </linearGradient>
    </defs>
    <rect width="300" height="100" rx="12" fill="url(#gf)"/>
    <circle cx="272" cy="50" r="54" fill="#60a5fa" opacity="0.18"/>
    <rect x="18" y="18" width="84" height="20" rx="5" fill="#3b82f6"/>
    <text x="60" y="32" font-family="system-ui,Segoe UI,sans-serif" font-size="10" font-weight="700" fill="#ffffff" text-anchor="middle">MAYORISTA</text>
    <text x="18" y="68" font-family="system-ui,Segoe UI,sans-serif" font-size="25" font-weight="800" fill="#ffffff">OLED 24h</text>
    <rect x="18" y="78" width="110" height="5" rx="2.5" fill="#93c5fd" opacity="0.4"/>
  </svg>`;
  return `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`;
}

const DEFAULT_CREATIVES: Record<PartnerVariant, PartnerCampaign & { art: string }> = {
  rail: {
    id: 0,
    sponsor: 'DistriMovil B2B',
    headline: 'Pantallas y baterías 24h',
    body: 'Recambios originales para tiendas de telefonía y SAT con envío urgente a toda España.',
    cta: 'Explorar',
    url: '',
    phone: '',
    slot: 'rail',
    screens: 'all',
    badge: '',
    accent: '#2e5bff',
    priority: 0,
    art: svgRail(),
  },
  desk: {
    id: 0,
    sponsor: 'Mayorista Pro',
    headline: 'Accesorios y fundas al mejor margen',
    body: 'Catálogo directo para tiendas con pedidos en 24h, garantía oficial y tarifas por volumen.',
    cta: 'Explorar oferta',
    url: '',
    phone: '',
    slot: 'desk',
    screens: 'sale',
    badge: '',
    accent: '#059669',
    priority: 0,
    art: svgDesk(),
  },
  till: {
    id: 0,
    sponsor: 'DistriMovil B2B',
    headline: 'Envío urgente para tu mostrador',
    body: 'Se oculta automáticamente al añadir un artículo al carrito para cobrar rápido.',
    cta: 'Ver oferta',
    url: '',
    phone: '',
    slot: 'till',
    screens: 'sale',
    badge: '',
    accent: '#6d28d9',
    priority: 0,
    art: svgTill(),
  },
  footer: {
    id: 0,
    sponsor: 'DistriMovil Mayorista B2B',
    headline: 'Displays OLED, cargadores rápidos y cristal templado · Entrega en 24h',
    body: 'Precios especiales para comercios y talleres con stock disponible en España.',
    cta: 'Ver catálogo',
    url: '',
    phone: '',
    slot: 'footer',
    screens: 'all',
    badge: '',
    accent: '#2563eb',
    priority: 0,
    art: svgFooter(),
  },
  strip: {
    id: 0,
    sponsor: 'DistriMovil B2B',
    headline: 'Displays OLED, baterías y accesorios con entrega 24h',
    body: 'Precios especiales para tiendas y servicios técnicos.',
    cta: 'Explorar',
    url: '',
    phone: '',
    slot: 'strip',
    screens: 'all',
    badge: '',
    accent: '#2563eb',
    priority: 0,
    art: '',
  },
};

function matchesSlot(campaign: PartnerCampaign, variant: PartnerVariant, screen: string): boolean {
  const s = (campaign.slot || 'all').toLowerCase();
  if (s === 'all') return true;
  if (s === variant) return true;
  if (variant === 'desk' && (s === 'venta' || s === 'card')) return true;
  if (variant === 'footer' && (s === 'strip' || s === screen.toLowerCase())) return true;
  if (variant === 'strip' && (s === 'desk' || s === 'footer' || s === screen.toLowerCase())) return true;
  return false;
}

function matchesScreen(campaign: PartnerCampaign, screen: string): boolean {
  const sc = (campaign.screens || 'all').toLowerCase();
  if (sc === 'all') return true;
  return sc
    .split(',')
    .map((x) => x.trim())
    .includes(screen.toLowerCase());
}

export function UpgradeModal({ bundle, onClose }: { bundle: PartnerBundle; onClose: () => void }) {
  const [copiedCode, setCopiedCode] = useState(false);
  const shopCode = bundle.device || '—';
  const contactText =
    bundle.adsContact?.trim() ||
    tr(
      'Escríbenos o llámanos indicando el código de tu caja para activar la versión sin banners.',
      'Contact support with your till code below to activate the banner-free edition.',
    );

  const copyCode = async () => {
    try {
      await navigator.clipboard.writeText(`${bundle.shopName || 'Tiquet'} · ${shopCode}`);
      setCopiedCode(true);
      window.setTimeout(() => setCopiedCode(false), 2000);
    } catch {
      // clipboard unavailable
    }
  };

  return (
    <Modal
      title={tr('Quitar anuncios', 'Remove ads')}
      onClose={onClose}
      actions={
        <>
          <button className="btn btn-primary" onClick={copyCode}>
            {copiedCode ? <Check size={15} /> : <Copy size={15} />}
            {copiedCode ? tr('Código copiado', 'Code copied') : tr('Copiar código de tienda', 'Copy shop code')}
          </button>
          <button className="btn btn-ghost" onClick={onClose}>
            {tr('Cerrar', 'Close')}
          </button>
        </>
      }
    >
      <div className="partner-remove-box">
        <p>
          {tr(
            'Los banners de proveedores financian la versión gratuita de Tiquet. Para desactivarlos en tu tienda y pasar al plan sin anuncios, ponte en contacto con nosotros:',
            'Partner banners support the free edition of Tiquet. To turn them off for your shop and upgrade to the ad-free plan, contact us:',
          )}
        </p>
        <div className="partner-contact-card">
          <Mail size={16} />
          <span>{contactText}</span>
        </div>
        <div className="partner-device-info">
          <span>
            {tr('Tienda', 'Shop')}: <b>{bundle.shopName || '—'}</b>
          </span>
          <span>
            {tr('Código de equipo', 'Device code')}: <code className="mono">{shopCode}</code>
          </span>
        </div>
      </div>
    </Modal>
  );
}

export const PartnerBanner = memo(function PartnerBanner({ bundle, variant, screen }: Props) {
  const [open, setOpen] = useState(false);
  const [copiedPhone, setCopiedPhone] = useState(false);
  const viewedKey = useRef('');

  const picked = useMemo(() => {
    const match = (bundle.campaigns ?? [])
      .filter((c) => matchesSlot(c, variant, screen) && matchesScreen(c, screen))
      .sort((a, b) => (b.priority ?? 0) - (a.priority ?? 0) || a.id - b.id);
    return match[0] ?? null;
  }, [bundle.campaigns, variant, screen]);

  const fallback = DEFAULT_CREATIVES[variant];
  const item = picked ?? fallback;
  const accent = /^#[0-9a-f]{3,8}$/i.test(item.accent || '') ? item.accent : '#2e5bff';
  const safeImg = item.imageUrl && /^https:\/\//i.test(item.imageUrl) ? item.imageUrl : fallback.art;
  const safeEmbed = item.embedUrl && /^https:\/\//i.test(item.embedUrl) ? item.embedUrl : '';

  useEffect(() => {
    if (!bundle.ads || !picked || picked.id <= 0) return;
    const key = `${picked.id}:${variant}:${screen}`;
    if (viewedKey.current === key) return;
    viewedKey.current = key;
    call('partners.event', { id: picked.id, kind: 'view', slot: variant, screen }).catch(() => {});
  }, [bundle.ads, picked, variant, screen]);

  // Signed license says this account is ad-free.
  if (!bundle.ads) return null;

  const openDetails = () => {
    setCopiedPhone(false);
    setOpen(true);
    if (picked && picked.id > 0) {
      call('partners.event', { id: picked.id, kind: 'click', slot: variant, screen }).catch(() => {});
    }
  };

  const copyPhone = async () => {
    if (!item.phone) return;
    try {
      await navigator.clipboard.writeText(item.phone);
      setCopiedPhone(true);
      window.setTimeout(() => setCopiedPhone(false), 2000);
    } catch {
      // clipboard unavailable
    }
  };

  const openUrl = () => {
    if (!item.url || !item.url.startsWith('https://')) return;
    call('partners.open', { url: item.url }).catch(() => {});
  };

  const detailModal = open ? (
    <Modal
      title={item.sponsor || item.headline}
      onClose={() => setOpen(false)}
      actions={
        <>
          {item.phone && (
            <button className="btn" onClick={copyPhone}>
              {copiedPhone ? <Check size={15} /> : <Copy size={15} />}
              {copiedPhone ? tr('Teléfono copiado', 'Phone copied') : item.phone}
            </button>
          )}
          {item.url?.startsWith('https://') && (
            <button className="btn btn-primary" onClick={openUrl}>
              <ExternalLink size={15} />
              {item.cta || tr('Abrir web', 'Open website')}
            </button>
          )}
          <button className="btn btn-ghost" onClick={() => setOpen(false)}>
            {tr('Cerrar', 'Close')}
          </button>
        </>
      }
    >
      <div className="partner-modal">
        {safeImg && <img className="partner-modal-art" src={safeImg} alt="" loading="lazy" decoding="async" referrerPolicy="no-referrer" />}
        <h3>{item.headline}</h3>
        {item.body && <p className="muted">{item.body}</p>}
        {item.phone && (
          <div className="partner-modal-meta">
            <Phone size={14} />
            <span className="mono">{item.phone}</span>
          </div>
        )}
      </div>
    </Modal>
  ) : null;

  if (variant === 'rail') {
    return (
      <>
        <div className="partner-rail-card" role="button" tabIndex={0} onClick={openDetails} onKeyDown={(e) => e.key === 'Enter' && openDetails()}>
          <img className="partner-rail-art" src={safeImg} alt="" loading="lazy" decoding="async" referrerPolicy="no-referrer" />
          <div className="partner-rail-copy">
            <strong>{item.headline}</strong>
            <span className="partner-rail-cta">
              {item.cta || tr('Explorar', 'Explore')}
              <ExternalLink size={11} />
            </span>
          </div>
        </div>
        {detailModal}
      </>
    );
  }

  if (variant === 'till') {
    return (
      <>
        <div className="partner-till-card" role="button" tabIndex={0} onClick={openDetails} onKeyDown={(e) => e.key === 'Enter' && openDetails()}>
          {safeEmbed ? (
            <iframe className="partner-embed" src={safeEmbed} title={item.headline} sandbox="allow-scripts allow-popups" loading="lazy" referrerPolicy="no-referrer" />
          ) : (
            <img className="partner-till-art" src={safeImg} alt="" loading="lazy" decoding="async" referrerPolicy="no-referrer" />
          )}
          <div className="partner-till-row">
            <div className="partner-till-text">
              {item.sponsor && <span className="partner-till-sponsor">{item.sponsor}</span>}
              <b>{item.headline}</b>
            </div>
            <span className="partner-till-cta" style={{ color: accent }}>
              {item.cta || tr('Explorar', 'Explore')}
              <ExternalLink size={12} />
            </span>
          </div>
        </div>
        {detailModal}
      </>
    );
  }

  if (variant === 'footer') {
    return (
      <>
        <div className="partner-footer-banner" role="button" tabIndex={0} onClick={openDetails} onKeyDown={(e) => e.key === 'Enter' && openDetails()}>
          {safeEmbed ? (
            <iframe className="partner-embed-footer" src={safeEmbed} title={item.headline} sandbox="allow-scripts allow-popups" loading="lazy" referrerPolicy="no-referrer" />
          ) : (
            <>
              <img className="partner-footer-thumb" src={safeImg} alt="" loading="lazy" decoding="async" referrerPolicy="no-referrer" />
              <div className="partner-footer-copy">
                {item.sponsor && <span className="partner-footer-sponsor">{item.sponsor}</span>}
                <strong>{item.headline}</strong>
                {item.body && <small>{item.body}</small>}
              </div>
              <span className="partner-footer-cta" style={{ background: accent }}>
                {item.cta || tr('Explorar', 'Explore')}
                <ExternalLink size={13} />
              </span>
            </>
          )}
        </div>
        {detailModal}
      </>
    );
  }

  if (variant === 'strip') {
    return (
      <>
        <div className="partner-strip" role="button" tabIndex={0} onClick={openDetails} onKeyDown={(e) => e.key === 'Enter' && openDetails()}>
          {item.sponsor && <b className="partner-strip-sponsor">{item.sponsor}</b>}
          <span className="partner-strip-text">{item.headline}</span>
          <span className="partner-strip-cta" style={{ color: accent }}>
            {item.cta || tr('Explorar', 'Explore')}
            <ExternalLink size={12} />
          </span>
        </div>
        {detailModal}
      </>
    );
  }

  // desk showcase card (Venta lower-board dock)
  return (
    <>
      <div className="partner-desk-card" role="button" tabIndex={0} onClick={openDetails} onKeyDown={(e) => e.key === 'Enter' && openDetails()}>
        {safeEmbed ? (
          <iframe className="partner-embed-desk" src={safeEmbed} title={item.headline} sandbox="allow-scripts allow-popups" loading="lazy" referrerPolicy="no-referrer" />
        ) : (
          <>
            <img className="partner-desk-art" src={safeImg} alt="" loading="lazy" decoding="async" referrerPolicy="no-referrer" />
            <div className="partner-desk-body">
              {item.sponsor && <span className="partner-card-sponsor">{item.sponsor}</span>}
              <strong className="partner-card-title">{item.headline}</strong>
              {item.body && <p className="partner-card-body">{item.body}</p>}
              <span className="partner-card-cta" style={{ color: accent }}>
                {item.cta || tr('Explorar oferta', 'Explore offer')}
                <ExternalLink size={13} />
              </span>
            </div>
          </>
        )}
      </div>
      {detailModal}
    </>
  );
});
