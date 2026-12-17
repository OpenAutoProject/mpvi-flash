//! The segment classification: names, wire ids and phase membership.

use mpvi_flash::pipeline::{PhaseKind, SegmentKind};

#[test]
fn names_are_the_container_names() {
    assert_eq!(SegmentKind::MpviEeprom.name(), "MPVI_EEPROM");
    assert_eq!(SegmentKind::RtdEeprom.name(), "RTD_EEPROM");
    assert_eq!(SegmentKind::Os1.name(), "OS1");
    assert_eq!(SegmentKind::Os2.name(), "OS2");
    assert_eq!(SegmentKind::Boot.name(), "Boot");
    assert_eq!(SegmentKind::Block30.name(), "Block30");
    assert_eq!(SegmentKind::Block3D.name(), "Block3D");
}

#[test]
fn every_kind_round_trips_through_its_type_id() {
    for kind in SegmentKind::ALL {
        assert_eq!(
            SegmentKind::from_type_id(kind.type_id()),
            Some(*kind),
            "{} does not round-trip",
            kind.name()
        );
    }
}

#[test]
fn unknown_type_ids_are_refused() {
    assert_eq!(SegmentKind::from_type_id(3), None);
    assert_eq!(SegmentKind::from_type_id(0), None);
    assert_eq!(SegmentKind::from_type_id(524288), None);
}

#[test]
fn phase_membership_is_the_flash_plan() {
    assert_eq!(SegmentKind::MpviEeprom.phase(), Some(PhaseKind::Eeprom));
    assert_eq!(SegmentKind::RtdEeprom.phase(), Some(PhaseKind::Eeprom));
    assert_eq!(SegmentKind::Os1.phase(), Some(PhaseKind::Os));
    assert_eq!(SegmentKind::Os2.phase(), Some(PhaseKind::Os));
    assert_eq!(SegmentKind::Block30.phase(), Some(PhaseKind::Block));
    assert_eq!(SegmentKind::Block3D.phase(), Some(PhaseKind::Block));
}

#[test]
fn boot_is_never_flashed() {
    assert_eq!(SegmentKind::Boot.phase(), None);
}
