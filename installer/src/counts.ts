// The install page's counts. Copy only contract fields out of the session.
import { type Presentation, presentations } from './device-presentation.ts';
import type { Session, Survey } from './session.ts';
import type { SlotImage } from './slots.ts';

type Connection = {
  device: Presentation['counted'];
  target: 'newt' | 'other';
  version: string | undefined;
  from: 'newt' | 'crosspoint' | 'crossink' | 'unknown';
  from_version: string | undefined;
};

type Count =
  | { event: 'visit'; result: 'supported' | 'unsupported'; arrived: 'site' | 'elsewhere' }
  | { event: 'connect_failed'; result: 'not-picked' | 'no-connection' | 'not-x3' | 'refused' | 'bad-file' | 'page-file' }
  | (Connection & (
      | { event: 'connected'; result: 'ready' | 'already' }
      | { event: 'attempt' | 'installed' | 'restart_unsent' }
      | { event: 'failed'; result: 'write-stopped' | 'check-failed' | 'not-selected' | 'unconfirmed' }
    ));

function site(hostname: string): boolean {
  return hostname === 'readnewt.com';
}

function version(value: string | undefined): string | undefined {
  return value?.match(/^v?(\d{1,3}\.\d{1,3}\.\d{1,3}(?:-alpha\.\d{1,3})?)$/)?.[1]; // The endpoint's format; CrossInk writes "v1.6.1".
}

function previous(image: SlotImage): Pick<Connection, 'from' | 'from_version'> {
  if (image.kind === 'newt') return { from: 'newt', from_version: version(image.newtVersion) };
  if (image.kind === 'other') {
    if (image.project === 'crosspoint-reader') return { from: 'crosspoint', from_version: version(image.version) };
    if (image.project === 'CrossInk') return { from: 'crossink', from_version: version(image.version) };
  }
  return { from: 'unknown', from_version: undefined };
}

function connection({ firmware, plan }: Survey): Connection {
  const newt = firmware.identity.kind === 'newt';
  return {
    device: presentations[firmware.target].counted,
    target: newt ? 'newt' : 'other',
    version: newt ? version(firmware.version) : undefined, // Only the checked page file carries a manifest version.
    ...previous(plan.images[plan.running]),
  };
}

// The query of the footer's opt-out link when this load counts; undefined when
// it does not. The view adds the screen's checked fragment (setup.ts pageHash).
// The device chooser shows it before any count: counting starts with a device.
export function countsOptOut(): string | undefined {
  try {
    const params = new URLSearchParams(location.search);
    if (!site(location.hostname) || params.has('nocount')) return;
    const privacy: Navigator & { globalPrivacyControl?: boolean; msDoNotTrack?: string } = navigator;
    const browser: Window & { doNotTrack?: string } = window;
    if (
      privacy.globalPrivacyControl ||
      [privacy.doNotTrack, privacy.msDoNotTrack, browser.doNotTrack].some((signal) => signal === '1' || signal === 'yes') ||
      typeof fetch !== 'function'
    ) return;
    return `?${['nocount', ...['debug', 'internal'].filter((flag) => params.has(flag))].join('&')}`;
  } catch {
    return undefined;
  }
}

// Call after the page's other listeners. Return the opt-out link's query for
// the footer only when the page can count. A failed observer stays silent for this load.
export function observeCounts(session: Pick<Session<unknown>, 'screen' | 'subscribe'>): string | undefined {
  try {
    const optOut = countsOptOut();
    if (optOut === undefined) return;
    const params = new URLSearchParams(location.search);
    const traffic = params.has('internal') ? 'internal' : 'public';
    const referrer = document.referrer;
    const arrived = referrer && site(new URL(referrer).hostname) ? 'site' : 'elsewhere';

    async function post(count: Count): Promise<void> {
      try {
        await fetch('/install/event', {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({ ...count, traffic }),
          cache: 'no-store',
          credentials: 'omit',
          referrerPolicy: 'no-referrer',
          mode: 'same-origin',
          redirect: 'error',
          keepalive: true,
        });
      } catch {
        // A lost count is only a lost count.
      }
    }

    let stopped = false;
    let details: Connection | undefined;
    let connectionReported = false;
    let attempted = false;
    let outcomeReported = false;
    const visit = session.screen.kind === 'unsupported' ? 'unsupported' : 'supported';

    session.subscribe((screen) => {
      if (stopped) return;
      try {
        switch (screen.kind) {
          case 'start':
          case 'connecting':
            details = undefined;
            connectionReported = false;
            attempted = false;
            outcomeReported = false;
            break;
          case 'summary':
          case 'already':
            if (connectionReported) break;
            details = connection(screen.survey);
            connectionReported = true;
            void post({ event: 'connected', result: screen.kind === 'already' ? 'already' : 'ready', ...details });
            break;
          case 'consent':
            attempted = false;
            outcomeReported = false;
            break;
          case 'writing':
            if (!details || attempted) break;
            attempted = true;
            void post({ event: 'attempt', ...details });
            break;
          case 'done':
            // At most one outcome per attempt, when the page says it is done. A boot is not confirmed.
            if (!details || outcomeReported) break;
            outcomeReported = true;
            void post({ event: screen.restarted ? 'installed' : 'restart_unsent', ...details });
            break;
          case 'error':
            switch (screen.problem.code) {
              case 'write-stopped':
              case 'check-failed':
              case 'not-selected':
              case 'unconfirmed':
                if (!details || outcomeReported) break;
                outcomeReported = true;
                void post({ event: 'failed', result: screen.problem.code, ...details });
                break;
              case 'not-found':
              case 'newt-file':
              case 'no-connection':
              case 'not-x3':
              case 'refused':
              case 'flash-size-unverified':
              case 'bad-file': {
                if (connectionReported) break;
                connectionReported = true;
                const code = screen.problem.code;
                // A failed safety check stops the install before a write, like a refused layout.
                const result = code === 'flash-size-unverified' ? 'refused'
                  : code === 'not-found' ? 'not-picked'
                  : code === 'newt-file' ? 'page-file'
                  : code;
                void post({ event: 'connect_failed', result });
                break;
              }
            }
            break;
        }
      } catch {
        stopped = true;
      }
    });

    void post({ event: 'visit', result: visit, arrived });
    return optOut;
  } catch {
    return undefined;
  }
}
