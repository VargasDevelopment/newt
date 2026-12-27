// SPDX-License-Identifier: MIT
//! Non-reader application dispatch tail.
//! Settings commits run first in the caller; Library selection and reader,
//! sleep and scan work return to their existing owners. No scene or storage
//! adapter is implemented here. All state and definition storage is borrowed.
#![forbid(unsafe_code)]
use newt_core::{
    app::{self, Action, AppState, Screen},
    durable::Backend,
    frame::{INPUT_CAPS, RuntimeModality},
    reading_history::{HistoryDispatch, HistoryVisit, system_history_days},
};
use newt_library_current_ui::{self as library, LibraryIntent, LibraryUiState};
use newt_tiny_app::{self as tiny, Definition, State, install::Choice, pause::PocketPause};
use crate::app_runtime::card_app::Prompt;
use crate::computer_setup::{Phase as SetupPhase, Setup};

/// Setup, history and Books never overlap. The metadata allocation lives
/// only from a successful hold until the reader leaves Book details.
pub enum VisitState {
    Setup(Setup),
    History(HistoryVisit),
    Shelf(u16),
    Details(newt_sdk_heap::Fixed<crate::reader_image::book_details::Book>),
}

// Host pointers can require extra alignment. Both device ABIs use 32 bits.
#[cfg(target_pointer_width = "32")]
const _: () = assert!(core::mem::size_of::<VisitState>() == core::mem::size_of::<Setup>());

impl Default for VisitState {
    fn default() -> Self { Self::Setup(Setup::default()) }
}

impl VisitState {
    pub fn in_details(&self) -> bool { matches!(self, Self::Details(_)) }

    pub fn setup_phase(&self) -> SetupPhase {
        match self {
            Self::Setup(setup) => setup.phase,
            _ => SetupPhase::Idle,
        }
    }

    pub fn setup_holds_usb(&self) -> bool {
        matches!(self, Self::Setup(setup) if setup.holds_usb())
    }

    pub fn setup_active(&self) -> Option<&Setup> {
        match self {
            Self::Setup(setup) if setup.phase != SetupPhase::Idle => Some(setup),
            _ => None,
        }
    }

    pub fn setup_active_mut(&mut self) -> Option<&mut Setup> {
        match self {
            Self::Setup(setup) if setup.phase != SetupPhase::Idle => Some(setup),
            _ => None,
        }
    }

    pub fn start_setup(&mut self, request: [u8; crate::computer_setup::SETTING_COUNT], now: u32) {
        let mut setup = Setup::default();
        setup.start(request, now);
        *self = Self::Setup(setup);
    }

    pub fn reset_setup(&mut self) { *self = Self::Setup(Setup::default()); }

    pub fn with_history<R>(&mut self, f: impl FnOnce(&mut HistoryVisit) -> R) -> R {
        let mut history = match self {
            Self::History(history) => *history,
            _ => HistoryVisit::default(),
        };
        let out = f(&mut history);
        *self = Self::History(history);
        out
    }

    pub fn reset_history(&mut self) { *self = Self::History(HistoryVisit::default()); }

    #[cfg(feature = "hub")]
    pub fn reading_all_time(&self) -> bool {
        matches!(self, Self::History(history)
            if history.view == newt_core::reading_history::HistoryView::AllTime && !history.counting())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Work {
    None,
    EnterLibrary,
    BookDetails,
    BookStats,
    DeleteBook,
    OpenSelection(usize),
    OpenSample,
    OpenReader,
    ReaderAction(Action),
    PrepareSleep,
    /// The app owner applies sealed leaveQuickStart's Home/closeDevice transition.
    QuickStartHome,
    /// The app owner selects the frozen SettingsRow::QuickStart.
    QuickStartSettings,
    /// The app owner distinguishes a missing mount from an unconfirmed save.
    QuickStartOpeningUnconfirmed,
    /// Apps opened: look once for an app file on the card.
    EnterApps,
    /// The reader chose Install on the card app offer.
    InstallApp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Dispatch {
    pub changed: bool,
    pub work: Work,
}

/// A short view of boot-owned component state; no new retained owner/buffer.
/// `definition == None` follows the existing unavailable-app route. A card
/// app page, while one is shown, takes Apps' presses before the app does.
pub struct RestApp<'a, 'message> {
    pub app: &'a mut AppState,
    pub library: &'a mut LibraryUiState<'message>,
    pub tiny: &'a mut State,
    pub pause: &'a mut PocketPause,
    pub visit: &'a mut VisitState,
    pub definition: Option<&'a Definition>,
    pub prompt: &'a mut Prompt,
}

impl RestApp<'_, '_> {
    /// Sealed quickStartPress. The application supplies whether its actual
    /// Settings selection is QuickStart; no alternate row table lives here.
    pub fn quick_start_press(&self, action: Action, settings_quick_start: bool) -> bool {
        if self.app.screen == Screen::QuickStart { return action != Action::Sleep; }
        settings_quick_start && action == Action::Activate
            && self.app.screen == Screen::Device
            && app::device_page(self.app) == app::DevicePage::Settings
    }

    /// Before the ordinary settings/non-reader tail (main.cpp:640). None
    /// means the existing dispatcher must handle this press, including Sleep.
    /// Typed exits let the application finish the frozen return route before
    /// the next paint, without holding Home's durable store loan.
    pub fn dispatch_quick_start(
        &mut self,
        shown: &mut newt_core::quick_start::State,
        facts: &newt_core::quick_start::Facts,
        action: Action,
        settings_quick_start: bool,
        ports: &mut dyn crate::quick_start_owner::Ports,
    ) -> Option<Dispatch> {
        use crate::quick_start_owner::{self, Route};
        if !self.quick_start_press(action, settings_quick_start) { return None; }
        let opening = self.app.screen != Screen::QuickStart;
        let route = quick_start_owner::press(shown, facts, action, opening, ports);
        let work = match route {
            Route::Enter => {
                self.app.screen = Screen::QuickStart;
                self.app.settings_notice = app::SettingsNotice::None;
                Work::None
            }
            Route::Home => Work::QuickStartHome,
            Route::Settings => Work::QuickStartSettings,
            Route::OpeningUnconfirmed => Work::QuickStartOpeningUnconfirmed,
            _ => Work::None,
        };
        Some(Dispatch { changed: route != Route::Unchanged, work })
    }

    /// #272 paintNonHomeScreen/paintQuickStart. One synchronous borrow of the
    /// existing frame and optional native scratch; refresh stays with Root.
    pub fn paint_quick_start(
        &self,
        shown: &newt_core::quick_start::State,
        facts: &newt_core::quick_start::Facts,
        bar: &newt_system_ui::SystemBar,
        frame: Option<&mut newt_ui_canvas::Frame>,
        scratch: Option<&mut newt_ui_canvas::Frame>,
    ) -> bool {
        if self.app.screen != Screen::QuickStart { return false; }
        let mut painted = *facts;
        painted.clock_set = bar.clock != *b"--:--\0";
        tiny::quick_start::render(shown, &painted, bar, frame, scratch);
        true
    }

    /// Library precedes Settings/storage dispatch in frozen main.cpp. Its
    /// selection is borrowed directly; no Home backend is opened for a press.
    /// `count` is the current catalog size, never a second catalog snapshot.
    pub fn dispatch_library(&mut self, action: Action, count: usize, modality: RuntimeModality) -> Dispatch {
            if let VisitState::Details(book) = self.visit {
                if let Some(stats) = &mut book.stats {
                    use crate::reader_image::book_details::BookStatsIntent;
                    match stats.dispatch(action) {
                        BookStatsIntent::Ignore => return Dispatch { changed: false, work: Work::None },
                        BookStatsIntent::Stay => return Dispatch { changed: true, work: Work::None },
                        BookStatsIntent::Leave => {
                            book.stats = None;
                            #[cfg(feature = "dev-usb")]
                            { book.stats_back_mark = true; }
                            return Dispatch { changed: true, work: Work::None };
                        }
                        BookStatsIntent::ExitToShelf => {
                            *self.visit = VisitState::Shelf(book.mount);
                        }
                    }
                } else {
                    use library::DetailIntent;
                    match book.page.dispatch(action) {
                        DetailIntent::Ignore => return Dispatch { changed: false, work: Work::None },
                        DetailIntent::Stay => return Dispatch { changed: true, work: Work::None },
                        DetailIntent::Stats => return Dispatch { changed: true, work: Work::BookStats },
                        DetailIntent::Remove => return Dispatch { changed: true, work: Work::DeleteBook },
                        DetailIntent::Leave | DetailIntent::Open => {
                            *self.visit = VisitState::Shelf(book.mount);
                            if action == Action::Back { return Dispatch { changed: true, work: Work::None }; }
                        }
                    }
                }
            }
            if action == Action::BookDetails && !self.library.add_books_focused && self.library.selected < count
                && self.library.add_books_page.is_none() {
                library::invalidate_frame(self.library);
                return Dispatch { changed: true, work: Work::BookDetails };
            }
            let intent = library::dispatch(self.library, count, action, modality);
            let work = match intent {
                LibraryIntent::Open => Work::OpenSelection(self.library.selected),
                LibraryIntent::OpenSample => Work::OpenSample,
                LibraryIntent::Home => {
                    app::dispatch(self.app, Action::Back);
                    Work::None
                }
                LibraryIntent::Sleep => {
                    app::dispatch(self.app, Action::Sleep);
                    Work::PrepareSleep
                }
                _ => Work::None,
            };
            Dispatch {
                changed: matches!(intent, LibraryIntent::Repaint | LibraryIntent::Home | LibraryIntent::Sleep),
                work,
            }
    }

    /// Boot only, before dispatch or restore of any retained Tiny App selection.
    /// Uses the existing durable owner; no RAM snapshot is persistence authority.
    pub fn start<B: Backend>(&mut self, backend: &mut B) {
        self.pause.load(backend);
    }

    /// Call after the existing settings handlers, passing their consumed/change
    /// result. Reader and Library routes bypass those handlers in main.cpp;
    /// the caller sends Library to `dispatch_library` before this.
    pub fn dispatch<B: Backend>(
        &mut self,
        backend: &mut B,
        action: Action,
        vertical: bool,
        random: u32,
        settings_changed: bool,
    ) -> Dispatch {
        let before = self.app.screen;
        if before == Screen::EpubReading {
            return Dispatch { changed: false, work: Work::ReaderAction(action) };
        }
        if before == Screen::Stats {
            let touch = INPUT_CAPS.touch_first();
            let outcome = self.visit.with_history(|h| {
                h.dispatch_with_input(action, touch, vertical, system_history_days(touch))
            });
            return match outcome {
                HistoryDispatch::Ignored => Dispatch { changed: false, work: Work::None },
                HistoryDispatch::Repaint => Dispatch { changed: true, work: Work::None },
                HistoryDispatch::LeaveToHome => {
                    self.visit.reset_setup();
                    app::dispatch(self.app, Action::Back);
                    Dispatch { changed: true, work: Work::None }
                }
                HistoryDispatch::Sleep => {
                    self.visit.reset_setup();
                    app::dispatch(self.app, Action::Sleep);
                    Dispatch { changed: true, work: Work::PrepareSleep }
                }
            };
        }
        let mut changed = settings_changed;
        if before == Screen::TinyApp && let Some(choice) = self.prompt.choose(action) {
            changed = choice != Choice::Stay;
            match choice {
                Choice::Install => return Dispatch { changed: false, work: Work::InstallApp },
                Choice::Open => {
                    // The app may be new; it starts fresh, as on entry.
                    *self.tiny = State::default();
                    if self.definition.is_some_and(tiny::pause::is_pocket_pause) {
                        self.pause.open(self.tiny, random);
                    }
                }
                Choice::Exit => changed = app::dispatch(self.app, Action::Back),
                Choice::Sleep => changed = app::dispatch(self.app, Action::Sleep),
                Choice::Stay | Choice::Leave => {}
            }
        } else if before == Screen::TinyApp {
            if let Some(definition) = self.definition {
                if tiny::pause::is_pocket_pause(definition) {
                    changed = self.pause.dispatch(backend, self.app, self.tiny, action, random);
                } else {
                    let previous = *self.tiny;
                    let intent = tiny::dispatch(definition, self.tiny, action);
                    changed = previous != *self.tiny;
                    changed |= tiny::apply_intent(self.app, intent);
                }
            } else if !changed {
                changed = app::dispatch(self.app, action);
            }
        } else if !changed {
            changed = app::dispatch(self.app, action);
        }
        let work = if before != Screen::Library && self.app.screen == Screen::Library {
            Work::EnterLibrary
        } else if before != Screen::EpubReading && self.app.screen == Screen::EpubReading {
            Work::OpenReader
        } else if before != Screen::Sleeping && self.app.screen == Screen::Sleeping {
            Work::PrepareSleep
        } else if before != Screen::TinyApp && self.app.screen == Screen::TinyApp {
            Work::EnterApps
        } else {
            Work::None
        };
        if before != Screen::Stats && self.app.screen == Screen::Stats {
            self.visit.reset_history();
        }
        if before != Screen::TinyApp && self.app.screen == Screen::TinyApp
            && self.definition.is_some_and(tiny::pause::is_pocket_pause)
        {
            self.pause.open(self.tiny, random);
        }
        Dispatch { changed, work }
    }
}
