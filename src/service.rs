//! NDJSON service over stdio — the surface the Electron app talks to.
//!
//! One JSON object per line in, one per line out. Requests carry an `id`; every
//! request gets exactly one `result` or `error` with that id, and long-running
//! calls emit `progress` events before the result.
//!
//! ```text
//! {"id": 1, "method": "device.connect"}
//! {"type": "result", "id": 1, "ok": true, "data": {...}}
//! ```
//!
//! stdout carries protocol lines only; stderr is free for human noise.

use std::collections::HashMap;
use std::io::{self, BufRead, Write};
use std::path::Path;

use serde_json::{Value, json};

use crate::api::{self, DeviceApi, FlashReport, ImageWarning, describe_event, describe_failure};
use crate::container::FirmwareImage;
use crate::errors::Error;

/// How a `device.connect` request becomes a device. A function pointer, so a
/// test can answer "access denied" without a USB link.
pub type Connector = fn(bool) -> Result<Box<dyn DeviceApi>, Error>;

fn default_connector(verbose: bool) -> Result<Box<dyn DeviceApi>, Error> {
    Ok(Box::new(api::connect(verbose)?))
}

/// One output line. `Err` means the client is gone.
pub type Emit = Box<dyn FnMut(Value) -> io::Result<()>>;

/// Request dispatcher. `emit` receives one value per output line.
pub struct Service {
    emit: Emit,
    device: Option<Box<dyn DeviceApi>>,
    images: HashMap<String, FirmwareImage>,
    counter: usize,
    client_lost: bool,
    connector: Connector,
}

impl Service {
    pub fn new(emit: Emit) -> Self {
        Self::with_connector(emit, default_connector)
    }

    pub fn with_connector(emit: Emit, connector: Connector) -> Self {
        Self {
            emit,
            device: None,
            images: HashMap::new(),
            counter: 0,
            client_lost: false,
            connector,
        }
    }

    /// Put a device behind the service without a connect round-trip.
    pub fn set_device(&mut self, device: Box<dyn DeviceApi>) {
        self.device = Some(device);
    }

    pub fn client_lost(&self) -> bool {
        self.client_lost
    }

    // ── plumbing ─────────────────────────────────────────────────────

    fn new_token(&mut self, prefix: &str) -> String {
        self.counter += 1;
        format!("{prefix}-{}", self.counter)
    }

    /// Write one output line; a dead client must not abort a flash.
    fn send(&mut self, payload: Value) {
        if self.client_lost {
            return;
        }
        if (self.emit)(payload).is_err() {
            self.client_lost = true;
        }
    }

    fn result(&mut self, id: &Value, data: Value) {
        self.send(json!({"type": "result", "id": id, "ok": true, "data": data}));
    }

    fn fail(&mut self, id: &Value, code: &str, message: &str) {
        self.send(json!({"type": "error", "id": id, "code": code, "message": message}));
    }

    /// Report a malformed line; it has no id to answer.
    pub fn reject_line(&mut self, message: &str) {
        self.fail(&Value::Null, "InvalidRequest", message);
    }

    // ── dispatch ─────────────────────────────────────────────────────

    pub fn handle(&mut self, request: Value) {
        let id = request.get("id").cloned().unwrap_or(Value::Null);
        let method = request
            .get("method")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let params = request.get("params").cloned().unwrap_or_else(|| json!({}));

        let Some(method) = method else {
            // A request with no method has no handler to reach.
            self.fail(&id, "UnknownMethod", "unknown method None");
            return;
        };

        let outcome = match method.as_str() {
            "device.connect" => self.do_device_connect(&id, &params),
            "device.info" => self.do_device_info(&id),
            "device.close" => self.do_device_close(&id),
            "image.load" => self.do_image_load(&id, &params),
            "image.plan" => self.do_image_plan(&id, &params),
            "flash.start" => self.do_flash_start(&id, &params),
            other => Err(Error::UnknownMethod(format!("unknown method '{other}'"))),
        };
        if let Err(error) = outcome {
            self.fail(&id, error.code(), &error.to_string());
        }
    }

    // ── device ───────────────────────────────────────────────────────

    /// What `device.connect` and `device.info` both answer with.
    ///
    /// `state` is the honest answer (`running`, `bootloader`, `silent`); the
    /// older `bootloader` boolean stays for clients that only know that field,
    /// and is true only when the bootloader itself answered.
    fn device_payload(&self) -> Value {
        let Some(device) = self.device.as_ref() else {
            return json!({"state": "silent", "bootloader": false, "info": Value::Null});
        };
        let state = device.state();
        json!({
            "state": state.label(),
            "bootloader": state == crate::device::DeviceState::Bootloader,
            "info": device.info().map(api::info_json),
        })
    }

    fn do_device_connect(&mut self, id: &Value, params: &Value) -> Result<(), Error> {
        if self.device.is_none() {
            let verbose = params
                .get("verbose")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            self.device = Some((self.connector)(verbose)?);
        }
        let payload = self.device_payload();
        self.result(id, payload);
        Ok(())
    }

    fn do_device_info(&mut self, id: &Value) -> Result<(), Error> {
        if self.device.is_none() {
            return Err(Error::Api("not connected".to_owned()));
        }
        let payload = self.device_payload();
        self.result(id, payload);
        Ok(())
    }

    fn do_device_close(&mut self, id: &Value) -> Result<(), Error> {
        if let Some(mut device) = self.device.take() {
            device.close();
        }
        self.result(id, json!({}));
        Ok(())
    }

    // ── images ───────────────────────────────────────────────────────

    fn do_image_load(&mut self, id: &Value, params: &Value) -> Result<(), Error> {
        let path = params
            .get("path")
            .and_then(Value::as_str)
            .filter(|path| !path.is_empty())
            .ok_or_else(|| Error::InvalidRequest("image.load needs a path".to_owned()))?;
        let image = api::load_image(Path::new(path))?;
        let token = self.new_token("image");
        let mut summary = api::image_summary(&image);
        summary["id"] = json!(token);
        self.images.insert(token, image);
        self.result(id, summary);
        Ok(())
    }

    fn image_for(&self, params: &Value) -> Result<FirmwareImage, Error> {
        let token = params.get("image").and_then(Value::as_str).unwrap_or("");
        self.images
            .get(token)
            .cloned()
            .ok_or_else(|| Error::InvalidRequest(format!("unknown image '{token}'")))
    }

    fn do_image_plan(&mut self, id: &Value, params: &Value) -> Result<(), Error> {
        let device = self
            .device
            .as_ref()
            .ok_or_else(|| Error::Api("not connected".to_owned()))?;
        let image = self.image_for(params)?;
        let plan = device.plan(&image);
        self.result(
            id,
            json!({"blocked": plan.blocked(), "warnings": warnings_json(plan.warnings())}),
        );
        Ok(())
    }

    fn do_flash_start(&mut self, id: &Value, params: &Value) -> Result<(), Error> {
        // Device first: "not connected" outranks a stale image token.
        if self.device.is_none() {
            return Err(Error::Api("not connected".to_owned()));
        }
        let image = self.image_for(params)?;
        // Plan before the device leaves `self`; the plan borrows the image.
        let plan = self
            .device
            .as_ref()
            .expect("device checked above")
            .plan(&image);
        // The device is taken out of `self` for the flash: the progress closure
        // needs the emitter, and both borrow the service.
        let mut device = self.device.take().expect("device checked above");

        let request_id = id.clone();
        let report = {
            let mut progress = |event: &crate::pipeline::FlashEvent| {
                let mut payload = json!({
                    "type": "progress",
                    "id": request_id.clone(),
                    "percent": event.percent,
                    "stage": event.stage.label(),
                    "message": describe_event(event),
                });
                if let Some(segment) = event.segment.as_ref() {
                    payload["segment"] = json!(segment);
                }
                self.send(payload);
            };
            device.flash(plan, Some(&mut progress))
        };
        let discarded_bytes = device.discarded_bytes();
        let report = match report {
            Ok(report) => report,
            Err(error) => {
                // The link is gone: close and drop the handle so the next
                // connect does not reuse a dead device.
                device.close();
                return Err(error);
            }
        };
        self.device = Some(device);

        self.result(id, report_json(&report, discarded_bytes));
        Ok(())
    }
}

fn warnings_json(warnings: &[ImageWarning]) -> Vec<Value> {
    warnings
        .iter()
        .map(|warning| {
            json!({
                "kind": warning.kind,
                "message": warning.message,
                "severity": warning.severity.label(),
            })
        })
        .collect()
}

/// The `flash.start` result payload: machine-readable plus the operator text.
fn report_json(report: &FlashReport, discarded_bytes: usize) -> Value {
    let result = &report.result;
    json!({
        "ok": result.ok,
        "stage": result.stage.label(),
        "reason": result.failure.map(|failure| failure.label()),
        "message": if result.ok {
            Value::Null
        } else {
            json!(describe_failure(report))
        },
        "segment": result.segment.clone(),
        "level": result.level,
        "rom": result.rom.as_ref().map(|rom| crate::framing::to_hex(rom)),
        "info": report.info.as_ref().map(api::info_json),
        "discarded_bytes": discarded_bytes,
        "warnings": warnings_json(&report.warnings),
    })
}

// ── stdio loop ─────────────────────────────────────────────────────────

/// Serve requests until the reader closes or the client goes away.
///
/// The service keeps running after a bad request and after an error; only a
/// dead client ends it, and only between requests, so an in-flight flash is
/// never aborted mid-erase.
pub fn serve<R: BufRead>(reader: R, emit: Emit) -> Service {
    let mut service = Service::new(emit);
    for line in reader.lines() {
        let Ok(line) = line else {
            break;
        };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        match serde_json::from_str::<Value>(line) {
            Ok(value @ Value::Object(_)) => service.handle(value),
            Ok(_) => service.reject_line("request must be an object"),
            Err(error) => service.reject_line(&format!("bad JSON: {error}")),
        }
        if service.client_lost() {
            break;
        }
    }
    service
}

pub fn run_stdio() -> u8 {
    let emit: Emit = Box::new(|payload: Value| {
        let mut stdout = io::stdout().lock();
        writeln!(stdout, "{payload}")?;
        stdout.flush()
    });
    let stdin = io::stdin();
    serve(stdin.lock(), emit);
    0
}
