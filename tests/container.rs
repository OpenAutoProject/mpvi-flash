//! Firmware container parsing.
//!
//! The real image is not committed. The synthetic container below is built to
//! the recovered layout, and a real image can be checked locally with
//! `MPVI_FIRMWARE=/path/to/firmware.bin`.

mod support;

use mpvi_flash::container::{Built, load_image, load_image_bytes, read_header};

use support::{ContainerOptions, SegmentSpec, build_container, temp_image};

fn segments() -> Vec<SegmentSpec> {
    vec![
        (
            1,
            b"\x05\x01\x02".to_vec(),
            vec![vec![0xaa; 4], vec![0xbb; 6]],
        ),
        (4, Vec::new(), Vec::new()),
        (32, b"\x07".to_vec(), vec![vec![0xcc; 16]]),
    ]
}

#[test]
fn parses_segments() {
    let blob = build_container(&segments(), ContainerOptions::default());
    let image = load_image_bytes(&blob).expect("parse");

    let type_ids: Vec<i32> = image.segments.iter().map(|s| s.kind.type_id()).collect();
    let names: Vec<&str> = image.segments.iter().map(|s| s.kind.name()).collect();
    assert_eq!(type_ids, vec![1, 4, 32]);
    assert_eq!(names, vec!["MPVI_EEPROM", "OS1", "Block30"]);
    assert_eq!(image.segments[0].erase_payload, b"\x05\x01\x02");
    assert_eq!(
        image.segments[0].program_blocks,
        vec![vec![0xaa; 4], vec![0xbb; 6]]
    );
    assert!(image.segments[1].erase_payload.is_empty());
    assert!(image.segments[1].program_blocks.is_empty());
    assert_eq!(image.segments[2].total_size(), 16);
}

#[test]
fn header_fields() {
    let built = Built::from_civil(2015, 10, 1, 21, 42, 59);
    let options = ContainerOptions {
        name: b"Datalogging fix".to_vec(),
        hardware_version: 121,
        firmware_version: 120,
        part_code: 6220,
        built,
    };
    let image = load_image_bytes(&build_container(&segments(), options)).expect("parse");

    assert_eq!(image.header.hardware_version, 121);
    assert_eq!(image.header.firmware_version, 120);
    assert_eq!(image.header.part_code, 6220);
    assert_eq!(image.header.built, built);
    assert_eq!(image.header.built.to_string(), "2015-10-01 21:42:59");
    assert_eq!(image.header.label, "Datalogging fix");
    let expected: usize = image.segments.iter().map(|s| s.total_size()).sum();
    assert_eq!(image.total_size(), expected);
}

#[test]
fn read_header_only() {
    let built = Built::from_civil(2016, 1, 2, 3, 4, 5);
    let blob = build_container(
        &segments(),
        ContainerOptions {
            built,
            ..ContainerOptions::default()
        },
    );
    let header = read_header(&blob).expect("header");

    assert_eq!(header.firmware_version, 120);
    assert_eq!(header.built, built);
    assert_eq!(header.built.to_string(), "2016-01-02 03:04:05");
}

#[test]
fn skips_zero_length_blocks_and_erase() {
    let blob = build_container(
        &[(4, Vec::new(), vec![Vec::new(), b"\x01\x02".to_vec()])],
        ContainerOptions::default(),
    );
    let image = load_image_bytes(&blob).expect("parse");

    assert_eq!(image.segments.len(), 1);
    assert!(image.segments[0].erase_payload.is_empty());
    assert_eq!(image.segments[0].program_blocks, vec![b"\x01\x02".to_vec()]);
}

#[test]
fn handles_multi_byte_name_length() {
    // 200-byte name forces a second LEB128 byte; a one-byte-only reader would
    // shift every segment that follows.
    let options = ContainerOptions {
        name: vec![b'n'; 200],
        ..ContainerOptions::default()
    };
    let image = load_image_bytes(&build_container(&segments(), options)).expect("parse");

    let type_ids: Vec<i32> = image.segments.iter().map(|s| s.kind.type_id()).collect();
    assert_eq!(type_ids, vec![1, 4, 32]);
}

#[test]
fn rejects_unknown_segment_type() {
    let blob = build_container(&[(3, Vec::new(), Vec::new())], ContainerOptions::default());
    let error = load_image_bytes(&blob).expect_err("unknown type");
    assert_eq!(error.0, "unknown segment type 3");
}

#[test]
fn rejects_boot_segment() {
    // The pipeline never erases or programs Boot: such an image is refused.
    let blob = build_container(
        &[(16, b"\x02".to_vec(), vec![vec![0xaa; 4]])],
        ContainerOptions::default(),
    );
    let error = load_image_bytes(&blob).expect_err("boot refused");
    assert!(error.0.contains("Boot"), "{}", error.0);
}

#[test]
fn rejects_duplicate_segment_type() {
    let blob = build_container(
        &[
            (4, Vec::new(), vec![b"\xaa".to_vec()]),
            (4, Vec::new(), vec![b"\xbb".to_vec()]),
        ],
        ContainerOptions::default(),
    );
    let error = load_image_bytes(&blob).expect_err("duplicate");
    assert_eq!(error.0, "duplicate segment type 4");
}

#[test]
fn rejects_empty_container() {
    let blob = build_container(&[], ContainerOptions::default());
    let error = load_image_bytes(&blob).expect_err("empty");
    assert!(error.0.contains("no segments"), "{}", error.0);
}

#[test]
fn rejects_truncated_block() {
    let blob = build_container(
        &[(4, b"\x02".to_vec(), vec![vec![0xaa; 32]])],
        ContainerOptions::default(),
    );
    let truncated = &blob[..blob.len() - 4];
    let error = load_image_bytes(truncated).expect_err("truncated block");
    assert!(error.0.contains("truncated container"), "{}", error.0);
}

#[test]
fn rejects_truncated_erase_payload() {
    let blob = build_container(
        &[(4, vec![0x02; 40], Vec::new())],
        ContainerOptions::default(),
    );
    let truncated = &blob[..blob.len() - 20];
    let error = load_image_bytes(truncated).expect_err("truncated erase");
    assert!(error.0.contains("truncated container"), "{}", error.0);
}

#[test]
fn rejects_negative_lengths() {
    let mut blob = Vec::new();
    blob.extend_from_slice(&121i32.to_le_bytes());
    blob.extend_from_slice(&120i32.to_le_bytes());
    blob.extend_from_slice(&6220i32.to_le_bytes());
    blob.extend_from_slice(&0i64.to_le_bytes());
    blob.extend_from_slice(b"\x04mpvi");
    blob.extend_from_slice(&1i32.to_le_bytes());
    blob.extend_from_slice(&4i32.to_le_bytes());
    blob.extend_from_slice(&(-1i32).to_le_bytes());

    let error = load_image_bytes(&blob).expect_err("negative erase length");
    assert_eq!(error.0, "negative erase length for OS1");
}

#[test]
fn loads_from_a_file_and_ignores_trailing_bytes() {
    let mut blob = build_container(&segments(), ContainerOptions::default());
    blob.extend_from_slice(b"trailing junk");
    let path = temp_image("trailing.bin", &blob);

    let image = load_image(&path).expect("parse file");

    assert_eq!(image.segments.len(), 3);
    let _ = std::fs::remove_file(path);
}

#[test]
fn opens_a_real_image_when_pointed_at_one() {
    // Opt-in: the image is never in git.
    let Ok(path) = std::env::var("MPVI_FIRMWARE") else {
        return;
    };
    let image = load_image(std::path::Path::new(&path)).expect("real image");

    assert!(!image.segments.is_empty());
    assert!(image.segments.iter().any(|s| !s.program_blocks.is_empty()));
    assert!(image.segments.iter().any(|s| !s.erase_payload.is_empty()));
    assert!(image.header.firmware_version > 0);
    assert!(!image.header.label.is_empty());
}
