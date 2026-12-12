import { ESPLoader } from 'esptool-js';
import { ESP32C3ROM } from 'esptool-js/lib/targets/esp32c3.js';
import { describe, expect, it, vi } from 'vitest';
import { A4, X3 } from '../src/devices.ts';
import { fromHex, md5Hex } from '../src/digest.ts';
import { type FlashReader, openX3, readFlash, X3Transport } from '../src/esp.ts';
import { PortNotOpened } from '../src/session.ts';

// The flasher stub's READ_FLASH (esptool-legacy-flasher-stub handle_flash_read)
// behind macOS's tty input queue as Chrome configures it: 1024 bytes, each
// 0xFF stored twice (PARMRK), and whatever does not fit in one burst lost.
// The host drains the queue before it acks, so each burst starts empty.
const QUEUE = 1024;

function cost(payload: Uint8Array): number {
  return payload.reduce((sum, byte) => sum + (byte === 0xff || byte === 0xc0 || byte === 0xdb ? 2 : 1), 2);
}

class StubBehindMacTty implements FlashReader {
  readonly ESP_READ_FLASH = 0xd2;
  readonly #delivered: Uint8Array[] = [];
  #job = { offset: 0, length: 0, block: 0, inFlight: 0, sent: 0 };

  constructor(readonly flash: Uint8Array) {}

  async checkCommand(_what?: string, _op?: number | null, data = new Uint8Array(0)): Promise<number> {
    const view = new DataView(data.buffer, data.byteOffset);
    const [offset, length, block, inFlight] = [0, 1, 2, 3].map((i) => view.getUint32(4 * i, true)) as [number, number, number, number];
    this.#job = { offset, length, block, inFlight, sent: 0 };
    this.#burst(0);
    return 0;
  }

  readonly transport = {
    read: async (_timeout: number): Promise<Uint8Array> => {
      const frame = this.#delivered.shift();
      if (!frame) throw new Error('No serial data received.');
      return frame;
    },
    write: async (ack: Uint8Array): Promise<void> => this.#burst(new DataView(ack.buffer).getUint32(0, true)),
  };

  // Everything the stub sends before it waits for the next ack.
  #burst(acked: number): void {
    const job = this.#job;
    const frames: Uint8Array[] = [];
    while (job.sent < job.length && job.sent - acked < job.inFlight) {
      const n = Math.min(job.block, job.length - job.sent);
      frames.push(this.flash.slice(job.offset + job.sent, job.offset + job.sent + n));
      job.sent += n;
    }
    if (acked >= job.length) frames.push(fromHex(md5Hex(this.flash.slice(job.offset, job.offset + job.length))));
    let room = QUEUE;
    for (const frame of frames) {
      if (cost(frame) > room) return; // a frame without its end never arrives
      room -= cost(frame);
      this.#delivered.push(frame);
    }
  }
}

describe('readFlash over macOS Chrome', () => {
  const flash = new Uint8Array(0x10000).fill(0xff); // erased, as most of a table or otadata is
  flash.set(Uint8Array.from({ length: 0x1000 }, (_, i) => (i * 7) & 0xff), 0x8000);

  it('reads erased and mixed flash whole', async () => {
    const stub = new StubBehindMacTty(flash);
    expect(await readFlash(stub, 0xe000, 0x2000)).toEqual(flash.slice(0xe000, 0x10000));
    expect(await readFlash(stub, 0x7f00, 0xc00)).toEqual(flash.slice(0x7f00, 0x8b00));
  });

  it('requests 384 bytes in flight and acknowledges complete and partial blocks', async () => {
    const stub = new StubBehindMacTty(flash);
    const command = vi.spyOn(stub, 'checkCommand');
    const acks: number[] = [];
    const send = stub.transport.write;
    vi.spyOn(stub.transport, 'write').mockImplementation((ack) => {
      acks.push(new DataView(ack.buffer).getUint32(0, true));
      return send(ack);
    });
    const length = 384 * 2 + 7;
    expect(await readFlash(stub, 0x8000, length)).toEqual(flash.slice(0x8000, 0x8000 + length));
    const words = new DataView(command.mock.calls[0]![2]!.buffer);
    expect([words.getUint32(8, true), words.getUint32(12, true)]).toEqual([384, 384]);
    expect(acks).toEqual([384, 768, length]);
  });

  it('rejects a short data packet before acknowledging it', async () => {
    const stub = new StubBehindMacTty(flash);
    vi.spyOn(stub.transport, 'read').mockResolvedValueOnce(new Uint8Array(383));
    const write = vi.spyOn(stub.transport, 'write');
    await expect(readFlash(stub, 0x8000, 384)).rejects.toThrow('got 383 bytes, expected 384');
    expect(write).not.toHaveBeenCalled();
  });

  it("loses esptool-js's 4 KiB packets of erased flash (the model's control)", async () => {
    const stub = new StubBehindMacTty(flash);
    const args = new DataView(new ArrayBuffer(16));
    [0xe000, 0x2000, 0x1000, 1024].forEach((word, i) => args.setUint32(4 * i, word, true));
    await stub.checkCommand('read flash', 0xd2, new Uint8Array(args.buffer));
    await expect(stub.transport.read(100_000)).rejects.toThrow('No serial data');
  });

  it('refuses data that does not match the stub digest', async () => {
    const stub = new StubBehindMacTty(flash);
    const read = stub.transport.read;
    let first = true;
    stub.transport.read = async (timeout) => {
      const frame = await read(timeout);
      if (first) frame.fill(0xaa, 0, 1); // flash holds 0x00 there
      first = false;
      return frame;
    };
    await expect(readFlash(stub, 0x8000, 0x100)).rejects.toThrow('MD5');
  });
});

describe('opening the port', () => {
  it('keeps the identified chip when the flash-size probe fails', async () => {
    class Port extends EventTarget {
      readonly readable = null;
      readonly writable = null;
      getInfo() { return {}; }
      async open() {}
      async close() {}
    }
    const chip = new ESP32C3ROM();
    const detect = vi.spyOn(ESPLoader.prototype, 'detectChip').mockImplementation(async function (this: ESPLoader) {
      this.chip = chip;
    });
    const stub = vi.spyOn(ESPLoader.prototype, 'runStub').mockResolvedValue(chip);
    const size = vi.spyOn(ESPLoader.prototype, 'detectFlashSize').mockRejectedValue(new Error('Flash ID read failed'));
    try {
      await expect(openX3(new Port(), X3)).resolves.toMatchObject({ chip: 'ESP32-C3', flashBytes: 0 });
      expect(size).toHaveBeenCalledOnce();
      // Another device's chip gets no flasher stub: the survey refuses it as it is.
      stub.mockClear();
      await expect(openX3(new Port(), A4)).resolves.toMatchObject({ chip: 'ESP32-C3', flashBytes: 0 });
      expect(stub).not.toHaveBeenCalled();
    } finally {
      size.mockRestore();
      stub.mockRestore();
      detect.mockRestore();
    }
  });

  it("marks a port that won't open apart from an X3 that doesn't answer", async () => {
    const failed = new DOMException("Failed to execute 'open' on 'SerialPort': Failed to open serial port.", 'NetworkError');
    class Port extends EventTarget {
      readonly readable = null;
      readonly writable = null;
      getInfo() { return {}; }
      async open() { throw failed; }
      async close() {}
    }
    const opening = new X3Transport(new Port()).connect(115200);
    await expect(opening).rejects.toBeInstanceOf(PortNotOpened);
    await expect(opening).rejects.toHaveProperty('cause', failed);
  });
});

describe('ROM serial writes', () => {
  it('releases the stream after a rejected write so the port can close and reopen', async () => {
    const failure = new DOMException('Serial write failed', 'NetworkError');
    const written: Uint8Array[] = [];
    class Port extends EventTarget {
      readonly readable = null;
      writable: WritableStream<Uint8Array> | null = null;
      getInfo() { return {}; }
      async open() {
        this.writable = new WritableStream<Uint8Array>({
          write(bytes) {
            written.push(bytes);
            if (written.length === 1) throw failure;
          },
        });
      }
      async close() {
        this.writable = null;
      }
    }
    const port = new Port();
    await port.open();
    const transport = new X3Transport(port);

    await expect(transport.write(new Uint8Array([1]))).rejects.toBe(failure);
    expect(port.writable?.locked).toBe(false);
    await transport.disconnect();
    expect(port.writable).toBeNull();

    await port.open();
    await transport.write(new Uint8Array([0xc0, 0xdb]));
    expect(written[1]).toEqual(new Uint8Array([0xc0, 0xdb, 0xdc, 0xdb, 0xdd, 0xc0]));
    await transport.disconnect();
  });
});
