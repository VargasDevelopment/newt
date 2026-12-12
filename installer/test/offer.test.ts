import { describe, expect, it, vi } from 'vitest';
import { sha256Hex } from '../src/digest.ts';
import { appImage, NEWT } from '../src/fixtures.ts';
import { checkNewt } from '../src/image.ts';
import { createNewtOffer, revokeNewtOfferOnPageHide } from '../src/offer.ts';
import { X3 } from '../src/devices.ts';

async function manifestFor(image: Uint8Array, version = '0.1.0-alpha.11', build = '0ee595fb7ae0'): Promise<string> {
  return `format=newt-update-1\nkind=newt\nversion=${version}\nbuild=${build}\nsize=${image.length}\nsha256=${await sha256Hex(image)}\n`;
}

describe('verified SD download offer', () => {
  it('wraps the exact checkNewt bytes in a Blob URL and keeps it alive on bfcache pagehide', async () => {
    const image = await appImage(NEWT);
    const verified = await checkNewt(await manifestFor(image), image, X3);
    expect(verified).not.toBeNull();

    let capturedBlob: Blob | undefined;
    const revokeObjectURL = vi.fn();
    const urls = {
      createObjectURL: vi.fn((blob: Blob) => {
        capturedBlob = blob;
        return 'blob:https://readnewt.com/verified-image';
      }),
      revokeObjectURL,
    };

    const offer = createNewtOffer(verified, urls);
    expect(offer).toEqual({
      status: 'ready',
      name: 'Newt 0.1.0-alpha.11',
      version: '0.1.0-alpha.11',
      size: image.byteLength,
      sha256: await sha256Hex(image),
      downloadUrl: 'blob:https://readnewt.com/verified-image',
    });
    expect(capturedBlob).toBeDefined();
    const savedBytes = new Uint8Array(await capturedBlob!.arrayBuffer());
    expect(savedBytes).toEqual(image);
    expect(await sha256Hex(savedBytes)).toBe(verified!.sha256);

    // Back/forward cache restore (`persisted: true`) must not revoke the URL.
    expect(revokeNewtOfferOnPageHide(offer, true, urls)).toBe(false);
    expect(revokeObjectURL).not.toHaveBeenCalled();

    // Unload (`persisted: false`) revokes the verified URL once.
    expect(revokeNewtOfferOnPageHide(offer, false, urls)).toBe(true);
    expect(revokeObjectURL).toHaveBeenCalledExactlyOnceWith('blob:https://readnewt.com/verified-image');
  });

  it('fails closed when verification fails or Blob URL creation throws', async () => {
    const image = await appImage(NEWT);
    const verified = await checkNewt(await manifestFor(image), image, X3);
    const throwingUrls = {
      createObjectURL: () => {
        throw new Error('URL.createObjectURL unavailable');
      },
      revokeObjectURL: vi.fn(),
    };

    expect(createNewtOffer(null, throwingUrls)).toEqual({ status: 'failed' });
    expect(createNewtOffer(verified, throwingUrls)).toEqual({ status: 'failed' });
    expect(revokeNewtOfferOnPageHide({ status: 'failed' }, false, throwingUrls)).toBe(false);
    expect(revokeNewtOfferOnPageHide({ status: 'loading' }, false, throwingUrls)).toBe(false);
  });
});
