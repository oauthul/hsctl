use std::{fmt, time::{Duration, Instant}};
use eframe::egui::Context;
use tracing::{info, debug, warn, trace, instrument};
use std::collections::HashMap;
use hidapi::{HidApi, HidDevice};
use clap::{Subcommand};
use crossbeam_channel::{Receiver};
use crate::{Arc, Mutex, ThreadMessage, hardware::Commands::GetBatteryLevel, sleep_ms, ui::GuiDeviceInfo};

pub const USAGE_PAGE: u16 = 0xFF90;
pub const VENDOR_ID: u16 = 0x03F0;
pub const PRODUCT_ID: u16 = 0x0D93;
pub const BATTERY_LEVEL_POS: usize = 7;
pub const DEFAULT_RESP_POS: usize = 4;
pub const COMMAND_POS: usize = 3;
pub const READ_SUCCESS: u8 = 20;
pub const READ_EMPTY: usize = 0;
pub const READ_EMPTY_U8: u8 = 0;

macro_rules! execute {
    ($self:ident, $field:ident, $command:expr) => {
        let $field = $self.query($command, None)?;
        info!("{}: {}", get_field_label(&$field), $field);
        $self.$field = Some($field)
    };

    ($self:ident, $field:ident, $command:expr, $value:expr) => {
        let $field = $self.query($command, $value)?;
        info!("{}: {}", get_field_label(&$field), $field);
        $self.$field = Some($field)
    }
}

macro_rules! try_update_field {
    ($self:ident, $field:ident, $struct:ident, $resp:ident) => {
        if $self.$field != Some($resp) {
            trace!("updating ui field, previous state: {:?}, new state: {:?}", $self.$field, $resp);
            if let Ok(mut locked_struct) = $struct.lock() {
                $self.$field = Some($resp);
                locked_struct.$field = $resp;

            } else {
                return Err(HeadsetError::GuiError)
            }
        } else {
            trace!("field is already up to date! previous state: {:?}, new state: {:?}", $self.$field, $resp);
        }
    };

    ($self:ident, $field:ident, $struct:ident) => {
        trace!("updating ui field state: {:?}", $self.$field);
        if let Ok(mut locked_struct) = $struct.lock() {
            locked_struct.$field = $self.$field.unwrap();

        } else {
            return Err(HeadsetError::GuiError)
        }
    }
}



#[repr(u8)]
#[derive(Debug, Subcommand, PartialEq, Eq, Hash, Clone, Copy)]
pub enum Commands {
    // To set the Noise Gate status use the SetSidetoneStatus command,
    // though it may not do anything as per localized testing and may only modify the Sidetone.

    GetHeadsetStatus = 1,
    GetBatteryLevel = 2,
    GetChargingStatus = 3,
    GetMicrophoneStatus = 5,
    GetSidetoneStatus = 6,
    GetAutoShutdownTime = 7,
    GetSidetoneVolume = 11,
    GetNoiseGateStatus = 13,
    SetSidetoneStatus = 33,
    SetAutoShutdownTime = 34,
    SetSidetoneVolume = 35
}

impl fmt::Display for Commands {
    fn fmt(&self, formatting: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::GetHeadsetStatus => write!(formatting, "Get Headset Status"),
            Self::GetBatteryLevel => write!(formatting, "Get Battery Level"),
            Self::GetChargingStatus => write!(formatting, "Get Charging Status"),
            Self::GetMicrophoneStatus => write!(formatting, "Get Microphone Status"),
            Self::GetSidetoneStatus => write!(formatting, "Get Sidetone Status"),
            Self::GetAutoShutdownTime => write!(formatting, "Get Auto-Shutdown Time"),
            Self::GetSidetoneVolume => write!(formatting, "Get Sidetone Volume"),
            Self::GetNoiseGateStatus => write!(formatting, "Get Noise Gate Status"),
            Self::SetSidetoneStatus => write!(formatting, "Set Sidetone Status"),
            Self::SetAutoShutdownTime => write!(formatting, "Set Auto-Shutdown Time"),
            Self::SetSidetoneVolume => write!(formatting, "Set Sidetone Volume"),
        }
    }
}

impl TryFrom<u8> for Commands {
    type Error = String;
    #[instrument(level = "debug", skip_all)]
    fn try_from(command: u8) -> Result<Self, Self::Error> {
        match command {
            1 => Ok(Self::GetHeadsetStatus),
            2 => Ok(Self::GetBatteryLevel),
            3 => Ok(Self::GetChargingStatus),
            5 => Ok(Self::GetMicrophoneStatus),
            6 => Ok(Self::GetSidetoneStatus),
            7 => Ok(Self::GetAutoShutdownTime),
            11 => Ok(Self::GetSidetoneVolume),
            13 => Ok(Self::GetNoiseGateStatus),
            32 => Ok(Self::GetMicrophoneStatus),
            33 => Ok(Self::SetSidetoneStatus),
            34 => Ok(Self::SetAutoShutdownTime),
            35 => Ok(Self::SetSidetoneVolume),
            _ => Err(format!("no command match for response {} found!", command))
        }

    }
}

impl Commands {
    #[instrument(skip_all)]
    pub fn parse(buf: &[u8; 20]) -> Result<Response, HeadsetError> {
        trace!("parsing buffer: {:?}", buf);

        let command: Commands;
        let command_buf = buf[COMMAND_POS];
        let mut resp: u8 = 0;

        match buf[BATTERY_LEVEL_POS] {
            READ_EMPTY_U8 => resp = buf[DEFAULT_RESP_POS],
            1..=100 => resp = buf[BATTERY_LEVEL_POS],
            _ => ()
        }

        match Self::try_from(command_buf) {
            Ok(command_name) => {
                command = command_name;
                trace!("command found: {:?}", command);
            },
            Err(error) => {
                return Err(HeadsetError::ParseError { msg: error })
            }
        }

        match command {
            Self::GetChargingStatus => match resp {
                1 => Ok(Response::ChargingStatus(true)),
                0 => Ok(Response::ChargingStatus(false)),
                _ => Err(HeadsetError::ParseError { msg: format!("invalid response value: {}", resp) })
            },

            Self::GetHeadsetStatus => match resp {
                1 => Ok(Response::IsActive(true)),
                4 => Ok(Response::IsActive(true)),
                3 => Ok(Response::IsActive(false)),
                _ => Err(HeadsetError::ParseError { msg: format!("invalid response value: {}", resp) })
            },

            Self::GetBatteryLevel => match resp {
                0..=100 => Ok(Response::BatteryLevel(resp)),
                _ => Err(HeadsetError::ParseError { msg: format!("invalid response value: {}", resp) })
            },

            Self::GetMicrophoneStatus => match resp {
                1 => Ok(Response::MicrophoneStatus(false)),
                0 => Ok(Response::MicrophoneStatus(true)),
                _ => Err(HeadsetError::ParseError { msg: format!("invalid response value: {}", resp) })
            },

            Self::GetNoiseGateStatus => match resp {
                1 => Ok(Response::NoiseGateStatus(false)),
                0 => Ok(Response::NoiseGateStatus(true)),
                _ => Err(HeadsetError::ParseError { msg: format!("invalid response value: {}", resp) })
            },

            Self::GetSidetoneStatus => match resp {
                1 => Ok(Response::SidetoneStatus(true)),
                0 => Ok(Response::SidetoneStatus(false)),
                _ => Err(HeadsetError::ParseError { msg: format!("invalid response value: {}", resp) })
            },

            Self::SetSidetoneStatus => match resp {
                1 => Ok(Response::SidetoneStatus(true)),
                0 => Ok(Response::SidetoneStatus(false)),
                _ => Err(HeadsetError::ParseError { msg: format!("invalid response value: {}", resp) })
            },

            Self::GetSidetoneVolume => match resp {
                0..=u8::MAX => Ok(Response::SidetoneVolume(resp)),
            },

            Self::SetSidetoneVolume => match resp {
                0..=u8::MAX => Ok(Response::SidetoneVolume(resp)),
            },

            Self::GetAutoShutdownTime => match resp {
                0..=u8::MAX => Ok(Response::AutoShutdownTime(resp)),
            },

            Self::SetAutoShutdownTime => match resp {
                0..=u8::MAX => Ok(Response::AutoShutdownTime(resp)),
            },

        }

    }
}

#[derive(Debug, PartialEq)]
pub enum HeadsetError {
    Disconnected,
    WriteError,
    ReadError { read: u8 },
    HidApiError { msg: String },
    EmptyHandle,
    FlushError,
    ParseError { msg: String },
    GetContextError,
    GuiError,
    InvalidCommand
}

#[derive(Debug, PartialEq)]
pub enum GuiError {
    LockFail
}

impl fmt::Display for HeadsetError {
    fn fmt(&self, formatting: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Disconnected => write!(formatting, "device disconnected!"),
            Self::WriteError => write!(formatting, "failed to write to device!"),
            Self::ReadError { read } => write!(formatting, "failed to read data! expected: {}, got: {}", READ_SUCCESS, read),
            Self::HidApiError { msg } => write!(formatting, "hidapi error occurred, msg: {}", msg),
            Self::EmptyHandle => write!(formatting, "no matching usb device found!"),
            Self::FlushError => write!(formatting, "failed to flush queue!"),
            Self::ParseError { msg } => write!(formatting, "failed to parse buffer! msg: {}", msg),
            Self::GetContextError => write!(formatting, "failed to get context handle from ui!"),
            Self::GuiError => write!(formatting, "something happened when interacting with the ui!"),
            Self::InvalidCommand => write!(formatting, "got an invalid command!")
        }
    }
}

#[derive(Debug)]
pub struct HeadsetInfo {
    pub handle: HidDevice,
    pub battery_level: Option<Response>,
    pub charging_status: Option<Response>,
    pub headset_status: Option<Response>,
    pub sidetone_status: Option<Response>,
    pub sidetone_volume: Option<Response>,
    pub noisegate_status: Option<Response>,
    pub microphone_status: Option<Response>,
    pub shutdown_time: Option<Response>,
    pub connection_info: Option<ConnectionInfo>
}

#[derive(Debug, Clone)]
pub struct FormattableBusType(hidapi::BusType);

impl PartialEq for FormattableBusType {
    fn eq(&self, other: &Self) -> bool {
        std::mem::discriminant(&self.0) == std::mem::discriminant(&other.0)
    }
}

impl std::fmt::Display for FormattableBusType {
    fn fmt(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self.0 {
            hidapi::BusType::Unknown => write!(formatter, "unknown bus type"),
            hidapi::BusType::Usb => write!(formatter, "Usb"),
            hidapi::BusType::Bluetooth => write!(formatter, "Bluetooth"),
            hidapi::BusType::I2c => write!(formatter, "I2c"),
            hidapi::BusType::Spi => write!(formatter, "Spi")
        }
    }
}

impl std::fmt::Display for ConnectionInfo {
    fn fmt(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(formatter, "{}", self.product_string)?;
        write!(formatter, "{:#X}", self.vendor_id)?;
        write!(formatter, "{:#X}", self.product_id)?;
        write!(formatter, "{}", self.path)?;
        write!(formatter, "{}", self.interface_number)?;
        write!(formatter, "{}", self.bus_type)?;
        write!(formatter, "{:#X}", self.usage)?;
        write!(formatter, "{:#X}", self.usage_page)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FormatToUpperHex(u16);

impl std::fmt::Display for FormatToUpperHex {
    fn fmt(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(formatter, "{:#X}", self.0)
    }
}

impl fmt::UpperHex for FormatToUpperHex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::UpperHex::fmt(&self.0, f)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ConnectionInfo {
    pub product_string: String,
    pub vendor_id: FormatToUpperHex,
    pub product_id: FormatToUpperHex,
    pub path: String,
    pub interface_number: i32,
    pub bus_type: FormattableBusType,
    pub usage: FormatToUpperHex,
    pub usage_page: FormatToUpperHex
}

#[derive(Debug, PartialEq, Copy, Clone)]
pub enum Response {
    Unset,
    BatteryLevel(u8),
    ChargingStatus(bool),
    IsActive(bool),
    AutoShutdownTime(u8),
    SidetoneStatus(bool),
    SidetoneVolume(u8),
    NoiseGateStatus(bool),
    MicrophoneStatus(bool)
}


impl fmt::Display for Response {
    fn fmt(&self, formatting: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Unset => write!(formatting, "n/a"),
            Self::IsActive(activity) => write!(formatting, "{}", if *activity { "active" } else { "inactive" }),
            Self::BatteryLevel(level) => write!(formatting, "{}%", level),
            Self::ChargingStatus(status) => write!(formatting, "{}", if *status { "charging" } else { "not charging" }),
            Self::AutoShutdownTime(time) => write!(formatting, "{} minute(s)", time),
            Self::SidetoneStatus(status) => write!(formatting, "{}", if *status { "active" } else { "inactive" }),
            Self::SidetoneVolume(volume) => write!(formatting, "{}", volume),
            Self::NoiseGateStatus(status) => write!(formatting, "{}", if *status { "on" } else { "off" }),
            Self::MicrophoneStatus(status) => write!(formatting, "{}", if *status { "on" } else { "off" })
        }
    }
}

#[instrument(level = "debug", skip_all)]
pub fn get_field_label(resp: &Response) -> &str {
    match resp {
        Response::Unset => "not available",
        Response::BatteryLevel(_) => "battery level",
        Response::ChargingStatus(_) => "charging status",
        Response::IsActive(_) => "headset status",
        Response::AutoShutdownTime(_) => "auto-shutdown time",
        Response::SidetoneStatus(_) => "sidetone status",
        Response::SidetoneVolume(_) => "sidetone volume",
        Response::NoiseGateStatus(_) => "noisegate status",
        Response::MicrophoneStatus(_) => "microphone status"
    }
}

impl HeadsetInfo {
    #[instrument(skip_all)]
    pub fn new() -> Result<Self, HeadsetError> {
        let mut api = hidapi::HidApi::new()
            .map_err(|error| HeadsetError::HidApiError { msg: error.to_string() })?;

        Ok(Self {
            handle: Self::get_handle(&mut api)?,
            battery_level: None,
            charging_status: None,
            headset_status: None,
            sidetone_status: None,
            sidetone_volume: None,
            noisegate_status: None,
            microphone_status: None,
            shutdown_time: None,
            connection_info: None
        })
    }

    #[instrument(level = "debug", skip_all)]
    pub fn query_device(&mut self, args: &Option<HashMap<Commands, u8>>) -> Result<(), HeadsetError> {
        debug!("arguments to execute: {:?}", args);

        if let Some(args) = args {
            if !args.is_empty() {
                for (command, value) in args {
                    trace!("trying to execute {:?} with param {value}", command);
                    self.query(*command, Some(*value))?;
                }
            }
        }

        execute!(self, battery_level, Commands::GetBatteryLevel);
        execute!(self, headset_status, Commands::GetHeadsetStatus);
        execute!(self, charging_status, Commands::GetChargingStatus);
        execute!(self, microphone_status, Commands::GetMicrophoneStatus);
        execute!(self, shutdown_time, Commands::GetAutoShutdownTime);
        execute!(self, sidetone_status, Commands::GetSidetoneStatus);
        execute!(self, sidetone_volume, Commands::GetSidetoneVolume);
        execute!(self, noisegate_status, Commands::GetNoiseGateStatus);

        Ok(())
    }

    #[instrument(level = "debug", skip_all)]
    pub fn query(&mut self, command: Commands, param: Option<u8>) -> Result<Response, HeadsetError> {
        let mut buf = [0u8; 20];
        let mut timeout: u8 = 0;
        self.execute_command(command, param)?;
        sleep_ms(100);

        loop {
            let read = self.handle.read_timeout(&mut buf, 1000);
            match read {
                Ok(READ_EMPTY) => {
                    trace!("reading no data from device. attempt: #{}", timeout);
                    timeout += 1;
                    if timeout == 2 {
                        trace!("reading {} bytes, device may be disconnected", READ_EMPTY);
                        return Err(HeadsetError::Disconnected)
                    }
                },
                Ok(bytes) => {
                    debug!("read {} bytes", bytes);
                    break
                },
                Err(error) => return Err(HeadsetError::HidApiError { msg: error.to_string() })
            }
        }


        trace!(response = ?buf);
        let resp = Commands::parse(&buf)?;
        sleep_ms(100);
        self.flush_queue(buf)?;

        Ok(resp)
    }

    #[instrument(level = "trace", skip_all)]
    pub fn flush_queue(&self, mut buf: [u8; 20]) -> Result<(), HeadsetError> {
        trace!("attempting to set device to non-blocking mode");

        match self.handle.set_blocking_mode(false) {
            Ok(_) => debug!("set the device to non-blocking mode"),
            Err(error) => {
                warn!("error occurred while setting blocking mode: {}", error);
                return Err(HeadsetError::HidApiError { msg: error.to_string() })
            }
        }

        loop {
            match self.handle.read(&mut buf) {
                Ok(READ_EMPTY) =>
                {
                    trace!(buffer = ?buf);
                    debug!("successfully flushed buffer queue");
                    trace!("attempting to set device to blocking mode");
                    match self.handle.set_blocking_mode(true) {
                        Ok(_) => {
                            debug!("reset the device to blocking mode");
                            trace!("stopping buffer queue flush");
                            break
                        },
                        Err(error) => {
                            warn!("error occurred while setting blocking mode: {}", error);
                            return Err(HeadsetError::HidApiError { msg: error.to_string() })
                        }

                    }
                },
                Ok(bytes) => {
                    trace!(buffer = ?buf, bytes_read = bytes);
                },
                Err(error) => return Err(HeadsetError::HidApiError { msg: error.to_string() })
            }
        }

        Ok(())
    }

    #[instrument(level = "debug", skip_all)]
    pub fn execute_command(&self, command: Commands, value: Option<u8>) -> Result<(), HeadsetError> {
        trace!(command = ?command, value = value, "called execute method");

        let mut buf = [0u8; 20];
        buf[0] = 0x06; // Report ID
        buf[1] = 0xFF; // Constant
        buf[2] = 0xBB; // Constant
        buf[COMMAND_POS] = command as u8;

        if let Some(value) = value {
            buf[DEFAULT_RESP_POS] = value;
        }

        trace!(buffer = ?buf, "sending output report to device");
        match self.handle.send_output_report(&buf) {
            Ok(()) => {
                debug!("successfully wrote command to device");
                sleep_ms(50);
                Ok(())
            }
            Err(error) => {
                Err(HeadsetError::HidApiError { msg: error.to_string() })
            }
        }

    }

    #[instrument(level = "debug", skip_all)]
    pub fn get_handle(api: &mut HidApi) -> Result<HidDevice, HeadsetError> {
        match api.refresh_devices() {
            Ok(_) => trace!("refreshed usb devices"),
            Err(error) => return Err(HeadsetError::HidApiError { msg: error.to_string() })
        }

        let target = api.device_list().find(|&target| {
            target.product_id() == PRODUCT_ID &&
            target.vendor_id() == VENDOR_ID &&
            target.usage_page() == USAGE_PAGE
        });

        match target {
            None => Err(HeadsetError::EmptyHandle),
            Some(target) => match target.open_device(&api) {
                Ok(device) => {
                    debug!("got device handle successfully");
                    Ok(device)
                },
                Err(error) => Err(HeadsetError::HidApiError { msg: error.to_string() }),
            }
        }
    }

    #[instrument(level = "debug", skip_all)]
    pub fn about_device(&mut self) -> Result<(), HeadsetError> {
        debug!("grabbing device information");

        match self.handle.get_device_info() {
            Ok(info) => {
                info!("{:-^60}", " device information from hidapi ");
                info!("{:<27} {}", "product name:", info.product_string().unwrap_or("unknown"));
                info!("{:<27} {:#X} {}", "usage page:", info.usage_page(), if cfg!(unix) { "(inaccurate)" } else { "" });
                info!("{:<27} {:#X} {}", "usage:", info.usage(), if cfg!(unix) { "(inaccurate)" } else { "" });
                info!("{:<27} {:#X}", "vendor id:", info.vendor_id());
                info!("{:<27} {:#X}", "product id:", info.product_id());
                info!("{:<27} {:?}", "connection:", info.bus_type());
                info!("{:<27} {}", "connected interface:", info.interface_number());
                info!("{:<27} {}", "serial number:", info.serial_number().unwrap_or("unknown"));
                info!("{:<27} {}", "path:", info.path().to_str().unwrap_or("unknown"));
                info!("{:-^60}", " end of info ");

                let connection = ConnectionInfo {
                    product_string: format!("{}", info.product_string().unwrap_or("unknown")),
                    vendor_id: FormatToUpperHex(info.vendor_id()),
                    product_id: FormatToUpperHex(info.product_id()),
                    path: format!("{}", info.path().to_str().unwrap_or("unknown")),
                    interface_number: info.interface_number(),
                    bus_type: FormattableBusType(info.bus_type()),
                    usage: FormatToUpperHex(info.usage()),
                    usage_page: FormatToUpperHex(info.usage_page())
                };

                self.connection_info = Some(connection);

                Ok(())
            }
            Err(error) => Err(HeadsetError::HidApiError { msg: error.to_string() })
        }
    }

    #[instrument(level = "debug", skip_all)]
    pub fn send_initialized_data(&mut self, gui_info: &Arc<Mutex<GuiDeviceInfo>>) -> Result<(), HeadsetError> {
        try_update_field!(self, battery_level, gui_info);
        try_update_field!(self, charging_status, gui_info);
        try_update_field!(self, headset_status, gui_info);
        try_update_field!(self, sidetone_status, gui_info);
        try_update_field!(self, sidetone_volume, gui_info);
        try_update_field!(self, noisegate_status, gui_info);
        try_update_field!(self, microphone_status, gui_info);
        try_update_field!(self, shutdown_time, gui_info);

        trace!("updating ui field state: {:?}", &self.connection_info);
        if let Ok(mut locked_struct) = gui_info.lock() {
            locked_struct.connection_info = self.connection_info.clone();
        } else {
            return Err(HeadsetError::GuiError)
        }

        Ok(())
    }

    #[instrument(level = "debug", skip_all)]
    pub fn get_context_handle(&mut self, hardware_rx: Receiver<ThreadMessage>) -> Result<Context, HeadsetError> {
        trace!("attempting to get context handle");

        loop {
            match hardware_rx.recv() {
                Ok(resp) => {
                    trace!("waiting until ui context handle is received..");
                    match resp {
                        ThreadMessage::Context(ctx) => {
                            debug!("got ui context handle");
                            return Ok(ctx)
                        },
                        _ => ()
                    }
                },

                Err(_) => return Err(HeadsetError::GetContextError)
            }
        }
    }

    #[instrument(level = "debug", skip_all)]
    pub fn get_shared_instance(&mut self, hardware_rx: Receiver<ThreadMessage>) -> Arc<Mutex<GuiDeviceInfo>> {
        let gui_info: Arc<Mutex<GuiDeviceInfo>>;

        trace!("attempting to receive ui device info struct from ui thread");
        loop {
            match hardware_rx.recv() {
                Ok(resp) => match resp {
                    ThreadMessage::GuiDeviceStruct(info) => {
                        trace!("received device info struct");
                        gui_info = info;
                        return gui_info
                    },
                    _ => ()
                },
                Err(_) => ()
            }
        }
    }

    pub fn match_request(&mut self, command: Commands, gui_info: &Arc<Mutex<GuiDeviceInfo>>) -> Result<(), HeadsetError> {
        let resp = self.query(command, None)?;

        trace!("trying to identify command and update field for ui");

        match resp {
            Response::Unset => Err(HeadsetError::InvalidCommand),
            Response::BatteryLevel(_) => { try_update_field!(self, battery_level, gui_info, resp); Ok(())},
            Response::ChargingStatus(_) => { try_update_field!(self, charging_status, gui_info, resp); Ok(())},
            Response::IsActive(_) => { try_update_field!(self, headset_status, gui_info, resp); Ok(())},
            Response::AutoShutdownTime(_) => { try_update_field!(self, shutdown_time, gui_info, resp); Ok(())},
            Response::SidetoneStatus(_) => { try_update_field!(self, sidetone_status, gui_info, resp); Ok(())},
            Response::SidetoneVolume(_) => { try_update_field!(self, sidetone_volume, gui_info, resp); Ok(())},
            Response::NoiseGateStatus(_) => { try_update_field!(self, noisegate_status, gui_info, resp); Ok(())},
            Response::MicrophoneStatus(_) => { try_update_field!(self, microphone_status, gui_info, resp); Ok(())}
        }
    }

    pub fn match_set(&mut self, command: Commands, param: Option<u8>, gui_info: &Arc<Mutex<GuiDeviceInfo>>) -> Result<(), HeadsetError> {
        let resp = self.query(command, param)?;

        trace!("trying to identify command and update field for ui");

        match resp {
            Response::Unset => Err(HeadsetError::InvalidCommand),
            Response::BatteryLevel(_) => { try_update_field!(self, battery_level, gui_info, resp); Ok(())},
            Response::ChargingStatus(_) => { try_update_field!(self, charging_status, gui_info, resp); Ok(())},
            Response::IsActive(_) => { try_update_field!(self, headset_status, gui_info, resp); Ok(())},
            Response::AutoShutdownTime(_) => { try_update_field!(self, shutdown_time, gui_info, resp); Ok(())},
            Response::SidetoneStatus(_) => { try_update_field!(self, sidetone_status, gui_info, resp); Ok(())},
            Response::SidetoneVolume(_) => { try_update_field!(self, sidetone_volume, gui_info, resp); Ok(())},
            Response::NoiseGateStatus(_) => { try_update_field!(self, noisegate_status, gui_info, resp); Ok(())},
            Response::MicrophoneStatus(_) => { try_update_field!(self, microphone_status, gui_info, resp); Ok(())}
        }
    }

    #[instrument(level = "debug", skip_all)]
    pub fn listen_for_updates(&mut self, hardware_rx: Receiver<ThreadMessage>) -> Result<(), HeadsetError> {
        let mut buf = [0u8; 20];

        let context: Context = self.get_context_handle(hardware_rx.clone())?;
        let gui_info: Arc<Mutex<GuiDeviceInfo>> = self.get_shared_instance(hardware_rx.clone());

        self.send_initialized_data(&gui_info)?;

        context.request_repaint();

        let mut current_time = Instant::now();
        let mut refresh_timeout: u64 = 5;
        let mut should_poll: bool = false;

        trace!("auto-refresh state: {}, auto-refresh timeout: {} secs", should_poll, refresh_timeout);
        info!("starting background listener");

        loop {
            match self.handle.read_timeout(&mut buf, 20) {
                Ok(READ_EMPTY) => (),
                Ok(_) => {
                    trace!("started command parsing request");
                    if let Ok(resp) = Commands::parse(&buf) {
                        info!("{}: {resp}", get_field_label(&resp));

                        match resp {
                            Response::Unset => (),
                            Response::BatteryLevel(_) => { try_update_field!(self, battery_level, gui_info, resp); },
                            Response::ChargingStatus(_) => { try_update_field!(self, charging_status, gui_info, resp); },
                            Response::IsActive(_) => { try_update_field!(self, headset_status, gui_info, resp); },
                            Response::AutoShutdownTime(_) => { try_update_field!(self, shutdown_time, gui_info, resp); },
                            Response::SidetoneStatus(_) => { try_update_field!(self, sidetone_status, gui_info, resp); },
                            Response::SidetoneVolume(_) => { try_update_field!(self, sidetone_volume, gui_info, resp); },
                            Response::NoiseGateStatus(_) => { try_update_field!(self, noisegate_status, gui_info, resp); },
                            Response::MicrophoneStatus(_) => { try_update_field!(self, microphone_status, gui_info, resp); }
                        }

                    }
                    context.request_repaint();
                    buf = [0u8; 20];
                },
                Err(error) => {
                    return Err(HeadsetError::HidApiError { msg: error.to_string() })
                }
            }

            match hardware_rx.try_recv() {
                Ok(ui_command) => match ui_command {
                    ThreadMessage::Request(command) => {
                        trace!("got a request command for {:?} from gui thread", command);
                        self.match_request(command, &gui_info)?;
                    },
                    ThreadMessage::Set { command, param } => {
                        trace!("got a set command for {:?}, with param {:?} from gui thread", command, param);
                        self.match_set(command, param, &gui_info)?;
                    },
                    ThreadMessage::RefreshTimeout { poll, timeout } => {
                        if should_poll != poll {
                            match poll {
                                true => trace!("enabling auto-refresh"),
                                false => trace!("disabling auto-refresh")
                            }
                            should_poll = poll;
                        }
                        if refresh_timeout != timeout {
                            trace!("got a command to change refresh timeout from {} to {} from gui thread", refresh_timeout, timeout);
                            refresh_timeout = timeout;
                            trace!("updated timeout to {}", refresh_timeout);
                        }
                    }
                    _ => (),
                },
                Err(_) => ()
            }

            if current_time.elapsed() >= Duration::from_secs(refresh_timeout) &&
            self.charging_status == Some(Response::ChargingStatus(true)) &&
            should_poll == true {
                current_time = Instant::now();
                self.match_request(GetBatteryLevel, &gui_info)?;
            }
        }
    }
}