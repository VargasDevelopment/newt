// The Device the session drives, on esptool-js over Web Serial. Opening the
// port resets the X3 into its ROM download mode; nothing here writes until the
// session asks, and the session's guard decides every address.
import { ESPError, ESPLoader, ESPRESSIF_VID, Transport, USB_JTAG_SERIAL_PID } from 'esptool-js';
import { md5Hex, toHex } from './digest.ts';
import type { TargetProfile } from './device-registry.ts';
import { romChip } from './devices.ts';
import { type Device, PortNotOpened } from './session.ts';

// The X3's ESP32-C3 talks over its own USB-Serial/JTAG unit, the only port
// the browser's list offers.
export const X3_PORT_FILTERS = [{ usbVendorId: ESPRESSIF_VID, usbProductId: USB_JTAG_SERIAL_PID }];

const SIZES: Record<string, number> = { '4MB': 4 << 20, '8MB': 8 << 20, '16MB': 16 << 20, '32MB': 32 << 20 };

// esptool-js 0.7.1's after('hard_reset') only releases RTS, which the connect
// sequence already released, so the chip stays in the flasher stub
// (espressif/esptool-js#279). This is esptool's HardReset: EN low (RTS) with
// IO9 high (DTR released), then released, so the X3 starts its firmware.
const HARD_RESET = 'D0|R1|W200|R0|W200';

// The stub sends one unacknowledged block. macOS PARMRK doubles 0xFF
// and SLIP doubles 0xC0 and 0xDB, so a framed block costs at most
// 384 * 2 + 2 = 770 bytes of the 1024-byte macOS input queue.
export const READ_BLOCK = 384;
const READ_TIMEOUT_MS = 3000; // Bounds silence between chunks.
const SLIP_END = 0xc0;
const SLIP_ESC = 0xdb;
const RECOVERABLE_SERIAL_ERRORS = new Set(['BufferOverrunError', 'FramingError', 'BreakError', 'ParityError']);

export class X3Transport extends Transport {
  // The loader uses these overrides for all input. Signals, tracing and baud
  // changes still use Transport (whose reopen calls dispatch to our methods).
  #chunks: Uint8Array[] = [];
  #head = 0;
  #queued = 0;
  #reader: ReadableStreamDefaultReader<Uint8Array> | undefined;
  #pump: Promise<void> | undefined;
  #writeDone: Promise<void> | undefined;
  #closing: Promise<void> | undefined;
  #inputError: ESPError | undefined;
  #deviceLost: (() => void) | null = null;
  #inputWaiters = new Set<() => void>();

  // esptool-js opens the port inside its connect; this marks that failure
  // apart from an X3 that then doesn't answer.
  override async connect(...args: Parameters<Transport['connect']>): Promise<void> {
    try {
      await super.connect(...args);
      this.#inputError = undefined;
      this.flushInput();
    } catch (error) {
      throw new PortNotOpened(error);
    }
  }

  // esptool-js 0.7.1 only releases the writer after a successful write.
  // A rejected write must also unlock the stream so disconnect can finish.
  override async write(data: Uint8Array): Promise<void> {
    if (this.#closing) throw new ESPError('Serial port disconnected.');
    const stream = this.device.writable;
    if (!stream) throw new Error('The serial port cannot write');
    const packet = this.slipWriter(data);
    if (this.tracing) this.trace(`Write ${packet.length} bytes: ${this.hexConvert(packet)}`);
    const writer = stream.getWriter();
    const write = writer.write(packet).finally(() => {
      writer.releaseLock();
      this.#writeDone = undefined;
    });
    this.#writeDone = write.catch(() => {});
    await write;
  }

  override setDeviceLostCallback(callback: (() => void) | null): void {
    this.#deviceLost = callback;
  }

  override readLoop(): Promise<void> {
    return this.#startPump((chunk) => {
      this.#chunks.push(chunk);
      this.#queued += chunk.length;
      this.#wakeInput();
    });
  }

  override rawRead(onData: (data: Uint8Array) => void, isClosed: () => boolean): Promise<void> {
    return this.#startPump(onData, isClosed);
  }

  #startPump(onData: (chunk: Uint8Array) => void, isClosed = () => false): Promise<void> {
    if (this.#pump) return this.#pump;
    if (this.#closing) return this.#closing;
    this.#inputError = undefined;
    this.#pump = this.#receive(onData, isClosed).finally(() => {
      this.#pump = undefined;
    });
    return this.#pump;
  }

  async #receive(onData: (chunk: Uint8Array) => void, isClosed: () => boolean): Promise<void> {
    let failure: unknown;
    let stream = this.device.readable;
    try {
      while (stream && !this.#inputError && !isClosed()) {
        const reader = stream.getReader();
        this.#reader = reader;
        try {
          while (!this.#inputError && !isClosed()) {
            const { value, done } = await reader.read();
            if (done) return;
            if (value?.length && !this.#inputError) {
              if (this.tracing) this.trace(`Read ${value.length} bytes: ${this.hexConvert(value)}`);
              onData(value);
            }
          }
        } catch (error) {
          const replacement = this.device.readable;
          if (!(error instanceof Error) || !RECOVERABLE_SERIAL_ERRORS.has(error.name) || replacement === stream) throw error;
          if (this.tracing) this.trace(`Recoverable serial port error: ${error.message}`);
          stream = replacement;
        } finally {
          reader.releaseLock();
          this.#reader = undefined;
        }
      }
    } catch (error) {
      failure = error;
    } finally {
      this.#inputError ??= new ESPError(failure === undefined ? 'Serial input closed.' : `Serial input failed: ${String(failure)}`);
      this.#wakeInput();
    }
    if (failure !== undefined) {
      if (this.tracing) this.trace(String(this.#inputError));
      if (failure instanceof DOMException) this.#deviceLost?.();
    }
  }

  #wakeInput(): void {
    for (const wake of this.#inputWaiters) wake();
  }

  #waitForInput(timeout: number): Promise<boolean> {
    return new Promise((resolve) => {
      const wake = () => {
        clearTimeout(timer);
        this.#inputWaiters.delete(wake);
        resolve(true);
      };
      const timer = setTimeout(() => {
        this.#inputWaiters.delete(wake);
        resolve(false);
      }, timeout);
      this.#inputWaiters.add(wake);
    });
  }

  override flushInput(): void {
    this.#chunks = [];
    this.#head = 0;
    this.#queued = 0;
  }

  override inWaiting(): number {
    return this.#queued;
  }

  override peek(): Uint8Array {
    const bytes = new Uint8Array(this.#queued);
    let offset = 0;
    for (const chunk of this.#chunks.slice(this.#head)) {
      bytes.set(chunk, offset);
      offset += chunk.length;
    }
    return bytes;
  }

  override async drainInput(quietMs = 100, maxMs = 400): Promise<void> {
    const deadline = performance.now() + maxMs;
    let drained = this.#queued;
    this.flushInput();
    while (!this.#inputError && performance.now() < deadline) {
      if (!await this.#waitForInput(Math.min(quietMs, deadline - performance.now()))) break;
      drained += this.#queued;
      this.flushInput();
    }
    if (this.tracing) this.trace(`Drained ${drained} bytes from serial buffer`);
  }

  #consume(count: number): void {
    this.#queued -= count;
    const chunk = this.#chunks[this.#head]!;
    if (count < chunk.length) {
      this.#chunks[this.#head] = chunk.subarray(count);
    } else if (++this.#head === this.#chunks.length) {
      this.flushInput();
    } else if (this.#head * 2 >= this.#chunks.length) {
      this.#chunks = this.#chunks.slice(this.#head);
      this.#head = 0;
    }
  }

  #invalidPacket(chunk: Uint8Array, message: string): never {
    this.#consume(chunk.length);
    const input = new TextDecoder().decode(this.appendArray(chunk, this.peek()));
    const match = input.match(/G?uru Meditation Error: (?:Core \d panic'ed \(([a-zA-Z ]*)\))?/)
      ?? input.match(/F?atal exception \(\d+\): (?:([a-zA-Z ]*)?.*epc)?/);
    if (match) throw new Error(`Guru Meditation Error detected${match[1] ? ` (${match[1]})` : ''}`);
    throw new ESPError(message);
  }

  override async read(timeout: number): Promise<Uint8Array> {
    const packet: number[] = [];
    let started = false;
    let escaping = false;
    while (true) {
      const chunk = this.#chunks[this.#head];
      if (!chunk) {
        if (this.#inputError) throw this.#inputError;
        if (!await this.#waitForInput(timeout)) {
          throw new ESPError(started ? 'No serial data received.' : 'Serial data stream stopped: Possible serial noise or corruption.');
        }
        continue;
      }
      for (const [index, byte] of chunk.entries()) {
        if (!started) {
          if (byte !== SLIP_END) {
            this.#invalidPacket(chunk, `Invalid head of packet (0x${byte.toString(16)}): Possible serial noise or corruption.`);
          }
          started = true;
        } else if (escaping) {
          if (byte === 0xdc) packet.push(SLIP_END);
          else if (byte === 0xdd) packet.push(SLIP_ESC);
          else this.#invalidPacket(chunk, `Invalid SLIP escape (0xdb, 0x${byte.toString(16)})`);
          escaping = false;
        } else if (byte === SLIP_ESC) {
          escaping = true;
        } else if (byte === SLIP_END) {
          this.#consume(index + 1);
          const result = Uint8Array.from(packet);
          if (this.tracing) this.trace(`Received full packet: ${this.hexConvert(result)}`);
          return result;
        } else {
          packet.push(byte);
        }
      }
      this.#consume(chunk.length);
    }
  }

  override async disconnect(): Promise<void> {
    if (this.#closing) return this.#closing;
    this.#inputError = new ESPError('Serial port disconnected.');
    this.flushInput();
    this.#wakeInput();
    this.#closing = this.#closePort();
    try {
      await this.#closing;
    } finally {
      this.#closing = undefined;
    }
  }

  async #closePort(): Promise<void> {
    // An errored reader can reject cancellation. Its pump still releases the lock.
    await this.#reader?.cancel().catch(() => {});
    await this.#pump;
    await this.#writeDone;
    await this.device.close();
  }
}

// What readFlash needs of an ESPLoader, so a test can stand in for the stub.
export type FlashReader = Pick<ESPLoader, 'checkCommand' | 'ESP_READ_FLASH'> & {
  transport: Pick<Transport, 'read' | 'write'>;
};

// The flasher stub's READ_FLASH as esptool runs it, with one READ_BLOCK in
// flight: each packet must be whole, and the stub's closing MD5 must match.
export async function readFlash(loader: FlashReader, offset: number, length: number): Promise<Uint8Array> {
  const args = new DataView(new ArrayBuffer(16));
  [offset, length, READ_BLOCK, READ_BLOCK].forEach((word, i) => args.setUint32(4 * i, word, true));
  await loader.checkCommand('read flash', loader.ESP_READ_FLASH, new Uint8Array(args.buffer));
  const data = new Uint8Array(length);
  const ack = new DataView(new ArrayBuffer(4));
  for (let received = 0; received < length; ) {
    const packet = await loader.transport.read(READ_TIMEOUT_MS);
    const expected = Math.min(READ_BLOCK, length - received);
    if (packet.length !== expected)
      throw new Error(`read at 0x${(offset + received).toString(16)}: got ${packet.length} bytes, expected ${expected}`);
    data.set(packet, received);
    received += expected;
    ack.setUint32(0, received, true);
    await loader.transport.write(new Uint8Array(ack.buffer));
  }
  const digest = toHex(await loader.transport.read(READ_TIMEOUT_MS));
  if (digest !== md5Hex(data)) throw new Error(`read at 0x${offset.toString(16)}: the stub's MD5 ${digest} does not match the data`);
  return data;
}

// `debug` (the page's ?debug) logs esptool-js's own steps, every byte of the
// connect and the small reads, and each operation's outcome and time.
export async function openX3(port: SerialPort, profile: TargetProfile, debug = false): Promise<Device> {
  const transport = new X3Transport(port, debug);
  // USB-Serial/JTAG ignores the baud rate. One rate means esptool-js never
  // reopens the port, which would reset the X3 again.
  const loader = new ESPLoader({ transport, baudrate: 115200, romBaudrate: 115200, debugLogging: debug });
  const reset = () => loader.after('custom_reset', undefined, HARD_RESET);
  // Byte traces of big reads or writes would fill the log (and memory).
  const step = async <T>(name: string, bytes: number, run: () => Promise<T>): Promise<T> => {
    if (!debug) return run();
    transport.tracing = bytes <= 0x4000;
    const started = performance.now();
    try {
      const result = await run();
      console.log(`newt: ${name} ok in ${Math.round(performance.now() - started)} ms`);
      return result;
    } catch (error) {
      console.log(`newt: ${name} FAILED after ${Math.round(performance.now() - started)} ms: ${String(error)}`);
      throw error;
    }
  };
  try {
    // main() also reads the flash ID. Keep chip identification independent
    // so a failed flash probe cannot hide a chip we already identified.
    await loader.detectChip('default_reset');
    const chip = loader.chip.CHIP_NAME;
    let flashSize: string | undefined;
    // Only the page's own chip gets the stub: any other stops here, and the
    // survey names it as the wrong device.
    if (chip === romChip(profile) && !loader.secureDownloadMode) {
      await loader.runStub();
      flashSize = await step('detect flash size', 0, () => loader.detectFlashSize()).catch(() => undefined);
    }
    return {
      chip,
      flashBytes: (flashSize && SIZES[flashSize]) || 0,
      read: (offset, length) => step(`read 0x${offset.toString(16)}+0x${length.toString(16)}`, length, () => readFlash(loader, offset, length)),
      write: (offset, data, progress) =>
        step(`write 0x${offset.toString(16)}+0x${data.length.toString(16)}`, data.length, () =>
          loader.writeFlash({
            fileArray: [{ data, address: offset }],
            // Never patch image headers or erase anything beyond the written sectors.
            flashMode: 'keep',
            flashFreq: 'keep',
            flashSize: 'keep',
            eraseAll: false,
            compress: true,
            reportProgress: (_file, written, total) => progress(total ? written / total : 1),
          }),
        ),
      md5: (offset, length) => step(`md5 0x${offset.toString(16)}+0x${length.toString(16)}`, 0, async () => (await loader.flashMd5sum(offset, length)).toLowerCase()),
      reset: () => step('reset', 0, reset),
      close: () => step('close', 0, () => transport.disconnect()),
    };
  } catch (error) {
    if (debug) console.log(`newt: connect FAILED: ${String(error)}`);
    // The connect may have stopped with the X3 in download mode: restart it.
    await reset().catch(() => {});
    await transport.disconnect().catch(() => {});
    throw error;
  }
}
