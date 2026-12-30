// SPDX-License-Identifier: MIT
//! Saved and nearby names share one buffer. Only explicit discovery starts a scan.
use super::*;
use crate::cstr;
use newt_core::{app::Action, wifi_network_store::{hint::WifiHintTarget, multi::{
    MAX_NETWORKS, WifiKeyReadStatus, ops::{WifiInventory, WifiSecurity, WifiSlotState},
}, workflow::NativeWipe}};
use newt_system_ui::*;
use newt_ui_canvas::{Frame, folded_name};

/// Draw only inside the addressed callback, before station teardown.
pub fn render_connected(bar: &SystemBar, frame: &mut Frame) {
    let mut page = SystemPage::primary(Some(frame), bar, SystemButtons::none(), Some(b"Wi-Fi"), ());
    page.canvas().paragraph(PAGE_LEFT, PAGE_BODY_TOP + 14, Some(b"Connected"), 24, PAGE_WIDTH, PAGE_BOTTOM);
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub enum Menu {
    #[default] Saved, Detail, Nearby, Change, ConfirmOne, ConfirmAll, Full, Unavailable, AlreadySaved,
}

#[derive(Default)]
pub struct Manager {
    pub menu: Menu,
    pub session: u64,
    pub fingerprint: u32,
    pub full: bool,
    can_forget_all: bool,
    last_used: Option<u8>,
    pub(super) start: u8,
}

impl<P, S> UpdateView<'_, P, S> {
    pub fn show_saved(&mut self, inventory: &WifiInventory, session: u64, hint: Option<WifiHintTarget>) {
        let recoverable = session != 0
            && inventory.card_available
            && inventory.states.iter().all(|s| !matches!(s, WifiSlotState::Failed | WifiSlotState::Ambiguous));
        let has_keys = inventory.primary_key != WifiKeyReadStatus::Missing
            || inventory.extra_key != WifiKeyReadStatus::Missing;
        self.manager = Manager {
            session,
            fingerprint: inventory.fingerprint(),
            full: inventory.usable_count() == MAX_NETWORKS,
            can_forget_all: recoverable && (inventory.usable_count() != 0 || has_keys || !inventory.is_complete()),
            ..Manager::default()
        };
        self.network_count = 0;
        self.network_focus = 0;
        self.page = UpdatePage::Networks;
        self.scan = WifiScan::Done;
        if !inventory.is_readable() || session == 0 {
            self.manager.menu = Menu::Unavailable;
            return;
        }
        for entry in inventory.entries.iter().flatten().filter(|e| !e.duplicate_conflict()) {
            let row = &mut self.networks[usize::from(self.network_count)];
            *row = WifiNetwork::default();
            let name = entry.ssid_bytes();
            row.name[..name.len()].copy_from_slice(name);
            row.open = entry.security() == WifiSecurity::Open;
            if hint.is_some_and(|h| h.index == entry.index() && h.nonce == *entry.nonce()) {
                self.manager.last_used = Some(self.network_count);
            }
            self.network_count += 1;
        }
    }

    pub fn menu(&mut self, menu: Menu) -> UpdateIntent {
        self.page = UpdatePage::Networks;
        self.manager.menu = menu;
        self.manager.start = 0;
        self.network_focus = 0;
        UpdateIntent::Repaint
    }
}

#[derive(Clone, Copy)]
enum Row {
    Add, Saved(u8), All, Scan, Nearby(u8), Test, Change, Forget, Cancel, Remove, Retry, Return,
    Previous, Next,
}

impl Row {
    fn action(self) -> &'static [u8] {
        match self {
            Self::Add => b"Add", Self::Saved(_) => b"Open", Self::All | Self::Forget | Self::Remove => b"Forget",
            Self::Scan => b"Scan", Self::Nearby(_) => b"Pick", Self::Test => b"Test", Self::Change => b"Change",
            Self::Cancel => b"Cancel", Self::Retry => b"Retry", Self::Return => b"OK",
            Self::Previous => b"Prev", Self::Next => b"Next",
        }
    }
}

// Six content rows leave space for a visible paging action and a two-line note.
const PER_PAGE: u8 = 6;
const _: () = assert!(NETWORK_ROWS + 1 <= PER_PAGE as usize * 2 && MAX_NETWORKS + 2 <= PER_PAGE as usize * 2);
const _: () = assert!(PER_PAGE as usize + 2 <= PASSWORD_TARGETS);

fn row<P, S>(v: &UpdateView<'_, P, S>, at: u8) -> Option<Row> {
    use Menu::*;
    let start = v.manager.start;
    let index = at.checked_add(start)?;
    Some(match v.manager.menu {
        Saved | Nearby | Change => {
            let saved = v.manager.menu == Saved;
            let count = 1 + v.network_count + u8::from(saved && v.manager.can_forget_all);
            if at == PER_PAGE && index < count { Row::Next }
            else if at > PER_PAGE { return None; }
            else if index == count && start > 0 { Row::Previous }
            else if index >= count { return None; }
            else if index == 0 { if saved { Row::Add } else { Row::Scan } }
            else if !saved { Row::Nearby(index - 1) }
            else if index <= v.network_count { Row::Saved(index - 1) }
            else { Row::All }
        }
        Detail => *[Row::Test, Row::Change, Row::Forget].get(usize::from(at))?,
        ConfirmOne | ConfirmAll => *[Row::Cancel, Row::Remove].get(usize::from(at))?,
        Unavailable => match at {
            0 => Row::Retry,
            1 if v.manager.can_forget_all => Row::All,
            _ => return None,
        },
        Full | AlreadySaved if at == 0 => Row::Return,
        _ => return None,
    })
}

pub(super) fn network_rows<P, S>(v: &UpdateView<'_, P, S>) -> u32 {
    (0..=PER_PAGE).take_while(|&i| row(v, i).is_some()).count() as u32
}

pub(super) fn dispatch_networks<P: Password, S>(v: &mut UpdateView<'_, P, S>, action: Action,
    wipe: &dyn NativeWipe,
) -> UpdateIntent {
    use Menu::*;
    match action {
        Action::Sleep => return UpdateIntent::Exit,
        Action::Back => return match v.manager.menu {
            Saved | Unavailable => UpdateIntent::Exit,
            ConfirmOne => v.menu(Detail),
            _ => UpdateIntent::Reload,
        },
        Action::Previous if v.network_focus > 0 => v.network_focus -= 1,
        Action::Next if row(v, v.network_focus + 1).is_some() => v.network_focus += 1,
        Action::Activate => match row(v, v.network_focus) {
            Some(Row::Previous | Row::Next) => {
                v.manager.start = if v.manager.start == 0 { PER_PAGE } else { 0 };
                v.network_focus = 0;
            }
            Some(Row::Add) if v.manager.full => return v.menu(Full),
            Some(which @ (Row::Add | Row::Change | Row::Scan)) => {
                v.manager.menu = match which {
                    Row::Add => Nearby, Row::Change => Change, _ => v.manager.menu,
                };
                return dispatch::scan_networks(v);
            }
            Some(Row::Saved(i)) => {
                v.joining = v.networks[usize::from(i)];
                return v.menu(Detail);
            }
            Some(Row::Nearby(i)) => {
                v.joining = v.networks[usize::from(i)];
                return dispatch::enter_network(v, wipe);
            }
            Some(Row::Test) => {
                v.page = UpdatePage::Join;
                v.join = WifiJoin::Joining;
                return UpdateIntent::Join;
            }
            Some(Row::Forget) => return v.menu(ConfirmOne),
            Some(Row::All) => return v.menu(ConfirmAll),
            Some(Row::Remove) => return dispatch::commit_network(v, true),
            Some(Row::Cancel) if v.manager.menu == ConfirmOne => return v.menu(Detail),
            Some(Row::Cancel | Row::Retry | Row::Return) => return UpdateIntent::Reload,
            None => return UpdateIntent::None,
        },
        _ => return UpdateIntent::None,
    }
    UpdateIntent::Repaint
}

pub(super) fn networks_buttons<P, S>(v: &UpdateView<'_, P, S>) -> SystemButtons<'static> {
    if v.scan == WifiScan::Scanning { return SystemButtons::none(); }
    clamped_list_buttons(Some(b"Back"), row(v, v.network_focus).map(Row::action),
        u32::from(v.network_focus), network_rows(v))
}

pub(super) fn render_networks<P, S>(v: &UpdateView<'_, P, S>, bar: &SystemBar, frame: Option<&mut Frame>,
    targets: &mut impl HitTargetSink,
) {
    use Menu::*;
    let menu = v.manager.menu;
    let title: &[u8] = match menu {
        Saved => b"Saved Wi-Fi", Detail => b"Wi-Fi network", ConfirmOne => b"Forget network?",
        ConfirmAll => b"Forget all?", Change => b"Change password",
        Nearby => b"Nearby Wi-Fi", _ => b"Wi-Fi",
    };
    let mut page = SystemPage::primary(frame, bar, networks_buttons(v), Some(title), targets);
    let mut top = PAGE_BODY_TOP;
    let mut name = [0; 64];
    if matches!(menu, Detail | ConfirmOne | Change) {
        folded_name(Some(&v.joining.name), b"Unnamed network", &mut name);
        page.canvas().paragraph(PAGE_LEFT, top, Some(cstr(&name)), 21, PAGE_WIDTH, top + 86);
        top += 88;
    }
    let count = network_rows(v);
    let list = PageList::new(top, count, Some(u32::from(v.network_focus)));
    for at in 0..count as u8 {
        let Some(item) = row(v, at) else { break };
        let mut end = RowEnd::ACTION;
        let label: &[u8] = match item {
            Row::Saved(i) | Row::Nearby(i) => {
                let n = &v.networks[usize::from(i)];
                folded_name(Some(&n.name), b"Unnamed network", &mut name);
                end = if matches!(menu, Nearby | Change) {
                    RowEnd::Value(if n.rssi >= -60 { b"Strong" } else if n.rssi >= -70 { b"Good" } else { b"Weak" })
                } else if v.manager.last_used == Some(i) { RowEnd::Quiet(b"Last used") } else { RowEnd::Opens };
                cstr(&name)
            }
            Row::Add => b"Add network", Row::All => b"Forget all", Row::Change => b"Change password",
            Row::Remove if menu == ConfirmAll => b"Forget all",
            Row::Scan if v.scan == WifiScan::Scanning => { end = RowEnd::None; b"Looking for networks..." }
            Row::Scan => b"Scan again", Row::Previous => b"Previous page", Row::Next => b"Next page",
            _ => item.action(),
        };
        page.list_row(list, u32::from(at), ListRow { label, end, target: at, rule: true });
    }
    let note: &[u8] = match menu {
        Saved if v.network_count == 0 && v.manager.can_forget_all =>
            b"No networks on this card. Forget all also clears saved keys on this reader.",
        Saved if v.network_count == 0 => b"No networks saved. Add a network to look for nearby Wi-Fi.",
        Saved if v.manager.full => b"8 of 8 saved. Forget a network to add another.",
        Detail => b"Test connects once, then turns Wi-Fi off.",
        ConfirmAll => b"This also disables saved Wi-Fi on other cards used with this reader.",
        ConfirmOne => b"To use this network again, add it again.",
        Full => b"8 of 8 saved. Open a saved network and choose Forget before adding another.",
        AlreadySaved => b"Already saved. Open the saved network to change its password.",
        Unavailable if v.manager.can_forget_all =>
            b"Cannot read saved Wi-Fi. Check the card and retry, or choose Forget all.",
        Unavailable => b"Cannot read saved Wi-Fi. Check the card and retry.",
        Nearby | Change if v.scan == WifiScan::Failed => b"Cannot look for networks. Try again.",
        Change if v.scan == WifiScan::Done && v.network_count == 0 =>
            b"No password-protected match. Check the network and scan again.",
        Nearby if v.scan == WifiScan::Done && v.network_count == 0 => b"No networks found. Try again.",
        Nearby | Change if v.scan == WifiScan::Done => b"Newt tests the connection before saving.",
        _ => return,
    };
    page.canvas().paragraph(PAGE_LEFT, list.note_top(count), Some(note), 21, PAGE_WIDTH, PAGE_BOTTOM);
}
