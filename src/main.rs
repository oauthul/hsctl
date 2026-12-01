mod hardware;
mod ui;

use crossbeam_channel::{unbounded};
use eframe::egui::Context;
use tracing::{info, debug, error, warn, trace, Level, subscriber, instrument};
use tracing_subscriber::{EnvFilter, fmt, prelude::*, registry::Registry};
use hardware::{HeadsetInfo, HeadsetError, Commands};
use ui::GuiDeviceInfo;
use std::thread::{sleep, spawn};
use std::time::Duration;
use std::sync::{Arc, Mutex};
use std::collections::HashMap;
use clap::{command, Arg, value_parser};

pub fn sleep_ms(ms: u64) {
    sleep(Duration::from_millis(ms))
}

pub fn sleep_sec(sec: u64) {
    sleep(Duration::from_secs(sec))
}

#[derive(Debug)]
enum ThreadMessage {
    HeadsetResponse(hardware::Response),
    Request(hardware::Commands),
    Ready,
    Set { command: hardware::Commands, param: Option<u8> },
    Context(Context),
    GuiDeviceStruct(Arc<Mutex<GuiDeviceInfo>>),
    ConnectionInfo(hardware::ConnectionInfo)
}


#[instrument(level = "debug", skip_all)]
fn init_device(arguments: &Option<HashMap<Commands, u8>>) -> Result<HeadsetInfo, HeadsetError> {
    let mut device = HeadsetInfo::new()?;

    device.about_device()?;
    device.query_device(&arguments)?;
    debug!("successfully queried device");

    info!("successfully initialized device!");
    Ok(device)
}

#[instrument(level = "debug", skip_all)]
fn logger_setup() {
    let formatter = fmt::layer()
                    .with_thread_names(true)
                    .with_target(false);

    let environment = EnvFilter::builder().with_default_directive(Level::INFO.into())
                                        .from_env_lossy()
                                        .add_directive("smithay_clipboard=off".parse().unwrap())
                                        .add_directive("calloop_wayland_source=off".parse().unwrap())
                                        .add_directive("calloop=off".parse().unwrap())
                                        .add_directive("winit=off".parse().unwrap());
    
    let level_hint = environment.max_level_hint();

    let subscriber = Registry::default()
                            .with(formatter)
                            .with(environment);

    let logging = subscriber::set_global_default(subscriber);

    match logging {
        Ok(_) => if let Some(level) = level_hint {
            println!("logging enabled");
            debug!("disabled scopes: smithay_clipboard, calloop_wayland_source, calloop, winit");
            debug!("current verbosity level: {}", level);
            if cfg!(unix) { warn!("unix system detected, device information may be inaccurate") }
        },
        Err(error) => eprintln!("failed to initialize logging: {}", error)
    }
}

fn check_arguments() -> Option<HashMap<Commands, u8>> {
    let commands = clap::Command::new("hsctl")
    .about("A lightweight, cross-platform and performant headset monitoring and management application built in Rust.")
    .version("1.0.0")
    .args([
        Arg::new("auto-shutdown")
        .long("auto-shutdown")
        .value_parser(value_parser!(u8))
        .required(false),

        Arg::new("noisegate-status")
        .long("noisegate-status")
        .value_parser(value_parser!(bool))
        .required(false),

        Arg::new("sidetone-volume")
        .long("sidetone-volume")
        .value_parser(value_parser!(u8))
        .required(false),

        Arg::new("sidetone-status")
        .long("sidetone-status")
        .value_parser(value_parser!(bool))
        .required(false),
    ]);
    let arguments = commands.get_matches();

    let mut hash: HashMap<Commands, u8> = HashMap::new();

    if let Some(shutdown) = arguments.get_one::<u8>("auto-shutdown") {
        hash.insert(Commands::SetAutoShutdownTime, *shutdown);
    }
    if let Some(volume) = arguments.get_one::<u8>("sidetone-volume") {
        hash.insert(Commands::SetSidetoneVolume, *volume);
    }
    if let Some(status) = arguments.get_one::<bool>("noisegate-status") {
        hash.insert(Commands::SetSidetoneStatus, *status as u8);
    }
    if let Some(status) = arguments.get_one::<bool>("sidetone-status") {
        hash.insert(Commands::SetSidetoneStatus, *status as u8);
    }

    if hash.len() > 0 {
        Some(hash)
    } else {
        None
    }
}

#[instrument(level = "debug", skip_all)]
fn main() { 
    logger_setup();
    
    let hash = check_arguments();
    
    let (hardware_tx, gui_rx) = unbounded::<ThreadMessage>();
    let (gui_tx, hardware_rx) = unbounded::<ThreadMessage>();

    spawn(move || {
        let mut retry_count: u8 = 0;
        let mut retry_sec: u64;

        'attempt_init: loop {
            trace!("trying to initialize headset...");

            let mut device = match init_device(&hash) {
                Ok(device) => {
                    retry_count = 0;
                    device
                },
                Err(error) => {
                    retry_sec = match retry_count {
                        0..=4 => 2,
                        5..=9 => 5,
                        10..=20 => 10,
                        _ => 60
                    };
                    error!("device initialization failed!");
                    error!("reason: {}, attempt: #{}", error, retry_count);
                    trace!("delay until next attempt: {} sec(s)", retry_sec);
                    sleep_sec(retry_sec);
                    retry_count = retry_count.saturating_add(1);

                    continue 'attempt_init;
                }
            };

            info!("device ready!");
            if let Err(error) = device.listen_for_updates(hardware_tx.clone(), hardware_rx.clone()) {
                error!("{} attempting to re-initialize device...", error);
            }

            sleep_sec(2);
        }
    });

    let _ = ui::main(gui_tx, gui_rx);
}