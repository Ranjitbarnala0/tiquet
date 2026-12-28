import { ApiError } from './api';
import { dateTime } from './format';

export type Lang = 'es' | 'en';

let lang: Lang = 'es';

export function setLang(l: Lang) {
  lang = l;
  document.documentElement.lang = l;
}

export function getLang(): Lang {
  return lang;
}

// Two languages, so strings live inline next to the markup that uses them.
export function tr(es: string, en: string): string {
  return lang === 'es' ? es : en;
}

const errors: Record<string, [string, string]> = {
  E_AUTH: ['Contraseña incorrecta', 'Wrong password'],
  E_LOCKED: ['Demasiados intentos. Espera {s} s', 'Too many attempts. Wait {s} s'],
  E_SESSION: ['La sesión ha caducado. Vuelve a entrar.', 'Session expired. Please sign in again.'],
  E_SESSION_IDLE: ['La caja se bloqueó porque nadie la usaba. Vuelve a entrar.', 'The till locked because nobody was using it. Sign in again.'],
  E_FORBIDDEN: ['Solo un administrador puede hacer esto', 'Only an administrator can do this'],
  E_LAN_DOWN: [
    'No se llega a la caja principal. Comprueba que está encendida, con Tiquet abierto y en la misma WiFi.',
    'The main till cannot be reached. Check it is on, with Tiquet open and on the same WiFi.',
  ],
  E_LAN_NOT_FOUND: ['En esa dirección no hay ninguna caja Tiquet compartida.', 'There is no shared Tiquet till at that address.'],
  E_LAN_SELF: ['Esa dirección es la de esta misma caja.', 'That address is this till itself.'],
  E_LAN_ROLE: [
    'Esta caja trabaja con otra caja principal: primero deja de trabajar con ella en Ajustes › Cajas.',
    'This till works with another main till: stop working with it first in Settings › Tills.',
  ],
  E_LAN_HERE: ['Esto solo se puede hacer en la propia caja principal.', 'This can only be done on the main till itself.'],
  E_LAN_PORT: [
    'No se pudo abrir la conexión para los otros PC. ¿Hay otro Tiquet abierto en este PC? Cierra Tiquet y vuelve a abrirlo.',
    'Could not open the connection for the other PCs. Is another Tiquet open on this PC? Close Tiquet and open it again.',
  ],
  E_NOT_FOUND: ['No encontrado', 'Not found'],
  E_EMPTY: ['El ticket está vacío', 'The ticket is empty'],
  E_TENDERED: ['El importe entregado no cubre el total', 'The amount received does not cover the total'],
  E_TENDERED_HIGH: ['El importe entregado es demasiado alto: revisa la cantidad', 'The amount received is too high: check it'],
  E_ZERO_PRICE: ['Hay un artículo sin precio', 'An item has no price'],
  E_NEGATIVE_VAT: [
    'El descuento es mayor que lo vendido con su tipo de IVA. Ponlo junto al artículo que rebaja.',
    'The discount is bigger than what was sold at its VAT rate. Put it next to the item it reduces.',
  ],
  E_OVER_LIMIT: [
    'Más de 3.000 €: hace falta una factura con los datos del cliente.',
    'Over 3,000 EUR: this needs an invoice with the customer details.',
  ],
  E_OVER_LIMIT_SERVICE: [
    'Con una reparación, más de 400 € necesitan factura con los datos del cliente.',
    'With a repair on it, over 400 EUR needs an invoice with the customer details.',
  ],
  E_REPAIR_TRAINING: [
    'En modo prueba no se cobran anticipos ni entregas de reparaciones. Sal del modo prueba para cobrarlos.',
    'Repair deposits and pick-ups are not charged in training mode. Leave training mode to charge them.',
  ],
  E_REPAIR_CLOSED: ['Esta reparación ya está entregada o cancelada.', 'This repair has already been handed back or cancelled.'],
  E_REPAIR_GONE: ['La reparación de este ticket ya no está en Tiquet: quita esa línea.', 'The repair on this ticket is no longer in Tiquet: remove that line.'],
  E_REPAIR_TWICE: ['La misma reparación está dos veces en el ticket.', 'The same repair is on the ticket twice.'],
  E_REPAIR_DEPOSIT: [
    'Esta reparación tiene un anticipo cobrado. Primero borra o devuelve el ticket del anticipo en Hoy.',
    'This repair has a deposit paid. Delete or return the deposit ticket in Today first.',
  ],
  E_REPAIR_DEPOSIT_HIGH: [
    'El anticipo es mayor que el precio. Un administrador tiene que devolver antes el ticket del anticipo en Hoy.',
    'The deposit is more than the price. An administrator has to return the deposit ticket in Today first.',
  ],
  E_REPAIR_DUE: ['Queda dinero por cobrar: entrégala con «Entregar y cobrar».', 'There is money left to charge: use "Hand back and charge".'],
  E_REPAIR_PRICE: ['Pon el precio de la reparación.', 'Enter the repair price.'],
  E_DEPOSIT_HIGH: ['El anticipo no puede ser mayor que el presupuesto.', 'The deposit cannot be more than the estimate.'],
  E_TRAINING: [
    'En modo prueba solo se devuelven ventas de prueba, y fuera de él solo ventas reales.',
    'In training mode only practice sales can be returned, and outside it only real ones.',
  ],
  E_CASH_OPEN: ['La caja ya está abierta', 'The till is already open'],
  E_CASH_CLOSED: ['La caja no está abierta', 'The till is not open'],
  E_TOTAL_CHANGED: ['El ticket ha cambiado mientras cobrabas: revisa el total', 'The ticket changed while you were charging: check the total'],
  E_NEGATIVE: ['El total no puede ser negativo', 'The total cannot be negative'],
  E_REFUND_INVALID: ['Este ticket no admite devolución', 'This ticket cannot be returned'],
  E_REFUND_QTY: ['No se pueden devolver más unidades de las que quedan en el ticket', 'You cannot return more units than are left on the ticket'],
  E_REFUND_DISCOUNT: [
    'Esta venta lleva un descuento: devuelve también la línea del descuento, o saldría más dinero del que se cobró.',
    'This sale has a discount: return the discount line too, or more money would go out than came in.',
  ],
  E_SALE_REUSED: ['Ya hay otra venta guardada con este mismo ticket. Mira en Hoy antes de cobrar otra vez.', 'Another sale is already saved under this same ticket. Check Today before charging again.'],
  E_REFUND_EMPTY: ['Elige al menos un artículo para devolver', 'Pick at least one item to return'],
  E_HAS_REFUNDS: [
    'Esta venta tiene devoluciones: borra antes las devoluciones o haz otra devolución.',
    'This sale has returns: delete those returns first, or make another return.',
  ],
  E_FIX_TRAINING: [
    'En modo prueba solo se corrigen facturas de prueba, y fuera de él solo las reales.',
    'In training mode only practice invoices can be corrected, and outside it only real ones.',
  ],
  E_FIX_KIND: [
    'Esta no se corrige así: es una devolución o entregó una reparación. Arréglala con una devolución en Hoy.',
    'This one cannot be corrected like that: it is a return or it handed back a repair. Put it right with a return in Today.',
  ],
  E_FIX_YEAR: [
    'Es de un año ya cerrado y no se toca. Haz una devolución en Hoy y una factura nueva.',
    'It belongs to a closed year and stays as it is. Make a return in Today and a new invoice.',
  ],
  E_VOID_OLD: [
    'Solo se borran ventas de hoy. Para una venta de otro día, haz una devolución.',
    'Only today\'s sales can be deleted. For an earlier sale, make a return.',
  ],
  E_REASON: ['Escribe el motivo', 'Enter a reason'],
  E_NO_PRINTER: ['No hay impresora configurada. Elígela en Ajustes.', 'No printer configured. Choose one in Settings.'],
  E_LICENSE_LOCKED: [
    'Tiquet está bloqueado en este PC: no se puede cobrar. Habla con quien te instaló Tiquet.',
    'Tiquet is locked on this PC: nothing can be charged. Talk to whoever installed Tiquet for you.',
  ],
  E_LICENSE_LAPSED: [
    'Este PC lleva demasiado tiempo sin conectarse. Conéctalo a internet y pulsa Comprobar, arriba.',
    'This PC has been offline for too long. Connect it to the internet and press Check, at the top.',
  ],
  E_LICENSE_NEW: [
    'Este PC aún no ha comprobado su licencia. Conéctalo a internet y pulsa Comprobar, arriba.',
    'This PC has not checked its licence yet. Connect it to the internet and press Check, at the top.',
  ],
  E_LICENSE_EXPIRED: [
    'La suscripción de Tiquet ha caducado en este PC. Contacta con soporte para reactivarla.',
    'The Tiquet subscription has expired on this PC. Contact support to reactivate it.',
  ],
  E_LICENSE_HARD_LOCK: [
    'Tiquet está bloqueado en este PC. Contacta con soporte para desbloquearlo.',
    'Tiquet is locked on this PC. Contact support to unlock it.',
  ],
  E_FEATURE_DISABLED: [
    'Esta sección no está activa en el plan de esta tienda.',
    'This section is not enabled on this shop plan.',
  ],
  E_NO_A4_PRINTER: ['Este PC no tiene impresora A4 para facturas. Elígela en Ajustes › Facturas.', 'This PC has no A4 printer for invoices. Choose one in Settings › Invoices.'],
  E_PRINTER_MISSING: ['La impresora «{s}» no está instalada en este equipo', 'The printer "{s}" is not installed on this computer'],
  E_PRINTER_VIRTUAL: [
    '«{s}» es una impresora virtual (PDF, XPS…) y no imprime tickets. Elige la impresora de tickets en Ajustes.',
    '"{s}" is a virtual printer (PDF, XPS…) and cannot print tickets. Choose the receipt printer in Settings.',
  ],
  E_PRINT: ['No se imprimió', 'Not printed'],
  E_SHOP_NIF: [
    'Para hacer una factura con datos del cliente, pon el NIF del comercio en Ajustes > Comercio.',
    'An invoice with customer details needs the shop NIF in Settings > Shop.',
  ],
  E_MAIL_SETUP: ['Falta configurar el correo en Ajustes > Enviar tickets', 'Mail is not set up yet in Settings > Send tickets'],
  E_MAIL_PASS: [
    'Falta la contraseña del correo (o se guardó en otro usuario de Windows). Escríbela otra vez en Ajustes > Enviar tickets.',
    'The mail password is missing (or was saved under another Windows user). Type it again in Settings > Send tickets.',
  ],
  E_MAIL_AUTH: [
    'El servidor de correo no aceptó el usuario o la contraseña. Con Gmail hace falta una «contraseña de aplicación».',
    'The mail server did not accept the user or password. Gmail needs an "app password".',
  ],
  E_MAIL_CONNECT: ['No se pudo conectar con el servidor de correo ({s})', 'Could not connect to the mail server ({s})'],
  E_MAIL: ['El correo no se pudo enviar ({s})', 'The email could not be sent ({s})'],
  E_BARCODE: ['Ese código de barras ya lo usa otro producto', 'That barcode is already used by another product'],
  E_USER_EXISTS: ['Ya existe un usuario con ese nombre', 'A user with that name already exists'],
  E_LAST_ADMIN: ['Debe quedar al menos un administrador activo', 'At least one active administrator must remain'],
  E_SETUP_DONE: ['La configuración inicial ya se hizo', 'Setup has already been completed'],
  E_RECOVERY: ['El código de recuperación no es correcto', 'The recovery code is not correct'],
  E_SELF: [
    'No puedes quitarte tu propio acceso de administrador. Pídeselo a otro administrador.',
    'You cannot remove your own administrator access. Ask another administrator.',
  ],
  E_DB: ['Error de la base de datos', 'Database error'],
  E_IO: ['No se pudo leer o escribir un archivo', 'A file could not be read or written'],
  E_INTERNAL: ['Error interno de Tiquet', 'Tiquet internal error'],
  E_DB_CORRUPT: ['La base de datos está dañada. Restaura una copia de seguridad.', 'The database is damaged. Restore a backup.'],
  E_DB_NEWER: [
    'Estos datos son de una versión más nueva de Tiquet. Instala la última versión.',
    'This data comes from a newer version of Tiquet. Install the latest version.',
  ],
  E_DATA_DIR: ['Windows no indica dónde guardar los datos (carpeta AppData).', 'Windows does not say where to keep data (AppData folder).'],
  E_BACKUP_INVALID: ['Ese archivo no es una copia de Tiquet que se pueda restaurar', 'That file is not a Tiquet backup that can be restored'],
  E_CLOCK: ['La fecha del ordenador es anterior al último ticket ({s})', 'The computer date is earlier than the last ticket ({s})'],
  E_PRODUCER: [
    'Esta versión de Tiquet aún no lleva los datos del productor (nombre y NIF) que la AEAT pide en cada registro, así que VERI*FACTU no se puede encender.',
    'This build of Tiquet does not carry the producer details (name and NIF) the AEAT needs in every record yet, so VERI*FACTU cannot be switched on.',
  ],
  E_NIF_LOCKED: [
    'Esta caja ya ha enviado facturas reales a la AEAT con otro NIF, y solo puede facturar con ese.',
    'This till has already sent real invoices to the AEAT under another NIF, and can only invoice under that one.',
  ],
  E_BILL_NIF_VERIFACTU: [
    'Con VERI*FACTU encendido, el NIF de las facturas debe coincidir con el NIF del comercio.',
    'With VERI*FACTU on, the invoice NIF must match the shop NIF.',
  ],
  E_VAT_AEAT: [
    'Con VERI*FACTU solo valen el 21 %, 10 %, 4 % y 0 % de IVA. Revisa el IVA de los artículos.',
    'With VERI*FACTU only 21 %, 10 %, 4 % and 0 % VAT are accepted. Check the items’ VAT.',
  ],
  E_VERIFACTU: ['Faltan el NIF o el nombre del titular en Ajustes > Comercio', 'The NIF or the owner’s name is missing in Settings > Shop'],
  E_AEAT_CERT: ['Problema con el certificado: {s}', 'Certificate problem: {s}'],
  E_AEAT_NET: ['Sin conexión con la AEAT ({s})', 'No connection to the AEAT ({s})'],
  E_AEAT_TLS: ['La conexión segura con la AEAT falló ({s})', 'The secure connection to the AEAT failed ({s})'],
  E_AEAT_HTTP: ['La AEAT respondió con un error HTTP {s}', 'The AEAT answered with HTTP error {s}'],
  E_AEAT_FAULT: ['La AEAT no aceptó el envío: {s}', 'The AEAT did not accept the submission: {s}'],
  E_AEAT_REPLY: ['La respuesta de la AEAT no se pudo leer', 'The AEAT’s answer could not be read'],
  E_UPDATE: ['No se pudo actualizar ({s})', 'Could not update ({s})'],
  E_VERIFACTU_LOCKED: [
    'Con VERI*FACTU activo no se puede cambiar el número ni la fecha del documento.',
    'Document number and date cannot be changed while VERI*FACTU is active.',
  ],
  E_NUMBER_TAKEN: [
    'Ese número de factura ya existe. Elige otro número.',
    'That invoice number is already used. Pick another number.',
  ],
  E_SPLIT_TOTAL: [
    'Los importes del pago mixto deben sumar exactamente el total.',
    'The split payment amounts must add up exactly to the total.',
  ],
  E_TRAINING_REAL: [
    'En modo prueba no se modifica la caja real ni se crean reparaciones reales.',
    'Training mode cannot change the real till or create real repairs.',
  ],
};

const certWhy: Record<string, [string, string]> = {
  none: ['no hay ningún certificado elegido en Ajustes > VERI*FACTU', 'no certificate is chosen in Settings > VERI*FACTU'],
  missing: ['el certificado elegido ya no está instalado en Windows', 'the chosen certificate is no longer installed in Windows'],
  windows: ['solo funciona en Windows', 'it only works on Windows'],
};

const fields: Record<string, [string, string]> = {
  name: ['nombre', 'name'],
  price: ['precio', 'price'],
  qty: ['cantidad', 'quantity'],
  vat: ['IVA', 'VAT'],
  password: ['contraseña (mínimo 4 caracteres)', 'password (at least 4 characters)'],
  adminPassword: ['contraseña de administrador (mínimo 6 caracteres)', 'administrator password (at least 6 characters)'],
  barcode: ['código de barras', 'barcode'],
  shopName: ['nombre del comercio', 'shop name'],
  logo: ['imagen', 'image'],
  range: ['fechas', 'dates'],
  role: ['rol', 'role'],
  method: ['forma de pago', 'payment method'],
  lines: ['líneas del ticket (máximo 500)', 'ticket lines (500 at most)'],
  saleId: ['identificador de la venta', 'sale identifier'],
  nif: ['NIF del comercio (revisa la letra)', 'shop NIF (check the letter)'],
  billNif: ['NIF de facturación (revisa la letra)', 'billing NIF (check the letter)'],
  customerName: ['nombre del cliente', 'customer name'],
  customerNif: ['NIF del cliente (revisa la letra)', 'customer NIF (check the letter)'],
  customerDni: ['DNI / NIE del cliente', 'customer DNI / NIE'],
  amount: ['importe', 'amount'],
  legalName: ['titular o razón social, en Ajustes > Comercio', 'owner or company name, in Settings > Shop'],
  customerPhone: ['teléfono del cliente', 'customer phone'],
  device: ['marca o modelo del equipo', 'device make or model'],
  fault: ['avería', 'fault'],
  estimate: ['presupuesto', 'estimate'],
  deposit: ['anticipo', 'deposit'],
  status: ['estado', 'status'],
  requestId: ['identificador del formulario', 'form identifier'],
  ticketPrefix: ['prefijo de numeración (RE y REP son de las reparaciones)', 'numbering prefix (RE and REP belong to repairs)'],
  phone: ['teléfono (con prefijo si no es de España)', 'phone (with the country code if not Spanish)'],
  kind: ['recarga o gasto', 'recharge or expense'],
  date: ['fecha (no puede ser futura)', 'date (it cannot be in the future)'],
  email: ['email', 'email'],
  mailHost: ['servidor de correo', 'mail server'],
  mailFrom: ['dirección del remitente', 'sender address'],
};

export function errorText(e: unknown): string {
  const err = e instanceof ApiError ? e : new ApiError('E_INTERNAL', String(e));
  if (err.code === 'E_INVALID') {
    const f = fields[err.detail];
    return tr('Revisa el campo: ', 'Check the field: ') + (f ? tr(f[0], f[1]) : err.detail);
  }
  const known = errors[err.code];
  if (!known) return err.detail || err.code;
  if (err.code === 'E_PRINT') return printText(err.detail);
  const why = err.code === 'E_AEAT_CERT' ? certWhy[err.detail] : undefined;
  const detail = err.code === 'E_CLOCK' ? dateTime(err.detail) : why ? tr(why[0], why[1]) : err.detail;
  let text = tr(known[0], known[1]).replace('{s}', detail);
  if (['E_DB', 'E_IO', 'E_INTERNAL'].includes(err.code) && err.detail) text += ` (${err.detail})`;
  return text;
}

const printWhy: Record<string, [string, string]> = {
  offline: ['la impresora está apagada o desconectada', 'the printer is off or disconnected'],
  paper: ['falta papel o hay un atasco', 'it is out of paper or jammed'],
  paused: ['la impresora está en pausa en Windows', 'the printer is paused in Windows'],
  error: ['la impresora indica un error', 'the printer reports an error'],
  stalled: ['la impresora no empezó a imprimir', 'the printer never started printing'],
  cancelled: ['se canceló en Windows', 'it was cancelled in Windows'],
  busy: ['la impresora estaba ocupada con otro ticket', 'the printer was busy with another ticket'],
};

// What happened to a print, and whether anything may be on paper. Nothing is
// ever left waiting in the Windows queue: a job that could not print is
// cancelled, so it cannot come out later on its own.
export function printText(detail: string): string {
  if (detail === 'timeout') {
    return tr(
      'No se sabe si se imprimió: Windows no contesta. Mira si salió antes de repetir; si se repite, saldrá como COPIA.',
      'Unknown whether it printed: Windows is not answering. Check before trying again; a repeat prints as a COPY.',
    );
  }
  if (detail.startsWith('partial-')) {
    const why = printWhy[detail.slice(8)];
    return `${tr('Se cortó a medias', 'It stopped halfway')}${why ? ` (${tr(why[0], why[1])})` : ''}. ${tr('Al repetir saldrá como COPIA.', 'A repeat prints as a COPY.')}`;
  }
  const why = printWhy[detail];
  return why ? `${tr('No se imprimió', 'Not printed')}: ${tr(why[0], why[1])}.` : `${tr('No se imprimió', 'Not printed')} (${detail}).`;
}

// a failed print worth retrying, as opposed to a printer that is not set up
export function isTransient(e: unknown): boolean {
  return e instanceof ApiError && e.code === 'E_PRINT';
}

export function isPrinterSetup(e: unknown): boolean {
  return e instanceof ApiError && ['E_NO_PRINTER', 'E_PRINTER_MISSING', 'E_PRINTER_VIRTUAL'].includes(e.code);
}

const warnings: Record<string, [string, string]> = {
  W_PRINT_SLOW: ['La impresora va lenta: el ticket sigue saliendo.', 'The printer is slow: the ticket is still printing.'],
  W_A4_GONE: ['La impresora A4 de este PC ya no está en Windows: ha salido como ticket. Elige otra en Ajustes › Facturas.', 'This PC\'s A4 printer is no longer in Windows: it came out as a receipt. Choose another in Settings › Invoices.'],
  W_A4_AS_TICKET: ['Este PC no tiene impresora A4: ha salido como ticket. Elígela en Ajustes › Facturas.', 'This PC has no A4 printer: it came out as a receipt. Choose one in Settings › Invoices.'],
};

export function warningText(code: string): string {
  if (code.startsWith('W_SAVED:')) return `${tr('Guardado en', 'Saved to')} ${code.slice(8)}`;
  const w = warnings[code];
  return w ? tr(w[0], w[1]) : code;
}

export type PrinterState = 'none' | 'missing' | 'virtual' | 'ready' | 'offline' | 'paper' | 'paused' | 'error' | 'unknown';

export function printerStateText(s: PrinterState): string {
  const t: Record<PrinterState, [string, string]> = {
    none: ['Sin impresora', 'No printer'],
    missing: ['Impresora no encontrada', 'Printer not found'],
    virtual: ['Impresora no válida', 'Not a receipt printer'],
    ready: ['Impresora lista', 'Printer ready'],
    offline: ['Impresora desconectada', 'Printer offline'],
    paper: ['Revisa el papel', 'Check the paper'],
    paused: ['Impresora en pausa', 'Printer paused'],
    error: ['Error de impresora', 'Printer error'],
    unknown: ['Impresora sin respuesta', 'Printer not answering'],
  };
  return tr(t[s][0], t[s][1]);
}
