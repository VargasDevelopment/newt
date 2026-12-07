// The running firmware's USB link, separate from the ROM flasher.
import { sent, type Sent, type SetupEnd, type SetupEvent, type SetupLink, type SetupMessage, type SetupProgress } from './setup.ts';

// The firmware starts its two-minute consent timer on receipt. Allow time
// for USB delivery and paint, then bound silence between save replies.
const CONSENT_REPLY_MS = 125_000;
const FIRST_REPLY_MS = 3_000;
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
    case 'asking':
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

async function writeRequest(
  stream: WritableStream<Uint8Array>,
  request: Uint8Array,
  signal?: AbortSignal,
): Promise<'ok' | 'lost' | 'cancelled'> {
  if (signal?.aborted) return 'cancelled';
  const writer = stream.getWriter();
  let timer: ReturnType<typeof setTimeout> | undefined;
  let onAbort: (() => void) | undefined;
  const stopped = new Promise<'lost' | 'cancelled'>((resolve) => {
    let aborting = false;
    const stop = (reason: 'lost' | 'cancelled') => {
      if (aborting) return;
      aborting = true;
      clearTimeout(timer);
      resolve(reason);
      void writer.abort().catch(() => {});
    };
    timer = setTimeout(() => stop('lost'), WRITE_MS);
    if (signal) {
      onAbort = () => stop('cancelled');
      signal.addEventListener('abort', onAbort, { once: true });
    }
  });
  const written = writer.write(request).then(() => 'ok' as const, () => 'lost' as const);
  try {
    const outcome = await Promise.race([written, stopped]);
    return signal?.aborted ? 'cancelled' : outcome;
  } finally {
    clearTimeout(timer);
    if (signal && onAbort) signal.removeEventListener('abort', onAbort);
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

async function sendSetup(
  port: SetupPort,
  message: SetupMessage,
  on: (event: SetupProgress) => void,
  signal?: AbortSignal,
): Promise<SetupEnd> {
  if (signal?.aborted) return { kind: 'cancelled' };
  const request = new TextEncoder().encode(JSON.stringify(message) + '\n');
  if (request.length > REQUEST_BYTES + 1 || !port.writable || !port.readable) return { kind: 'lost' };
  const wrote = await writeRequest(port.writable, request, signal);
  if (wrote !== 'ok') return { kind: wrote };
  if (signal?.aborted) return { kind: 'cancelled' };

  const reader = port.readable.getReader();
  const pending = new Map<string, Sent>(sent(message.choices).map((id) => [id, id]));
  let saving = false;
  let expired = false;
  let cancelled = false;
  let cancelDone: Promise<void> | undefined;
  const cancelRead = () => {
    cancelDone ??= reader.cancel().catch(() => {});
  };
  const expire = () => {
    expired = true;
    cancelRead();
  };
  // Closing the port stops the browser read; HWCDC cannot detect port close,
  // so the UI also tells the reader to choose Not now on any prompt on the X3.
  const onAbort = () => {
    if (saving) return;
    cancelled = true;
    clearTimeout(firstReply);
    clearTimeout(timer);
    cancelRead();
  };
  let timer = setTimeout(expire, CONSENT_REPLY_MS);
  const firstReply = setTimeout(() => on({ kind: 'silent' }), FIRST_REPLY_MS);
  signal?.addEventListener('abort', onAbort, { once: true });
  try {
    for await (const line of rows(reader)) {
      if (expired || cancelled) break;
      const event = reply(line, pending);
      if (!event) continue;
      clearTimeout(firstReply);
      if (event.kind === 'done' || event.kind === 'not-now') return event;
      if (event.kind === 'asking') {
        if (!saving) on(event);
        continue;
      }
      // A result proves the request was allowed even if that row dropped.
      if (!saving) {
        saving = true;
        signal?.removeEventListener('abort', onAbort);
      }
      clearTimeout(timer);
      timer = setTimeout(expire, SAVE_REPLY_MS);
      if (event.kind === 'result') pending.delete(event.setting);
      on(event);
    }
    if (cancelled && !saving) return { kind: 'cancelled' };
    return { kind: expired && !saving ? 'no-answer' : 'lost' };
  } catch (error) {
    if (cancelled && !saving) return { kind: 'cancelled' };
    throw error;
  } finally {
    clearTimeout(firstReply);
    clearTimeout(timer);
    signal?.removeEventListener('abort', onAbort);
    try {
      if (cancelDone) await cancelDone;
    } finally {
      reader.releaseLock();
    }
  }
}

// Reopen only the port selected for this install, after the flasher releases it.
export async function usbLink(port: SetupPort): Promise<SetupLink> {
  await port.open({ baudRate: 115200 });
  return {
    send: (message, on, signal) => sendSetup(port, message, on, signal),
    close: () => port.close(),
  };
}
