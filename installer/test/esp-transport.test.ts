import { ESPError } from 'esptool-js';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { X3Transport } from '../src/esp.ts';

class Serial extends EventTarget {
  readable: ReadableStream<Uint8Array> | null = null;
  writable = null;
  input!: ReadableStreamDefaultController<Uint8Array>;
  cancels = 0;
  closes = 0;

  getInfo() { return {}; }

  async open() {
    this.readable = new ReadableStream<Uint8Array>({
      start: (controller) => { this.input = controller; },
      cancel: () => { this.cancels++; },
    });
  }

  push(...bytes: number[]) {
    this.input.enqueue(Uint8Array.from(bytes));
  }

  async close() {
    if (this.readable?.locked) throw new Error('Read stream still locked');
    this.readable = null;
    this.closes++;
  }
}

async function open() {
  const port = new Serial();
  const transport = new X3Transport(port);
  await transport.connect();
  const pump = transport.readLoop();
  return { port, transport, pump };
}

afterEach(() => {
  vi.restoreAllMocks();
  vi.useRealTimers();
});

describe('Web Serial input', () => {
  it('decodes split escapes and leaves the next frame in the queue', async () => {
    const { port, transport } = await open();
    const first = transport.read(3000);
    port.push(0xc0, 7, 0xdb);
    port.push(0xdc, 0xdb, 0xdd, 0xc0, 0xc0, 8, 0xc0);
    expect(await first).toEqual(new Uint8Array([7, 0xc0, 0xdb]));
    expect(transport.inWaiting()).toBe(3);
    expect(transport.peek()).toEqual(new Uint8Array([0xc0, 8, 0xc0]));
    expect(await transport.read(3000)).toEqual(new Uint8Array([8]));
    expect(transport.inWaiting()).toBe(0);
    await transport.disconnect();
  });

  it.each([
    [[0xff, 0xc0], 'Invalid head of packet'],
    [[0xc0, 0xdb, 0xc0], 'Invalid SLIP escape'],
    [[...new TextEncoder().encode("Guru Meditation Error: Core 0 panic'ed (Load access fault)")],
      'Guru Meditation Error detected (Load access fault)'],
    [[0xc0, 0xdb, ...new TextEncoder().encode('Fatal exception (3): ')], 'Guru Meditation Error detected'],
  ] as const)('rejects malformed input with %s', async (bytes, message) => {
    const { port, transport } = await open();
    const result = transport.read(3000);
    port.push(...bytes);
    await expect(result).rejects.toThrow(message);
    await transport.disconnect();
  });

  it('wakes a waiting read without running any clamped timer', async () => {
    vi.useFakeTimers();
    const fakeTimeout = globalThis.setTimeout;
    vi.spyOn(globalThis, 'setTimeout').mockImplementation((callback, delay) => fakeTimeout(callback, Math.max(50, delay ?? 0)));
    const { port, transport } = await open();
    const received = vi.fn();
    const read = transport.read(3000).then(received, () => {});
    try {
      port.push(0xc0, 7, 0xc0);
      await vi.advanceTimersByTimeAsync(0);
      expect(received).toHaveBeenCalledWith(new Uint8Array([7]));
      expect(vi.getTimerCount()).toBe(0);
    } finally {
      await transport.disconnect();
      // Settle the read even when running the control that removes the wake.
      await vi.runOnlyPendingTimersAsync();
      await read;
    }
  });

  it('uses a fresh silence timeout after each nonempty chunk', async () => {
    vi.useFakeTimers();
    const { port, transport } = await open();
    const received = vi.fn();
    const read = transport.read(3000).then(received);
    await vi.advanceTimersByTimeAsync(2999);
    port.push(0xc0, 1);
    await vi.advanceTimersByTimeAsync(2999);
    expect(received).not.toHaveBeenCalled();
    port.push(2, 0xc0);
    await read;
    expect(received).toHaveBeenCalledWith(new Uint8Array([1, 2]));
    expect(vi.getTimerCount()).toBe(0);
    await transport.disconnect();
  });

  it.each([false, true])('rejects after 3000 ms of silence (started frame: %s)', async (partial) => {
    vi.useFakeTimers();
    const { port, transport } = await open();
    if (partial) port.push(0xc0, 1);
    const result = transport.read(3000);
    const assertion = expect(result).rejects.toBeInstanceOf(ESPError);
    await vi.advanceTimersByTimeAsync(3000);
    await assertion;
    expect(vi.getTimerCount()).toBe(0);
    await transport.disconnect();
  });

  it.each(['disconnect', 'eof', 'fatal'] as const)('wakes and unlocks on %s without waiting for the timeout', async (end) => {
    vi.useFakeTimers();
    const { port, transport, pump } = await open();
    const lost = vi.fn();
    transport.setDeviceLostCallback(lost);
    const stream = port.readable;
    const message = { disconnect: /disconnected/, eof: /closed/, fatal: /device has been lost/ }[end];
    const read = expect(transport.read(3000)).rejects.toThrow(message);
    if (end === 'disconnect') await Promise.all([transport.disconnect(), transport.disconnect()]);
    if (end === 'eof') port.input.close();
    if (end === 'fatal') port.input.error(new DOMException('device has been lost', 'NetworkError'));
    await read;
    await pump;
    expect(vi.getTimerCount()).toBe(0);
    expect(stream?.locked).toBe(false);
    expect(port.cancels).toBe(end === 'disconnect' ? 1 : 0);
    expect(lost).toHaveBeenCalledTimes(end === 'fatal' ? 1 : 0);
    if (end !== 'disconnect') await transport.disconnect();
    expect(port.closes).toBe(1);
  });

  it.each(['BufferOverrunError', 'FramingError', 'BreakError', 'ParityError'])('reacquires the replacement stream after %s', async (name) => {
    const { port, transport } = await open();
    const previous = port.readable;
    const failedInput = port.input;
    const getReader = vi.spyOn(previous!, 'getReader');
    const read = transport.read(3000);
    port.push(0xc0, 1);
    await Promise.resolve();
    expect(getReader).not.toHaveBeenCalled(); // The pump kept the original reader.
    await port.open(); // Web Serial exposes a new stream after a recoverable error.
    failedInput.error(new DOMException('recoverable serial error', name));
    port.push(2, 0xc0);
    expect(await read).toEqual(new Uint8Array([1, 2]));
    expect(previous?.locked).toBe(false);
    await transport.disconnect();
  });

  it('drops queued input on flush and waits for quiet before ending a drain', async () => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'performance'] });
    const { port, transport } = await open();
    port.push(1, 2);
    await vi.advanceTimersByTimeAsync(0);
    expect(transport.peek()).toEqual(new Uint8Array([1, 2]));
    transport.flushInput();
    expect(transport.inWaiting()).toBe(0);
    const done = vi.fn();
    const drain = transport.drainInput(20, 30).then(done);
    await vi.advanceTimersByTimeAsync(15);
    port.push(3);
    await vi.advanceTimersByTimeAsync(5);
    expect(done).not.toHaveBeenCalled();
    port.push(4);
    await vi.advanceTimersByTimeAsync(10);
    await drain; // A 30 ms total cap wins over the 20 ms quiet window.
    expect(transport.peek()).toEqual(new Uint8Array());
    port.push(0xc0, 5, 0xc0);
    expect(await transport.read(3000)).toEqual(new Uint8Array([5]));
    await transport.disconnect();
  });

  it('opens a fresh queue after reconnecting', async () => {
    const { port, transport } = await open();
    port.push(0xc0, 1, 0xc0);
    await transport.disconnect();
    await transport.connect();
    void transport.readLoop();
    const read = transport.read(3000);
    port.push(0xc0, 2, 0xc0);
    expect(await read).toEqual(new Uint8Array([2]));
    await transport.disconnect();
  });
});
