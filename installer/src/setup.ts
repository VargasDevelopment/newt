// Setup from the computer: the choices a reader made on
// readnewt.com/choose, the one message that carries them to Newt, what Newt
// answers, and the page's steps after the install. No DOM or Web Serial.
import type { TargetId, TargetProfile } from './device-registry.ts';
import { supported } from './devices.ts';
import { type Setting, settings } from './settings-contract.ts';

// Keep this switch in sync with readnewt's public/choose/concierge.js.
export const SETUP_FROM_COMPUTER = true;

// The settings a link can carry. Frontlight has no card on readnewt.com/choose.
const setupSettings = settings.filter((setting) => setting.kind !== 'frontlight');

type One = Extract<Setting, { kind: 'one' }>;
type Switches = Extract<Setting, { kind: 'switches' }>;

// Only what the reader chose: a missing setting keeps its value on the X3.
// Switches carry the whole set, so an empty one is an explicit "all off".
export type Choices = { readonly [S in One as S['id']]?: S['choices'][number]['id'] } & {
  readonly [S in Switches as S['id']]?: readonly S['choices'][number]['id'][];
} & { readonly wifi?: 'set-up' };

export type Sent = Exclude<keyof Choices, 'wifi'>;

// The concierge puts choices in the page's link by contract id:
// #orientation=portrait&sleep-screen=book-progress,last-7-days&wifi=set-up.
// Anything that isn't a contract id, or a setting `device` doesn't offer
// (devices.ts supported), is dropped, never guessed at. Every Choices comes
// from here, so nothing the device lacks reaches a card, a link or a message.
export function readChoices(hash: string, device: TargetProfile): Choices {
  const params = new URLSearchParams(hash.replace(/^#/, ''));
  const found: Record<string, string | string[]> = {};
  for (const setting of setupSettings.filter((each) => supported(each, device))) {
    const value = params.get(setting.id);
    if (value === null) continue;
    const known = new Set<string>(setting.choices.map((choice) => choice.id));
    if (setting.kind === 'one' && known.has(value)) found[setting.id] = value;
    if (setting.kind === 'switches') {
      // Only an empty value is an explicit "all off". Unknown ids alone leave the setting as it is.
      const ids = [...new Set(value.split(',').filter((id) => known.has(id)))];
      if (value === '' || ids.length > 0) found[setting.id] = ids;
    }
    if (setting.kind === 'network' && value === 'set-up') found[setting.id] = value;
  }
  // Every value above was checked against the contract's own ids.
  return found as Choices;
}

// readnewt.com/choose's "Send to my Newt" adds send=1: the reader's X3
// already runs Newt, so the page sends the choices and installs nothing.
export function wantsSend(hash: string): boolean {
  return new URLSearchParams(hash.replace(/^#/, '')).get('send') === '1';
}

// The link form of the choices, built from checked ids alone. Every link the
// page writes uses it, so nothing else from the incoming link travels on.
export function choicesHash(choices: Choices): string {
  const params = new URLSearchParams();
  for (const setting of setupSettings) {
    const value = choices[setting.id];
    if (value !== undefined) params.set(setting.id, typeof value === 'string' ? value : value.join(','));
  }
  return params.toString();
}

// A link back to readnewt.com/choose. `device`: set when the page offers more
// than one, as /choose names it then, so the reader returns to the same device.
function chooseParams(choices: Choices, device: TargetId | undefined): URLSearchParams {
  const params = new URLSearchParams(device ? { device } : {});
  for (const [key, value] of new URLSearchParams(choicesHash(choices))) params.append(key, value);
  return params;
}

// Back to readnewt.com/choose, to change the choices.
export function changeHref(choices: Choices, device?: TargetId): string {
  return `../choose/#${chooseParams(choices, device)}`;
}

// The install page's own fragment, in the form it reads back: the device,
// the checked choices and Send mode. Links that return to this page (the
// counts opt-out) use it, so nothing else from the incoming link travels on.
export function pageHash(choices: Choices, device: TargetId | undefined, send: boolean): string {
  const params = chooseParams(choices, device);
  if (send) params.set('send', '1');
  const text = params.toString();
  return text ? `#${text}` : '';
}

// The chooser's fragment, before a pick: the choices any offered device takes,
// and Send mode with them. The pick then keeps what that device offers.
export function chooserHash(hash: string, offered: readonly TargetProfile[]): string {
  const choices = offered.reduce<Choices>((found, device) => ({ ...found, ...readChoices(hash, device) }), {});
  return pageHash(choices, undefined, hasChoices(choices) && wantsSend(hash));
}

// The page's address for the ?debug log: its own path and the checked choices.
export function debugWhere(page: string, choices: Choices): string {
  const hash = choicesHash(choices);
  return hash ? `${page}#${hash}` : page;
}

export function hasChoices(choices: Choices): boolean {
  return Object.keys(choices).length > 0;
}

// The setting ids a message carries, in the contract's order.
export function sent(choices: Choices): Sent[] {
  return setupSettings.flatMap((setting) => (setting.kind !== 'network' && choices[setting.id] !== undefined ? [setting.id] : []));
}

// The one setup message, by contract id. Wi-Fi needs a separate request.
export interface SetupMessage {
  readonly newt: 'setup';
  readonly version: 1;
  readonly choices: Omit<Choices, 'wifi'>;
}

export function setupMessage(choices: Choices): SetupMessage {
  const { wifi: _, ...rest } = choices;
  return { newt: 'setup', version: 1, choices: rest };
}

// Newt's three result words. Not confirmed is never shown as not saved.
export type Saved = 'saved' | 'not-saved' | 'not-confirmed';

// What Newt says while it handles the message, in order.
export type SetupEvent =
  | { readonly kind: 'asking' }
  | { readonly kind: 'allowed' }
  | { readonly kind: 'result'; readonly setting: Sent; readonly result: Saved };

// A slow first reply is browser feedback. The X3 can still answer this request.
export type SetupProgress = SetupEvent | { readonly kind: 'silent' };

// How the message ended. `done` carries what the Ready page says.
export type SetupEnd =
  | { readonly kind: 'not-now' }
  | { readonly kind: 'cancelled' } // reader cancelled while waiting for Allow
  | { readonly kind: 'no-answer' } // no consent reply before the deadline
  | { readonly kind: 'lost' } // connection, write or save reply failed
  | { readonly kind: 'done'; readonly books: boolean; readonly place: boolean };

export type WifiAsk =
  | { readonly kind: 'networks'; readonly names: readonly string[] }
  | { readonly kind: 'not-now' }
  | { readonly kind: 'cancelled' }
  | { readonly kind: 'no-answer' }
  | { readonly kind: 'lost' };
export type WifiJoin = { readonly kind: Saved } | { readonly kind: 'wrong-password' } | { readonly kind: 'lost' };

interface WifiLink {
  // After the restart into update mode: a second Allow, then the networks Newt sees.
  ask(signal?: AbortSignal): Promise<WifiAsk>;
  // The password goes to the X3 over the cable and nowhere else.
  join(name: string, password: string): Promise<WifiJoin>;
}

export interface SetupLink {
  send(message: SetupMessage, on: (event: SetupProgress) => void, signal?: AbortSignal): Promise<SetupEnd>;
  readonly wifi?: WifiLink;
  close(): Promise<void>;
}

export type Results = Readonly<Partial<Record<Sent | 'wifi', Saved | 'skipped'>>>;

// Why setup ended quietly. `incomplete`: Newt answered, but not everything saved.
export type Ending = 'not-now' | 'cancelled' | 'no-answer' | 'lost' | 'wifi-not-now' | 'wifi-skipped' | 'wifi-cancelled' | 'wifi-unavailable' | 'incomplete';

export type SetupScreen =
  | { readonly kind: 'allow'; readonly wifi: boolean; readonly reply?: 'asking' | 'silent'; readonly cancelling?: true }
  | { readonly kind: 'saving'; readonly results: Results }
  | { readonly kind: 'networks'; readonly names: readonly string[]; readonly results: Results; readonly failed?: string }
  | { readonly kind: 'joining'; readonly name: string; readonly results: Results }
  // A quiet end: what was saved, and nothing to celebrate.
  | { readonly kind: 'ended'; readonly why: Ending; readonly results: Results }
  // Everything asked for is saved. The page hands over to the Ready page.
  | { readonly kind: 'ready'; readonly books: boolean; readonly place: boolean };

export class Setup {
  #link: SetupLink | null = null;
  #screen: SetupScreen;
  #results: Partial<Record<Sent | 'wifi', Saved | 'skipped'>> = {};
  #summary = { books: false, place: false };
  #busy = false;
  #started = false;
  #allowAbort: AbortController | null = new AbortController();
  readonly #listeners = new Set<(screen: SetupScreen) => void>();

  // `open` reaches the new Newt over USB; a throw means it couldn't.
  constructor(
    private readonly open: () => Promise<SetupLink>,
    private readonly choices: Choices,
  ) {
    this.#screen = { kind: 'allow', wifi: false };
  }

  get screen(): SetupScreen {
    return this.#screen;
  }

  subscribe(listener: (screen: SetupScreen) => void): () => void {
    this.#listeners.add(listener);
    return () => this.#listeners.delete(listener);
  }

  #show(screen: SetupScreen): void {
    this.#screen = screen;
    for (const listener of this.#listeners) listener(screen);
  }

  async #close(): Promise<void> {
    const link = this.#link;
    this.#link = null;
    this.#allowAbort = null;
    await link?.close().catch(() => {});
  }

  async #complete(screen: Extract<SetupScreen, { kind: 'ready' | 'ended' }>): Promise<void> {
    // The next action may reopen this port or leave the page.
    await this.#close();
    this.#show(screen);
  }

  #end(why: Ending): Promise<void> {
    // Wi-Fi comes after the choices. A setup that ends before it sent no
    // password, so Wi-Fi didn't change; with nothing sent, there are no rows.
    if (this.choices.wifi && Object.keys(this.#results).length > 0) this.#results.wifi ??= 'not-saved';
    return this.#complete({ kind: 'ended', why, results: { ...this.#results } });
  }

  // Stop waiting for Allow before saving starts. Ignored once saving begins.
  cancel(): void {
    this.#cancelAllow();
  }

  retry(): void {
    if (this.#screen.kind === 'allow' && this.#screen.reply === 'silent') this.#cancelAllow('retry');
  }

  #cancelAllow(reason?: 'retry'): void {
    if (this.#screen.kind !== 'allow' || !this.#allowAbort || this.#allowAbort.signal.aborted) return;
    this.#allowAbort.abort(reason);
    this.#show({ ...this.#screen, cancelling: true });
  }

  // The choices: Allow on the X3, then each one saved and read back.
  async start(): Promise<void> {
    if (this.#started) return;
    this.#started = true;
    while (await this.#attempt() === 'retry') {
      this.#allowAbort = new AbortController();
      this.#show({ kind: 'allow', wifi: false });
    }
  }

  async #attempt(): Promise<'retry' | void> {
    const abort = this.#allowAbort;
    if (!abort || abort.signal.aborted) return this.#end('cancelled');
    const ids = sent(this.choices);
    try {
      this.#link = await this.open();
    } catch {
      return this.#end(abort.signal.aborted ? 'cancelled' : 'lost');
    }
    if (abort.signal.aborted) return this.#end('cancelled');
    if (this.choices.wifi && ids.length === 0 && !this.#link.wifi) return this.#wifiUnavailable();
    let saving = false;
    // A link that throws (the port went away mid-call) is a lost X3, never a stuck page.
    const end = await this.#link
      .send(
        setupMessage(this.choices),
        (event) => {
          if (abort.signal.aborted) return;
          if (event.kind === 'asking' || event.kind === 'silent') {
            this.#show({ kind: 'allow', wifi: false, reply: event.kind });
            return;
          }
          saving = true;
          this.#allowAbort = null;
          if (event.kind === 'result') this.#results[event.setting] = event.result;
          this.#show({ kind: 'saving', results: { ...this.#results } });
        },
        abort.signal,
      )
      .catch((): SetupEnd => ({ kind: abort.signal.aborted && !saving ? 'cancelled' : 'lost' }));
    this.#allowAbort = null;
    if (end.kind === 'cancelled' && abort.signal.reason === 'retry') {
      await this.#close();
      return 'retry';
    }
    if (end.kind !== 'done') {
      // After an Allow, anything without a word from Newt may still have saved.
      if (saving) {
        for (const id of ids) this.#results[id] ??= 'not-confirmed';
        return this.#end(end.kind === 'cancelled' ? 'lost' : end.kind);
      }
      if (abort.signal.aborted && end.kind !== 'not-now') return this.#end('cancelled');
      return this.#end(end.kind);
    }
    this.#summary = { books: end.books, place: end.place };
    for (const id of ids) this.#results[id] ??= 'not-confirmed';
    if (this.choices.wifi) return this.#askWifi();
    await this.#finish();
  }

  #wifiUnavailable(): Promise<void> {
    this.#results.wifi = 'not-saved';
    return this.#end('wifi-unavailable');
  }

  async #askWifi(): Promise<void> {
    const wifi = this.#link?.wifi;
    if (!wifi) return this.#wifiUnavailable();
    const abort = new AbortController();
    this.#allowAbort = abort;
    this.#show({ kind: 'allow', wifi: true });
    if (abort.signal.aborted) {
      this.#results.wifi = 'skipped';
      return this.#end('wifi-cancelled');
    }
    const asked = await wifi
      .ask(abort.signal)
      .catch((): WifiAsk => ({ kind: abort.signal.aborted ? 'cancelled' : 'lost' }));
    this.#allowAbort = null;
    if (abort.signal.aborted || asked.kind === 'cancelled') {
      this.#results.wifi = 'skipped';
      return this.#end('wifi-cancelled');
    }
    if (asked.kind === 'networks')
      return this.#show({ kind: 'networks', names: asked.names, results: { ...this.#results } });
    // No password was sent, so Wi-Fi can't have changed.
    this.#results.wifi = asked.kind === 'not-now' ? 'skipped' : 'not-saved';
    await this.#end(asked.kind === 'not-now' ? 'wifi-not-now' : asked.kind);
  }

  async join(name: string, password: string): Promise<void> {
    const screen = this.#screen;
    const wifi = this.#link?.wifi;
    if (screen.kind !== 'networks' || this.#busy || !wifi) return;
    this.#busy = true;
    try {
      this.#show({ kind: 'joining', name, results: { ...this.#results } });
      const joined = await wifi.join(name, password).catch((): WifiJoin => ({ kind: 'lost' }));
      // Wrong password: nothing changed on the X3, so the reader can try again.
      if (joined.kind === 'wrong-password') return this.#show({ ...screen, failed: name });
      this.#results.wifi = joined.kind === 'lost' ? 'not-confirmed' : joined.kind;
      if (joined.kind === 'lost') return this.#end('lost');
      await this.#finish();
    } finally {
      this.#busy = false;
    }
  }

  async skipWifi(): Promise<void> {
    if (this.#screen.kind !== 'networks' || !this.#link) return;
    this.#results.wifi = 'skipped';
    await this.#end('wifi-skipped');
  }

  // Ready only when everything asked for is saved; anything less ends quietly.
  #finish(): Promise<void> {
    const all = Object.values(this.#results).every((result) => result === 'saved');
    if (!all) return this.#end('incomplete');
    return this.#complete({ kind: 'ready', ...this.#summary });
  }
}

// Where the page goes once everything is saved: readnewt.com/choose's Ready step,
// with the reader's choices and what Newt said about the card.
export function readyHref(choices: Choices, books: boolean, place: boolean, device?: TargetId): string {
  const params = chooseParams(choices, device);
  params.set('step', 'ready');
  params.set('books', books ? '1' : '0');
  params.set('place', place ? '1' : '0');
  return `../choose/#${params}`;
}

// A stand-in for Newt, for the gallery and the tests.
export interface MockPlan {
  readonly answer?: 'allow' | 'not-now' | 'no-answer';
  readonly loseAfter?: number; // the cable goes after this many results
  readonly result?: (setting: Sent) => Saved;
  readonly wifi?: 'allow' | 'not-now';
  readonly password?: string; // the one that works
  readonly books?: boolean;
  readonly place?: boolean;
}

export function mockLink(plan: MockPlan = {}): SetupLink & { readonly wifi: WifiLink; readonly received: SetupMessage[] } {
  const received: SetupMessage[] = [];
  return {
    received,
    async send(message, on, signal) {
      received.push(message);
      if (signal?.aborted) return { kind: 'cancelled' };
      if (plan.answer && plan.answer !== 'allow') return { kind: plan.answer };
      on({ kind: 'allowed' });
      let count = 0;
      for (const setting of sent(message.choices)) {
        if (count++ === plan.loseAfter) return { kind: 'lost' };
        on({ kind: 'result', setting, result: plan.result?.(setting) ?? 'saved' });
      }
      return { kind: 'done', books: plan.books ?? false, place: plan.place ?? false };
    },
    wifi: {
      async ask(signal) {
        if (signal?.aborted) return { kind: 'cancelled' };
        return plan.wifi === 'not-now' ? { kind: 'not-now' } : { kind: 'networks', names: ['HomeNet', 'Pond 5G', 'Library guest'] };
      },
      async join(_name, password) {
        return plan.password === undefined || password === plan.password ? { kind: 'saved' } : { kind: 'wrong-password' };
      },
    },
    async close() {},
  };
}
