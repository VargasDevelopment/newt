// Verified in-memory download offer for the SD card install path.
import type { Firmware } from './image.ts';

export type NewtOffer =
  | { readonly status: 'loading' }
  | {
      readonly status: 'ready';
      readonly name: string;
      readonly version: string;
      readonly size: number;
      readonly sha256: string;
      readonly downloadUrl: string;
    }
  | { readonly status: 'failed' };

export interface UrlRegistry {
  createObjectURL(blob: Blob): string;
  revokeObjectURL(url: string): void;
}

// Fail closed: unverified firmware or any Blob/URL failure yields 'failed'
// rather than leaving the page stuck on 'loading'.
export function createNewtOffer(firmware: Firmware | null, urls: UrlRegistry = URL): NewtOffer {
  if (!firmware || !firmware.version || !firmware.sha256) return { status: 'failed' };
  try {
    const bytes =
      firmware.image.buffer instanceof ArrayBuffer &&
      firmware.image.byteOffset === 0 &&
      firmware.image.byteLength === firmware.image.buffer.byteLength
        ? firmware.image.buffer
        : firmware.image.slice();
    const downloadUrl = urls.createObjectURL(new Blob([bytes], { type: 'application/octet-stream' }));
    return {
      status: 'ready',
      name: firmware.name,
      version: firmware.version,
      size: firmware.image.byteLength,
      sha256: firmware.sha256,
      downloadUrl,
    };
  } catch {
    return { status: 'failed' };
  }
}

// Keep the verified Blob URL valid across back/forward cache restores.
export function revokeNewtOfferOnPageHide(offer: NewtOffer, persisted: boolean, urls: UrlRegistry = URL): boolean {
  if (persisted || offer.status !== 'ready') return false;
  urls.revokeObjectURL(offer.downloadUrl);
  return true;
}
