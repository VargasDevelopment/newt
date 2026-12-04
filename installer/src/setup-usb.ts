// The running firmware's USB link, separate from the ROM flasher.
import { sent, type Sent, type SetupEnd, type SetupEvent, type SetupLink, type SetupMessage } from './setup.ts';

// The firmware starts its two-minute consent timer on receipt. Allow time
// for USB delivery and paint, then bound silence between save replies.
const CONSENT_REPLY_MS = 125_000;
const SAVE_REPLY_MS = 15_000;
const WRITE_MS = 5_000;
// Framing limits from computer_setup.rs and computer_setup/wire.rs.
const REQUEST_BYTES = 512;
const ROW_BYTES = 96;

type Reply = SetupEvent | Extract<SetupEnd, { kind: 'not-now' | 'done' }>;
type SetupPort = Pick<SerialPort, 'readable' | 'writable' | 'open' | 'close'>;

function reply(line: string, choices: ReadonlyMap<string, Sent>): Reply | undefined {
  if (!line.startsWith('{')) return;
  let value: unknown;
  try {
    value = JSON.parse(line);
  } catch {
    return;
  }
  if (typeof value !== 'object' || !value || !('kind' in value)) return;
  switch (value.kind) {
    case 'allowed':
    case 'not-now':
      return { kind: value.kind };
    case 'result':
      if (!('setting' in value) || typeof value.setting !== 'string' || !('result' in value)) return;
      const setting = choices.get(value.setting);
      if (!setting) return;
      if (value.result === 'saved' || value.result === 'not-saved' || value.result === 'not-confirmed')
        return { kind: value.kind, setting, result: value.result };
      return;
    case 'done':
      if ('books' in value && typeof value.books === 'boolean' && 'place' in value && typeof value.place === 'boolean')
        return { kind: value.kind, books: value.books, place: value.place };
  }
}

async function writeRequest(stream: WritableStream<Uint8Array>, request: Uint8Array): Promise<boolean> {
  const writer = stream.getWriter();
  let timer: ReturnType<typeof setTimeout> | undefined;
  const expired = new Promise<false>((resolve) => {
    timer = setTimeout(() => {
      resolve(false);
      void writer.abort().catch(() => {});
    }, WRITE_MS);
  });
  try {
    return await Promise.race([writer.write(request).then(() => true), expired]);
  } finally {
    clearTimeout(timer);
    writer.releaseLock();
  }
}

async function* rows(reader: ReadableStreamDefaultReader<Uint8Array>): AsyncGenerator<string> {
  const decoder = new TextDecoder();
  const row = new Uint8Array(ROW_BYTES);
  let length = 0;
  while (true) {
    const { done, value } = await reader.read();
    if (done) return;
    for (const byte of value) {
      if (byte === 10) {
        if (length < row.length) yield decoder.decode(row.subarray(0, length));
        length = 0;
      } else if (length < row.length) {
        row[length++] = byte;
      }
    }
  }
}

async function sendSetup(port: SetupPort, message: SetupMessage, on: (event: SetupEvent) => void): Promise<SetupEnd> {
  const request = new TextEncoder().encode(JSON.stringify(message) + '\n');
  if (request.length > REQUEST_BYTES + 1 || !port.writable || !port.readable) return { kind: 'lost' };
  if (!(await writeRequest(port.writable, request))) return { kind: 'lost' };

  const reader = port.readable.getReader();
  const pending = new Map<string, Sent>(sent(message.choices).map((id) => [id, id]));
  let saving = false;
  let expired = false;
  const expire = () => {
    expired = true;
    void reader.cancel().catch(() => {});
  };
  let timer = setTimeout(expire, CONSENT_REPLY_MS);
  try {
    for await (const line of rows(reader)) {
      if (expired) break;
      const event = reply(line, pending);
      if (!event) continue;
      if (event.kind === 'done' || event.kind === 'not-now') return event;
      // A result proves the request was allowed even if that row dropped.
      saving = true;
      clearTimeout(timer);
      timer = setTimeout(expire, SAVE_REPLY_MS);
      if (event.kind === 'result') pending.delete(event.setting);
      on(event);
    }
    return { kind: expired && !saving ? 'no-answer' : 'lost' };
  } finally {
    clearTimeout(timer);
    reader.releaseLock();
  }
}

// Reopen only the port selected for this install, after the flasher releases it.
export async function usbLink(port: SetupPort): Promise<SetupLink> {
  await port.open({ baudRate: 115200 });
  return {
    send: (message, on) => sendSetup(port, message, on),
    close: () => port.close(),
  };
}
