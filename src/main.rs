#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod api;
#[cfg(windows)]
mod queue;
mod recording;

use api::{Error, Job, Location, Me, Signal, Work};
use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, Frame, Margin, RichText,
    Stroke, Vec2,
};
use recording::Capture;
use std::{
    sync::mpsc::{self, Receiver},
    thread,
    time::{Duration, Instant},
};
#[cfg(windows)]
use uuid::Uuid;
use zeroize::Zeroizing;

const BG: Color32 = Color32::from_rgb(12, 19, 28);
const CARD: Color32 = Color32::from_rgb(19, 31, 44);
const LINE: Color32 = Color32::from_rgb(38, 57, 73);
const TEXT: Color32 = Color32::from_rgb(232, 241, 249);
const MUTED: Color32 = Color32::from_rgb(159, 181, 201);
const ACCENT: Color32 = Color32::from_rgb(93, 229, 187);
const WARNING: Color32 = Color32::from_rgb(255, 195, 126);
const REFRESH: Duration = Duration::from_secs(10);
const CAPTURE_LEASE: Duration = Duration::from_secs(60);

enum Update {
    Login(Signal, Me),
    Work(Box<Work>, Vec<Job>),
    Locations(Vec<Location>),
}

#[derive(Default)]
struct Pending {
    task: Option<Receiver<Result<Update, Error>>>,
    #[cfg(windows)]
    upload: Option<Receiver<UploadResult>>,
}

#[cfg(windows)]
type UploadResult = Result<Option<Job>, (Option<Uuid>, Error)>;

struct App {
    origin: String,
    login: String,
    password: Zeroizing<String>,
    connected: Option<(Signal, Me)>,
    work: Option<Box<Work>>,
    locations: Vec<Location>,
    location: Option<String>,
    jobs: Vec<Job>,
    pending: Pending,
    next_refresh: Instant,
    last_confirmed: Option<Instant>,
    notice: Option<(String, bool)>,
    capture: Capture,
    recording_enabled: bool,
    capture_status: &'static str,
    #[cfg(windows)]
    next_upload: Instant,
    #[cfg(windows)]
    blocked: Vec<Uuid>,
    #[cfg(windows)]
    tray: Option<Tray>,
    #[cfg(windows)]
    quitting: bool,
}

impl App {
    fn new(ctx: &egui::Context) -> Self {
        let mut definitions = FontDefinitions::default();
        definitions.font_data.insert(
            "Onest".into(),
            FontData::from_static(include_bytes!("../assets/Onest-Variable.ttf")).into(),
        );
        definitions
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .insert(0, "Onest".into());
        ctx.set_fonts(definitions);
        let mut visuals = egui::Visuals::dark();
        visuals.override_text_color = Some(TEXT);
        visuals.window_fill = BG;
        visuals.panel_fill = BG;
        visuals.extreme_bg_color = Color32::from_rgb(10, 17, 26);
        visuals.widgets.inactive.bg_fill = CARD;
        visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, LINE);
        visuals.widgets.hovered.bg_fill = LINE;
        visuals.selection.bg_fill = Color32::from_rgb(41, 90, 83);
        ctx.set_visuals(visuals);
        Self {
            origin: String::new(),
            login: String::new(),
            password: Zeroizing::new(String::new()),
            connected: None,
            work: None,
            locations: Vec::new(),
            location: None,
            jobs: Vec::new(),
            pending: Pending::default(),
            next_refresh: Instant::now(),
            last_confirmed: None,
            notice: None,
            capture: Capture::new(),
            recording_enabled: false,
            capture_status: "Микрофон выключен",
            #[cfg(windows)]
            next_upload: Instant::now(),
            #[cfg(windows)]
            blocked: Vec::new(),
            #[cfg(windows)]
            tray: Tray::create(),
            #[cfg(windows)]
            quitting: false,
        }
    }

    fn submit(&mut self, task: impl FnOnce() -> Result<Update, Error> + Send + 'static) {
        if self.pending.task.is_none() {
            let (send, receive) = mpsc::channel();
            thread::spawn(move || {
                let _ = send.send(task());
            });
            self.pending.task = Some(receive);
        }
    }

    fn disarm(&mut self) {
        self.capture.disarm();
        self.recording_enabled = false;
        self.capture_status = "Микрофон выключен";
    }

    fn clear(&mut self) -> Option<Signal> {
        self.disarm();
        self.work = None;
        self.jobs.clear();
        self.locations.clear();
        self.location = None;
        self.last_confirmed = None;
        self.pending = Pending::default();
        #[cfg(windows)]
        self.blocked.clear();
        self.connected.take().map(|(api, _)| api)
    }

    fn refresh(&mut self) {
        if let Some((api, _)) = &self.connected {
            let api = api.clone();
            let ids: Vec<_> = self
                .jobs
                .iter()
                .filter(|job| matches!(job.status.as_str(), "queued" | "processing"))
                .map(|job| job.id.clone())
                .collect();
            self.submit(move || {
                let work = api.work()?;
                let mut jobs = Vec::new();
                for id in ids {
                    match api.job(&id) {
                        Ok(job) => jobs.push(job),
                        Err(error) if error.session_expired() => return Err(error),
                        Err(_) => {}
                    }
                }
                Ok(Update::Work(Box::new(work), jobs))
            });
        }
    }

    fn open_session(&self) -> Option<&api::Session> {
        self.work
            .as_ref()?
            .work_session
            .as_ref()
            .filter(|session| session.ended_at.is_none())
    }

    fn update_network(&mut self) {
        if let Some(result) = self
            .pending
            .task
            .as_ref()
            .and_then(|task| task.try_recv().ok())
        {
            self.pending.task = None;
            match result {
                Ok(Update::Login(api, me)) => {
                    if me.role == "manager" && me.manager_id.is_some() {
                        self.connected = Some((api, me));
                        self.notice = None;
                        self.next_refresh = Instant::now();
                        #[cfg(windows)]
                        {
                            self.next_upload = Instant::now();
                        }
                    } else {
                        thread::spawn(move || api.logout());
                        self.notice =
                            Some(("В этой версии используется кабинет менеджера.".into(), true));
                    }
                }
                Ok(Update::Work(work, jobs)) => {
                    let old_shift = self.open_session().map(|session| session.id.clone());
                    self.work = Some(work);
                    self.last_confirmed = Some(Instant::now());
                    if old_shift.as_deref()
                        != self.open_session().map(|session| session.id.as_str())
                    {
                        self.disarm();
                    }
                    for job in jobs {
                        if let Some(known) = self.jobs.iter_mut().find(|known| known.id == job.id) {
                            *known = job;
                        }
                    }
                    if self.notice.as_ref().is_some_and(|(_, err)| !err) {
                        self.notice = None;
                    }
                }
                Ok(Update::Locations(locations)) => {
                    self.locations = locations;
                    self.location = self.locations.first().map(|location| location.id.clone());
                }
                Err(error) => {
                    if error.session_expired() && self.connected.is_some() {
                        self.clear();
                    }
                    self.notice = Some((error.to_string(), true));
                }
            }
        }
        if self.connected.is_some()
            && self.pending.task.is_none()
            && Instant::now() >= self.next_refresh
        {
            self.next_refresh = Instant::now() + REFRESH;
            self.refresh();
        }
        if self.recording_enabled
            && self
                .last_confirmed
                .is_none_or(|at| at.elapsed() >= CAPTURE_LEASE)
        {
            self.disarm();
            self.notice = Some((
                "Сервер не подтвердил смену. Микрофон остановлен, сохранённая очередь не удалена."
                    .into(),
                true,
            ));
        }
        #[cfg(windows)]
        self.update_upload();
    }

    #[cfg(windows)]
    fn update_upload(&mut self) {
        if let Some(result) = self
            .pending
            .upload
            .as_ref()
            .and_then(|upload| upload.try_recv().ok())
        {
            self.pending.upload = None;
            match result {
                Ok(Some(job)) => {
                    let mut jobs = std::mem::take(&mut self.jobs);
                    jobs.retain(|known| known.id != job.id);
                    jobs.insert(0, job);
                    jobs.truncate(8);
                    self.jobs = jobs;
                    self.next_upload = Instant::now();
                    self.next_refresh = Instant::now();
                }
                Ok(None) => {}
                Err((id, error)) => {
                    if error.session_expired() {
                        self.clear();
                    } else if let Some(id) = id.filter(|_| !error.can_retry()) {
                        self.blocked.push(id);
                    }
                    self.notice = Some((error.to_string(), true));
                }
            }
        }
        if self.pending.upload.is_some() || self.next_upload > Instant::now() {
            return;
        }
        let Some((api, me)) = &self.connected else {
            return;
        };
        let Some(manager) = me.manager_id.clone() else {
            return;
        };
        let api = api.clone();
        let blocked = self.blocked.clone();
        let (send, receive) = mpsc::channel();
        self.pending.upload = Some(receive);
        self.next_upload = Instant::now() + REFRESH;
        thread::spawn(move || {
            let _ = send.send(queue::upload_one(&api, &manager, &blocked));
        });
    }

    fn start_recording(&mut self) {
        if let (Some((api, me)), Some(shift)) = (&self.connected, self.open_session()) {
            if self
                .last_confirmed
                .is_none_or(|at| at.elapsed() >= CAPTURE_LEASE)
            {
                self.notice = Some(("Сначала обновите смену на сервере.".into(), true));
                return;
            }
            #[cfg(windows)]
            let origin = api.origin();
            #[cfg(not(windows))]
            let origin = {
                let _ = api;
                ""
            };
            let manager = me.manager_id.as_deref().unwrap_or_default();
            let shift = shift.id.clone();
            match self.capture.arm(origin, manager, &shift) {
                Ok(()) => {
                    self.recording_enabled = true;
                    self.capture_status = "Микрофон запускается";
                }
                Err(error) => self.notice = Some((error.into(), true)),
            }
        }
    }

    fn sign_in(&mut self, ui: &mut egui::Ui) {
        ui.add_space(18.0);
        ui.columns(2, |cols| {
            card(&mut cols[0], |ui| {
                tag(ui, "РАБОЧЕЕ МЕСТО");
                ui.add_space(15.0);
                ui.heading(RichText::new("Запись смены.\nСтатистика в одном окне.").size(31.0).strong());
                ui.add_space(15.0);
                ui.label(muted("Локальная модель отслеживает приветствие и прощание. Сервер сохраняет и анализирует только отправленные записи."));
                ui.add_space(22.0);
                ui.label(muted("HTTPS  ·  Локальный захват  ·  Защищённая очередь"));
            });
            card(&mut cols[1], |ui| {
                ui.heading("Вход в Signal");
                ui.add_space(10.0);
                ui.label("Адрес сервера");
                ui.add(egui::TextEdit::singleline(&mut self.origin).hint_text("https://signal.example").desired_width(f32::INFINITY).char_limit(256));
                ui.label("Логин менеджера");
                ui.add(egui::TextEdit::singleline(&mut self.login).hint_text("manager-…").desired_width(f32::INFINITY).char_limit(128));
                ui.label("Пароль");
                ui.add(egui::TextEdit::singleline(&mut *self.password).password(true).desired_width(f32::INFINITY).char_limit(1024));
                ui.add_space(12.0);
                let ready = self.pending.task.is_none() && !self.login.trim().is_empty() && !self.password.is_empty();
                if ui.add_enabled(ready, primary(if self.pending.task.is_some() { "Вход…" } else { "Войти" })).clicked() {
                    match Signal::new(&self.origin) {
                        Ok(api) => {
                            let login = self.login.trim().to_owned();
                            let password = std::mem::replace(&mut self.password, Zeroizing::new(String::new()));
                            self.notice = None;
                            self.submit(move || api.login(&login, password).map(|me| Update::Login(api, me)));
                        }
                        Err(error) => self.notice = Some((error.to_string(), true)),
                    }
                }
            });
        });
    }

    fn dashboard(&mut self, ui: &mut egui::Ui) {
        let (_, me) = self.connected.as_ref().expect("signed in");
        let display_name = me.name.clone();
        ui.horizontal(|ui| {
            ui.heading(RichText::new("Моя смена").size(28.0).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Выйти").clicked() {
                    if let Some(api) = self.clear() {
                        thread::spawn(move || api.logout());
                    }
                    self.notice = None;
                }
                if ui
                    .add_enabled(self.pending.task.is_none(), egui::Button::new("Обновить"))
                    .clicked()
                {
                    self.notice = None;
                    self.refresh();
                }
            });
        });
        if self.connected.is_none() {
            return;
        }
        ui.label(muted(&display_name));
        ui.add_space(15.0);
        let quality = self.work.as_ref().and_then(|work| work.quality.as_ref());
        ui.columns(3, |columns| {
            kpi(
                &mut columns[0],
                "Диалоги с оценкой",
                quality.map(|q| q.reviewed_dialogs),
            );
            kpi(
                &mut columns[1],
                "Проверено действий",
                quality.map(|q| q.evaluated),
            );
            kpi(
                &mut columns[2],
                "Выполнено действий",
                quality.map(|q| q.met),
            );
        });
        ui.add_space(15.0);
        let open = self
            .open_session()
            .map(|session| (session.id.clone(), session.location_name.clone()));
        ui.columns(2, |cols| {
            card(&mut cols[0], |ui| {
                tag(ui, "ЗАПИСЬ И ОТПРАВКА");
                if let Some((id, location)) = &open {
                    ui.heading(location);
                    if let Some(date) = &self.work.as_ref().and_then(|work| work.work_date.as_ref())
                    {
                        ui.label(muted(format!("Рабочий день {date} · Москва")));
                    }
                    ui.add_space(8.0);
                    ui.label(RichText::new(self.capture_status).color(ACCENT));
                    ui.add_space(8.0);
                    if self.recording_enabled {
                        if ui.button("Выключить микрофон").clicked() {
                            self.disarm();
                        }
                        if ui
                            .button(if self.capture_status == "Идёт запись" {
                                "Завершить вручную"
                            } else {
                                "Начать вручную"
                            })
                            .clicked()
                        {
                            self.capture.manual();
                        }
                    } else {
                        if ui
                            .add_enabled(
                                !self.capture.is_busy() && self.pending.task.is_none(),
                                primary("Включить автозапись"),
                            )
                            .clicked()
                        {
                            self.start_recording();
                        }
                        ui.add_space(6.0);
                        if ui
                            .add_enabled(
                                !self.capture.is_busy() && self.pending.task.is_none(),
                                egui::Button::new("Закрыть смену"),
                            )
                            .clicked()
                        {
                            let (api, me) = self.connected.as_ref().unwrap();
                            let api = api.clone();
                            #[cfg(windows)]
                            let manager = me.manager_id.clone().unwrap_or_default();
                            #[cfg(not(windows))]
                            let _ = me;
                            let id = id.clone();
                            self.submit(move || {
                                #[cfg(windows)]
                                queue::ensure_sent(api.origin(), &manager, &id)
                                    .map_err(Error::Invalid)?;
                                api.close_shift(&id)?;
                                api.work()
                                    .map(|work| Update::Work(Box::new(work), Vec::new()))
                            });
                        }
                    }
                } else {
                    ui.heading("Нет открытой смены");
                    if self.locations.is_empty() {
                        if ui
                            .add_enabled(self.pending.task.is_none(), primary("Выбрать локацию"))
                            .clicked()
                        {
                            let api = self.connected.as_ref().unwrap().0.clone();
                            self.submit(move || api.locations().map(Update::Locations));
                        }
                    } else {
                        let label = self
                            .locations
                            .iter()
                            .find(|location| Some(&location.id) == self.location.as_ref())
                            .map(|location| location.name.as_str())
                            .unwrap_or("Выберите локацию");
                        egui::ComboBox::from_id_salt("location")
                            .selected_text(label)
                            .show_ui(ui, |ui| {
                                for location in &self.locations {
                                    let title = location.district.as_ref().map_or_else(
                                        || location.name.clone(),
                                        |district| format!("{} · {district}", location.name),
                                    );
                                    ui.selectable_value(
                                        &mut self.location,
                                        Some(location.id.clone()),
                                        title,
                                    );
                                }
                            });
                        if ui
                            .add_enabled(self.pending.task.is_none(), primary("Открыть смену"))
                            .clicked()
                        {
                            if let Some(location) = self
                                .locations
                                .iter()
                                .find(|location| Some(&location.id) == self.location.as_ref())
                                .cloned()
                            {
                                let (api, me) = self.connected.as_ref().unwrap();
                                let api = api.clone();
                                let name = me.name.clone();
                                self.submit(move || {
                                    api.start_shift(&name, &location)?;
                                    api.work()
                                        .map(|work| Update::Work(Box::new(work), Vec::new()))
                                });
                            }
                        }
                    }
                }
                ui.add_space(14.0);
                ui.separator();
                ui.label(RichText::new("Отправленные записи").strong());
                #[cfg(windows)]
                if self.pending.upload.is_some() {
                    ui.label(muted("Отправка или проверка очереди…"));
                }
                #[cfg(windows)]
                if !self.blocked.is_empty() && ui.button("Повторить отложенные отправки").clicked()
                {
                    self.blocked.clear();
                    self.next_upload = Instant::now();
                }
                if self.jobs.is_empty() {
                    ui.label(muted("В этой сессии ещё нет отправленных записей."));
                }
                for job in &self.jobs {
                    let title = match job.status.as_str() {
                        "queued" => "В очереди",
                        "processing" => "Обрабатывается",
                        "completed" => "Готово",
                        "partial" => "Частично",
                        "failed" => "Ошибка обработки",
                        _ => "Статус недоступен",
                    };
                    ui.label(format!("{title} · {}", job.id));
                }
            });
            card(&mut cols[1], |ui| {
                tag(ui, "СТАТИСТИКА SIGNAL");
                ui.heading("Качество консультаций");
                if let Some(q) = self.work.as_ref().and_then(|work| work.quality.as_ref()) {
                    ui.add_space(5.0);
                    if let Some(ratio) = q.ratio {
                        ui.label(
                            RichText::new(format!("{:.1} %", ratio * 100.0))
                                .size(25.0)
                                .strong()
                                .color(ACCENT),
                        );
                    }
                    for criterion in &q.criteria {
                        ui.label(format!(
                            "{} — {} из {}",
                            criterion.label, criterion.met, criterion.evaluated
                        ));
                    }
                } else {
                    ui.label(muted("Сервер пока не вернул оценку для этой смены."));
                }
                ui.add_space(15.0);
                ui.separator();
                ui.label(RichText::new("Опубликованный итог").strong());
                let work = self.work.as_ref();
                if let Some(summary) =
                    work.and_then(|work| work.last_published_daily_summary.as_ref())
                {
                    let coverage = match summary.coverage.as_str() {
                        "complete" => "Полный охват",
                        "partial" => "Частичный охват",
                        _ => "Охват неизвестен",
                    };
                    ui.label(muted(format!("{} · {coverage}", summary.work_date)));
                    for text in [
                        &summary.summary_text,
                        &summary.strengths_text,
                        &summary.weaknesses_text,
                    ]
                    .into_iter()
                    .flatten()
                    {
                        ui.label(text);
                    }
                } else {
                    let label =
                        match work.and_then(|work| work.current_daily_summary_status.as_deref()) {
                            Some("pending" | "processing") => "Итог готовится.",
                            _ => "Итог пока не опубликован.",
                        };
                    ui.label(muted(label));
                }
            });
        });
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        ctx.request_repaint_after(Duration::from_millis(250));
        self.update_network();
        if let Some(status) = self.capture.state() {
            self.capture_status = status;
            if !matches!(
                status,
                "Ожидает приветствия" | "Идёт запись" | "Микрофон запускается"
            ) {
                self.recording_enabled = false;
            }
        }
        #[cfg(windows)]
        self.update_tray(ctx);
        egui::TopBottomPanel::top("brand")
            .frame(
                Frame::new()
                    .fill(CARD)
                    .inner_margin(Margin::symmetric(26, 14)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("SKYNET").color(ACCENT).size(12.0).strong());
                    ui.label(RichText::new("Signal").size(22.0).strong());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(muted(if self.connected.is_none() {
                            "Windows · Desktop"
                        } else if self
                            .last_confirmed
                            .is_some_and(|time| time.elapsed() < Duration::from_secs(30))
                        {
                            "● Сервер подтверждён"
                        } else {
                            "● Ожидается ответ сервера"
                        }));
                    });
                });
            });
        egui::CentralPanel::default()
            .frame(Frame::new().fill(BG).inner_margin(Margin::same(26)))
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    if self.connected.is_some() {
                        self.dashboard(ui);
                    } else {
                        self.sign_in(ui);
                    }
                    if let Some((notice, error)) = &self.notice {
                        ui.add_space(12.0);
                        ui.label(RichText::new(notice).color(if *error {
                            WARNING
                        } else {
                            ACCENT
                        }));
                    }
                });
            });
    }
}

fn muted(text: impl Into<String>) -> RichText {
    RichText::new(text).color(MUTED)
}
fn tag(ui: &mut egui::Ui, label: &str) {
    ui.label(RichText::new(label).size(12.0).color(ACCENT).strong());
}
fn primary(label: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(label).color(BG).strong())
        .fill(ACCENT)
        .min_size(Vec2::new(130.0, 34.0))
}
fn card(ui: &mut egui::Ui, content: impl FnOnce(&mut egui::Ui)) {
    Frame::new()
        .fill(CARD)
        .stroke(Stroke::new(1.0_f32, LINE))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(18))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            content(ui);
        });
}
fn kpi(ui: &mut egui::Ui, label: &str, value: Option<u64>) {
    card(ui, |ui| {
        ui.label(muted(label));
        ui.label(
            RichText::new(value.map_or_else(|| "—".into(), |value| value.to_string()))
                .size(30.0)
                .strong(),
        );
    });
}

#[cfg(windows)]
struct Tray {
    _icon: tray_icon::TrayIcon,
    open: tray_icon::menu::MenuItem,
    quit: tray_icon::menu::MenuItem,
}

#[cfg(windows)]
impl Tray {
    fn create() -> Option<Self> {
        use tray_icon::{
            menu::{Menu, MenuItem},
            Icon, TrayIconBuilder,
        };
        let mut rgba = Vec::with_capacity(16 * 16 * 4);
        for y in 0..16 {
            for x in 0..16 {
                let alpha = if (x + y < 5) || (x + y > 25) { 0 } else { 255 };
                let color = if x == 4 || (8..=11).contains(&x) && (5..=10).contains(&y) {
                    ACCENT
                } else {
                    CARD
                };
                rgba.extend([color.r(), color.g(), color.b(), alpha]);
            }
        }
        let icon = Icon::from_rgba(rgba, 16, 16).ok()?;
        let menu = Menu::new();
        let open = MenuItem::new("Открыть SkyNet Signal", true, None);
        let quit = MenuItem::new("Выйти из приложения", true, None);
        menu.append_items(&[&open, &quit]).ok()?;
        let icon = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip("SkyNet Signal")
            .with_icon(icon)
            .build()
            .ok()?;
        Some(Self {
            _icon: icon,
            open,
            quit,
        })
    }
}

#[cfg(windows)]
impl App {
    fn update_tray(&mut self, ctx: &egui::Context) {
        use egui::ViewportCommand;
        use tray_icon::menu::MenuEvent;
        let Some(tray) = &self.tray else {
            return;
        };
        let mut quit = false;
        for event in MenuEvent::receiver().try_iter() {
            if &event.id == tray.open.id() {
                ctx.send_viewport_cmd(ViewportCommand::Visible(true));
                ctx.send_viewport_cmd(ViewportCommand::Focus);
            } else if &event.id == tray.quit.id() {
                quit = true;
            }
        }
        if quit {
            self.quitting = true;
            self.disarm();
            ctx.send_viewport_cmd(ViewportCommand::Close);
        } else if !self.quitting && ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(ViewportCommand::Visible(false));
        }
    }
}

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1080.0, 740.0])
            .with_min_inner_size([800.0, 540.0]),
        ..Default::default()
    };
    eframe::run_native(
        "SkyNet Signal",
        options,
        Box::new(|cc| Ok(Box::new(App::new(&cc.egui_ctx)))),
    )
}
