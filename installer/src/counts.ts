// The install page's counts. Copy only contract fields out of the session.
import type { Session, Survey } from './session.ts';
import type { SlotImage } from './slots.ts';

type Connection = {
  device: 'x3';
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
  return hostname === 'readnewt.com' || hostname === 'www.readnewt.com';
}

function version(value: string | undefined): string | undefined {
  return value && /^\d+\.\d+\.\d+(?:-alpha\.\d+)?$/.test(value) ? value : undefined;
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
    device: 'x3',
    target: newt ? 'newt' : 'other',
    version: newt ? version(firmware.version) : undefined, // Only the checked page file carries a manifest version.
    ...previous(plan.images[plan.running]),
  };
}

// Call after the page's other listeners. Return the opt-out link for the footer
// only when the page can count. A failed observer stays silent for this load.
export function observeCounts(session: Pick<Session<unknown>, 'screen' | 'subscribe'>): string | undefined {
  let stopped = false;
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

    const traffic = params.has('internal') ? 'internal' : 'public';
    const referrer = document.referrer;
    const arrived = referrer && site(new URL(referrer).hostname) ? 'site' : 'elsewhere';
    const optOut = ['nocount', ...['debug', 'internal'].filter((flag) => params.has(flag))].join('&');

    async function post(count: Count): Promise<void> {
      try {
        const response = await fetch('/install/event', {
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
        if (!response.ok) stopped = true;
      } catch {
        stopped = true;
      }
    }

    let details: Connection | undefined;
    let connectionReported = false;
    let attempt: 'ready' | 'writing' | 'selected' | 'finished' = 'ready';
    const visit = session.screen.kind === 'unsupported' ? 'unsupported' : 'supported';

    session.subscribe((screen) => {
      if (stopped) return;
      try {
        switch (screen.kind) {
          case 'start':
          case 'connecting':
            details = undefined;
            connectionReported = false;
            attempt = 'ready';
            break;
          case 'summary':
          case 'already':
            if (connectionReported) break;
            details = connection(screen.survey);
            connectionReported = true;
            void post({ event: 'connected', result: screen.kind === 'already' ? 'already' : 'ready', ...details });
            break;
          case 'consent':
            attempt = 'ready';
            break;
          case 'writing':
            if (!details) break;
            if (screen.step === 'write' && attempt === 'ready') {
              attempt = 'writing';
              void post({ event: 'attempt', ...details });
            } else if (screen.step === 'restart' && attempt === 'writing') {
              // Otadata readback has selected the verified image. Boot is a separate matter.
              attempt = 'selected';
              void post({ event: 'installed', ...details });
            }
            break;
          case 'done':
            if (!details || attempt !== 'selected') break;
            attempt = 'finished';
            if (!screen.restarted) void post({ event: 'restart_unsent', ...details });
            break;
          case 'error':
            switch (screen.problem.code) {
              case 'write-stopped':
              case 'check-failed':
              case 'not-selected':
              case 'unconfirmed':
                if (!details || attempt !== 'writing') break;
                attempt = 'finished';
                void post({ event: 'failed', result: screen.problem.code, ...details });
                break;
              case 'not-found':
              case 'newt-file':
              case 'no-connection':
              case 'not-x3':
              case 'refused':
              case 'bad-file': {
                if (connectionReported) break;
                connectionReported = true;
                const code = screen.problem.code;
                const result = code === 'not-found' ? 'not-picked' : code === 'newt-file' ? 'page-file' : code;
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
    return stopped ? undefined : `?${optOut}`;
  } catch {
    stopped = true;
    return undefined;
  }
}
