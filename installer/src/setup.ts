// Setup from the computer: the choices a reader made on
// readnewt.com/choose, the one message that carries them to Newt, what Newt
// answers, and the page's steps after the install. No DOM, no Web Serial: the
// page (main.ts), the gallery and the tests all drive it.
//
// Newt can't take the message over USB yet, so the page
// sends nothing while SETUP_FROM_COMPUTER is false. The concierge has the same
// switch (readnewt public/choose/concierge.js); turn both on together.
import { type Setting, settings } from './settings-contract.ts';

export const SETUP_FROM_COMPUTER = false;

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
// Anything that isn't a contract id is dropped, never guessed at.
export function readChoices(hash: string): Choices {
  const params = new URLSearchParams(hash.replace(/^#/, ''));
  const found: Record<string, string | string[]> = {};
  for (const setting of settings) {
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

// The link form of the choices, built from checked ids alone. Every link the
// page writes uses it, so nothing else from the incoming link travels on.
export function choicesHash(choices: Choices): string {
  const params = new URLSearchParams();
  for (const setting of settings) {
    const value = choices[setting.id];
    if (value !== undefined) params.set(setting.id, typeof value === 'string' ? value : value.join(','));
  }
  return params.toString();
}

// Back to readnewt.com/choose, to change the choices.
export function changeHref(choices: Choices): string {
  return `../choose/#${choicesHash(choices)}`;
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
  return settings.flatMap((setting) => (setting.kind !== 'network' && choices[setting.id] !== undefined ? [setting.id] : []));
}

// The one setup message, by contract id, never by label. Wi-Fi is not in it:
// Newt asks for it in its own boot, after a second Allow.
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
export type SetupEvent = { readonly kind: 'allowed' } | { readonly kind: 'result'; readonly setting: Sent; readonly result: Saved };

// How the message ended. `done` carries what the Ready page says.
export type SetupEnd =
  | { readonly kind: 'not-now' }
  | { readonly kind: 'no-answer' } // two minutes and no press
  | { readonly kind: 'lost' } // the cable or the port went away
  | { readonly kind: 'done'; readonly books: boolean; readonly place: boolean };

export type WifiAsk = { readonly kind: 'networks'; readonly names: readonly string[] } | { readonly kind: 'not-now' } | { readonly kind: 'no-answer' } | { readonly kind: 'lost' };
export type WifiJoin = { readonly kind: Saved } | { readonly kind: 'wrong-password' } | { readonly kind: 'lost' };

// The USB link to Newt after it starts. Built with Newt's USB setup listener.
export interface SetupLink {
  send(message: SetupMessage, on: (event: SetupEvent) => void): Promise<SetupEnd>;
  // After the restart into update mode: a second Allow, then the networks Newt sees.
  askWifi(): Promise<WifiAsk>;
  // The password goes to the X3 over the cable and nowhere else.
  join(name: string, password: string): Promise<WifiJoin>;
  close(): Promise<void>;
}

export type Results = Readonly<Partial<Record<Sent | 'wifi', Saved | 'skipped'>>>;

// Why setup ended quietly. `incomplete`: Newt answered, but not everything saved.
export type Ending = 'not-now' | 'no-answer' | 'lost' | 'wifi-not-now' | 'wifi-skipped' | 'incomplete';

export type SetupScreen =
  | { readonly kind: 'allow'; readonly wifi: boolean } // waiting for a press on the X3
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

  #end(why: Ending): void {
    // Wi-Fi comes after the choices. A setup that ends before it sent no
    // password, so Wi-Fi didn't change; with nothing sent, there are no rows.
    if (this.choices.wifi && Object.keys(this.#results).length > 0) this.#results.wifi ??= 'not-saved';
    this.#show({ kind: 'ended', why, results: { ...this.#results } });
    void this.#link?.close().catch(() => {});
  }

  // The choices: Allow on the X3, then each one saved and read back.
  async start(): Promise<void> {
    const ids = sent(this.choices);
    try {
      this.#link = await this.open();
    } catch {
      return this.#end('lost');
    }
    // A link that throws (the port went away mid-call) is a lost X3, never a stuck page.
    const end = await this.#link
      .send(setupMessage(this.choices), (event) => {
        if (event.kind === 'result') this.#results[event.setting] = event.result;
        this.#show({ kind: 'saving', results: { ...this.#results } });
      })
      .catch((): SetupEnd => ({ kind: 'lost' }));
    if (end.kind !== 'done') {
      // After an Allow, anything without a word from Newt may still have saved.
      if (this.#screen.kind === 'saving') for (const id of ids) this.#results[id] ??= 'not-confirmed';
      return this.#end(end.kind);
    }
    this.#summary = { books: end.books, place: end.place };
    for (const id of ids) this.#results[id] ??= 'not-confirmed';
    if (this.choices.wifi) return this.#askWifi();
    this.#finish();
  }

  async #askWifi(): Promise<void> {
    this.#show({ kind: 'allow', wifi: true });
    const asked = (await this.#link?.askWifi().catch((): WifiAsk => ({ kind: 'lost' }))) ?? { kind: 'lost' };
    if (asked.kind === 'networks') return this.#show({ kind: 'networks', names: asked.names, results: { ...this.#results } });
    // No password was sent, so Wi-Fi can't have changed.
    this.#results.wifi = asked.kind === 'not-now' ? 'skipped' : 'not-saved';
    this.#end(asked.kind === 'not-now' ? 'wifi-not-now' : asked.kind);
  }

  async join(name: string, password: string): Promise<void> {
    const screen = this.#screen;
    if (screen.kind !== 'networks' || this.#busy) return;
    this.#busy = true;
    try {
      this.#show({ kind: 'joining', name, results: { ...this.#results } });
      const joined = (await this.#link?.join(name, password).catch((): WifiJoin => ({ kind: 'lost' }))) ?? { kind: 'lost' };
      // Wrong password: nothing changed on the X3, so the reader can try again.
      if (joined.kind === 'wrong-password') return this.#show({ ...screen, failed: name });
      this.#results.wifi = joined.kind === 'lost' ? 'not-confirmed' : joined.kind;
      if (joined.kind === 'lost') return this.#end('lost');
      this.#finish();
    } finally {
      this.#busy = false;
    }
  }

  skipWifi(): void {
    if (this.#screen.kind !== 'networks') return;
    this.#results.wifi = 'skipped';
    this.#end('wifi-skipped');
  }

  // Ready only when everything asked for is saved; anything less ends quietly.
  #finish(): void {
    const all = Object.values(this.#results).every((result) => result === 'saved');
    if (!all) return this.#end('incomplete');
    void this.#link?.close().catch(() => {});
    this.#show({ kind: 'ready', ...this.#summary });
  }
}

// The real link: Newt's USB setup listener, found again with serial.getPorts()
// after the restart. It is built with that listener; until
// then SETUP_FROM_COMPUTER is false and nothing calls this.
export async function usbLink(): Promise<SetupLink> {
  throw new Error("Newt can't take setup from a computer yet");
}

// Where the page goes once everything is saved: readnewt.com/choose's Ready step,
// with the reader's choices and what Newt said about the card.
export function readyHref(choices: Choices, books: boolean, place: boolean): string {
  const params = new URLSearchParams(choicesHash(choices));
  params.set('step', 'ready');
  params.set('books', books ? '1' : '0');
  params.set('place', place ? '1' : '0');
  return `../choose/#${params}`;
}

// A stand-in for Newt, for the gallery and the tests, until the listener exists.
export interface MockPlan {
  readonly answer?: 'allow' | 'not-now' | 'no-answer';
  readonly loseAfter?: number; // the cable goes after this many results
  readonly result?: (setting: Sent) => Saved;
  readonly wifi?: 'allow' | 'not-now';
  readonly password?: string; // the one that works
  readonly books?: boolean;
  readonly place?: boolean;
}

export function mockLink(plan: MockPlan = {}): SetupLink & { readonly received: SetupMessage[] } {
  const received: SetupMessage[] = [];
  return {
    received,
    async send(message, on) {
      received.push(message);
      if (plan.answer && plan.answer !== 'allow') return { kind: plan.answer };
      on({ kind: 'allowed' });
      let count = 0;
      for (const setting of sent(message.choices)) {
        if (count++ === plan.loseAfter) return { kind: 'lost' };
        on({ kind: 'result', setting, result: plan.result?.(setting) ?? 'saved' });
      }
      return { kind: 'done', books: plan.books ?? false, place: plan.place ?? false };
    },
    async askWifi() {
      return plan.wifi === 'not-now' ? { kind: 'not-now' } : { kind: 'networks', names: ['HomeNet', 'Pond 5G', 'Library guest'] };
    },
    async join(_name, password) {
      return plan.password === undefined || password === plan.password ? { kind: 'saved' } : { kind: 'wrong-password' };
    },
    async close() {},
  };
}
