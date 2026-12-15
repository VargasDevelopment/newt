import type { AppSpec } from '../src/fixtures.ts';

// The factory A4's firmware, as a retail unit's app descriptor reports it. Not
// in src/fixtures.ts: the public gallery bundles that file, and its source map
// would carry the unreleased A4's firmware.
export const EEGO_STOCK: AppSpec = { project: 'eegoread_firmware', version: 'V1.1.7' };
