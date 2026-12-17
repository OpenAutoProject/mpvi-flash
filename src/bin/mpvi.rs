//! `mpvi-flash` — the command line, over the library.
//!
//! `info` talks to a device; `image` reads a container and prints what the
//! pipeline sees; `flash` inspects it with `--dry-run` or writes it with
//! `--write`.
//!
//! Progress goes to stderr; stdout stays parseable (one line per quiet fact).

use std::process::ExitCode;

use mpvi_flash::api;
use mpvi_flash::api::DeviceApi;
use mpvi_flash::container::FirmwareImage;
use mpvi_flash::errors::Error;
use mpvi_flash::pipeline::{FlashEvent, FlashFailure};

const USAGE: &str = "\
mpvi-flash — MPVI USB flasher (Rust port)

Usage:
  mpvi-flash info [--verbose]
      Open the device and print its identity and security level.

  mpvi-flash image <path>
      Parse a firmware container and print the header and segments.
      No device is opened.

  mpvi-flash flash <path> (--dry-run | --write) [--verbose]
      --dry-run prints the plan and stops. --write erases and rewrites the
      device. One of the two is required.

  mpvi-flash service
      NDJSON over stdin/stdout for the Electron front end.

Exit codes: 0 done, 1 failed, 2 usage.
";

fn main() -> ExitCode {
    match run(std::env::args().skip(1).collect()) {
        Ok(code) => ExitCode::from(code),
        Err(message) => {
            eprintln!("mpvi-flash: {message}");
            ExitCode::from(2)
        }
    }
}

fn run(args: Vec<String>) -> Result<u8, String> {
    let Some(command) = args.first().map(String::as_str) else {
        print!("{USAGE}");
        return Ok(0);
    };
    let rest = &args[1..];
    match command {
        "help" | "--help" | "-h" => {
            print!("{USAGE}");
            Ok(0)
        }
        "info" => info(has_flag(rest, "--verbose")),
        "image" => {
            let path = positional(rest)?;
            let image = load(path.as_str())?;
            print_image(&image);
            Ok(0)
        }
        "flash" => {
            let write = has_flag(rest, "--write");
            let dry_run = has_flag(rest, "--dry-run");
            if write && dry_run {
                return Err(format!(
                    "--dry-run and --write are mutually exclusive\n\n{USAGE}"
                ));
            }
            if !write && !dry_run {
                return Err(format!(
                    "choose --dry-run to inspect or --write to flash\n\n{USAGE}"
                ));
            }
            flash(positional(rest)?, dry_run, has_flag(rest, "--verbose"))
        }
        "service" => Ok(mpvi_flash::service::run_stdio()),
        other => Err(format!("unknown command '{other}'\n\n{USAGE}")),
    }
}

fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().any(|arg| arg == flag)
}

fn positional(args: &[String]) -> Result<String, String> {
    args.iter()
        .find(|arg| !arg.starts_with("--"))
        .cloned()
        .ok_or_else(|| format!("missing image path\n\n{USAGE}"))
}

fn load(path: &str) -> Result<FirmwareImage, String> {
    api::load_image(std::path::Path::new(path)).map_err(|error| error.to_string())
}

fn describe(error: Error) -> u8 {
    // Prints the error as operator text.
    eprintln!("mpvi-flash: {error}");
    1
}

// ── info ────────────────────────────────────────────────────────────────

fn info(verbose: bool) -> Result<u8, String> {
    let device = match api::connect(verbose) {
        Ok(device) => device,
        Err(error) => return Ok(describe(error)),
    };
    println!("{}", api::describe_state(device.state()));

    let Some(info) = device.info() else {
        return Ok(1);
    };

    println!("firmware:       {}", info.firmware);
    println!("hardware:       {}", info.hardware);
    println!("serial:         {}", info.serial);
    println!("part number:    {}", info.part_number);
    println!("rom:            {}", api::hex(&info.rom));
    match info.security_level {
        Some(level) => println!("security level: {level}"),
        None => println!("security level: unknown"),
    }
    if device.discarded_bytes() > 0 {
        println!(
            "resync:         {} stale bytes discarded",
            device.discarded_bytes()
        );
    }
    Ok(if info.security_level == Some(0) { 0 } else { 1 })
}

// ── image / dry run ─────────────────────────────────────────────────────

fn print_image(image: &FirmwareImage) {
    let header = &image.header;
    println!("label:          {}", header.label);
    println!("built:          {}", header.built);
    println!("hardware:       {}", header.hardware_version);
    println!("firmware:       {}", header.firmware_version);
    println!("part code:      {}", header.part_code);
    println!("segments:       {}", image.segments.len());
    println!("programmed:     {} bytes", image.total_size());
    println!();
    println!(
        "{:<12} {:>7} {:>10} {:>6} {:>7}",
        "segment", "type", "erase", "blocks", "bytes"
    );
    for segment in &image.segments {
        println!(
            "{:<12} {:>7} {:>10} {:>6} {:>7}",
            segment.kind.name(),
            segment.kind.type_id(),
            segment.erase_payload.len(),
            segment.program_blocks.len(),
            segment.total_size()
        );
    }
}

fn print_plan() {
    let plan = api::flash_plan();
    println!();
    println!("plan:");
    for phase in &plan.phases {
        let action = phase.action();
        println!(
            "  {:<7} {:<16} erase {} ms x{}  program {} ms x{}",
            phase.name,
            action,
            phase.erase_timeout.as_millis(),
            phase.erase_retries,
            phase.program_timeout.as_millis(),
            phase.program_retries
        );
    }
    println!("  final check: {} status tries", plan.final_check);
}

// ── flash ───────────────────────────────────────────────────────────────

fn flash(path: String, dry_run: bool, verbose: bool) -> Result<u8, String> {
    let image = load(&path)?;
    print_image(&image);
    print_plan();

    if dry_run {
        println!();
        println!("dry run: no device opened, nothing written.");
        return Ok(0);
    }

    let mut device = match api::connect(verbose) {
        Ok(device) => device,
        Err(error) => return Ok(describe(error)),
    };
    let plan = device.plan(&image);
    if !plan.warnings().is_empty() {
        println!();
        for warning in plan.warnings() {
            let severity = if warning.blocks() {
                "blocking"
            } else {
                "warning"
            };
            println!("{severity} [{}]: {}", warning.kind, warning.message);
        }
    }

    let mut progress = |event: &FlashEvent| {
        eprintln!("[{:>3}%] {}", event.percent, api::describe_event(event));
    };
    let report = match device.flash(plan, Some(&mut progress)) {
        Ok(report) => report,
        Err(error) => return Ok(describe(error)),
    };

    if report.result.ok {
        println!();
        println!("flashed: security level 0 after the reboot.");
        println!("run `mpvi-flash info` to confirm the device answers.");
        return Ok(0);
    }

    eprintln!();
    eprintln!(
        "flash failed at {} ({}): {}",
        report.result.stage.label(),
        report
            .result
            .failure
            .map(|failure| failure.label())
            .unwrap_or("unknown"),
        api::describe_failure(&report)
    );
    if report.result.failure != Some(FlashFailure::ImageMismatch)
        && report.result.failure != Some(FlashFailure::Unlock)
    {
        eprintln!("recoverable: a device that answers `info` again can be re-flashed.");
    }
    Ok(1)
}
