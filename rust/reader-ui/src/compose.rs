use crate::*;
use newt_core::{progress::Progress, zip_container::Status, zip_window::source::BookSource};
use newt_phased_reader::{ChapterMenuView, PageInfo, PhasedReader};
use newt_reader_navigation::Section;
/// External SampleReader paintWithChapterMenu preparation. Construct/drop the
/// actual OperationReader for EACH call, before borrowing any paint frame.
/// First: prepare(selected), paint. Retry: prepare(selected); paint only on
/// success. A null frame must skip this entire sequence at the call site.
#[allow(clippy::too_many_arguments)]
pub fn prepare_reader_ui_paint<
    B: newt_core::xml_session::ParserBackend + ?Sized,
    S: BookSource + ?Sized,
>(
    op: newt_phased_reader::OperationReader<'_, '_, '_, '_, '_, '_, B>,
    source: &mut S,
    owner: &mut ReaderOwnerState,
    ui: &mut ReaderUiState,
    pass: ReaderPaintPass,
    directory: &mut [u8; 512],
    mapping: &mut [u32],
) -> PreparedReaderPaint {
    prepare_reader_ui_paint_with(&mut crate::lifecycle::LegacyMenu {
        op, source, directory, mapping,
    }, owner, ui, pass)
}
pub(crate) fn prepare_reader_ui_paint_with(
    op: &mut impl crate::lifecycle::MenuOperation,
    owner: &mut ReaderOwnerState, ui: &mut ReaderUiState, pass: ReaderPaintPass,
) -> PreparedReaderPaint {
    let retry = matches!(pass, ReaderPaintPass::RetryAfterReadyPage(_));
    let chapters = ui.panel == ReaderPanel::Chapters;
    let menu = chapters.then(|| {
        crate::lifecycle::prepare_menu(op, owner, ui.selected)
    });
    if menu.is_some_and(|result| result.valid) {
        ui.selected = op.menu().info().focus;
    }
    let paint = !retry || menu.is_some_and(|result| result.valid);
    PreparedReaderPaint {
        menu,
        paint,
        retry_if_missing: chapters && !retry,
    }
}
/// Retry is requested only by RetryChapterMenu after the first paint succeeded.
#[derive(Debug, Eq, PartialEq)]
pub enum ReaderPaintPass {
    First,
    RetryAfterReadyPage(ReaderPaintRetry),
}
/// Consumed once within the same paint transaction; only successful first paint
/// can issue this continuation. It retains no source, parser or frame loan.
#[derive(Debug, Eq, PartialEq)]
pub struct ReaderPaintRetry(());
#[must_use]
pub struct PreparedReaderPaint {
    pub menu: Option<MenuPreparation>,
    pub(crate) paint: bool,
    retry_if_missing: bool,
}
#[must_use]
#[derive(Debug, Eq, PartialEq)]
pub enum ReaderPaintWork {
    Complete {
        ready: bool,
    },
    RetryChapterMenu(ReaderPaintRetry),
    /// The real revision Session repaint/show fallback needs its own operation.
    /// Keep this work pending; do not compose or publish a successful page.
    OwnerPaint {
        status: Status,
        completion: ReaderPaintCompletion,
    },
}
/// One outstanding fallback after an actual retained repaint attempt.
#[must_use]
#[derive(Debug, Eq, PartialEq)]
pub struct ReaderPaintCompletion {
    retry_if_missing: bool,
}
/// Retained-plan path only. Requires completed preparation and teardown above.
/// Unsupported is explicit owner work, not a latched parser failure: the real
/// Session may need its resource-backed show fallback before status is final.
#[allow(clippy::too_many_arguments)]
pub fn repaint_reader_ui<S: BookSource + ?Sized>(
    reader: &mut PhasedReader<'_, '_>,
    source: &mut S,
    owner: &mut ReaderOwnerState,
    prepared: PreparedReaderPaint,
    frame: &mut Frame,
    tracker: &mut newt_core::tracker::ReadingTracker,
    now: u32,
) -> ReaderPaintWork {
    repaint_reader_ui_with(reader, owner, prepared, tracker, now,
        |reader| reader.repaint(source, frame))
}
pub(crate) fn repaint_reader_ui_with(
    reader: &mut PhasedReader<'_, '_>, owner: &mut ReaderOwnerState,
    prepared: PreparedReaderPaint, tracker: &mut newt_core::tracker::ReadingTracker,
    now: u32, repaint: impl FnOnce(&mut PhasedReader<'_, '_>) -> Status,
) -> ReaderPaintWork {
    // Retain first-paint readiness when retry preparation fails, even on a
    // fatal result. The owner latch still blocks routing and tracker resume.
    if !prepared.paint {
        if !owner.opened() {
            tracker.pause(now);
        }
        return ReaderPaintWork::Complete { ready: true };
    }
    if !owner.opened() {
        tracker.pause(now);
        return ReaderPaintWork::Complete { ready: false };
    }
    let status = repaint(reader);
    if status == Status::Unsupported {
        return ReaderPaintWork::OwnerPaint {
            status,
            completion: ReaderPaintCompletion {
                retry_if_missing: prepared.retry_if_missing,
            },
        };
    }
    finish_paint(
        reader,
        owner,
        status,
        prepared.retry_if_missing,
        tracker,
        now,
    )
}
/// Consumes the pending fallback after the actual Session paint has finished
/// and all Session/Action/resource loans have ended.
pub fn finish_reader_ui_paint(
    reader: &PhasedReader<'_, '_>,
    owner: &mut ReaderOwnerState,
    completion: ReaderPaintCompletion,
    status: Status,
    tracker: &mut newt_core::tracker::ReadingTracker,
    now: u32,
) -> ReaderPaintWork {
    finish_paint(
        reader,
        owner,
        status,
        completion.retry_if_missing,
        tracker,
        now,
    )
}
fn finish_paint(
    reader: &PhasedReader<'_, '_>,
    owner: &mut ReaderOwnerState,
    status: Status,
    retry_if_missing: bool,
    tracker: &mut newt_core::tracker::ReadingTracker,
    now: u32,
) -> ReaderPaintWork {
    owner.note_failure(status);
    if !owner.opened() {
        tracker.pause(now);
    }
    if owner.opened() && retry_if_missing && !reader.chapter_menu().info().valid {
        ReaderPaintWork::RetryChapterMenu(ReaderPaintRetry(()))
    } else {
        ReaderPaintWork::Complete {
            ready: owner.opened(),
        }
    }
}
/// Compose only after Complete, using its actual paint readiness. A fatal retry
/// can retain first-paint pixels/readiness while `owner.status()` is failed;
/// this never permits navigation or tracker resume.
/// Does not publish frames, read storage, acknowledge choices or mutate progress.
#[allow(clippy::too_many_arguments)]
pub fn compose_reader_ui(
    reader: &PhasedReader<'_, '_>,
    owner: &ReaderOwnerState,
    ui: &ReaderUiState,
    settings: ViewSettings,
    info: &DeviceInfo<'_>,
    progress: &Progress,
    ready: bool,
    frame: &mut Frame,
    failure: Option<&ReaderChapterFailure>,
    last_failure: Option<&ReaderChapterFailure>,
    book: Option<&BookStatsView>,
) {
    compose_reader_ui_with(
        Some(ReaderPaintProjection {
            page: owner.position(reader).page,
            section: owner.opened().then(|| reader.current_section()),
            title: reader.selection().title(),
            menu: reader.chapter_menu(),
        }), ReaderPaintContext { ui, settings, info, progress, ready }, frame,
        failure, last_failure, book,
    );
}
/// The bounded sample lends its actual projections to the same renderer. The
/// owner supplies the package's spine count; the reader retains no metadata.
pub struct SamplePaintSource<'a> {
    pub reader: &'a newt_phased_reader::bounded::Reader,
    pub title: &'a [u8],
    pub spines: u32,
    pub owner: &'a ReaderOwnerState,
}
pub fn compose_sample_reader_ui(source: SamplePaintSource<'_>,
    context: ReaderPaintContext<'_, '_>, frame: &mut Frame, book: Option<&BookStatsView>,
) {
    let SamplePaintSource { reader, title, spines, owner } = source;
    compose_reader_ui_with(
        Some(ReaderPaintProjection {
            page: owner.position_info(reader.info(), spines).page,
            section: owner.opened().then(|| reader.current_section()),
            title,
            menu: reader.chapter_menu(),
        }), context, frame,
        None, None, book,
    );
}
/// The same composition when reader storage is unavailable. Menu and Settings
/// remain usable without inventing a book, page or chapter menu.
pub fn compose_unavailable_reader_ui(
    ui: &ReaderUiState,
    settings: ViewSettings,
    info: &DeviceInfo<'_>,
    progress: &Progress,
    frame: &mut Frame,
    failure: Option<&ReaderChapterFailure>,
) {
    compose_reader_ui_with(
        None, ReaderPaintContext { ui, settings, info, progress, ready: false },
        frame, failure, None, None,
    );
}
pub struct ReaderPaintContext<'a, 'info> {
    pub ui: &'a ReaderUiState,
    pub settings: ViewSettings,
    pub info: &'a DeviceInfo<'info>,
    pub progress: &'a Progress,
    pub ready: bool,
}
struct ReaderPaintProjection<'a> {
    page: PageInfo,
    section: Option<Section<'a>>,
    title: &'a [u8],
    menu: ChapterMenuView<'a>,
}
fn compose_reader_ui_with(
    reader: Option<ReaderPaintProjection<'_>>,
    context: ReaderPaintContext<'_, '_>,
    frame: &mut Frame,
    failure: Option<&ReaderChapterFailure>,
    last_failure: Option<&ReaderChapterFailure>,
    book: Option<&BookStatsView>,
) {
    let ReaderPaintContext { ui, settings, info, progress, ready } = context;
    let page = reader.as_ref().map_or_else(PageInfo::default, |reader| reader.page);
    let section = reader.as_ref().and_then(|reader| reader.section);
    let title = reader.as_ref().map(|reader| reader.title);
    let menu = reader.map(|reader| reader.menu);
    let retained = contents_retained(ui, menu.as_ref());
    let label = if ui.notice == ReaderUiNotice::BookChanged && !ready {
        Some(b"Book changed. Reopen required.".as_slice())
    } else {
        Some(section.map_or(b"".as_slice(), |section| section.label))
    };
    let footer = ReaderFooter {
        spine: section.map_or(0, |section| section.spine),
        page: page.page,
        pages: page.page_count,
        overall_known: page.overall_known,
        overall_percent: page.overall_percent,
        section_label: label,
    };
    render_reader_chrome(&footer, info, settings, ready && retained, Some(frame));
    crate::notice::render_page_notice(ui, settings, ready, frame);
    if !(ready && retained) {
        if let Some(failure) = failure {
            render_chapter_failure(failure, info, settings, Some(frame));
        }
    }
    if painted_with(ui.panel, ready, retained) {
        let generic = ReaderChapterFailure {
            spine: 0,
            status: Status::Ok,
            invalid_text: false,
        };
        let line = (ui.notice == ReaderUiNotice::ChapterJumpFailed)
            .then(|| chapter_failure_message(last_failure.unwrap_or(&generic)));
        render_reader_overlay(
            ui,
            settings,
            title,
            progress,
            ready,
            Some(frame),
            menu,
            #[cfg(feature = "hub-demo")]
            &page,
            line,
            if ui.panel == ReaderPanel::Statistics && ready {
                book
            } else {
                None
            },
        );
    }
}
/// Whether the overlay card covers the page, as `compose_reader_ui` paints it.
pub(crate) fn overlay_painted(ui: &ReaderUiState, ready: bool, menu: Option<&ChapterMenuView<'_>>) -> bool {
    painted_with(ui.panel, ready, contents_retained(ui, menu))
}
/// False only when a failed chapter jump left Chapters without a valid contents list.
fn contents_retained(ui: &ReaderUiState, menu: Option<&ChapterMenuView<'_>>) -> bool {
    let failed_jump = matches!(
        ui.notice,
        ReaderUiNotice::ChapterLocationUnresolved | ReaderUiNotice::ChapterJumpFailed
    );
    ui.panel != ReaderPanel::Chapters || !failed_jump || menu.is_some_and(|menu| menu.info().valid)
}
/// Without a ready book or a retained contents list, only Menu and Settings
/// still paint their card.
fn painted_with(panel: ReaderPanel, ready: bool, retained: bool) -> bool {
    panel != ReaderPanel::Page
        && ((ready && retained) || matches!(panel, ReaderPanel::Menu | ReaderPanel::Settings))
}
/// Pure resolution failure must not call discard_chapter_publication: it did
/// not switch selection or consume the previous capture. Repaint failures do.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ChapterJumpOutcome {
    Moved,
    Unresolved,
    Failed,
}
pub fn settle_chapter_jump(ui: &mut ReaderUiState, outcome: ChapterJumpOutcome) -> ReaderUiIntent {
    match outcome {
        ChapterJumpOutcome::Moved => {
            ui.selected = 0;
            ui.notice = ReaderUiNotice::None;
        }
        ChapterJumpOutcome::Unresolved => {
            ui.panel = ReaderPanel::Chapters;
            ui.notice = ReaderUiNotice::ChapterLocationUnresolved;
        }
        ChapterJumpOutcome::Failed => {
            ui.panel = ReaderPanel::Chapters;
            ui.notice = ReaderUiNotice::ChapterJumpFailed;
        }
    }
    ReaderUiIntent::Repaint
}

/// Only the actual paint sequence constructs this proof. Consumed once by final
/// logical composition + inversion; never used as an arbitrary success flag.
#[must_use]
pub struct PhysicalPaint {
    pub(crate) ready: bool,
}
impl PhysicalPaint {
    /// Read readiness without consuming the proof needed by final composition.
    pub fn ready(&self) -> bool {
        self.ready
    }
}
