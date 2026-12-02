//! One phone app in a window. The phone renders the app at this window's size: the window's
//! video area (in device pixels) is sent on every resize, and the app re-lays out to it.
//! Left click / drag = touch, wheel = scroll, right click = Back; keys and text go to the app.

use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use enzui_core::theme_file::integration::{ThemeEvent, ThemeIntegration};
use enzui_widgets::app_shell::{ShellLayout, enz_app_shell};
use enzui_widgets::text::{TextTone, enz_text};
use enzui_widgets::title_bar::enz_title_bar;
use enzui_widgets::title_bar_gesture::WindowCommand;
use iced::keyboard::{self, Key, key::Named};
use iced::widget::{container, image, mouse_area, sensor};
use iced::{ContentFit, Element, Length, Point, Size, Subscription, Task};

use crate::link::{self, Config, Packet};
use crate::video::{self, Decoder, Frame};

/// The connection's handle for input (dropping it closes the stream)
#[derive(Clone)]
pub struct Input(mpsc::Sender<serde_json::Value>);

impl std::fmt::Debug for Input {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Input")
    }
}

#[derive(Clone, Debug)]
pub enum Event {
    Ready(Input),
    Frame(Frame),
    Size(u32, u32),
    Ended(String),
}

#[derive(Clone, Debug)]
pub enum Message {
    Theme(Box<ThemeEvent>),
    Link(Event),
    Area(Size),
    Scale(f32),
    Down(Point),
    Move(Point),
    Up,
    Back,
    Scroll(iced::mouse::ScrollDelta),
    Key(keyboard::Event),
    ResizeTick,
    Zoom(i32),
    Fullscreen,
    ToggleMenu,
    CloseMenu,
    Close,
    Window(WindowCommand),
    Test,
}

pub struct AppWindow {
    themes: ThemeIntegration,
    component: String,
    label: String,
    input: Option<Input>,
    frame: Option<Frame>,
    status: String,
    area: Size,
    scale: f32,
    zoom: f32,
    sent: (u32, u32, u32),
    resize_at: Option<Instant>,
    touching: bool,
    pointer: Point,
    fullscreen: bool,
    menu_open: bool,
    test: Option<crate::devshot::Clock>,
}

// ── The connection (a subscription: it lives as long as the window) ─────────

fn connection(data: &(String, String, String)) -> impl iced::futures::Stream<Item = Event> + use<> {
    let (host, token, component) = data.clone();
    iced::stream::channel(64, async move |mut out: iced::futures::channel::mpsc::Sender<Event>| {
        use iced::futures::{SinkExt, StreamExt};
        let (tx, mut rx) = iced::futures::channel::mpsc::unbounded::<Event>();
        std::thread::Builder::new()
            .name("applink-conn".into())
            .spawn(move || run_connection(host, token, component, tx))
            .ok();
        while let Some(ev) = rx.next().await {
            if out.send(ev).await.is_err() {
                break;
            }
        }
    })
}

type Tx = iced::futures::channel::mpsc::UnboundedSender<Event>;

fn decoder(gpu: bool, tx: Tx, slot: Arc<Mutex<Option<Decoder>>>, input: mpsc::Sender<serde_json::Value>) -> Option<Decoder> {
    let frames = tx.clone();
    let on_frame = move |f: Frame| {
        let _ = frames.unbounded_send(Event::Frame(f));
    };
    let on_error = move |e: String| {
        if !gpu {
            let _ = tx.unbounded_send(Event::Ended(format!("Video failed: {e}")));
            return;
        }
        // VA-API / DMA-BUF didn't work out here: decode on the CPU from the next keyframe
        eprintln!("applink: GPU decoding failed ({e}), using the CPU");
        let cpu = decoder(false, tx.clone(), slot.clone(), input.clone());
        if let Ok(mut s) = slot.lock() {
            *s = cpu;
        }
        let _ = input.send(serde_json::json!({"t": "keyframe"}));
    };
    match Decoder::new(gpu, on_frame, on_error) {
        Ok(d) => Some(d),
        Err(e) if gpu => {
            eprintln!("applink: no GPU decoder ({e})");
            None
        }
        Err(_) => None,
    }
}

fn run_connection(host: String, token: String, component: String, tx: Tx) {
    let (itx, irx) = mpsc::channel::<serde_json::Value>();
    let slot: Arc<Mutex<Option<Decoder>>> = Arc::new(Mutex::new(None));
    let mut dec = if video::gpu_available() { decoder(true, tx.clone(), slot.clone(), itx.clone()) } else { None };
    if dec.is_none() {
        dec = decoder(false, tx.clone(), slot.clone(), itx.clone());
    }
    if dec.is_none() {
        let _ = tx.unbounded_send(Event::Ended("No H.264 decoder (install gst-libav or gst-plugin-va)".into()));
        return;
    }
    if let Ok(mut s) = slot.lock() {
        *s = dec;
    }
    let packets = slot.clone();
    let sizes = tx.clone();
    let ended = tx.clone();
    // a first size; the window sends its real one as soon as it's laid out
    let stream = link::Stream::open(
        &host,
        &token,
        &component,
        (400, 800, 160),
        move |p| match p {
            Packet::Video(d) => {
                if let Ok(s) = packets.lock()
                    && let Some(d0) = s.as_ref()
                {
                    d0.push(d);
                }
            }
            Packet::Size(w, h) => {
                let _ = sizes.unbounded_send(Event::Size(w, h));
            }
        },
        move |why| {
            let _ = ended.unbounded_send(Event::Ended(why));
        },
    );
    let mut stream = match stream {
        Ok(s) => s,
        Err(e) => {
            let _ = tx.unbounded_send(Event::Ended(format!("Couldn't open the app: {e}")));
            return;
        }
    };
    let _ = tx.unbounded_send(Event::Ready(Input(itx)));
    // input until the window lets go of its handle (closed): then the phone closes the app
    while let Ok(msg) = irx.recv() {
        stream.send(msg);
    }
    stream.close();
    if let Ok(mut s) = slot.lock() {
        *s = None;
    }
}

// ── Keys: iced → Android keycodes ────────────────────────────────────────────

fn named_keycode(n: Named) -> Option<i32> {
    Some(match n {
        Named::Enter => 66,
        Named::Backspace => 67,
        Named::Delete => 112,
        Named::Tab => 61,
        Named::Escape => 111,
        Named::ArrowLeft => 21,
        Named::ArrowRight => 22,
        Named::ArrowUp => 19,
        Named::ArrowDown => 20,
        Named::Home => 122,
        Named::End => 123,
        Named::PageUp => 92,
        Named::PageDown => 93,
        Named::Insert => 124,
        Named::Space => 62,
        _ => return None,
    })
}

fn char_keycode(c: char) -> Option<i32> {
    let c = c.to_ascii_lowercase();
    if c.is_ascii_lowercase() {
        Some(29 + (c as i32 - 'a' as i32))
    } else if c.is_ascii_digit() {
        Some(7 + (c as i32 - '0' as i32))
    } else {
        None
    }
}

fn meta(m: keyboard::Modifiers) -> i32 {
    (if m.shift() { 0x1 } else { 0 }) | (if m.alt() { 0x2 } else { 0 }) | (if m.control() { 0x1000 } else { 0 })
}

impl AppWindow {
    fn new(component: String, label: String) -> (Self, Task<Message>) {
        let (themes, theme_task) = ThemeIntegration::boot();
        let zoom = Config::load().zoom.get(&component).copied().unwrap_or(1.0);
        let app = Self {
            themes,
            component,
            status: format!("Opening {label}…"),
            label,
            input: None,
            frame: None,
            area: Size::ZERO,
            scale: 1.0,
            zoom,
            sent: (0, 0, 0),
            resize_at: None,
            touching: false,
            pointer: Point::ORIGIN,
            fullscreen: false,
            menu_open: false,
            test: crate::devshot::dir().map(|_| crate::devshot::Clock::new()),
        };
        let scale = iced::window::latest().then(|id| id.map_or_else(Task::none, iced::window::scale_factor)).map(Message::Scale);
        (app, Task::batch([theme_task.map(|e| Message::Theme(Box::new(e))), scale]))
    }

    fn send(&self, msg: serde_json::Value) {
        if let Some(Input(tx)) = &self.input {
            let _ = tx.send(msg);
        }
    }

    /// The size the phone renders at: the video area in device pixels, and the density that
    /// makes one Android dp one logical pixel here (times the zoom)
    fn wanted(&self) -> (u32, u32, u32) {
        let s = self.scale.max(0.5);
        (
            (self.area.width * s).round() as u32,
            (self.area.height * s).round() as u32,
            (160.0 * s * self.zoom).round() as u32,
        )
    }

    fn schedule_resize(&mut self) {
        // once the window has settled: the phone re-lays the app out once, not per pixel
        self.resize_at = Some(Instant::now() + Duration::from_millis(150));
    }

    /// A point in the video area as 0..1 of the picture (it is letterboxed to fit)
    fn to_video(&self, p: Point) -> Option<(f32, f32, bool)> {
        let (fw, fh) = self.frame.as_ref()?.size();
        let (aw, ah) = (self.area.width, self.area.height);
        if fw == 0 || fh == 0 || aw <= 0.0 || ah <= 0.0 {
            return None;
        }
        let k = (aw / fw as f32).min(ah / fh as f32);
        let (dw, dh) = (fw as f32 * k, fh as f32 * k);
        let (x, y) = ((p.x - (aw - dw) / 2.0) / dw, (p.y - (ah - dh) / 2.0) / dh);
        Some((x.clamp(0.0, 1.0), y.clamp(0.0, 1.0), (0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y)))
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Theme(e) => return self.themes.update(*e).map(|e| Message::Theme(Box::new(e))),
            Message::Link(Event::Ready(input)) => {
                self.input = Some(input);
                self.status.clear();
                self.sent = (0, 0, 0);
                if self.area.width > 0.0 {
                    self.resize_at = Some(Instant::now());
                }
            }
            Message::Link(Event::Frame(f)) => {
                self.frame = Some(f);
                self.status.clear();
            }
            Message::Link(Event::Size(_, _)) => {}
            Message::Link(Event::Ended(why)) => {
                self.input = None;
                self.status = why;
            }
            Message::Area(size) => {
                if size != self.area {
                    self.area = size;
                    self.schedule_resize();
                }
            }
            Message::Scale(s) => {
                if (s - self.scale).abs() > f32::EPSILON {
                    self.scale = s;
                    self.schedule_resize();
                }
            }
            Message::ResizeTick => {
                if self.resize_at.is_some_and(|t| Instant::now() >= t) && self.input.is_some() {
                    self.resize_at = None;
                    let want = self.wanted();
                    if want != self.sent && want.0 > 0 && want.1 > 0 {
                        self.sent = want;
                        self.send(serde_json::json!({"t": "resize", "w": want.0, "h": want.1, "dpi": want.2}));
                    }
                }
            }
            Message::Down(p) => {
                self.pointer = p;
                if let Some((x, y, true)) = self.to_video(p) {
                    self.touching = true;
                    self.send(serde_json::json!({"t": "touch", "a": "d", "x": x, "y": y}));
                }
            }
            Message::Move(p) => {
                self.pointer = p;
                if self.touching
                    && let Some((x, y, _)) = self.to_video(p)
                {
                    self.send(serde_json::json!({"t": "touch", "a": "m", "x": x, "y": y}));
                }
            }
            Message::Up => {
                if self.touching {
                    self.touching = false;
                    if let Some((x, y, _)) = self.to_video(self.pointer) {
                        self.send(serde_json::json!({"t": "touch", "a": "u", "x": x, "y": y}));
                    }
                }
            }
            Message::Back => self.send(serde_json::json!({"t": "back"})),
            Message::Scroll(delta) => {
                if let Some((x, y, true)) = self.to_video(self.pointer) {
                    // wheel clicks are steps; touchpad deltas are pixels (≈ 1/20 of a step)
                    let (dx, dy) = match delta {
                        iced::mouse::ScrollDelta::Lines { x, y } => (x, y),
                        iced::mouse::ScrollDelta::Pixels { x, y } => (x / 20.0, y / 20.0),
                    };
                    self.send(serde_json::json!({"t": "scroll", "x": x, "y": y, "dx": dx, "dy": dy}));
                }
            }
            Message::Key(ev) => return self.key(ev),
            Message::Zoom(dir) => {
                self.zoom = if dir == 0 { 1.0 } else { (self.zoom * if dir > 0 { 1.15 } else { 1.0 / 1.15 }).clamp(0.5, 3.0) };
                let mut cfg = Config::load();
                cfg.zoom.insert(self.component.clone(), (self.zoom * 1000.0).round() / 1000.0);
                cfg.save();
                self.resize_at = Some(Instant::now());
            }
            Message::Fullscreen => {
                self.fullscreen = !self.fullscreen;
                let mode = if self.fullscreen { iced::window::Mode::Fullscreen } else { iced::window::Mode::Windowed };
                return iced::window::latest().then(move |id| id.map_or_else(Task::none, |id| iced::window::set_mode(id, mode)));
            }
            Message::ToggleMenu => self.menu_open = !self.menu_open,
            Message::CloseMenu => self.menu_open = false,
            Message::Window(WindowCommand::Close) | Message::Close => {
                // dropping the input handle ends the stream: the phone closes the app
                self.input = None;
                return iced::exit();
            }
            Message::Window(cmd) => {
                return iced::window::latest().then(move |id| id.map_or_else(Task::none, |id| cmd.into_task(id)));
            }
            Message::Test => {
                let step = self.test.as_mut().and_then(|c| c.due(&[5.0, 5.5, 7.0, 7.5, 10.0, 10.5]));
                match step {
                    Some(0) => return crate::devshot::shot("1-open"),
                    Some(1) => self.send(serde_json::json!({"t": "text", "s": "12+30"})),
                    Some(2) => return crate::devshot::shot("2-typed"),
                    Some(3) => return self.update(Message::Zoom(1)),
                    Some(4) => return crate::devshot::shot("3-zoomed"),
                    Some(5) => return self.update(Message::Close),
                    _ => {}
                }
            }
        }
        Task::none()
    }

    fn key(&mut self, ev: keyboard::Event) -> Task<Message> {
        let (key, mods, text, down) = match ev {
            keyboard::Event::KeyPressed { key, modifiers, text, .. } => (key, modifiers, text, true),
            keyboard::Event::KeyReleased { key, modifiers, .. } => (key, modifiers, None, false),
            _ => return Task::none(),
        };
        if down {
            match &key {
                Key::Named(Named::F11) => return self.update(Message::Fullscreen),
                Key::Character(c) if mods.control() && (c == "=" || c == "+") => return self.update(Message::Zoom(1)),
                Key::Character(c) if mods.control() && c == "-" => return self.update(Message::Zoom(-1)),
                Key::Character(c) if mods.control() && c == "0" => return self.update(Message::Zoom(0)),
                _ => {}
            }
        }
        let code = match &key {
            Key::Named(n) => named_keycode(*n),
            Key::Character(c) if mods.control() || mods.alt() => c.chars().next().and_then(char_keycode),
            _ => None,
        };
        if let Some(code) = code {
            self.send(serde_json::json!({"t": "key", "code": code, "meta": meta(mods), "down": down}));
        } else if down
            && let Some(t) = text
            && t.chars().all(|c| !c.is_control())
        {
            self.send(serde_json::json!({"t": "text", "s": t.as_str()}));
        }
        Task::none()
    }

    fn view(&self) -> Element<'_, Message> {
        let body = move || -> Element<'_, Message> {
            let picture: Element<'_, Message> = match &self.frame {
                Some(Frame::Gpu(f)) => enzui_external_image::enz_external_image(f)
                    .content_fit(ContentFit::Contain)
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .into(),
                Some(Frame::Cpu(h, _, _)) => image(h.clone()).content_fit(ContentFit::Contain).width(Length::Fill).height(Length::Fill).into(),
                None => container(enz_text(self.status.clone()).tone(TextTone::Muted).into_element()).center(Length::Fill).into(),
            };
            let picture: Element<'_, Message> = if self.frame.is_some() && !self.status.is_empty() {
                iced::widget::stack![
                    picture,
                    container(enz_text(self.status.clone()).tone(TextTone::Muted).into_element()).center(Length::Fill)
                ]
                .into()
            } else {
                picture
            };
            let video = container(picture)
                .width(Length::Fill)
                .height(Length::Fill)
                .style(|_| container::Style { background: Some(iced::Color::BLACK.into()), ..Default::default() });
            sensor(
                mouse_area(video)
                    .on_press_at(Message::Down)
                    .on_move(Message::Move)
                    .on_release(Message::Up)
                    .on_right_press(Message::Back)
                    .on_scroll(Message::Scroll),
            )
            .on_show(Message::Area)
            .on_resize(Message::Area)
            .into()
        };
        if self.fullscreen {
            return body();
        }
        enz_app_shell(body)
            .layout(ShellLayout::TitlebarContent)
            .titlebar(move || {
                use enzui_widgets::action_bar::ActionItem;
                enz_title_bar()
                    .title(self.label.clone())
                    .actions(
                        vec![
                            ActionItem::icon("applink.back", "arrow-left", "Back", Message::Back),
                            ActionItem::icon("applink.smaller", "zoom-out", "Smaller (Ctrl −)", Message::Zoom(-1)),
                            ActionItem::icon("applink.bigger", "zoom-in", "Bigger (Ctrl +)", Message::Zoom(1)),
                            ActionItem::icon("applink.fullscreen", "maximize", "Full screen (F11)", Message::Fullscreen),
                        ],
                        Message::ToggleMenu,
                    )
                    .action_inline_limit(4)
                    .overflow_open(self.menu_open)
                    .action_dismiss(Message::CloseMenu)
                    .action_menu_id_prefix("applink-window-actions")
                    .id("applink-window-titlebar")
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
        let cfg = Config::load();
        let mut subs = vec![
            self.themes.subscription().map(|e| Message::Theme(Box::new(e))),
            Subscription::run_with((cfg.host, cfg.token, self.component.clone()), connection).map(Message::Link),
            iced::event::listen_with(|ev, _status, _id| match ev {
                iced::Event::Keyboard(k) => Some(Message::Key(k)),
                iced::Event::Window(iced::window::Event::Rescaled(s)) => Some(Message::Scale(s)),
                _ => None,
            }),
        ];
        if self.resize_at.is_some() {
            subs.push(iced::time::every(Duration::from_millis(50)).map(|_| Message::ResizeTick));
        }
        if self.test.is_some() {
            subs.push(iced::time::every(Duration::from_millis(100)).map(|_| Message::Test));
        }
        Subscription::batch(subs)
    }
}

pub fn run(component: String, label: String) -> iced::Result {
    use enzui_widgets::app_shell::DesktopApplicationIdentity;
    if !Config::load().paired() {
        eprintln!("App Link isn't paired with a phone yet: open App Link first");
        return Ok(());
    }
    let identity = DesktopApplicationIdentity::new(crate::APP_ID).expect("valid desktop identity");
    let window = identity.apply_to_window_settings(iced::window::Settings {
        size: Size::new(400.0, 840.0),
        min_size: Some(Size::new(220.0, 260.0)),
        exit_on_close_request: false,
        ..identity.window_settings(ShellLayout::TitlebarContent)
    });
    let title = label.clone();
    enzui_widgets::app_setup::run_with_services(
        iced::application(move || AppWindow::new(component.clone(), label.clone()), AppWindow::update, AppWindow::view)
            .title(move |_: &AppWindow| title.clone())
            .theme(AppWindow::theme)
            .subscription(AppWindow::subscription)
            .window(window),
        enzui_widgets::app_setup::AppServices::default(),
    )
}
