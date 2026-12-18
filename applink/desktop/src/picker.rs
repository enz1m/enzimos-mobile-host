//! The picker: pair with the phone once, then its apps as a grid; a click opens the app in its
//! own window (another process: `enzim-applink --open …`).

use enzui_core::theme_file::integration::{ThemeEvent, ThemeIntegration};
use enzui_widgets::app_shell::{ShellLayout, enz_app_shell};
use enzui_widgets::button::{ButtonKind, enz_button};
use enzui_widgets::search_field::enz_search_field;
use enzui_widgets::surface::enz_surface;
use enzui_widgets::text::{TextSize, TextTone, enz_text};
use enzui_widgets::text_field::enz_text_field_owned;
use enzui_widgets::title_bar::enz_title_bar;
use enzui_widgets::title_bar_gesture::WindowCommand;
use iced::widget::{Space, button, column, container, image, row, scrollable, sensor};
use iced::{Alignment, Element, Length, Size, Subscription, Task};

use crate::link::{self, Config, PhoneApp};

#[derive(Clone, Debug)]
pub enum Message {
    Theme(Box<ThemeEvent>),
    Launched,
    Host(String),
    Code(String),
    Connect,
    Paired(Result<(String, String, String), String>),
    Found(Vec<(String, String)>),
    Load,
    Loaded(Result<Vec<PhoneApp>, String>),
    Search(String),
    Open(usize),
    Repair,
    Width(Size),
    ToggleMenu,
    CloseMenu,
    Close,
    Window(WindowCommand),
    Test,
}

struct App {
    label: String,
    component: String,
    icon: Option<image::Handle>,
}

pub struct Picker {
    themes: ThemeIntegration,
    desktop: enzui_widgets::single_instance::SingleInstance,
    cfg: Config,
    pairing: bool,
    host: String,
    code: String,
    note: String,
    busy: bool,
    apps: Vec<App>,
    search: String,
    width: f32,
    menu_open: bool,
    test: Option<crate::devshot::Clock>,
}

fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> impl std::future::Future<Output = T> {
    async move { tokio::task::spawn_blocking(f).await.expect("worker") }
}

impl Picker {
    fn new() -> (Self, Task<Message>) {
        let (themes, theme_task) = ThemeIntegration::boot();
        let cfg = Config::load();
        let pairing = !cfg.paired();
        let mut app = Self {
            themes,
            desktop: enzui_widgets::single_instance::SingleInstance::standalone(),
            host: cfg.host.clone(),
            code: String::new(),
            cfg,
            pairing,
            note: String::new(),
            busy: false,
            apps: Vec::new(),
            search: String::new(),
            width: 560.0,
            menu_open: false,
            test: crate::devshot::dir().map(|_| crate::devshot::Clock::new()),
        };
        let first = if pairing { app.discover() } else { app.load() };
        (app, Task::batch([theme_task.map(|e| Message::Theme(Box::new(e))), first]))
    }

    fn discover(&mut self) -> Task<Message> {
        let last = self.cfg.host.clone();
        Task::perform(blocking(move || link::discover(&last)), Message::Found)
    }

    fn load(&mut self) -> Task<Message> {
        self.busy = true;
        self.note = format!("Loading apps from {}…", if self.cfg.name.is_empty() { "your phone" } else { &self.cfg.name });
        let (host, token) = (self.cfg.host.clone(), self.cfg.token.clone());
        Task::perform(blocking(move || link::list(&host, &token)), Message::Loaded)
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Theme(e) => return self.themes.update(*e).map(|e| Message::Theme(Box::new(e))),
            Message::Launched => return self.desktop.drain(None).1,
            Message::Host(h) => self.host = h,
            Message::Code(c) => self.code = c.chars().filter(char::is_ascii_digit).take(12).collect(),
            Message::Connect => {
                let (host, code) = (self.host.trim().to_owned(), self.code.trim().to_owned());
                if host.is_empty() || code.is_empty() {
                    self.note = "Enter the phone's address and its pairing code".into();
                    return Task::none();
                }
                self.busy = true;
                self.note = "Connecting…".into();
                return Task::perform(
                    blocking(move || link::hello(&host, &code).map(|name| (host, code, name))),
                    Message::Paired,
                );
            }
            Message::Paired(r) => {
                self.busy = false;
                match r {
                    Ok((host, token, name)) => {
                        self.cfg.host = host;
                        self.cfg.token = token;
                        self.cfg.name = name;
                        self.cfg.save();
                        self.pairing = false;
                        self.code.clear();
                        return self.load();
                    }
                    Err(e) => self.note = format!("Couldn't connect: {e}"),
                }
            }
            Message::Found(found) => {
                if let Some((ip, _)) = found.first()
                    && self.host.trim().is_empty()
                {
                    self.host = ip.clone();
                }
            }
            Message::Load => return self.load(),
            Message::Loaded(r) => {
                self.busy = false;
                match r {
                    Ok(apps) => {
                        use base64::Engine;
                        self.apps = apps
                            .into_iter()
                            .map(|a| App {
                                icon: base64::engine::general_purpose::STANDARD
                                    .decode(a.icon.as_bytes())
                                    .ok()
                                    .filter(|b| !b.is_empty())
                                    .map(image::Handle::from_bytes),
                                label: a.label,
                                component: a.component,
                            })
                            .collect();
                        self.note = format!(
                            "{} apps on {} · click one to open it in a window",
                            self.apps.len(),
                            if self.cfg.name.is_empty() { "your phone" } else { &self.cfg.name }
                        );
                    }
                    Err(e) => {
                        self.note = format!("Couldn't reach the phone ({e}). Is App Link on? Settings → Connected Devices.");
                    }
                }
            }
            Message::Search(s) => self.search = s,
            Message::Open(i) => {
                if let Some(a) = self.apps.get(i)
                    && let Ok(exe) = std::env::current_exe()
                {
                    let _ = std::process::Command::new(exe)
                        .args(["--open", &a.component, "--label", &a.label])
                        .stdin(std::process::Stdio::null())
                        .spawn();
                }
            }
            Message::Repair => {
                self.menu_open = false;
                self.pairing = true;
                self.note.clear();
                self.host = self.cfg.host.clone();
                return self.discover();
            }
            Message::Width(s) => self.width = s.width,
            Message::ToggleMenu => self.menu_open = !self.menu_open,
            Message::CloseMenu => self.menu_open = false,
            Message::Window(WindowCommand::Close) | Message::Close => return iced::exit(),
            Message::Window(cmd) => {
                return iced::window::latest().then(move |id| id.map_or_else(Task::none, |id| cmd.into_task(id)));
            }
            Message::Test => {
                if let Some(c) = self.test.as_mut() {
                    match c.due(&[4.0, 4.5]) {
                        Some(0) => return crate::devshot::shot("picker"),
                        Some(1) => return iced::exit(),
                        _ => {}
                    }
                }
            }
        }
        Task::none()
    }

    fn pair_view(&self) -> Element<'_, Message> {
        let card = column![
            enz_text("Connect your phone").size(TextSize::Title2).into_element(),
            enz_text("On the phone: Settings → Connected Devices → App Link. Turn it on and use the address and pairing code it shows.")
                .tone(TextTone::Muted)
                .into_element(),
            enz_text_field_owned("Phone address", "192.168.1.20", self.host.clone(), Message::Host).into_element(),
            enz_text_field_owned("Pairing code", "6 digits", self.code.clone(), Message::Code)
                .on_submit(Message::Connect)
                .into_element(),
            container(enz_button("Connect", Message::Connect).kind(ButtonKind::Accent).into_element()).center_x(Length::Fill),
            enz_text(self.note.clone()).tone(TextTone::Muted).into_element(),
        ]
        .spacing(14);
        container(enz_surface(container(card).padding(24).width(Length::Fill.max(468.0))).into_element())
            .center(Length::Fill)
            .padding(24)
            .into()
    }

    fn apps_view(&self) -> Element<'_, Message> {
        let q = self.search.trim().to_lowercase();
        let tile_w = 112.0;
        let pal = &self.themes.theme().palette;
        let (hover, ink) = (pal.surface_hover, pal.text);
        let cols = ((self.width - 24.0) / tile_w).floor().max(2.0) as usize;
        let mut grid = column![].spacing(6);
        let mut line = row![].spacing(6);
        let mut n = 0;
        for (i, a) in self.apps.iter().enumerate() {
            if !q.is_empty() && !a.label.to_lowercase().contains(&q) {
                continue;
            }
            let icon: Element<'_, Message> = match &a.icon {
                Some(h) => image(h.clone()).width(56).height(56).into(),
                None => Space::new().width(56).height(56).into(),
            };
            let tile = button(
                column![icon, enz_text(a.label.clone()).size(TextSize::Callout).into_element()]
                    .spacing(8)
                    .align_x(Alignment::Center)
                    .width(Length::Fill),
            )
            .on_press(Message::Open(i))
            .padding([12, 4])
            .width(tile_w)
            .style(move |_, status| button::Style {
                background: matches!(status, button::Status::Hovered | button::Status::Pressed)
                    .then_some(iced::Background::Color(hover)),
                border: iced::Border { radius: 14.0.into(), ..Default::default() },
                text_color: ink,
                ..Default::default()
            });
            line = line.push(tile);
            n += 1;
            if n % cols == 0 {
                grid = grid.push(line);
                line = row![].spacing(6);
            }
        }
        if n % cols != 0 {
            grid = grid.push(line);
        }
        column![
            enz_search_field(&self.search, Message::Search).placeholder("Search apps").into_element(),
            scrollable(container(grid).center_x(Length::Fill)).height(Length::Fill),
            container(enz_text(self.note.clone()).tone(TextTone::Muted).size(TextSize::Callout).into_element())
                .center_x(Length::Fill),
        ]
        .spacing(10)
        .padding(12)
        .into()
    }

    fn view(&self) -> Element<'_, Message> {
        let body = move || -> Element<'_, Message> {
            let inner = if self.pairing { self.pair_view() } else { self.apps_view() };
            sensor(inner).on_show(Message::Width).on_resize(Message::Width).into()
        };
        enz_app_shell(body)
            .layout(ShellLayout::TitlebarContent)
            .titlebar(move || {
                use enzui_widgets::action_bar::ActionItem;
                let mut actions = vec![ActionItem::icon("applink.reload", "rotate-cw", "Reload the app list", Message::Load)];
                actions.push(ActionItem::icon("applink.pair", "smartphone", "Pair another phone", Message::Repair));
                enz_title_bar()
                    .title(if self.pairing { "App Link".to_owned() } else { format!("Apps on {}", if self.cfg.name.is_empty() { "your phone" } else { &self.cfg.name }) })
                    .actions(actions, Message::ToggleMenu)
                    .action_inline_limit(2)
                    .overflow_open(self.menu_open)
                    .action_dismiss(Message::CloseMenu)
                    .action_menu_id_prefix("applink-actions")
                    .id("applink-titlebar")
                    .into_element()
            })
            .on_close(Message::Close)
            .on_window_gesture(Message::Window)
            .into_element()
    }

    fn theme(&self) -> iced::Theme {
        self.themes.iced_theme()
    }

    fn subscription(&self) -> Subscription<Message> {
        Subscription::batch([
            self.themes.subscription().map(|e| Message::Theme(Box::new(e))),
            self.desktop.subscription(|_| Message::Launched),
            if self.test.is_some() { iced::time::every(std::time::Duration::from_millis(100)).map(|_| Message::Test) } else { Subscription::none() },
        ])
    }
}

pub fn run() -> iced::Result {
    use enzui_widgets::app_shell::DesktopApplicationIdentity;
    use enzui_widgets::single_instance::{InstanceStart, SingleInstance};
    let instance = match SingleInstance::start(crate::APP_ID) {
        InstanceStart::Forwarded => return Ok(()),
        InstanceStart::Owner(instance, _) => std::sync::Mutex::new(Some(instance)),
    };
    let identity = DesktopApplicationIdentity::new(crate::APP_ID).expect("valid desktop identity");
    let window = identity.apply_to_window_settings(iced::window::Settings {
        size: Size::new(600.0, 640.0),
        min_size: Some(Size::new(360.0, 420.0)),
        exit_on_close_request: false,
        ..identity.window_settings(ShellLayout::TitlebarContent)
    });
    enzui_widgets::app_setup::run_with_services(
        iced::application(
            move || {
                let (mut app, task) = Picker::new();
                app.desktop = instance
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take()
                    .unwrap_or_else(SingleInstance::standalone);
                (app, task)
            },
            Picker::update,
            Picker::view,
        )
        .title(|_: &Picker| "App Link".to_owned())
        .theme(Picker::theme)
        .subscription(Picker::subscription)
        .window(window),
        enzui_widgets::app_setup::AppServices::default(),
    )
}
