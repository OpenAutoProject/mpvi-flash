//! NDJSON service: request/response shape, progress events, error codes.
//!
//! The stub device keeps this about the wire format; the flash itself is covered
//! by `pipeline.rs`.

mod support;

use std::cell::RefCell;
use std::io::{self, Cursor};
use std::rc::Rc;

use mpvi_flash::errors::Error;
use mpvi_flash::pipeline::{FlashFailure, FlashResult, FlashStage};
use mpvi_flash::service::{Emit, Service, serve};
use serde_json::{Value, json};

use support::{ContainerOptions, StubDevice, build_container, device_info, hex, temp_image};

type Lines = Rc<RefCell<Vec<Value>>>;

/// An emitter that keeps every line, plus the handle to read them back.
fn sink() -> (Lines, Emit) {
    let lines: Lines = Rc::new(RefCell::new(Vec::new()));
    let collected = lines.clone();
    let emit: Emit = Box::new(move |value| {
        collected.borrow_mut().push(value);
        Ok(())
    });
    (lines, emit)
}

fn last(lines: &Lines) -> Value {
    lines.borrow().last().cloned().expect("at least one line")
}

/// The token the service assigned to the image it just loaded.
fn image_token(lines: &Lines) -> String {
    last(lines)["data"]["id"]
        .as_str()
        .expect("token")
        .to_owned()
}

fn image_file(name: &str) -> String {
    let blob = build_container(
        &[(4, hex("023e4000"), vec![vec![0xaa; 8]])],
        ContainerOptions::default(),
    );
    temp_image(name, &blob).display().to_string()
}

fn ready_connector(_verbose: bool) -> Result<Box<dyn mpvi_flash::api::DeviceApi>, Error> {
    Ok(Box::new(StubDevice::new(Some(device_info(
        "0120",
        "0121",
        "0000006220",
        Some(3),
    )))))
}

fn busy_connector(_verbose: bool) -> Result<Box<dyn mpvi_flash::api::DeviceApi>, Error> {
    Err(Error::DeviceUnavailable(
        "access denied — another program is using it".to_owned(),
    ))
}

#[test]
fn unknown_method_gets_error() {
    let (lines, emit) = sink();
    let mut service = Service::new(emit);
    service.handle(json!({"id": 1, "method": "nope"}));

    assert_eq!(
        last(&lines),
        json!({
            "type": "error",
            "id": 1,
            "code": "UnknownMethod",
            "message": "unknown method 'nope'",
        })
    );
}

#[test]
fn bad_json_line_is_survivable() {
    let (lines, emit) = sink();
    serve(Cursor::new("{oops\n"), emit);

    assert_eq!(last(&lines)["code"], "InvalidRequest");
    assert_eq!(last(&lines)["type"], "error");
}

#[test]
fn image_load_returns_token_and_summary() {
    let (lines, emit) = sink();
    let mut service = Service::new(emit);

    service.handle(json!({"id": 2, "method": "image.load", "params": {"path": image_file("service-load.bin")}}));

    let line = last(&lines);
    let data = &line["data"];
    assert_eq!(line["ok"], true);
    assert_eq!(data["id"], "image-1");
    assert_eq!(data["firmware_version"], 120);
    assert_eq!(data["segments"][0]["name"], "OS1");
    assert_eq!(data["segments"][0]["bytes"], 8);
    assert_eq!(data["total_size"], 8);
}

#[test]
fn image_load_missing_path_is_invalid_request() {
    let (lines, emit) = sink();
    let mut service = Service::new(emit);

    service.handle(json!({"id": 3, "method": "image.load", "params": {}}));

    assert_eq!(last(&lines)["code"], "InvalidRequest");
}

#[test]
fn device_connect_maps_unavailable() {
    let (lines, emit) = sink();
    let mut service = Service::with_connector(emit, busy_connector);
    service.handle(json!({"id": 4, "method": "device.connect"}));

    assert_eq!(last(&lines)["code"], "DeviceUnavailable");
}

#[test]
fn connect_reports_info_and_bootloader() {
    let (lines, emit) = sink();
    let mut service = Service::with_connector(emit, ready_connector);
    service.handle(json!({"id": 5, "method": "device.connect"}));

    let data = last(&lines);
    assert_eq!(data["data"]["bootloader"], false);
    assert_eq!(data["data"]["state"], "running");
    assert_eq!(data["data"]["info"]["firmware"], "0120");
    assert_eq!(data["data"]["info"]["firmware_version"], 120);
    assert_eq!(data["data"]["info"]["security_level"], 3);
}

#[test]
fn image_plan_reports_a_blocking_mismatch() {
    let path = image_file("service-plan-blocked.bin");
    let (lines, emit) = sink();
    let mut service = Service::new(emit);
    let (stub, _state) =
        StubDevice::shared(Some(device_info("0120", "0119", "0000006220", Some(3))));
    service.set_device(Box::new(stub));

    service.handle(json!({"id": 20, "method": "image.load", "params": {"path": path}}));
    let image_id = image_token(&lines);
    service.handle(json!({"id": 21, "method": "image.plan", "params": {"image": image_id}}));

    let plan = last(&lines);
    assert_eq!(plan["data"]["blocked"], true);
    assert_eq!(plan["data"]["warnings"][0]["kind"], "hardware-mismatch");
    assert_eq!(plan["data"]["warnings"][0]["severity"], "blocking");
}

#[test]
fn flash_emits_progress_then_result() {
    let path = image_file("service-flash-ok.bin");
    let (lines, emit) = sink();
    let mut service = Service::new(emit);
    let (stub, _state) =
        StubDevice::shared(Some(device_info("0120", "0121", "0000006220", Some(3))));
    service.set_device(Box::new(stub));

    service.handle(json!({"id": 6, "method": "image.load", "params": {"path": path}}));
    let image_id = image_token(&lines);
    service.handle(json!({"id": 7, "method": "image.plan", "params": {"image": image_id}}));
    let plan = last(&lines);
    assert_eq!(plan["data"]["warnings"][0]["kind"], "same-version");
    assert_eq!(plan["data"]["warnings"][0]["severity"], "note");
    assert_eq!(plan["data"]["blocked"], false);

    service.handle(json!({"id": 8, "method": "flash.start", "params": {"image": image_id}}));

    let progress: Vec<Value> = lines
        .borrow()
        .iter()
        .filter(|line| line["type"] == "progress")
        .cloned()
        .collect();
    let stages: Vec<&str> = progress
        .iter()
        .filter_map(|line| line["stage"].as_str())
        .collect();
    assert_eq!(stages, vec!["erase", "done"]);
    assert_eq!(progress[0]["segment"], "OS1");
    assert_eq!(progress[0]["message"], "Erasing OS1");

    let result = last(&lines);
    assert_eq!(result["type"], "result");
    assert_eq!(result["data"]["ok"], true);
    assert_eq!(result["data"]["stage"], "done");
    assert_eq!(result["data"]["reason"], Value::Null);
    assert_eq!(result["data"]["message"], Value::Null);
    assert!(result["data"].get("error").is_none());
}

#[test]
fn flash_failure_result_is_structured() {
    let path = image_file("service-flash-bad.bin");
    let (lines, emit) = sink();
    let mut service = Service::new(emit);
    let (stub, state) = StubDevice::shared(Some(device_info("0120", "0121", "0000006220", None)));
    state.borrow_mut().outcome = Some(FlashResult {
        ok: false,
        stage: FlashStage::Program,
        failure: Some(FlashFailure::NoAck),
        segment: Some("Block32".to_owned()),
        level: Some(3),
        rom: Some(hex("8a00")),
    });
    service.set_device(Box::new(stub));

    service.handle(json!({"id": 13, "method": "image.load", "params": {"path": path}}));
    let image_id = image_token(&lines);
    service.handle(json!({"id": 14, "method": "flash.start", "params": {"image": image_id}}));

    let data = &last(&lines)["data"];
    assert_eq!(data["ok"], false);
    assert_eq!(data["stage"], "program");
    assert_eq!(data["reason"], "no-ack");
    assert_eq!(data["segment"], "Block32");
    assert_eq!(data["level"], 3);
    assert_eq!(data["rom"], "8a00");
    assert_eq!(
        data["message"],
        "The device did not acknowledge programming Block32."
    );
    assert!(data.get("error").is_none());
}

#[test]
fn flash_without_device_is_an_error() {
    let (lines, emit) = sink();
    let mut service = Service::new(emit);
    service.handle(json!({"id": 9, "method": "flash.start", "params": {"image": "x"}}));

    // "not connected" outranks the stale image token.
    assert_eq!(last(&lines)["code"], "ApiError");
    assert_eq!(last(&lines)["message"], "not connected");
}

#[test]
fn flash_with_an_unknown_image_is_invalid_request() {
    let (lines, emit) = sink();
    let mut service = Service::new(emit);
    service.set_device(Box::new(StubDevice::new(Some(device_info(
        "0120",
        "0121",
        "0000006220",
        Some(0),
    )))));
    service.handle(json!({"id": 15, "method": "flash.start", "params": {"image": "x"}}));

    assert_eq!(last(&lines)["code"], "InvalidRequest");
    assert_eq!(last(&lines)["message"], "unknown image 'x'");
}

#[test]
fn image_plan_without_device_is_an_error() {
    let path = image_file("service-plan.bin");
    let (lines, emit) = sink();
    let mut service = Service::new(emit);
    service.handle(json!({"id": 10, "method": "image.load", "params": {"path": path}}));
    let image_id = image_token(&lines);
    service.handle(json!({"id": 11, "method": "image.plan", "params": {"image": image_id}}));

    assert_eq!(last(&lines)["code"], "ApiError");
    assert_eq!(last(&lines)["message"], "not connected");
}

#[test]
fn emit_is_json_serialisable() {
    let (lines, emit) = sink();
    let mut service = Service::new(emit);
    service.handle(json!({"id": 12, "method": "image.load", "params": {"path": image_file("service-json.bin")}}));

    let line = last(&lines);
    let encoded = serde_json::to_string(&line).expect("serialise");
    let decoded: Value = serde_json::from_str(&encoded).expect("parse");
    assert_eq!(decoded["data"]["firmware_version"], 120);
}

#[test]
fn lost_client_does_not_abort_flash() {
    // A dead stdout must not stop the erase/program sequence.
    let path = image_file("service-dead-client.bin");
    let lines: Lines = Rc::new(RefCell::new(Vec::new()));
    let emit: Emit =
        Box::new(|_value| Err(io::Error::new(io::ErrorKind::BrokenPipe, "client gone")));
    let mut service = Service::new(emit);
    let (stub, state) = StubDevice::shared(Some(device_info("0120", "0121", "0000006220", None)));
    service.set_device(Box::new(stub));

    service.handle(json!({"id": 1, "method": "image.load", "params": {"path": path}}));
    service.handle(json!({"id": 2, "method": "flash.start", "params": {"image": "image-1"}}));

    assert_eq!(state.borrow().flashes, 1);
    assert!(service.client_lost());
    assert!(lines.borrow().is_empty());
}

#[test]
fn flash_that_lost_the_link_drops_the_device() {
    let path = image_file("service-flash-lost-link.bin");
    let (lines, emit) = sink();
    let mut service = Service::new(emit);
    let (stub, state) =
        StubDevice::shared(Some(device_info("0120", "0121", "0000006220", Some(3))));
    state.borrow_mut().fail_flash = true;
    service.set_device(Box::new(stub));

    service.handle(json!({"id": 30, "method": "image.load", "params": {"path": path}}));
    let image_id = image_token(&lines);
    service.handle(json!({"id": 31, "method": "flash.start", "params": {"image": image_id}}));

    assert_eq!(last(&lines)["type"], "error");
    assert_eq!(last(&lines)["code"], "DeviceUnavailable");

    // Both halves: `closed` proves close() ran, the info error proves the slot
    // is empty — either alone would miss a close-but-store-back or a drop-without-close.
    assert!(state.borrow().closed);
    service.handle(json!({"id": 32, "method": "device.info"}));
    assert_eq!(last(&lines)["code"], "ApiError");
    assert_eq!(last(&lines)["message"], "not connected");
}

#[test]
fn the_service_reports_a_silent_device_as_silent() {
    let (lines, emit) = sink();
    let mut service = Service::new(emit);
    service.set_device(Box::new(StubDevice::new(None)));
    service.handle(json!({"id": 21, "method": "device.info"}));

    assert_eq!(last(&lines)["data"]["state"], "silent");
    assert_eq!(last(&lines)["data"]["bootloader"], false);
}

#[test]
fn the_service_reports_a_bootloader_device() {
    let (lines, emit) = sink();
    let mut service = Service::new(emit);
    let mut stub = StubDevice::new(None);
    stub.device_state = mpvi_flash::api::DeviceState::Bootloader;
    service.set_device(Box::new(stub));

    service.handle(json!({"id": 20, "method": "device.info"}));

    assert_eq!(last(&lines)["data"]["bootloader"], true);
    assert_eq!(last(&lines)["data"]["state"], "bootloader");
    assert_eq!(last(&lines)["data"]["info"], Value::Null);
}
