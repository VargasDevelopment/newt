The Small Lantern is original synthetic reading material written for Newt's
bounded offline-reader proof. Its text and generated EPUB are dedicated to the
public domain under CC0 1.0. No user books, device files, fonts or images are
included.

`python3 tools/make-reader-fixture.py` generates the EPUB here and the same
bytes in `rust/firmware/sample.epub`. `--check` verifies reproducibility
without changing files. The archive has fixed dates and ordered ZIP_STORED
entries, with the uncompressed `mimetype` entry first and without extra fields.
It contains two chapters, metadata, EPUB 3 navigation and twelve short original
paragraphs. Stored entries deliberately avoid requiring a decompression window
in this first constrained memory experiment; general compressed EPUB support
must be measured separately.

`history/` holds the earlier Newt sources that compatibility, rollback and
negative-control tests compare against, copied from the named commits of the
private development history, which a fresh repository does not carry.
`history/manifest.tsv` maps each commit and path to `history/blobs/<sha256>`,
and `tests/history_fixtures.py` is the only reader. `history_fixtures_test.py`
checks the bytes and, where those commits exist, the history itself.

`apps/` holds original, invented card app definitions for the Apps offer
previews and tests: Quiet Hour uses every card action, and long-text fills
each text field to its limit. `tools/preview_driver.py --app-package` encodes
them with `tools/newt_package.py`; they are not shipped apps.

## Synthetic large-EPUB corpus (#61)

`tools/large_epub_corpus.py` generates deterministic, text-only CC0 EPUBs on
each side of Newt's current ZIP, 48 KiB bank, TOC, page-cache and file-size
limits (`#60`, `#61`). Large outputs are generated on demand into a scratch
folder (for example under `.build/`) and never committed.

```sh
python3 tools/large_epub_corpus.py --list
python3 tools/large_epub_corpus.py --out .build/corpus --subset fast
python3 tools/large_epub_corpus.py --out .build/corpus --subset full
```

Each case isolates one axis (`zip-entries`, `metadata-arena`, `central-dir`,
`member-size`, `expanded-total`, `file-size`, `zip64`, `name-length`,
`long-ids`, `toc-size`, `toc-depth`, `chapter-anchors`, `chapter-pages`, and
`long-web-novel`) and declares its expected `admission::admit` and
`PhasedReader::open_phased` statuses.

Host verification and timing measurements:

```sh
python3 tests/large_epub_corpus_test.py            # fast subset (gate default)
python3 tests/large_epub_corpus_test.py --negative-controls  # every negative control (the gate runs two halves)
python3 tests/large_epub_corpus_test.py --full --measure
python3 tests/large_epub_corpus_test.py --full --measure --sweep
```

To measure the same cases on a bench X3 under the device lease, generate the
wanted subset into a local folder with `--out`, copy the `.epub` files onto
the bench card's `Newt/Books` folder, and open them on the X3 while recording
serial telemetry. Host timings and 64-bit struct sizes do not establish X3
hardware behaviour.

## Community benchmark EPUB (#43)

Download the Compatible EPUB and, optionally, the Advanced EPUB from the
[Standard Ebooks edition page](https://standardebooks.org/ebooks/theodore-roosevelt/through-the-brazilian-wilderness).
Keep a verified copy outside Git. The large-EPUB suite already keeps its large
book bytes out of Git, and the ordinary gate needs no download. The benchmark
runner checks the complete archive hash before passing it to the reader.

| Edition | Bytes | SHA-256 |
| --- | ---: | --- |
| Compatible | 15,871,142 | `fc52a21e544df6d1db48544d4da204d691a256a8da297b893453cb26b9bc01be` |
| Advanced | 15,489,014 | `7a15a74d7079bcaee8139a3e9fe21b709b331e08af4dc057f02d334d83febc3e` |

Both hashes pin edition revision
[`edf3b3c4d1ddd1d19bcdcf2fa1793ceeea01ee77`](https://github.com/standardebooks/theodore-roosevelt_through-the-brazilian-wilderness/commit/edf3b3c4d1ddd1d19bcdcf2fa1793ceeea01ee77)
built with Standard Ebooks tooling 4.1.1. The download links serve the current
edition, so keep the verified files for later runs. To re-pin a newer upstream
revision, update this table and `BENCHMARK_EDITIONS` in
`tests/large_epub_corpus_test.py` together after re-checking the edition's
imprint and Uncopyright pages. See
[source provenance](../../docs/provenance.md#offline-reader-inputs).

```sh
python3 tests/large_epub_corpus_test.py --benchmark-epub /path/to/compatible.epub
# Check both editions in one run:
python3 tests/large_epub_corpus_test.py --benchmark-epub /path/to/compatible.epub --benchmark-epub /path/to/advanced.epub
```

The host runner checks admission, index readback against the package parser,
and pagination through the last page of every spine item in both orientations.
It uses the suite's existing scratch banks and timeout. Its timings are host
measurements.

## Home after upgrading from v0.14.1

`v0.14.1-home.zip` contains the selected book, reading position, resume and
Meta records written by the official X3 image (`2be2e865cf39`) on a fresh
Virtual X3. Skip Quick Start, open the CC0 fixture as `Test.epub`, turn
three pages and return to Home. The test supplies a synthetic cover and
compares both screens with a fresh card at the same page.

## Post-quantum cryptographic KAT fixtures (`pq/`)

`pq/` holds public-domain / standards-published test vectors for the private Hub
ML-KEM-768 and X-Wing (`0x647a`) board primitives (`tools/hub-pq-controls.py`):

- `pq/mlkem768-acvp-fips203.json`: 80 official NIST ACVP FIPS 203 ML-KEM-768
  test vectors (25 `keyGen`, 25 `encapsulation`, 5 valid + 5 corrupted-ciphertext
  `decapsulation`, 10 `encapsulationKeyCheck`, and 10 `decapsulationKeyCheck`),
  extracted verbatim from `usnistgov/ACVP-Server` `v1.1.0.38`
  (`ML-KEM-keyGen-FIPS203` and `ML-KEM-encapDecap-FIPS203`).
- `pq/xwing-0x647a.json`: all 3 official IETF `draft-connolly-cfrg-xwing-kem`
  (`0x647a`) test vectors (`test-vectors.json`).

See [source provenance](../../docs/provenance.md#post-quantum-ml-kem-768-and-fips-202-mlkem-native).
