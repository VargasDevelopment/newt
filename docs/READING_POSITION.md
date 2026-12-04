# Reading position contract

This contract says what a saved reading position means, so that firmware
versions, layouts, fonts and future hardware ports read it the same way.
"MUST" and "MUST NOT" are normative. A rule marked **Not pinned** describes
current behaviour that no test fixes yet; a port should not rely on it.

## 1. Terms

- **Reading position**: a chapter index and a position in that chapter.
  Newt returns the reader to it after leaving or sleeping.
- **Chapter index**: see section 2.
- **Counted stream**: the sequence of units that a chapter contributes,
  built by the rules in section 3.
- **Position**: a 0-based offset into a chapter's counted stream.
- **Chapter length**: the number of units in the chapter's counted stream.
- **Counting model**: a numbered version of the rules in section 3 and
  Appendix A. Model numbers only increase.

A reading position is valid when its chapter has at least one unit and the
position is less than the chapter length. An empty chapter has no valid
position.

## 2. Chapter index

The chapter index is the 0-based index of an `itemref` among the `itemref`
elements of the package's `spine` whose `idref` matches a manifest `item`
(one with both `id` and `href`), in document order. `linear="no"` does not
change the index. When multiple manifest items share an `id`, the first in
document order wins. An `itemref` without an `idref`, or whose `idref`
matches no manifest `item`, is omitted from the chapter table and does not
advance the index of later chapters.

The unindexed package parser (`rust/core/src/package_parsers.rs`) matches
`idref` to manifest `id` by exact bytes. The indexed path
(`rust/core/src/book_index_build.rs`) joins on the 64-bit `name_hash` of
the ID rather than storing raw ID bytes; both paths resolve 32-bit
`hash_path` collisions distinctly.

**Migration note (32-bit ID hash collisions on the unindexed path):**
Earlier releases resolved `package_parsers.rs` references by 32-bit
`hash_path` alone. On the unindexed path, a book whose manifest contained
two distinct IDs with the same 32-bit hash bound the second ID's `itemref`
to the first manifest item, and an unresolved `itemref` whose 32-bit hash
matched a manifest item produced an extra chapter entry. Exact-ID matching
fixes those broken bindings and counts, so a saved reading position from an
earlier release on such an unindexed book may point at the corrected
chapter or an out-of-range chapter index; an out-of-range index falls back
safely to the opening chapter with the normal unfindable-place notice.

## 3. The counted stream (model 2)

### 3.1 Input

- The chapter is XHTML, read as XML after the entity rules in Appendix A.
- Only content inside `body` counts. Elements are matched by local name:
  the part after the last `:`, in any namespace.
- `head`, `style`, `script` and `title` and everything inside them never
  count. This includes an SVG `title`. (`style.rs` `suppressed`.)
- Attribute values never count. Attributes are matched by local name, so
  `xlink:href` is `href`.
- Comments and processing instructions never count.

- CDATA delivers text and follows the same whitespace and visibility rules.

### 3.2 Units

- Each Unicode scalar value in the counted stream is one unit.
  (`text.rs` `count`: one per UTF-8 lead byte.)
- There is no Unicode normalization. `é` as U+00E9 is one unit; `e`
  followed by U+0301 is two.
- Characters that layout may treat specially still count one each: soft
  hyphen U+00AD (shown or not), no-break space U+00A0, U+FFFD, zero-width
  joiners, and every other character that is not whitespace (3.3).
- Hyphenation, letter case styling, text shaping, font, size, spacing,
  margins and orientation never change the counted stream.

**Not pinned:** chapter text that is not valid UTF-8.

### 3.3 Whitespace and blocks

Whitespace is exactly U+0020, U+0009, U+000D and U+000A. Every other space
character (U+00A0, U+2003 and so on) is text. A numeric reference to
whitespace, such as `&#10;`, is whitespace.

Counting keeps two flags, both false at the start of `body`:

- `started`: a unit was added since the last boundary;
- `pending`: a space is waiting.

Events, in document order:

| Event | Effect |
|---|---|
| visible whitespace | if `started`, set `pending` |
| visible text character | if `pending`, add U+0020 and clear `pending`; add the character; set `started` |
| `br`, visible or hidden | add U+000A; set `started`; `pending` is unchanged |
| boundary | clear `started` and `pending` |
| hidden text or whitespace | nothing |
| inline element start or end | nothing |

A **boundary** is: the start or end of `p`, `h1`–`h6`, `blockquote`, `li`,
`div`, `section`, `article`, `figure`, `aside`, `figcaption`, `ul`, `ol`,
`table`, `tr`, `td`, `th`, `dt`, `dd`; an `hr`; the end of `body`; and a
placed picture (3.5). Block elements and `hr` are boundaries even inside
hidden content. (`engine.rs` `start_tag`, `end`, `text`, 423–608.)

So a space before a `br` is added after the U+000A if text follows in the
same block, and whitespace after a `br` is kept.

### 3.4 Hidden content

- An element whose own `style` attribute sets `display: none` is hidden,
  and so is everything inside it. Hidden text, whitespace and pictures add
  no units. A `br` still adds its unit (3.3).
- `display: none` in the `style` attribute of `body` itself is ignored.
- `display: none` from a style sheet (the book's style sheets or a `style`
  element) is ignored: that content counts.
  (`styles.rs:343`; `css.rs` `apply_over`; `engine.rs` 436–460.)
- Deep nesting has a compatibility edge: see E2 in section 6.

### 3.5 Pictures

A **placed picture** is an `img` or `image` element inside `body`, outside
the elements of section 3.1, not hidden, with a `src` attribute, or with no
`src` and an `href` attribute. An empty value still places it.

- A placed picture is a boundary (3.3), then adds one unit, unless it is
  decorative. After it, `started` is still false.
- An `img` is decorative when it has an `alt` attribute that is empty or
  only whitespace. `alt` on `image` is ignored, so an `image` is never
  decorative.
- A picture counts whether or not it can be drawn.
- `alt` text and any text Newt draws for a picture (such as a note when a
  picture can't be drawn) never count.
- An `img` or `image` with neither `src` nor `href` is not placed: it adds
  nothing and is not a boundary.
  (`engine.rs` `start_tag`, 504–511; `take_picture_position`, 2157–2183;
  `types.rs` `PictureNote`.)

### 3.6 Nothing else counts

List markers, numbering, CSS generated content, link targets, `id`
anchors, footnote markers Newt does not draw, and page furniture (headers,
footers, page numbers) add no units.

## 4. Pages and saved positions

- Layout chooses where pages break. Page breaks are not part of this
  contract.
- A page's start is the position of its first unit.
- Newt saves the start of the page the reader moved to.
- For an exact restore, firmware MUST show the page with the greatest
  start that is less than or equal to the saved position.
- The same reading position MUST restore to the page that holds the same
  unit in every layout of the same counting model.
- Position 0 is the start of its chapter in every counting model.

## 5. Counting models

| Model | Counts | Firmware |
|---|---|---|
| 1 | Pictures add nothing. Otherwise like model 2, with the differences below. | v0.1.0-alpha.22 to v0.6.0, and nightlies to v0.6.1-dev.2611262100 |
| 2 | Section 3 (#179 added picture units). | v0.6.1-dev.2611270209 and v0.7.0 onward |

- The public history starts at v0.1.0-alpha.22. This contract says nothing
  about earlier builds.
- Model 1 is historical. It is described here, not pinned by golden values,
  and firmware does not convert model 1 positions. Besides pictures, v0.6.0
  firmware differs from model 2 at the E2 edge: `body` never took a nesting
  entry for an inline text case. So a position can differ between the
  models even in a chapter with no pictures.
- A review of the public history found no other change to what a position
  counts. That was a review, not a test; the golden values (section 7) pin
  model 2 from now on.
- A saved position whose model is unknown MUST NOT be treated as exact
  unless every supported writer for its encoding gives the same unit
  there. Position 0 is such a case. Firmware may open near an unknown
  position when it can bound the error, with a notice that the open is
  approximate. It MUST keep the saved record until intentional navigation.
- A change to any rule in section 3 or Appendix A is a new model, with new
  golden values.

The SD progress record holds the model in the four bytes immediately after
the 52-byte NWTR payload. Those bytes are little-endian and share the record
CRC with the payload. Readers that predate the binding still read NWTR v1
and leave a zero tail when they write. The built-in sample's unbound NVS
record is reserved for models that give the sample the same counts as
model 2. A model that changes those counts MUST use a new sample encoding
that older firmware rejects.

An unbound SD place past position 0 can open near the saved place only
after verifying the EPUB digest and proving that every possible position
lies on the selected page. Newt checks the chapter's XML within a 32 KiB
compressed and uncompressed limit. It excludes the compatibility edges
below by requiring a single body under html, at most 14 levels within the
body, and at most 2,048 decoded text bytes and 24 element events between
common block flushes. It adds one possible unit per picture element in the
entire chapter to bound the position. This includes hidden, decorative and
unplaced pictures. The resulting range must fit strictly before the next
page start or chapter end.

When the range contains a single offset, Newt opens the exact place silently
and keeps the unbound record. When the proved range contains more than one offset,
an approximate open shows “Opened near your saved place.” The notice dismisses
after three seconds or when the reader presses a button on the page. Newt saves
the dismissal separately from progress, keyed to the EPUB digest and the exact
legacy progress payload. Later opens of that record stay silent. If the
dismissal cannot be saved, the notice can appear again.
When the check fails, or the model is unsupported, Newt opens at the start
of the chapter with a notice. If that chapter cannot display a page, the
usual chapter or book fallback applies. Opening a saved place leaves the
record in place until the reader makes a page turn that changes the page
or completes a Contents jump.

## 6. Compatibility behaviour

Newt's layout engine differs from section 3 in two edges. They come from
fixed buffer sizes, not from the text. They are part of model 2: an
implementation claiming model 2 MUST reproduce them, so the same position
names the same unit everywhere model 2 is claimed. An implementation that
doesn't reproduce them counts a different model. The golden values pin them
in a separate, labelled part. A later model should remove them.

- **E1.** A pending space before a `br` is dropped when the paragraph
  buffer is full (3,071 bytes). How full the buffer is also depends on
  earlier style-run flushes, so this edge is not a function of the text
  alone. (`engine.rs` `append`, 306–410.)
- **E2.** The hidden-content rule tracks a fixed number of open elements
  (16 stack entries today). An element opened when the stack is full takes
  the hidden state of the deepest element that fit, and its own `style` is
  ignored. `body` takes an entry only when the reader applies a style sheet
  or `body` sets a text case, so the depth at which this starts depends on
  those. (`engine.rs` `push`, 114–169.)

## 7. Conformance

- The golden values are normative for model 2. For each fixture they list
  every chapter's length and the position of marker elements (`id`
  anchors) placed on both sides of each boundary the fixture tests.
- Firmware and any port claiming model 2 MUST produce the conformance
  values, including the compatibility part (section 6).
- A test runs the real parser and engine in at least two layouts and
  expects the same values.
- If this text and a golden value disagree, the disagreement is a bug to
  report. Neither is changed alone.
- Fixtures are original or CC0 text. None holds a copyrighted book.

Fixtures: `tests/fixtures/the-small-lantern.epub`, the built-in sample, and
one synthetic CC0 EPUB with these cases: whitespace runs and leading,
trailing and inline-boundary whitespace; `br` alone, before and after
spaces, and inside hidden content; NBSP; soft hyphen; every entity in
Appendix A; an unknown entity; malformed and unterminated entities; numeric
references, including `&#10;` and characters above U+FFFF; CDATA; comments;
each element of section 3.1, including SVG `title`; inline `display: none`
on an inline element, on a block and on `body`; stylesheet
`display: none`; `img` with no `alt`, empty `alt`, blank `alt`, `alt` over
160 bytes and `alt` with an entity; `img` with an empty `src`; `img`
without `src` or `href`; a hidden `img`; SVG `image`; CJK, right-to-left
text, combining marks, a ZWJ emoji sequence; a paragraph over 3 KB; text
outside `body`; an empty chapter; `linear="no"`. Compatibility part: a
`br` after a space at a full paragraph buffer; inline `display: none` at
depths 14 to 17, with and without a book style sheet.

## Appendix A. Entities

Firmware expands named entities before XML parsing.
(`rust/core/src/xml_input.rs`.)

- `&amp;`, `&lt;`, `&gt;`, `&quot;`, `&apos;` and numeric references
  (`&#N;`, `&#xH;`) are left to the XML parser, which gives the usual XML
  meaning.
- These 47 names give one character each:

| Name | Char | Name | Char | Name | Char |
|---|---|---|---|---|---|
| `aelig` | æ | `ldquo` | “ | `prime` | ′ |
| `agrave` | à | `lsquo` | ‘ | `Prime` | ″ |
| `auml` | ä | `mdash` | — | `raquo` | » |
| `bull` | • | `middot` | · | `rdquo` | ” |
| `ccedil` | ç | `minus` | − | `reg` | ® |
| `cent` | ¢ | `nbsp` | U+00A0 | `rsquo` | ’ |
| `copy` | © | `ndash` | – | `sect` | § |
| `dagger` | † | `ntilde` | ñ | `shy` | U+00AD |
| `Dagger` | ‡ | `oelig` | œ | `sup2` | ² |
| `deg` | ° | `ouml` | ö | `sup3` | ³ |
| `divide` | ÷ | `para` | ¶ | `szlig` | ß |
| `eacute` | é | `permil` | ‰ | `times` | × |
| `egrave` | è | `plusmn` | ± | `trade` | ™ |
| `euro` | € | `pound` | £ | `uuml` | ü |
| `frac12` | ½ | `hellip` | … | `yen` | ¥ |
| `frac14` | ¼ | `laquo` | « | | |

- Names are case-sensitive.
- Any other well-formed name (letters, digits and `#`, at most 10, then
  `;`) gives U+FFFD.
- An `&` followed by any other character, or by more than 10 name
  characters, or not closed before the end of the file, is the literal
  text `&` followed by what came after it.

**Not pinned:** a numeric reference to a character XML forbids, such as
`&#0;`, or above U+10FFFF.
