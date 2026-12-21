// The page: Web Serial and fetch wiring around the session and the view.
import './style.css';
import { countsOptOut, observeCounts } from './counts.ts';
import { debugEnabled, startDebugLog } from './debug.ts';
import { openX3, X3_PORT_FILTERS } from './esp.ts';
import { deviceHash, linkedDevice, offeredDevices } from './device-presentation.ts';
import type { TargetId, TargetProfile } from './device-registry.ts';
import { checkFile, checkNewt, type Firmware } from './image.ts';
import { createNewtOffer, revokeNewtOfferOnPageHide } from './offer.ts';
import { Session } from './session.ts';
import { usbLink } from './setup-usb.ts';
import { chooserHash, debugWhere, hasChoices, readChoices, readyHref, Setup, SETUP_FROM_COMPUTER, wantsSend } from './setup.ts';
import { type Concierge, desktopLinux, type NewtOffer, render, renderChooser, stopFeedback } from './view.ts';

// The page's own copy of Newt (GitHub Release downloads send no CORS header),
// checked against its manifest before anything can write it.
async function loadNewt(device: TargetProfile): Promise<Firmware | null> {
  // The build bundles each offered device's release here (bundle.ts).
  const FIRMWARE = `firmware/${device.id}`;
  try {
    const [manifest, image] = await Promise.all([
      fetch(`${FIRMWARE}/newt.manifest`, { cache: 'no-cache' }).then((response) => (response.ok ? response.text() : Promise.reject(new Error(response.statusText)))),
      fetch(`${FIRMWARE}/newt.bin`, { cache: 'no-cache' }).then((response) => (response.ok ? response.arrayBuffer() : Promise.reject(new Error(response.statusText)))),
    ]);
    return await checkNewt(manifest, new Uint8Array(image), device);
  } catch {
    return null;
  }
}

const app = document.getElementById('app');
if (!app) throw new Error('The page has no #app element');
const root: HTMLElement = app;
const offered = offeredDevices();

// Another device, or the chooser (null). Nothing is written before a survey
// ends, so reloading at the new address is safe: it releases the port and
// drops this device's install and setup.
// Replaced, not pushed: Back would change the link without reloading the page.
function switchDevice(id: TargetId | null): void {
  history.replaceState(null, '', deviceHash(location.hash, id) || `${location.pathname}${location.search}`);
  location.reload();
}

// The install for one device: everything after the reader picks it.
function install(device: TargetProfile): void {
  const others = offered.filter((profile) => profile !== device);
  // Choices from readnewt.com/choose, read only while Newt can take them.
  const choices = SETUP_FROM_COMPUTER ? readChoices(location.hash, device) : {};
  const concierge: Concierge | undefined = hasChoices(choices) ? { choices, device: others.length > 0 ? device.id : undefined } : undefined;
  // Send to my Newt: the choices go to the Newt the device runs now, and nothing installs.
  let sending = concierge !== undefined && wantsSend(location.hash);
  // The link keeps the mode too, so a reload (switchDevice) returns to it.
  function setSending(on: boolean): void {
    sending = on;
    const params = new URLSearchParams(location.hash.replace(/^#/, ''));
    if (on) params.set('send', '1');
    else params.delete('send');
    history.replaceState(null, '', `#${params}`);
  }
  // The log names the page and the checked choices, never the raw link.
  if (debugEnabled) startDebugLog(debugWhere(`${location.origin}${location.pathname}`, choices));

  const serial = navigator.serial;
  const requestPort = () => serial?.requestPort({ filters: X3_PORT_FILTERS }).catch(() => null) ?? Promise.resolve(null);
  const newt = loadNewt(device);
  let offer: NewtOffer = { status: 'loading' };
  let installedPort: SerialPort | undefined;

  const session = new Session<SerialPort>(
    {
      requestPort,
      open: async (port) => {
        const opened = await openX3(port, device, debugEnabled);
        installedPort = port;
        return opened;
      },
      newt,
      wait: (milliseconds) => new Promise((resolve) => setTimeout(resolve, milliseconds)),
    },
    serial !== undefined && window.isSecureContext,
    device,
  );

  let setup: Setup | undefined;
  let setupCancelled = false;
  let setupPicker: { cancelled: boolean } | undefined;

  // After an install, `port` is the one it opened. Sending, it is the one the reader picked.
  function startSetup(port: SerialPort | undefined): void {
    if (!concierge || setup || !port) return;
    setupCancelled = false;
    const started = new Setup(() => usbLink(port), concierge.choices);
    setup = started;
    started.subscribe((step) => {
      if (debugEnabled) console.log('newt: setup', JSON.stringify(step));
      if (step.kind === 'ended' && step.why === 'cancelled' && setup === started && (session.screen.kind === 'already' || sending)) {
        setup = undefined;
        setupCancelled = true;
      }
      if (step.kind === 'ready') location.assign(readyHref(concierge.choices, step.books, step.place, concierge.device));
      show();
    });
    show();
    void started.start();
  }

  // Both Send choices and setup retries open straight to the running Newt.
  // Keep the current page until a port is picked.
  async function sendSetup(): Promise<void> {
    const previous = setup;
    if (previous?.screen.kind === 'allow') {
      previous.retry();
      return;
    }
    if (!serial || setupPicker || (previous ? previous.screen.kind !== 'ended' : !sending)) return;
    const picker = { cancelled: false };
    setupPicker = picker;
    try {
      const port = await requestPort();
      if (!port || picker.cancelled || setup !== previous) return;
      if (session.screen.kind === 'already') installedPort = port;
      setup = undefined;
      startSetup(port);
    } finally {
      setupPicker = undefined;
    }
  }

  const actions = {
    installNewt: () => void session.installNewt(concierge !== undefined),
    chooseOther: () => session.chooseOther(),
    pickFile: (file: File) =>
      void file
        .arrayBuffer()
        .then((data) => checkFile(new Uint8Array(data), device))
        .catch(() => ({ ok: false, problem: 'not-firmware' }) as const)
        .then((checked) => session.chosen(checked)),
    installChosen: () => void session.installChosen(),
    next: () => session.next(),
    install: () => void session.install(),
    cancel: () => void session.cancel(),
    restart: () => session.restart(),
    retry: () => void session.retry(),
    sendChoices: () => {
      if (session.screen.kind === 'already') startSetup(installedPort);
    },
    showSend: () => {
      if (!concierge || session.screen.kind !== 'start') return;
      setupCancelled = false;
      setSending(true);
      show();
    },
    showInstall: () => {
      if (setup && setup.screen.kind !== 'ended') return;
      if (setupPicker) setupPicker.cancelled = true;
      setup = undefined;
      setupCancelled = false;
      setSending(false);
      session.restart();
      show();
    },
    sendSetup: () => void sendSetup(),
    cancelSetup: () => setup?.cancel(),
    join: (name: string, password: string) => void setup?.join(name, password),
    skipWifi: () => void setup?.skipWifi(),
    switchDevice,
  };

  let optOut: string | undefined;
  const linux = desktopLinux(navigator.userAgent);
  const show = () => render(root, { device, screen: session.screen, setup: setup?.screen, concierge, sending, setupCancelled, linux, others }, actions, offer, optOut);
  if (debugEnabled) session.subscribe((screen) => console.log(`newt: screen ${screen.kind}${screen.kind === 'error' ? ` ${screen.problem.code}` : ''}`));
  // The browser's error stays on this computer: the console and the screen's Details, never the counts.
  session.subscribe((screen) => {
    setupCancelled = false;
    if (screen.kind === 'error' && screen.problem.code === 'no-connection' && screen.problem.detail) console.debug(`newt: no connection: ${screen.problem.detail}`);
  });
  session.subscribe(show);
  optOut = observeCounts(session);
  // Once the new Newt runs, its setup takes over the page. Only Newt takes it.
  session.subscribe((screen) => {
    if (screen.kind === 'done' && screen.restarted && screen.survey.firmware.identity.kind === 'newt') startSetup(installedPort);
  });
  void newt
    .then((firmware) => {
      offer = createNewtOffer(firmware);
      show();
    })
    .catch(() => {
      offer = { status: 'failed' };
      show();
    });
  // Leaving mid-install would close the port before the new firmware confirms.
  window.addEventListener('beforeunload', (event) => {
    const kind = session.screen.kind;
    const step = setup?.screen.kind;
    if (kind === 'writing' || kind === 'starting' || step === 'allow' || step === 'saving' || step === 'joining') event.preventDefault();
  });
  show();

  window.addEventListener('pagehide', (event) => {
    stopFeedback(root);
    if (revokeNewtOfferOnPageHide(offer, event.persisted)) offer = { status: 'failed' };
  });
  serial?.addEventListener('disconnect', (event) => {
    if (event.target === installedPort) stopFeedback(root);
  });
}

const linked = linkedDevice(offered, location.hash);
if (linked) install(linked);
else {
  // A pick keeps the link's choices, and names the device so a reload returns to it.
  renderChooser(root, offered, (device) => {
    history.replaceState(null, '', deviceHash(location.hash, device.id));
    install(device);
  }, countsOptOut(), SETUP_FROM_COMPUTER ? chooserHash(location.hash, offered) : '');
}
