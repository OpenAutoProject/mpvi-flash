//! The segment vocabulary: the classification table, the segment value and the
//! phase class.
//!
//! One table owns the whole fact. Adding a segment is one row; the enum, `ALL`,
//! and the four accessors are generated from it, so they cannot drift.

/// The region class a phase writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PhaseKind {
    Block,
    Os,
    Eeprom,
}

/// One region of an image, ready to write.
///
/// The pipeline's input contract: the named, classified segment, the bytes that
/// erase it and the blocks that program it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FirmwareSegment {
    pub kind: SegmentKind,
    pub erase_payload: Vec<u8>,
    pub program_blocks: Vec<Vec<u8>>,
}

impl FirmwareSegment {
    pub fn total_size(&self) -> usize {
        self.program_blocks.iter().map(Vec::len).sum()
    }
}

macro_rules! segment_kinds {
    ($( $variant:ident = $type_id:literal, $name:literal, $phase:expr; )+) => {
        /// Every segment type the MPVI container defines.
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum SegmentKind {
            $( $variant, )+
        }

        impl SegmentKind {
            /// Every known kind, Boot included.
            pub const ALL: &'static [Self] = &[ $( Self::$variant, )+ ];

            pub const fn type_id(self) -> i32 {
                match self {
                    $( Self::$variant => $type_id, )+
                }
            }

            /// The name the logs and JSON use, exactly as the container names it.
            pub const fn name(self) -> &'static str {
                match self {
                    $( Self::$variant => $name, )+
                }
            }

            /// The phase that flashes this kind; `None` for Boot.
            pub const fn phase(self) -> Option<PhaseKind> {
                match self {
                    $( Self::$variant => $phase, )+
                }
            }

            /// The kind for a container type id, if the table knows it.
            pub fn from_type_id(type_id: i32) -> Option<Self> {
                match type_id {
                    $( $type_id => Some(Self::$variant), )+
                    _ => None,
                }
            }
        }
    };
}

segment_kinds! {
    MpviEeprom = 1, "MPVI_EEPROM", Some(PhaseKind::Eeprom);
    RtdEeprom = 2, "RTD_EEPROM", Some(PhaseKind::Eeprom);
    Os1 = 4, "OS1", Some(PhaseKind::Os);
    Os2 = 8, "OS2", Some(PhaseKind::Os);
    Boot = 16, "Boot", None;
    Block30 = 32, "Block30", Some(PhaseKind::Block);
    Block31 = 64, "Block31", Some(PhaseKind::Block);
    Block32 = 128, "Block32", Some(PhaseKind::Block);
    Block33 = 256, "Block33", Some(PhaseKind::Block);
    Block34 = 512, "Block34", Some(PhaseKind::Block);
    Block35 = 1024, "Block35", Some(PhaseKind::Block);
    Block36 = 2048, "Block36", Some(PhaseKind::Block);
    Block37 = 4096, "Block37", Some(PhaseKind::Block);
    Block38 = 8192, "Block38", Some(PhaseKind::Block);
    Block39 = 16384, "Block39", Some(PhaseKind::Block);
    Block3A = 32768, "Block3A", Some(PhaseKind::Block);
    Block3B = 65536, "Block3B", Some(PhaseKind::Block);
    Block3C = 131072, "Block3C", Some(PhaseKind::Block);
    Block3D = 262144, "Block3D", Some(PhaseKind::Block);
}
