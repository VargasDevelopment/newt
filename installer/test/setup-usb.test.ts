import { afterEach, describe, expect, it, vi } from 'vitest';
import { usbLink } from '../src/setup-usb.ts';
import { readChoices, Setup, setupMessage } from '../src/setup.ts';
import fixture from './setup-wire.json';
import { X3 } from '../src/devices.ts';

const encoder = new TextEncoder();
const choices = readChoices(fixture.hash, X3);

function serial(sink?: UnderlyingSink<Uint8Array>) {
  let input!: ReadableStreamDefaultController<Uint8Array>;
  const writes: string[] = [];
  const port = {
    readable: new ReadableStream<Uint8Array>({ start: (controller) => { input = controller; } }),
    writable: new WritableStream<Uint8Array>(sink ?? {
      write: (chunk) => { writes.push(new TextDecoder().decode(chunk)); },
    }),
    open: vi.fn(async (_options: { baudRate: number }) => {}),
    close: vi.fn(async () => {}),
  };
  return { port, writes, input, receive: (text: string) => input.enqueue(encoder.encode(text)) };
}

afterEach(() => vi.useRealTimers());

describe('Web Serial setup link', () => {
  it('sends one LF-framed request and receives the firmware replies across chunks', async () => {
    const { port, writes, receive } = serial();
    const link = await usbLink(port);
    const on = vi.fn();
    const ended = link.send(setupMessage(choices), on);
    const rows = fixture.allowed.join('\n') + '\n';
    receive('ordinary boot log\n' + 'x'.repeat(100) + '\n' + rows.slice(0, 10));
    receive(rows.slice(10));
    expect(await ended).toEqual(JSON.parse(fixture.allowed.at(-1)!));
    expect(on.mock.calls.map(([row]) => row)).toEqual(fixture.allowed.slice(0, -1).map((row) => JSON.parse(row)));
    expect(writes).toEqual([fixture.request]);
    expect(port.open).toHaveBeenCalledExactlyOnceWith({ baudRate: 115200 });
    expect(port.readable.locked).toBe(false);
    expect(port.writable.locked).toBe(false);
    await link.close();
    expect(port.close).toHaveBeenCalledTimes(1);
  });

  it('ends without results when the reader declines', async () => {
    vi.useFakeTimers();
    const { port, receive } = serial();
    const setup = new Setup(() => usbLink(port), choices);
    const ended = setup.start();
    receive(fixture.declined + '\n');
    await ended;
    expect(setup.screen).toEqual({ kind: 'ended', why: 'not-now', results: {} });
    expect(port.close).toHaveBeenCalledTimes(1);
    expect(vi.getTimerCount()).toBe(0);
  });

  it('confirms the prompt and clears the first-reply timer on asking', async () => {
    vi.useFakeTimers();
    const { port, receive } = serial();
    const setup = new Setup(() => usbLink(port), choices);
    const screens = vi.fn();
    setup.subscribe(screens);
    const ended = setup.start();
    await vi.advanceTimersByTimeAsync(10);
    receive(fixture.asking + '\n');
    await vi.advanceTimersByTimeAsync(3_000);
    expect(setup.screen).toEqual({ kind: 'allow', wifi: false, reply: 'asking' });
    expect(screens).toHaveBeenCalledTimes(1);
    expect(vi.getTimerCount()).toBe(1);
    setup.cancel();
    await ended;
    expect(vi.getTimerCount()).toBe(0);
  });

  it('surfaces silence at three seconds and still saves on a late Allow', async () => {
    vi.useFakeTimers();
    const { port, receive } = serial();
    const setup = new Setup(() => usbLink(port), choices);
    const ended = setup.start();
    receive('ordinary boot log\n{"kind":"unknown"}\n');
    await vi.advanceTimersByTimeAsync(2_999);
    expect(setup.screen).toEqual({ kind: 'allow', wifi: false });
    await vi.advanceTimersByTimeAsync(1);
    expect(setup.screen).toEqual({ kind: 'allow', wifi: false, reply: 'silent' });
    expect(port.readable.locked).toBe(true);

    receive(fixture.allowed.join('\n') + '\n');
    await ended;
    expect(setup.screen).toEqual({ kind: 'ready', books: true, place: false });
    expect(port.readable.locked).toBe(false);
    expect(port.close).toHaveBeenCalledOnce();
    expect(vi.getTimerCount()).toBe(0);
  });

  it.each(['ended', 'error'] as const)('keeps a reported save after USB loss (%s)', async (loss) => {
    const { port, input, receive } = serial();
    const setup = new Setup(() => usbLink(port), choices);
    const reported = new Promise<void>((resolve) => {
      setup.subscribe((screen) => {
        if (screen.kind === 'saving' && screen.results.orientation === 'saved') resolve();
      });
    });
    const ended = setup.start();
    // The Allowed row can drop independently of the subsequent result.
    receive(fixture.allowed[1] + '\n');
    await reported;
    if (loss === 'ended') input.close();
    else input.error(new DOMException('Unplugged', 'NetworkError'));
    await ended;
    expect(setup.screen).toEqual({
      kind: 'ended',
      why: 'lost',
      results: { orientation: 'saved', 'time-format': 'not-confirmed', 'sleep-screen': 'not-confirmed' },
    });
    expect(port.readable.locked).toBe(false);
    expect(port.close).toHaveBeenCalledTimes(1);
  });

  it('leaves Wi-Fi unavailable without asking for a second Allow', async () => {
    const { port, receive, writes } = serial();
    const setup = new Setup(() => usbLink(port), readChoices(fixture.hash + '&wifi=set-up', X3));
    const screens = vi.fn();
    setup.subscribe(screens);
    const ended = setup.start();
    receive(fixture.allowed.join('\n') + '\n');
    await ended;
    expect(writes).toEqual([fixture.request]);
    expect(setup.screen).toEqual({
      kind: 'ended',
      why: 'wifi-unavailable',
      results: { orientation: 'saved', 'time-format': 'saved', 'sleep-screen': 'saved', wifi: 'not-saved' },
    });
    expect(screens).not.toHaveBeenCalledWith({ kind: 'allow', wifi: true });
  });

  it('sends no message when the link supports none of the choices', async () => {
    const { port, writes } = serial();
    const setup = new Setup(() => usbLink(port), readChoices('wifi=set-up', X3));
    await setup.start();
    expect(writes).toEqual([]);
    expect(setup.screen).toEqual({ kind: 'ended', why: 'wifi-unavailable', results: { wifi: 'not-saved' } });
  });

  it('aborts a stalled write and leaves the waiting screen', async () => {
    vi.useFakeTimers();
    let signal: AbortSignal | undefined;
    const { port } = serial({
      start: (controller) => { signal = controller.signal; },
      write: () => new Promise(() => {}),
    });
    const setup = new Setup(() => usbLink(port), choices);
    const ended = setup.start();
    await vi.advanceTimersByTimeAsync(5_000);
    await ended;
    expect(setup.screen).toMatchObject({ kind: 'ended', why: 'lost' });
    expect(signal?.aborted).toBe(true);
    expect(port.writable.locked).toBe(false);
    expect(port.close).toHaveBeenCalledTimes(1);
  });

  it.each([
    { row: '', deadline: 125_000, why: 'no-answer' },
    { row: fixture.allowed[0] + '\n', deadline: 15_000, why: 'lost' },
  ])('bounds a stalled read ($why) and releases the port', async ({ row, deadline, why }) => {
    vi.useFakeTimers();
    const { port, receive } = serial();
    const setup = new Setup(() => usbLink(port), choices);
    const ended = setup.start();
    if (row) receive(row);
    await vi.advanceTimersByTimeAsync(deadline - 1);
    expect(port.close).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(1);
    await ended;
    expect(setup.screen).toMatchObject({ kind: 'ended', why });
    expect(port.readable.locked).toBe(false);
    expect(port.close).toHaveBeenCalledTimes(1);
  });

  it.each(['retry', 'cancel'] as const)('%s aborts the waiting read and closes the port before any resend', async (action) => {
    vi.useFakeTimers();
    let open = false;
    const cancelledRead = vi.fn();
    let currentInput!: ReadableStreamDefaultController<Uint8Array>;
    const writes: string[] = [];
    const port = {
      readable: null as ReadableStream<Uint8Array> | null,
      writable: null as WritableStream<Uint8Array> | null,
      open: vi.fn(async (_options: { baudRate: number }) => {
        if (open) throw new DOMException('The port is already open.', 'InvalidStateError');
        open = true;
        port.readable = new ReadableStream<Uint8Array>({
          start: (controller) => { currentInput = controller; },
          cancel: cancelledRead,
        });
        port.writable = new WritableStream<Uint8Array>({ write: (chunk) => { writes.push(new TextDecoder().decode(chunk)); } });
      }),
      close: vi.fn(async () => {
        if (!open) throw new DOMException('The port is already closed.', 'InvalidStateError');
        if (port.readable?.locked || port.writable?.locked) throw new TypeError('Cannot close a port with locked streams');
        open = false;
      }),
    };

    const setup = new Setup(() => usbLink(port), choices);
    const ended = setup.start();
    await vi.advanceTimersByTimeAsync(3_000);
    expect(setup.screen).toEqual({ kind: 'allow', wifi: false, reply: 'silent' });
    setup[action]();
    if (action === 'retry') {
      await vi.advanceTimersByTimeAsync(0);
      expect(writes).toEqual([fixture.request, fixture.request]);
      expect(port.close).toHaveBeenCalledTimes(1);
      currentInput.enqueue(encoder.encode(fixture.allowed.join('\n') + '\n'));
    }
    await ended;
    expect(setup.screen).toEqual(action === 'retry'
      ? { kind: 'ready', books: true, place: false }
      : { kind: 'ended', why: 'cancelled', results: {} });
    expect(cancelledRead).toHaveBeenCalledOnce();
    expect(open).toBe(false);
    expect(port.readable?.locked).toBe(false);
    expect(port.writable?.locked).toBe(false);
    expect(port.open).toHaveBeenCalledTimes(action === 'retry' ? 2 : 1);
    expect(port.close).toHaveBeenCalledTimes(action === 'retry' ? 2 : 1);
    expect(vi.getTimerCount()).toBe(0);
  });

  it('cancels a stalled write immediately without waiting for the write timeout', async () => {
    vi.useFakeTimers();
    let sinkSignal: AbortSignal | undefined;
    let writeStarted!: () => void;
    const writing = new Promise<void>((resolve) => { writeStarted = resolve; });
    const { port } = serial({
      start: (controller) => { sinkSignal = controller.signal; },
      write: () => {
        writeStarted();
        return new Promise(() => {});
      },
    });
    const setup = new Setup(() => usbLink(port), choices);
    const ended = setup.start();
    await writing;
    expect(vi.getTimerCount()).toBe(1);

    setup.cancel();
    await ended;

    expect(setup.screen).toEqual({ kind: 'ended', why: 'cancelled', results: {} });
    expect(sinkSignal?.aborted).toBe(true);
    expect(vi.getTimerCount()).toBe(0);
    expect(port.writable.locked).toBe(false);
    expect(port.close).toHaveBeenCalledTimes(1);
  });

  it('ignores cancel once the X3 has answered allowed and saving has begun', async () => {
    vi.useFakeTimers();
    const { port, receive } = serial();
    const setup = new Setup(() => usbLink(port), choices);
    const saving = new Promise<void>((resolve) => {
      setup.subscribe((screen) => {
        if (screen.kind === 'saving') resolve();
      });
    });
    const ended = setup.start();
    receive(fixture.allowed[0] + '\n');
    await saving;

    setup.cancel();
    expect(setup.screen.kind).toBe('saving');
    expect(port.close).not.toHaveBeenCalled();

    receive(fixture.allowed.slice(1).join('\n') + '\n');
    await ended;
    expect(setup.screen).toEqual({ kind: 'ready', books: true, place: false });
    expect(port.close).toHaveBeenCalledTimes(1);
    expect(vi.getTimerCount()).toBe(0);
  });
});
