use newt_system_ui::*;
#[test]
fn x3_system_page_geometry_matches_reviewed_frames() {
    assert_eq!((WIDTH, HEIGHT), (528, 792));
    assert_eq!(PAGE_CLIP, Card { x: 0, y: 64, width: 528, height: 684 });
    assert_eq!((PAGE_LEFT, PAGE_WIDTH, PAGE_TITLE_TOP, PAGE_BODY_TOP, PAGE_BOTTOM), (26, 476, 69, 126, 724));
    let bar = SystemBar::default();
    let mut frame = [0xff; FRAME_BYTES];
    SystemPage::primary(Some(&mut frame), &bar, SystemButtons::back_only(b"Back"), Some(b"Settings"), ());
    // White paper under the header, from edge to edge: no card, no frost behind it.
    let row = |y: i32| &frame[y as usize * (WIDTH / 8)..(y as usize + 1) * (WIDTH / 8)];
    assert!((PAGE_BODY_TOP..PAGE_BOTTOM).all(|y| row(y).iter().all(|&byte| byte == 0)));
}

#[test]
fn status_policy_and_shell_draws() {
    let mut out = [0; 48];
    assert_eq!(
        format_system_status(&mut out, false, true, 84),
        "Offline · 84%".as_bytes()
    );
    assert_eq!(
        format_system_status(&mut out, true, true, 101),
        "Wi-Fi · --%".as_bytes()
    );
    assert_eq!(
        format_system_status(&mut out, true, true, 100),
        "Wi-Fi · 100%".as_bytes()
    );
    assert!(!system_footer_shows(None, 0));
    assert!(!system_footer_shows(None, 4));
    draw_frosted_system_base(&SystemBar::default(), HomePlane::Monochrome, None);
    draw_frosted_system_header(&SystemBar::default(), HomePlane::Lsb, None);
    draw_canonical_wordmark(None, HomePlane::Msb);
    draw_system_footer(None, SystemButtons::none(), HomePlane::Monochrome);
}
#[test]
fn list_domain_and_rail() {
    assert!(ListOverlay::new(None, &[]).is_none());
    let labels = [Some(b"single" as &[u8])];
    let list = ListOverlay::new(None, &labels).unwrap();
    let mut focus = 255;
    assert_eq!(
        dispatch_list_overlay(&list, &mut focus, Action::Read, Default::default()),
        ListOverlayResult::Unhandled
    );
    assert_eq!(focus, 0);
    let buttons = list_overlay_buttons(&list, focus);
    assert_eq!(buttons.back, Some(b"Cancel" as &[u8]));
    assert_eq!(buttons.confirm, Some(b"Save" as &[u8]));
    assert_eq!(buttons.previous, None);
    assert_eq!(buttons.next, None);
    render_list_overlay(&list, focus, None, None);
}

#[test]
fn clock_is_owned_and_truncated_at_construction() {
    let mut bytes = *b"12:34:56\0";
    let clock = core::ffi::CStr::from_bytes_with_nul(&bytes).unwrap();
    let bar = SystemBar::new(Some(clock), ClockFormat::TwelveHour, true, 84);
    bytes[0] = b'9';
    assert_eq!(bytes[0], b'9');
    assert_eq!(bar.clock, *b"12:34\0");
    assert_eq!(SystemBar::default().clock, *b"--:--\0");
    assert_eq!(
        SystemBar::new(Some(c""), ClockFormat::TwentyFourHour, false, 0).clock,
        [0; 6]
    );
}

#[test]
fn button_contract_covers_contextual_unlabeled_and_physical_aliases() {
    assert_eq!(
        SystemButtons::none(),
        SystemButtons::explicit(None, None, None, None)
    );
    assert_eq!(
        SystemButtons::back_only(b"Cancel"),
        SystemButtons::explicit(Some(b"Cancel"), None, None, None)
    );
    assert_eq!(
        SystemButtons::confirm_only(b"Next"),
        SystemButtons::explicit(None, Some(b"Next"), None, None)
    );
    assert_eq!(
        SystemButtons::back_confirm(b"Back", Some(b"Install")),
        SystemButtons::explicit(Some(b"Back"), Some(b"Install"), None, None)
    );
    let empty_slices = SystemButtons::explicit(Some(b""), Some(b"\0"), None, None);
    assert!(!empty_slices.shows(ButtonSlot::Back));
    assert!(!empty_slices.shows(ButtonSlot::Confirm));

    let single = [Some(b"Only" as &[u8])];
    let three = [
        Some(b"First" as &[u8]),
        Some(b"Second" as &[u8]),
        Some(b"Third" as &[u8]),
    ];
    for (labels, focus) in [
        (&single[..], 0u8),
        (&three[..], 0u8),
        (&three[..], 1u8),
        (&three[..], 2u8),
    ] {
        let list = ListOverlay::new(Some(b"List"), labels).unwrap();
        let contract = list_overlay_contract(&list, focus);
        let handles = |action: Action| {
            if action == Action::Sleep {
                return true;
            }
            let mut next = focus;
            !matches!(
                dispatch_list_overlay(&list, &mut next, action, Default::default()),
                ListOverlayResult::Unhandled | ListOverlayResult::Clamped
            )
        };
        assert_eq!(contract.verify_dispatch(handles), Ok(()));
        assert_eq!(
            contract.verify_physical_dispatch(|input| handles(input.system_action())),
            Ok(())
        );
    }
}

#[test]
fn button_contract_negative_controls() {
    let labels = [Some(b"Top" as &[u8]), Some(b"Bottom" as &[u8])];
    let list = ListOverlay::new(Some(b"List"), &labels).unwrap();
    let handles = |focus: u8, action: Action| {
        if action == Action::Sleep {
            return true;
        }
        let mut next = focus;
        !matches!(
            dispatch_list_overlay(&list, &mut next, action, Default::default()),
            ListOverlayResult::Unhandled | ListOverlayResult::Clamped
        )
    };

    // Unlabeled handled action: dropping Back while dispatch still handles it.
    let mut missing_back = list_overlay_contract(&list, 0);
    missing_back.buttons.back = None;
    assert_eq!(
        missing_back.verify_dispatch(|a| handles(0, a)),
        Err(ContractViolation::UnlabeledHandled(Action::Back))
    );

    // Unlabeled handled action: dropping Previous on row 1 while Previous moves focus.
    let mut missing_prev = list_overlay_contract(&list, 1);
    missing_prev.buttons.previous = None;
    assert_eq!(
        missing_prev.verify_dispatch(|a| handles(1, a)),
        Err(ContractViolation::UnlabeledHandled(Action::Previous))
    );

    // Labeled unhandled button: showing Next at the clamped bottom row.
    let mut extra_next = list_overlay_contract(&list, 1);
    extra_next.buttons.next = Some(b"Down");
    assert_eq!(
        extra_next.verify_dispatch(|a| handles(1, a)),
        Err(ContractViolation::LabeledUnhandled(Action::Next))
    );

    // Redundant unlabeled declaration: declaring Back unlabeled while Back is shown.
    let mut redundant = list_overlay_contract(&list, 0);
    redundant.unlabeled = redundant.unlabeled.with(Action::Back);
    assert_eq!(
        redundant.verify_dispatch(|a| handles(0, a)),
        Err(ContractViolation::RedundantUnlabeled(Action::Back))
    );

    // Unlabeled action stops working: Sleep declared in unlabeled, yet dispatcher ignores it.
    let sleep_contract = list_overlay_contract(&list, 0);
    assert_eq!(
        sleep_contract.verify_dispatch(|a| a != Action::Sleep && handles(0, a)),
        Err(ContractViolation::UnlabeledUnhandled(Action::Sleep))
    );

    // Physical alias mismatch: Left handled while side Up is ignored.
    let contract = list_overlay_contract(&list, 1);
    assert_eq!(
        contract.verify_physical_dispatch(|input| {
            input != PhysicalInput::Up && handles(1, input.system_action())
        }),
        Err(ContractViolation::PhysicalAliasMismatch(PhysicalInput::Up))
    );
}
