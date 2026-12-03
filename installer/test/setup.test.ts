import { describe, expect, it } from 'vitest';
import { type MockPlan, mockLink, readChoices, readyHref, Setup, type SetupLink, setupMessage } from '../src/setup.ts';

const HASH = 'orientation=portrait&text-size=24&sleep-screen=book-progress,last-7-days&time-format=12h&wifi=set-up';

describe('choices in the link', () => {
  it('keeps contract ids only, and an empty switch set as an explicit off', () => {
    expect(readChoices('#orientation=sideways&text-size=24&font=serif&holiday-outfits=&sleep-screen=book-progress,nope,book-progress&wifi=HomeNet')).toEqual({
      'text-size': '24',
      'holiday-outfits': [],
      'sleep-screen': ['book-progress'],
    });
  });

  it('sends only what was chosen, by id, without Wi-Fi', () => {
    expect(setupMessage(readChoices(HASH))).toEqual({
      newt: 'setup',
      version: 1,
      choices: { orientation: 'portrait', 'text-size': '24', 'sleep-screen': ['book-progress', 'last-7-days'], 'time-format': '12h' },
    });
  });

  it('hands the Ready step what Newt said about the card', () => {
    expect(readyHref(`#${HASH}`, true, false)).toBe(`../choose/#${HASH.replace(',', '%2C')}&step=ready&books=1&place=0`);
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
    setup.skipWifi();
    expect(setup.screen).toMatchObject({ kind: 'ended', why: 'wifi-skipped', results: { orientation: 'saved', wifi: 'skipped' } });
  });

  it('Not now to Wi-Fi ends quietly too', async () => {
    const { setup } = await run(HASH, { wifi: 'not-now' });
    expect(setup.screen).toMatchObject({ kind: 'ended', why: 'wifi-not-now', results: { wifi: 'skipped' } });
  });
});
