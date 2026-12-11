import { describe, expect, it } from 'vitest';
import { endingWords } from '../src/view.ts';
import { changeHref, choicesHash, debugWhere, type MockPlan, mockLink, readChoices, readyHref, Setup, type SetupLink, setupMessage, wantsSend } from '../src/setup.ts';

const HASH = 'orientation=portrait&text-size=24&sleep-screen=book-progress,last-7-days&time-format=12h&wifi=set-up';

describe('choices in the link', () => {
  it('keeps contract ids only, and an empty switch set as an explicit off', () => {
    expect(readChoices('#orientation=sideways&text-size=24&theme=dark&holiday-outfits=&sleep-screen=book-progress,nope,book-progress&wifi=HomeNet')).toEqual({
      'text-size': '24',
      'holiday-outfits': [],
      'sleep-screen': ['book-progress'],
    });
  });

  it('keeps A4 Frontlight out of setup links and messages', () => {
    const choices = readChoices('#frontlight=on&orientation=portrait');
    expect(choicesHash(choices)).toBe('orientation=portrait');
    expect(setupMessage(choices).choices).toEqual({ orientation: 'portrait' });
  });

  it('sends only what was chosen, by id, without Wi-Fi', () => {
    expect(setupMessage(readChoices(HASH))).toEqual({
      newt: 'setup',
      version: 1,
      choices: { orientation: 'portrait', 'text-size': '24', 'sleep-screen': ['book-progress', 'last-7-days'], 'time-format': '12h' },
    });
  });

  it('omits orientation when the reader did not choose one', () => {
    const message = setupMessage(readChoices('#text-size=24&time-format=12h'));
    expect(message).toEqual({
      newt: 'setup',
      version: 1,
      choices: { 'text-size': '24', 'time-format': '12h' },
    });
    expect('orientation' in message.choices).toBe(false);
  });

  it('an unknown switch value leaves the setting as it is; only an empty one is all off', () => {
    expect(readChoices('#sleep-screen=retired')).toEqual({});
    expect(readChoices('#sleep-screen=')).toEqual({ 'sleep-screen': [] });
  });

  it('reads Send to my Newt only as send=1, and never carries it on as a choice', () => {
    expect(wantsSend('#orientation=portrait&send=1')).toBe(true);
    expect(wantsSend('#orientation=portrait&send=yes')).toBe(false);
    expect(wantsSend('#orientation=portrait')).toBe(false);
    expect(choicesHash(readChoices('#orientation=portrait&send=1'))).toBe('orientation=portrait');
  });

  it('hands the Ready step what Newt said about the card', () => {
    expect(readyHref(readChoices(HASH), true, false)).toBe(
      '../choose/#orientation=portrait&text-size=24&time-format=12h&wifi=set-up&sleep-screen=book-progress%2Clast-7-days&step=ready&books=1&place=0',
    );
  });

  it('carries nothing but checked choices into the links it writes and the debug log', () => {
    const choices = readChoices('#orientation=portrait&password=x');
    const written = [readyHref(choices, true, true), changeHref(choices), debugWhere('https://readnewt.com/install/', choices)];
    for (const link of written) {
      expect(link).toContain('orientation=portrait');
      expect(link).not.toMatch(/password|=x(&|$)/);
    }
  });
});

async function run(hash: string, plan: MockPlan, open?: () => Promise<SetupLink>) {
  const link = mockLink(plan);
  const setup = new Setup(open ?? (async () => link), readChoices(hash));
  await setup.start();
  return { setup, link };
}

describe('setup after the install', () => {
  const NO_WIFI = 'orientation=portrait&time-zone=us-pacific&time-format=12h';

  it('is ready only after every choice is saved, with what Newt said about the card', async () => {
    const { setup, link } = await run(NO_WIFI, { books: true, place: true });
    expect(setup.screen).toEqual({ kind: 'ready', books: true, place: true });
    expect(link.received).toHaveLength(1);
  });

  it('Not now on the X3: nothing saved, a quiet end', async () => {
    const { setup } = await run(NO_WIFI, { answer: 'not-now' });
    expect(setup.screen).toEqual({ kind: 'ended', why: 'not-now', results: {} });
  });

  it.each(['allow', 'not-now'] as const)('allows navigation or retry only after USB closes (%s)', async (answer) => {
    const link = mockLink({ answer });
    let release!: () => void;
    const closed = new Promise<void>((resolve) => { release = resolve; });
    let closing!: () => void;
    const closeStarted = new Promise<void>((resolve) => { closing = resolve; });
    const setup = new Setup(async () => ({
      ...link,
      close: () => {
        closing();
        return closed;
      },
    }), readChoices(NO_WIFI));

    const started = setup.start();
    await closeStarted;
    expect(setup.screen.kind).toBe(answer === 'allow' ? 'saving' : 'allow');
    release();
    await started;
    expect(setup.screen.kind).toBe(answer === 'allow' ? 'ready' : 'ended');
  });

  it('a pulled cable: what was saved stays Saved, the rest is Not confirmed, never Not saved', async () => {
    const { setup } = await run(NO_WIFI, { loseAfter: 1 });
    expect(setup.screen).toEqual({
      kind: 'ended',
      why: 'lost',
      results: { orientation: 'saved', 'time-zone': 'not-confirmed', 'time-format': 'not-confirmed' },
    });
  });

  it('a pulled cable before Wi-Fi was asked: Wi-Fi reads Not saved, never Waiting', async () => {
    const { setup } = await run(HASH, { loseAfter: 1 });
    expect(setup.screen).toMatchObject({ kind: 'ended', why: 'lost', results: { orientation: 'saved', wifi: 'not-saved' } });
  });

  it('a link that throws at the second Allow ends as lost, keeping what was saved', async () => {
    const mock = mockLink({});
    const link: SetupLink = { ...mock, wifi: { ...mock.wifi, ask: () => Promise.reject(new Error('port gone')) } };
    const setup = new Setup(async () => link, readChoices('orientation=portrait&wifi=set-up'));
    await setup.start();
    expect(setup.screen).toEqual({ kind: 'ended', why: 'lost', results: { orientation: 'saved', wifi: 'not-saved' } });
  });

  it("an X3 the page can't reach again: nothing saved", async () => {
    const { setup } = await run(NO_WIFI, {}, async () => Promise.reject(new Error('gone')));
    expect(setup.screen).toEqual({ kind: 'ended', why: 'lost', results: {} });
  });

  it('a choice Newt could not save ends quietly, without Ready', async () => {
    const { setup } = await run(NO_WIFI, { result: (id) => (id === 'time-zone' ? 'not-saved' : 'saved') });
    expect(setup.screen).toMatchObject({ kind: 'ended', why: 'incomplete', results: { 'time-zone': 'not-saved' } });
  });

  it('a wrong Wi-Fi password can be tried again; the right one reaches Ready', async () => {
    const { setup } = await run(HASH, { password: 'pond-water-lily' });
    expect(setup.screen.kind).toBe('networks');
    await setup.join('HomeNet', 'frog');
    expect(setup.screen).toMatchObject({ kind: 'networks', failed: 'HomeNet' });
    await setup.join('HomeNet', 'pond-water-lily');
    expect(setup.screen.kind).toBe('ready');
  });

  it('skipping Wi-Fi keeps the rest saved and ends without Ready', async () => {
    const { setup } = await run(HASH, {});
    await setup.skipWifi();
    expect(setup.screen).toMatchObject({ kind: 'ended', why: 'wifi-skipped', results: { orientation: 'saved', wifi: 'skipped' } });
  });

  it('Not now to Wi-Fi ends quietly too', async () => {
    const { setup } = await run(HASH, { wifi: 'not-now' });
    expect(setup.screen).toMatchObject({ kind: 'ended', why: 'wifi-not-now', results: { wifi: 'skipped' } });
  });

  it('cancelling while open() is still pending closes the link without sending', async () => {
    let resolveOpen!: (link: SetupLink) => void;
    let closed = 0;
    const mock = mockLink({});
    const setup = new Setup(() => new Promise((resolve) => { resolveOpen = resolve; }), readChoices(NO_WIFI));
    const started = setup.start();
    setup.cancel();
    expect(setup.screen).toEqual({ kind: 'allow', wifi: false, cancelling: true });
    resolveOpen({ ...mock, close: async () => { ++closed; } });
    await started;
    expect(mock.received).toEqual([]);
    expect(closed).toBe(1);
    expect(setup.screen).toEqual({ kind: 'ended', why: 'cancelled', results: {} });
  });

  it('cancelling during the Wi-Fi Allow keeps saved choices and marks Wi-Fi skipped', async () => {
    const mock = mockLink({});
    let closed = 0;
    let wifiSignal: AbortSignal | undefined;
    const link: SetupLink = {
      ...mock,
      wifi: {
        ask: (signal) => {
          wifiSignal = signal;
          return new Promise((resolve) => {
            signal?.addEventListener('abort', () => resolve({ kind: 'cancelled' }), { once: true });
          });
        },
        join: mock.wifi.join,
      },
      close: async () => { ++closed; },
    };
    const setup = new Setup(async () => link, readChoices(HASH));
    const waitingWifi = new Promise<void>((resolve) => {
      setup.subscribe((screen) => {
        if (screen.kind === 'allow' && screen.wifi) resolve();
      });
    });
    const started = setup.start();
    await waitingWifi;
    setup.cancel();
    setup.cancel();
    await started;
    expect(wifiSignal?.aborted).toBe(true);
    expect(closed).toBe(1);
    expect(setup.screen).toEqual({
      kind: 'ended',
      why: 'wifi-cancelled',
      results: {
        orientation: 'saved',
        'text-size': 'saved',
        'sleep-screen': 'saved',
        'time-format': 'saved',
        wifi: 'skipped',
      },
    });
  });
});

describe('ending words', () => {
  it('follow the rows: saved choices are never called nothing saved', () => {
    const [, body] = endingWords('no-answer', { orientation: 'saved', wifi: 'not-saved' });
    expect(body).not.toContain('Nothing was saved');
    expect(body).toContain('Your choices are saved.');
  });

  it('call unconfirmed unconfirmed, never not saved', () => {
    const [title, body] = endingWords('incomplete', { orientation: 'not-confirmed' });
    expect(title).toBe("Some choices aren't confirmed");
    expect(`${title} ${body}`).not.toMatch(/weren't saved|not saved|are saved/);
  });

  it('follow Wi-Fi too: a Wi-Fi-only run that did not save says so', () => {
    const [title, body] = endingWords('incomplete', { wifi: 'not-saved' });
    expect(title).toBe("Some choices weren't saved");
    expect(body).not.toContain('Your choices are saved');
    expect(body).toContain('You can set up Wi-Fi on your X3, in Settings.');
  });

  it('say nothing was saved only when Newt saved nothing', () => {
    expect(endingWords('not-now', {})).toEqual(['Setup did not start', expect.stringContaining('Nothing was saved')]);
    expect(endingWords('cancelled', {})).toEqual(['Setup cancelled', expect.stringContaining('Newt did not confirm your choices')]);
    expect(endingWords('lost', {})[1]).toContain('Newt did not confirm your choices');
    expect(endingWords('no-answer', {})[1]).toContain('Newt did not confirm your choices');
  });
});
