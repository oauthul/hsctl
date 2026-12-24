use std::fmt;
use eframe::{UserEvent, egui::{self, Color32, Context, Ui}};
use tracing::{warn, trace, instrument};
use crate::{Arc, Mutex, ThreadMessage, hardware::{Commands, ConnectionInfo, Response::{self, Unset}, get_field_label}};
use crossbeam_channel::{Sender, Receiver};
use winit::event_loop::{ControlFlow, EventLoop};

fn new_rich_text(string: &str, size: f32) -> egui::RichText {
    egui::RichText::new(string).size(size)
}

fn new_text(string: &str, size: f32) -> egui::WidgetText {
    egui::WidgetText::Text(format!("{}", string)).size(size)
}

fn format_resp(resp: Response, size: f32) -> egui::WidgetText {
    egui::WidgetText::Text(format!("{resp}")).size(size)
}

fn field_label(resp: Response, size: f32) -> egui::WidgetText {
    egui::WidgetText::Text(format!("{}:", get_field_label(&resp))).size(size)
}

fn send_context(context: Context, sender: Sender<ThreadMessage>) -> Result<(), ()> {
    sender.clone().send(ThreadMessage::Context(context)).unwrap();

    Ok(())
}

fn convert_battery_to_float(battery_resp: Response) -> f32 {
    match battery_resp {
        Response::BatteryLevel(level) => {
            let mut temp: f32 = (level).into();
            temp = temp / 100.0;
            return temp
        },
        _ => 0.00
    }
}

pub struct ThreadChannel {
    pub sender: Option<Sender<ThreadMessage>>,
    pub receiver: Option<Receiver<ThreadMessage>>
}

impl Default for ThreadChannel {
    fn default() -> Self {
        Self {
            sender: None,
            receiver: None
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct GuiDeviceInfo {
    pub battery_level: Response,
    pub charging_status: Response,
    pub headset_status: Response,
    pub sidetone_status: Response,
    pub sidetone_volume: Response,
    pub noisegate_status: Response,
    pub microphone_status: Response,
    pub shutdown_time: Response,
    pub connection_info: Option<ConnectionInfo>
}

impl Default for GuiDeviceInfo {
    fn default() -> Self {
        Self {
            battery_level: Response::Unset,
            charging_status: Response::Unset,
            headset_status: Response::Unset,
            sidetone_status: Response::Unset,
            sidetone_volume: Response::Unset,
            noisegate_status: Response::Unset,
            microphone_status: Response::Unset,
            shutdown_time: Response::Unset,
            connection_info: None
        }
    }
}

pub struct State {
    is_synced: bool,
    debug_mode: bool,
    progressbar_color: Color32,
    should_poll: bool,
    autorefresh_settings: bool,
    selected_command: Commands,
    request_menu: bool,
    refresh_sec: u64,
    refresh_min: u64
}

impl Default for State {
    fn default() -> Self {
        Self {
            is_synced: false,
            debug_mode: false,
            should_poll: false,
            progressbar_color: Color32::from_rgb(51, 128, 42),
            autorefresh_settings: false,
            selected_command: Commands::GetBatteryLevel,
            request_menu: false,
            refresh_sec: 5,
            refresh_min: 0
        }
    }
}

impl fmt::Display for State {
    fn fmt(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        write!(formatter, "{}", if self.is_synced { "synchronized" } else { "unsynchronized" })
    }
}

pub struct EguiOsType(egui::os::OperatingSystem);

impl fmt::Display for EguiOsType {
    fn fmt(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        match self.0 {
            egui::os::OperatingSystem::Nix => write!(formatter, "nix"),
            egui::os::OperatingSystem::Mac => write!(formatter, "macos"),
            egui::os::OperatingSystem::Windows => write!(formatter, "windows"),
            egui::os::OperatingSystem::Unknown => write!(formatter, "unknown system!"),
            _ => Ok(())
        }
    }
}

pub struct Gui {
    channels: ThreadChannel,
    device: Arc<Mutex<GuiDeviceInfo>>,
    state: State,
    cached: GuiDeviceInfo
}

fn build_event_loop() -> Result<EventLoop<UserEvent>, winit::error::EventLoopError> {
    let mut builder = EventLoop::<UserEvent>::with_user_event();

    #[cfg(target_os = "linux")]
    {
        use winit::platform::x11::EventLoopBuilderExtX11;

        let has_x11 = std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty());
        if has_x11 {
            trace!("x11 display variable found! using x11 is possible");
        }

        let native = std::env::var_os("HSCTL_WAYLAND").is_some();
        if native {
            trace!("wayland environment variable is set! using wayland instead of x11");
        }

        if !native && has_x11 {
            trace!("using x11 to render the gui!");
            builder.with_x11();
        }
    }

    builder.build()
}

pub fn main(gui_tx: Sender<ThreadMessage>, gui_rx: Receiver<ThreadMessage>) -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([900.0, 400.0]),
        ..Default::default()
    };

    
    let eventloop = build_event_loop()?;
    eventloop.set_control_flow(ControlFlow::Wait);

    let mut winit_app = eframe::create_native(
        "hsctl",
        options,
        Box::new(|cc| {
            Ok(Box::new(Gui::new(cc, gui_tx, gui_rx)))
        }),
        &eventloop
    );

    eventloop.run_app(&mut winit_app)?;

    Ok(())
}

fn send_synchonized_struct(device: &Arc<Mutex<GuiDeviceInfo>>, gui_tx: Sender<ThreadMessage>) -> Result<(), String> {
    match gui_tx.send(ThreadMessage::GuiDeviceStruct(device.clone())) {
            Ok(_) => Ok(()),
            Err(err) => Err(format!("{:?}", err.into_inner()))
    }
}  

impl Gui {
    #[instrument(level = "debug", skip_all)]
    fn new(cc: &eframe::CreationContext<'_>, gui_tx: Sender<ThreadMessage>, gui_rx: Receiver<ThreadMessage>) -> Self {
        let device: Arc<Mutex<GuiDeviceInfo>> = Arc::new(Mutex::new(GuiDeviceInfo::default()));
        let state: State = State::default();
        let cached_state: GuiDeviceInfo = GuiDeviceInfo::default();

        let context: eframe::egui::Context = cc.egui_ctx.clone();
        if let Ok(_) = send_context(context, gui_tx.clone()) {
            trace!("sent context handle to worker thread")
        }

        if let Ok(_) = send_synchonized_struct(&device, gui_tx.clone()) {
            trace!("sent gui struct to worker thread")
        }
        
        Self {
            channels: ThreadChannel {
                sender: Some(gui_tx),
                receiver: Some(gui_rx)
            },
            device: device,
            state: state,
            cached: cached_state
        }
    }

    fn print_device_info(&self, ui: &mut Ui) -> () {
        ui.label(field_label(self.cached.battery_level, 16.0));
        ui.label(format_resp(self.cached.battery_level, 16.0).strong());
        ui.end_row();

        ui.label(field_label(self.cached.charging_status, 16.0));
        ui.label(format_resp(self.cached.charging_status, 16.0).strong());
        ui.end_row();

        ui.label(field_label(self.cached.headset_status, 16.0));
        ui.label(format_resp(self.cached.headset_status, 16.0).strong());
        ui.end_row();

        ui.label(field_label(self.cached.shutdown_time, 16.0));
        ui.label(format_resp(self.cached.shutdown_time, 16.0).strong());
        ui.end_row();

        ui.label(field_label(self.cached.sidetone_status, 16.0));
        ui.label(format_resp(self.cached.sidetone_status, 16.0).strong());
        ui.end_row();

        ui.label(field_label(self.cached.sidetone_volume, 16.0));
        ui.label(format_resp(self.cached.sidetone_volume, 16.0).strong());
        ui.end_row();

        ui.label(field_label(self.cached.noisegate_status, 16.0));
        ui.label(format_resp(self.cached.noisegate_status, 16.0).strong());
        ui.end_row();

        ui.label(field_label(self.cached.microphone_status, 16.0));
        ui.label(format_resp(self.cached.microphone_status, 16.0).strong());
        ui.end_row();
    }

    fn print_connection_info(&self, ui: &mut Ui) -> () {
        ui.label("product string:");
        ui.label(self.cached.connection_info.as_ref().unwrap().product_string.clone());
        ui.end_row();

        ui.label("vendor id:");
        ui.label(format!("{}", self.cached.connection_info.as_ref().unwrap().vendor_id));
        ui.end_row();

        ui.label("product id:");
        ui.label(format!("{}", self.cached.connection_info.as_ref().unwrap().product_id));
        ui.end_row();

        ui.label("usage:");
        ui.label(format!("{}", self.cached.connection_info.as_ref().unwrap().usage));
        ui.end_row();

        ui.label("usage page:");
        ui.label(format!("{}", self.cached.connection_info.as_ref().unwrap().usage_page));
        ui.end_row();

        ui.label("bus type:");
        ui.label(format!("{}", self.cached.connection_info.as_ref().unwrap().bus_type));
        ui.end_row();

        ui.label("interface number:");
        ui.label(format!("{}", self.cached.connection_info.as_ref().unwrap().interface_number));
        ui.end_row();

        ui.label("path:");
        ui.label(format!("{}", self.cached.connection_info.as_ref().unwrap().path));
        ui.end_row();
    }
  
}

impl eframe::App for Gui {
    #[instrument(level = "debug", skip_all)]
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        if let Ok(snapshot) = self.device.try_lock() {
            self.cached = snapshot.clone();
        }

        egui::Panel::top("top_panel").show(ui, |ui| {
            egui::MenuBar::new().ui(ui, |ui| {
                ui.menu_button("File", |ui| {
                    if ui.button("Close").clicked() {
                        ui.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                });

                ui.menu_button("Debug", |ui| {
                    ui.checkbox(&mut self.state.debug_mode, "Enable egui Debugging Window");
                });

                ui.menu_button("View", |ui| {
                    if ui.button("Auto-Refresh Settings").clicked() {
                        if self.state.autorefresh_settings {
                            trace!("changing auto-refresh settings window to close");
                            self.state.autorefresh_settings = false;
                        } else {
                            trace!("changing auto-refresh settings window to open");
                            self.state.autorefresh_settings = true;
                        }
                    }
                });

                if ui.button("Request").clicked() {
                    if self.state.request_menu {
                        trace!("changing request menu window to close");
                        self.state.request_menu = false;    
                    } else {
                        trace!("changing request menu window to open");
                        self.state.request_menu = true;
                    }
                }
            });
        });

        if self.state.request_menu {
            let context = ui.ctx();
            egui::Window::new("Request Menu").open(&mut self.state.request_menu).show(context, |ui| {
                ui.vertical_centered(|ui| {
                    ui.label(new_text("request to update a field", 15.0));
                    let before = self.state.selected_command;
                    egui::ComboBox::from_id_salt("request_menu")
                        .selected_text(new_text("Command", 12.0))
                        .width(175.0)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut self.state.selected_command, Commands::GetBatteryLevel, "Battery Level");
                            ui.selectable_value(&mut self.state.selected_command, Commands::GetMicrophoneStatus, "Microphone Status");
                            ui.selectable_value(&mut self.state.selected_command, Commands::GetAutoShutdownTime, "Auto-Shutdown Time");
                            ui.selectable_value(&mut self.state.selected_command, Commands::GetChargingStatus, "Charging Status");
                            ui.selectable_value(&mut self.state.selected_command, Commands::GetNoiseGateStatus, "Noise Gate Status");
                            ui.selectable_value(&mut self.state.selected_command, Commands::GetSidetoneStatus, "Sidetone Status");
                            ui.selectable_value(&mut self.state.selected_command, Commands::GetSidetoneVolume, "Sidetone Volume");
                        }
                    );
                    ui.label(new_text(&format!("selected command: {}", self.state.selected_command), 12.0));
                    if self.state.selected_command != before {
                        trace!("selected command: {:?}", self.state.selected_command);
                    }
                    if ui.button("Request!").clicked() {
                        if let Some(ref sender) = self.channels.sender {
                            trace!("attempting to request device. want to: {}", self.state.selected_command);
                            sender.send(ThreadMessage::Request(self.state.selected_command)).unwrap();
                        }
                    }
                })
            });
        }

        if self.state.debug_mode {
            let context = ui.ctx();
            egui::Window::new("Debug").show(context, |ui| { context.inspection_ui(ui); });
        }

        if self.state.autorefresh_settings {
            let context = ui.ctx();
            egui::Window::new("Auto-Refresh Settings").open(&mut self.state.autorefresh_settings).show(context, |ui| {
                let checkbox = ui.checkbox(&mut self.state.should_poll, "auto-refresh battery when charging");
                let min = self.state.refresh_min * 60;
                let secs = self.state.refresh_sec;
                let total_secs = min + secs;

                if checkbox.clicked()  && self.state.should_poll {
                    trace!("auto-refresh checkbox clicked!");
                    if let Some(ref sender) = self.channels.sender {
                        trace!("attempting to change auto-refresh state to true with timeout {total_secs}!");
                        sender.send(ThreadMessage::RefreshTimeout { poll: true, timeout: total_secs }).unwrap();
                    }
                } else if checkbox.clicked() && !self.state.should_poll {
                    trace!("auto-refresh checkbox clicked!");
                    if let Some(ref sender) = self.channels.sender {
                        trace!("attempting to change auto-refresh state to false with timeout {total_secs}!");
                        sender.send(ThreadMessage::RefreshTimeout { poll: false, timeout: total_secs }).unwrap();
                    }
                }

                if self.state.should_poll {
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::TOP), |ui| {
                        ui.add(egui::DragValue::new(&mut self.state.refresh_min).speed(0.1).range(0..=59));
                        ui.label(new_text("min", 15.0));
                        ui.add(egui::DragValue::new(&mut self.state.refresh_sec).speed(0.1).range(0..=59));
                        ui.label(new_text("sec", 15.0));
                    });

                    if ui.add(egui::Button::new("update the refresh interval")).clicked() {
                        trace!("updating battery auto-refresh interval to: {} secs ({} min(s) and {} sec(s))", total_secs, 
                                                                                                self.state.refresh_min,
                                                                                                self.state.refresh_sec);
                                    
                        if let Some(ref sender) = self.channels.sender {
                            sender.send(ThreadMessage::RefreshTimeout { poll: true, timeout: total_secs }).unwrap();
                        }
                    }

                    if self.cached.charging_status == Response::ChargingStatus(true) {
                        ui.label(new_text("battery is being auto-refreshed!", 15.0));
                    }
                }
            });
        }

        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                if self.cached.charging_status != Response::ChargingStatus(true) {
                    match self.cached.battery_level {
                        Response::BatteryLevel(80..=100) => self.state.progressbar_color = Color32::from_rgb(88, 186, 26),
                        Response::BatteryLevel(60..=79) => self.state.progressbar_color = Color32::from_rgb(148, 191, 25),
                        Response::BatteryLevel(40..=59) => self.state.progressbar_color = Color32::from_rgb(201, 143, 31),
                        Response::BatteryLevel(20..=39) => self.state.progressbar_color = Color32::from_rgb(223, 97, 42),
                        Response::BatteryLevel(0..=19) => self.state.progressbar_color = Color32::from_rgb(210, 26, 26),
                        _ => ()
                    }
                } else {
                    self.state.progressbar_color = Color32::from_rgb(255, 203, 0)
                }
            
                ui.add_space(5.0);

                ui.label(egui::WidgetText::concat(
                    ui,
                    [
                        new_rich_text("current device state: ", 15.0).strong(),
                        match self.state.is_synced {
                            true => new_rich_text(&format!("{}", self.state), 15.0).color(egui::Color32::from_rgb(24, 195, 24)),
                            false => new_rich_text(&format!("{}", self.state), 15.0).color(egui::Color32::DARK_RED)
                        },
                    ]
                ));

                if self.cached == GuiDeviceInfo::default() {
                    ui.add_space(10.0);
                    ui.label(new_text("device information currently not in sync", 20.0).weak());
                } else {
                    if self.state.is_synced == false {
                        self.state.is_synced = true;
                    }
                    ui.add_space(10.0);

                    ui.label(new_text("battery level", 15.0));
                    ui.add(egui::ProgressBar::new(convert_battery_to_float(self.cached.battery_level))
                            .desired_width(250.0)
                            .desired_height(22.0)
                            .fill(self.state.progressbar_color));
                    
                    ui.add_space(10.0);

                     egui::CollapsingHeader::new(new_text("device information", 20.0))
                    .default_open(true)
                    .show(ui, |ui| {
                        egui::Grid::new("device_info_grid").show(ui, |ui| {
                            self.print_device_info(ui);
                        });
                    });
                }

                if self.state.is_synced == true {
                    egui::CollapsingHeader::new(new_text("connection information", 20.0))
                    .default_open(false)
                    .show(ui, |ui| {
                        egui::Grid::new("connection_info_grid").show(ui, |ui| {
                            self.print_connection_info(ui);
                        });
                    });
                }


                ui.with_layout(egui::Layout::left_to_right(egui::Align::BOTTOM), |ui| {
                    ui.hyperlink_to("hsctl repository", "https://www.github.com/oauthul/hsctl");
                    ui.label(new_text(&format!("detected system: {}", EguiOsType(ui.ctx().os())), 12.0).weak());
                });
            });
        });
    }
}