#![windows_subsystem = "windows"]

mod discord;
mod profile;
mod store;
mod web;

use std::fs::TryLockError;
use std::path::PathBuf;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use discord::{Command, Connection, Status};
use eframe::egui::*;
use profile::{Kind, MemberList, Profile, Timer};
use serde_json::Value;
use store::Store;
use web::Web;

const ACCENT: Color32 = Color32::from_rgb(0x58, 0x65, 0xF2);
const GREEN: Color32 = Color32::from_rgb(0x2E, 0xA6, 0x5A);
const PORTAL: &str = "https://discord.com/developers/applications";

const NEW: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::N);
const DUPLICATE: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::D);
const SET: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::Enter);
const STOP: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::Period);
const MINIMIZE: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::W);

struct Manager {
    store: Store,
    saved: Store,
    path: PathBuf,
    can_save: bool,
    _lock: Option<std::fs::File>,
    /// A problem from launch that stays true until the app is closed.
    notice: Option<String>,
    save_error: Option<String>,
    last_edit: Instant,
    deleted: Option<(usize, Profile)>,
    /// The profile the sidebar last scrolled to.
    shown: Option<u64>,
    /// What was last sent to Discord, and when.
    applied: Option<(Profile, i64)>,
    commands: Sender<Command>,
    status: Arc<Mutex<(u64, Status)>>,
    web: Arc<Mutex<Web>>,
}

fn main() -> eframe::Result {
    let mut viewport = ViewportBuilder::default()
        .with_title("Presence Manager")
        .with_inner_size([1120.0, 760.0])
        .with_min_inner_size([1040.0, 520.0]);
    // An empty icon keeps the one from the app bundle on a Mac, none at all would show egui's.
    viewport = viewport.with_icon(if cfg!(target_os = "macos") {
        IconData::default()
    } else {
        let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png"));
        icon.expect("the icon is a valid PNG")
    });
    eframe::run_native(
        "Presence Manager",
        eframe::NativeOptions { viewport, ..Default::default() },
        Box::new(|cc| Ok(Box::new(Manager::new(&cc.egui_ctx)))),
    )
}

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as i64
}

impl Manager {
    fn new(ctx: &Context) -> Self {
        style(ctx);

        let folder =
            std::env::var_os("PRESENCE_MANAGER_DIR").map(PathBuf::from).unwrap_or_else(|| {
                dirs::config_dir().unwrap_or_else(std::env::temp_dir).join("Presence Manager")
            });
        let _ = std::fs::create_dir_all(&folder);
        let path = folder.join("profiles.json");
        let mut can_save = true;
        let (mut store, mut notice) = Store::load(&path).unwrap_or_else(|e| {
            can_save = false;
            let notice = format!("Your profiles could not be opened, nothing will be saved: {e}");
            (Store::default(), Some(notice))
        });
        // Two copies of the app would overwrite each other's changes.
        let lock = std::fs::File::create(folder.join("lock")).ok();
        if let Some(Err(TryLockError::WouldBlock)) = lock.as_ref().map(|lock| lock.try_lock()) {
            can_save = false;
            store.active = None;
            notice =
                Some("Presence Manager is already open, changes made here are not saved".into());
        }

        let status = Arc::new(Mutex::new((0, Status::Off)));
        let (commands, receiver) = mpsc::channel();
        std::thread::spawn({
            let (status, ctx) = (status.clone(), ctx.clone());
            move || discord::run(receiver, status, || ctx.request_repaint(), Connection::find)
        });

        let mut manager = Self {
            saved: store.clone(),
            store,
            path,
            can_save,
            _lock: lock,
            notice,
            save_error: None,
            last_edit: Instant::now(),
            deleted: None,
            shown: None,
            applied: None,
            commands,
            status,
            web: Default::default(),
        };
        let active = manager.store.active.filter(|_| manager.store.restore);
        match manager.store.profiles.iter().find(|p| Some(p.id) == active).cloned() {
            Some(profile) if profile.problem().is_none() => manager.apply(profile),
            _ => manager.store.active = None,
        }
        manager
    }

    fn apply(&mut self, profile: Profile) {
        // Editing a live presence should not restart its timer.
        let set_at = match &self.applied {
            Some((old, at))
                if (old.id, old.timer, old.minutes)
                    == (profile.id, profile.timer, profile.minutes) =>
            {
                *at
            }
            _ => now(),
        };
        self.send(Some((profile.client_id.trim().into(), profile.activity(set_at))));
        self.store.active = Some(profile.id);
        self.applied = Some((profile, set_at));
    }

    fn stop(&mut self) {
        self.send(None);
        self.store.active = None;
        self.applied = None;
    }

    /// Tells the worker what to show, or to show nothing.
    fn send(&mut self, presence: Option<(String, Value)>) {
        let mut status = self.status.lock().unwrap();
        status.0 += 1;
        status.1 = if presence.is_some() { Status::Connecting } else { Status::Off };
        let _ = self.commands.send((status.0, presence));
    }

    fn save(&mut self) {
        if !self.can_save || self.store == self.saved {
            return;
        }
        match self.store.save(&self.path) {
            Ok(()) => {
                self.saved = self.store.clone();
                self.save_error = None;
            }
            Err(e) => {
                self.save_error = Some(format!("Could not save, trying again: {e}"));
                self.last_edit = Instant::now() + Duration::from_secs(5);
            }
        }
    }

    fn sidebar(&mut self, ui: &mut Ui) {
        let online = matches!(self.status.lock().unwrap().1, Status::Live { .. });
        ui.label(RichText::new("Profiles").family(bold()).size(18.0));
        ui.add_space(6.0);

        Panel::bottom("sidebar actions").frame(Frame::NONE).show_separator_line(false).show(
            ui,
            |ui| {
                ui.add_space(8.0);
                if let Some((_, profile)) = &self.deleted {
                    let undo = Button::new(format!("Undo delete of {}", profile.title)).truncate();
                    if ui.add_sized([ui.available_width(), 28.0], undo).clicked() {
                        let (index, profile) = self.deleted.take().unwrap();
                        self.store.selected = index.min(self.store.profiles.len());
                        self.store.profiles.insert(self.store.selected, profile);
                    }
                }
                let hint = ui.ctx().format_shortcut(&NEW);
                let new = ui.add_sized([ui.available_width(), 28.0], Button::new("New profile"));
                if new.on_hover_text(hint).clicked() || ui.input_mut(|i| i.consume_shortcut(&NEW)) {
                    // A new profile most likely uses the same application.
                    let client_id = self.store.profiles[self.store.selected].client_id.clone();
                    self.store.profiles.push(Profile {
                        id: now() as u64,
                        client_id,
                        ..Default::default()
                    });
                    self.store.selected = self.store.profiles.len() - 1;
                }
                ui.add_space(4.0);
                ui.checkbox(&mut self.store.restore, "Restore presence on launch");
            },
        );

        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            for (i, profile) in self.store.profiles.iter().enumerate() {
                let (rect, row) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 46.0), Sense::click());
                let selected = i == self.store.selected;
                row.widget_info(|| {
                    WidgetInfo::selected(Role::ListBoxOption, true, selected, &profile.title)
                });
                let visuals = ui.visuals();
                let (title_color, subtitle_color) = if selected {
                    (Color32::WHITE, Color32::from_white_alpha(200))
                } else {
                    (visuals.text_color(), visuals.weak_text_color())
                };
                if selected && self.shown != Some(profile.id) {
                    self.shown = Some(profile.id);
                    row.scroll_to_me(Some(Align::Center));
                }
                if selected {
                    ui.painter().rect_filled(rect, 8, ACCENT);
                } else if row.hovered() || row.has_focus() {
                    ui.painter().rect_filled(rect, 8, visuals.widgets.hovered.weak_bg_fill);
                }
                let live = self.applied.as_ref().is_some_and(|(p, _)| p.id == profile.id);
                let width = rect.width() - if live { 40.0 } else { 20.0 };
                let subtitle = [&profile.details, &profile.state, &profile.name]
                    .into_iter()
                    .find(|text| !text.trim().is_empty())
                    .map_or("Nothing filled in yet", |text| text.as_str());
                let title =
                    if profile.title.trim().is_empty() { "Untitled" } else { &profile.title };
                for (text, size, y, color) in
                    [(title, 14.0, 6.0, title_color), (subtitle, 12.0, 25.0, subtitle_color)]
                {
                    let text = RichText::new(text).size(size).color(color);
                    let galley = WidgetText::from(text).into_galley(
                        ui,
                        Some(TextWrapMode::Truncate),
                        width,
                        TextStyle::Body,
                    );
                    ui.painter().galley(rect.min + vec2(10.0, y), galley, color);
                }
                if live {
                    let center = pos2(rect.right() - 16.0, rect.center().y);
                    let color = if selected { Color32::WHITE } else { GREEN };
                    // Hollow until Discord shows it.
                    if online {
                        ui.painter().circle_filled(center, 4.0, color);
                    } else {
                        ui.painter().circle_stroke(center, 3.5, Stroke::new(1.5, color));
                    }
                }
                if row.clicked() {
                    self.store.selected = i;
                    self.shown = Some(profile.id);
                }
            }
        });
    }

    fn editor(&mut self, ui: &mut Ui) {
        let mut duplicate = ui.input_mut(|i| i.consume_shortcut(&DUPLICATE));
        let mut delete = false;
        let mut refresh = false;
        let client_id = self.store.profiles[self.store.selected].client_id.trim().to_owned();
        let profile = &mut self.store.profiles[self.store.selected];
        ui.push_id(profile.id, |ui| {
            ui.horizontal(|ui| {
                let title = TextEdit::singleline(&mut profile.title)
                    .font(FontId::new(20.0, bold()))
                    .hint_text("Profile name")
                    .char_limit(60)
                    .frame(Frame::NONE)
                    .desired_width(ui.available_width() - 160.0);
                ui.add(title);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    delete = ui.button("Delete").clicked();
                    let hint = ui.ctx().format_shortcut(&DUPLICATE);
                    duplicate |= ui.button("Duplicate").on_hover_text(hint).clicked();
                });
            });
            ui.add_space(8.0);

            let web = self.web.lock().unwrap();
            let app = web.apps.get(&client_id);
            group(ui, "Application", |ui| {
                row(ui, "Application ID", |ui| {
                    text(ui, &mut profile.client_id, "Paste the ID from the Developer Portal", 24)
                });
                row(ui, "", |ui| {
                    match app {
                        Some(Some(app)) => _ = ui.label(format!("Found {}", app.name)),
                        Some(None) => {
                            _ = ui.colored_label(
                                ui.visuals().error_fg_color,
                                "No application has this ID",
                            )
                        }
                        None if profile::valid_id(&client_id) => _ = ui.weak("Looking it up"),
                        None => _ = ui.weak("Free to create"),
                    }
                    ui.hyperlink_to("Open portal", PORTAL);
                    if app.is_some() {
                        let hint = "Look again after changing the application or its images";
                        refresh = ui.link("Refresh").on_hover_text(hint).clicked();
                    }
                });
            });

            group(ui, "Text", |ui| {
                row(ui, "Activity", |ui| {
                    for (kind, label) in [
                        (Kind::Playing, "Playing"),
                        (Kind::Listening, "Listening"),
                        (Kind::Watching, "Watching"),
                        (Kind::Competing, "Competing"),
                    ] {
                        ui.selectable_value(&mut profile.kind, kind, label);
                    }
                });
                let name_hint = match app {
                    Some(Some(app)) => app.name.as_str(),
                    _ => "Same as the application",
                };
                row(ui, "Name", |ui| text(ui, &mut profile.name, name_hint, 128));
                row(ui, "Details", |ui| text(ui, &mut profile.details, "First line", 128));
                row(ui, "State", |ui| text(ui, &mut profile.state, "Second line", 128));
                row(ui, "Member list", |ui| {
                    for (value, label) in [
                        (MemberList::Name, "Name"),
                        (MemberList::Details, "Details"),
                        (MemberList::State, "State"),
                    ] {
                        ui.selectable_value(&mut profile.member_list, value, label)
                            .on_hover_text("What people see next to your name in a server");
                    }
                });
            });

            group(ui, "Images", |ui| {
                for (label, image, caption) in [
                    ("Large image", &mut profile.large_image, &mut profile.large_text),
                    ("Small image", &mut profile.small_image, &mut profile.small_text),
                ] {
                    row(ui, label, |ui| {
                        let assets = app.and_then(|a| a.as_ref()).map_or(&[][..], |a| &a.assets);
                        if !assets.is_empty() {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.menu_button("Uploaded", |ui| {
                                    ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                                        for (name, _) in assets {
                                            if ui.button(name).clicked() {
                                                *image = name.clone();
                                            }
                                        }
                                    });
                                });
                                text(ui, image, "Image link or uploaded image name", 512);
                            });
                        } else {
                            text(ui, image, "Image link or uploaded image name", 512);
                        }
                    });
                    row(ui, "", |ui| text(ui, caption, "Text shown on hover", 128));
                }
            });

            group(ui, "Time and party", |ui| {
                row(ui, "Timer", |ui| {
                    for (timer, label) in [
                        (Timer::Off, "Off"),
                        (Timer::Elapsed, "Elapsed"),
                        (Timer::Countdown, "Countdown"),
                    ] {
                        ui.selectable_value(&mut profile.timer, timer, label);
                    }
                    if profile.timer != Timer::Off {
                        let hint = match profile.timer {
                            Timer::Elapsed => {
                                "Minutes already on the timer when you set the presence"
                            }
                            _ => "Minutes to count down from",
                        };
                        let minutes = DragValue::new(&mut profile.minutes).range(0..=100_000);
                        ui.add(minutes.suffix(" min")).on_hover_text(hint);
                    }
                });
                row(ui, "Party", |ui| {
                    ui.checkbox(&mut profile.show_party, "Show size");
                    if profile.show_party {
                        ui.add_space(8.0);
                        ui.add(DragValue::new(&mut profile.party_size).range(1..=9999));
                        ui.weak("of");
                        ui.add(DragValue::new(&mut profile.party_max).range(1..=9999));
                    }
                });
            });

            group(ui, "Buttons", |ui| {
                for (i, (label, url)) in profile.buttons.iter_mut().enumerate() {
                    row(ui, &format!("Button {}", i + 1), |ui| {
                        let label = TextEdit::singleline(label).hint_text("Label").char_limit(32);
                        ui.add(label.desired_width(130.0));
                        text(ui, url, "https://", 512);
                    });
                }
            });
        });

        if refresh {
            self.web.lock().unwrap().requested.remove(&client_id);
        }
        if duplicate {
            let copy = self.store.profiles[self.store.selected].clone();
            let title = format!("{} copy", copy.title);
            self.store.selected += 1;
            self.store
                .profiles
                .insert(self.store.selected, Profile { id: now() as u64, title, ..copy });
        }
        if delete {
            let profile = self.store.profiles.remove(self.store.selected);
            if self.applied.as_ref().is_some_and(|(p, _)| p.id == profile.id) {
                self.stop();
            }
            self.deleted = Some((self.store.selected, profile));
            if self.store.profiles.is_empty() {
                self.store.profiles.push(Profile { id: now() as u64, ..Default::default() });
            }
            self.store.selected = self.store.selected.min(self.store.profiles.len() - 1);
        }
    }

    fn preview(&mut self, ui: &mut Ui) {
        let profile = self.store.profiles[self.store.selected].clone();
        let status = self.status.lock().unwrap().1.clone();
        let applied = self.applied.clone();
        let live = applied.as_ref().filter(|(p, _)| p.id == profile.id);
        let web = self.web.lock().unwrap();
        let app = web.apps.get(profile.client_id.trim()).and_then(|a| a.as_ref());

        ui.label(RichText::new("Preview").family(bold()).size(18.0));
        ui.add_space(6.0);
        let dark = ui.visuals().dark_mode;
        let placeholder = if dark { Color32::from_gray(62) } else { Color32::from_gray(222) };
        card(ui).show(ui, |ui| {
            ui.set_width(ui.available_width());
            let app_name = app.map_or("Application name", |a| a.name.as_str());
            let name = if profile.name.trim().is_empty() { app_name } else { profile.name.trim() };
            let heading = match profile.kind {
                Kind::Playing => "Playing".into(),
                Kind::Listening => format!("Listening to {name}"),
                Kind::Watching => format!("Watching {name}"),
                Kind::Competing => format!("Competing in {name}"),
            };
            ui.add(Label::new(RichText::new(heading).size(12.0).weak()).truncate());
            ui.add_space(4.0);
            ui.horizontal_top(|ui| {
                let find = |image: &str| {
                    let image = image.trim();
                    let url = match app.and_then(|a| a.assets.iter().find(|(n, _)| n == image)) {
                        Some((_, url)) => url,
                        None => image,
                    };
                    Some(Image::new(web.images.get(url)?.as_ref()?))
                };
                let (rect, large) = ui.allocate_exact_size(vec2(72.0, 72.0), Sense::hover());
                let icon = app
                    .and_then(|a| a.icon.as_deref())
                    .filter(|_| profile.large_image.trim().is_empty());
                match find(&profile.large_image).or_else(|| find(icon?)) {
                    Some(image) => image.corner_radius(8).paint_at(ui, rect),
                    None => _ = ui.painter().rect_filled(rect, 8, placeholder),
                }
                if !profile.large_text.is_empty() {
                    large.on_hover_text(&profile.large_text);
                }
                if !profile.small_image.trim().is_empty() {
                    let small = Rect::from_center_size(rect.max - vec2(6.0, 6.0), vec2(26.0, 26.0));
                    let ring = ui.visuals().window_fill;
                    ui.painter().circle_filled(small.center(), 16.0, ring);
                    match find(&profile.small_image) {
                        Some(image) => image.corner_radius(13).paint_at(ui, small),
                        None => _ = ui.painter().circle_filled(small.center(), 13.0, placeholder),
                    }
                    if !profile.small_text.is_empty() {
                        ui.interact(small, ui.scope_id().with("small"), Sense::hover())
                            .on_hover_text(&profile.small_text);
                    }
                }
                ui.add_space(6.0);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    let mut state = profile.state.trim().to_owned();
                    if profile.show_party {
                        state =
                            format!("{state} ({} of {})", profile.party_size, profile.party_max);
                    }
                    // Only Playing puts the name on its own line, the rest have it in the heading.
                    let playing = profile.kind == Kind::Playing;
                    let first = if playing { name } else { profile.details.trim() };
                    if !first.is_empty() {
                        ui.add(Label::new(RichText::new(first).family(bold())).truncate());
                    }
                    if playing && !profile.details.trim().is_empty() {
                        ui.add(
                            Label::new(RichText::new(profile.details.trim()).size(13.0)).truncate(),
                        );
                    }
                    if !state.trim().is_empty() {
                        ui.add(Label::new(RichText::new(state.trim()).size(13.0)).truncate());
                    }

                    let time = now();
                    let (start, end) = profile.times(live.map_or(time, |(_, at)| *at));
                    let clock = |ms: i64| {
                        let s = ms.max(0) / 1000;
                        match s / 3600 {
                            0 => format!("{}:{:02}", s / 60, s % 60),
                            h => format!("{h}:{:02}:{:02}", s / 60 % 60, s % 60),
                        }
                    };
                    let media = matches!(profile.kind, Kind::Listening | Kind::Watching);
                    match (start, end) {
                        (Some(start), Some(end)) if media => {
                            let total = (end - start).max(1);
                            let done = (time - start).clamp(0, total);
                            ui.add_space(4.0);
                            let bar = ProgressBar::new(done as f32 / total as f32);
                            ui.add(bar.desired_height(4.0).fill(ui.visuals().text_color()));
                            ui.weak(format!("{} / {}", clock(done), clock(total)));
                        }
                        (_, Some(end)) => {
                            _ = ui.colored_label(GREEN, format!("{} left", clock(end - time)))
                        }
                        (Some(start), _) => _ = ui.colored_label(GREEN, clock(time - start)),
                        _ => {}
                    }
                });
            });
            for (label, url) in &profile.buttons {
                if !label.trim().is_empty() {
                    ui.add_space(2.0);
                    let button = Button::new(label.trim()).truncate();
                    ui.add_sized([ui.available_width(), 30.0], button).on_hover_text(url);
                }
            }
        });
        drop(web);
        ui.add_space(12.0);

        let problem = profile.problem();
        let unchanged = live.is_some_and(|(p, _)| {
            Profile { title: String::new(), ..p.clone() }
                == Profile { title: String::new(), ..profile.clone() }
        });
        let label = match (&applied, live) {
            (_, Some(_)) if unchanged => match status {
                Status::Live { .. } => "Presence is set",
                Status::Waiting => "Waiting for Discord",
                _ => "Connecting",
            },
            (_, Some(_)) => "Update presence",
            (Some(_), None) => "Switch to this profile",
            _ => "Set presence",
        };
        let ready = problem.is_none() && !unchanged;
        ui.add_enabled_ui(ready, |ui| {
            let button = Button::new(RichText::new(label).color(Color32::WHITE)).fill(ACCENT);
            let hint = ui.ctx().format_shortcut(&SET);
            let clicked =
                ui.add_sized([ui.available_width(), 34.0], button).on_hover_text(hint).clicked();
            if clicked || (ready && ui.input_mut(|i| i.consume_shortcut(&SET))) {
                self.apply(profile.clone());
            }
        });
        if applied.is_some() {
            let hint = ui.ctx().format_shortcut(&STOP);
            let button = ui.add_sized([ui.available_width(), 30.0], Button::new("Stop"));
            if button.on_hover_text(hint).clicked() || ui.input_mut(|i| i.consume_shortcut(&STOP)) {
                self.stop();
            }
        }
        ui.add_space(6.0);

        let (weak, warn) = (ui.visuals().weak_text_color(), ui.visuals().warn_fg_color);
        let error = ui.visuals().error_fg_color;
        let (color, message) = match (status, problem) {
            (Status::Rejected(message), _) => (error, format!("Discord refused this: {message}")),
            (_, Some(problem)) => (warn, problem),
            (Status::Off, _) => (weak, "No presence set".into()),
            (Status::Connecting, _) => (weak, "Connecting to Discord".into()),
            (Status::Waiting, _) => (warn, "Waiting for the Discord app to open".into()),
            (Status::Live { user }, _) => {
                let active = self.store.profiles.iter().find(|p| Some(p.id) == self.store.active);
                let title = active.map_or("", |p| p.title.as_str());
                (GREEN, format!("Showing {title} as {user}"))
            }
        };
        ui.colored_label(color, message);
        for message in [&self.notice, &self.save_error].into_iter().flatten() {
            ui.colored_label(error, message);
        }
    }
}

impl eframe::App for Manager {
    /// Unlike `ui`, this also runs while the window is hidden.
    fn logic(&mut self, ctx: &Context, frame: &mut eframe::Frame) {
        if self.applied.is_some() && matches!(self.status.lock().unwrap().1, Status::Rejected(_)) {
            self.applied = None;
            self.store.active = None;
        }
        // Quitting ends the presence, so on a Mac closing the window only puts it in the Dock.
        if cfg!(target_os = "macos")
            && self.applied.is_some()
            && ctx.input(|i| i.viewport().close_requested())
        {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            minimize(frame);
        }
        // Keeps the timer in the preview moving. A hidden window has to ask as well,
        // or it would come back showing an old picture.
        let hidden = ctx
            .input(|i| i.viewport().minimized == Some(true) || i.viewport().occluded == Some(true));
        if self.applied.is_some() || hidden {
            ctx.request_repaint_after(Duration::from_millis(500));
        }
        // Wait for a pause in typing before saving or looking anything up.
        if self.last_edit.elapsed() < Duration::from_millis(500) {
            ctx.request_repaint_after(Duration::from_millis(550));
        } else {
            self.save();
            web::request(&self.store.profiles[self.store.selected], &self.web, ctx);
        }
    }

    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if ctx.input_mut(|i| i.consume_shortcut(&MINIMIZE)) {
            minimize(frame);
        }

        let before = self.store.clone();
        let fill = ui.visuals().panel_fill;
        let side = Frame::new().fill(ui.visuals().extreme_bg_color).inner_margin(14);
        Panel::left("profiles")
            .exact_size(220.0)
            .resizable(false)
            .frame(side)
            .show(ui, |ui| self.sidebar(ui));
        let frame = Frame::new().fill(fill).inner_margin(16);
        Panel::right("preview")
            .exact_size(300.0)
            .resizable(false)
            .frame(frame)
            .show(ui, |ui| self.preview(ui));
        CentralPanel::default().frame(frame).show(ui, |ui| {
            ScrollArea::vertical().auto_shrink(false).show(ui, |ui| self.editor(ui));
        });

        if before != self.store {
            self.last_edit = Instant::now();
            // The preview is drawn before the editor, so draw it again with the change.
            ctx.request_repaint();
        }
    }

    fn on_exit(&mut self) {
        self.save();
    }
}

/// Not with `ViewportCommand::Minimized`: on a Mac egui then takes the window for
/// minimized forever, and it stays frozen after coming back from the Dock.
fn minimize(frame: &eframe::Frame) {
    if let Some(window) = frame.winit_window() {
        window.set_minimized(true);
    }
}

fn bold() -> FontFamily {
    FontFamily::Name("bold".into())
}

fn card(ui: &Ui) -> Frame {
    Frame::new()
        .fill(ui.visuals().window_fill)
        .stroke(ui.visuals().window_stroke)
        .corner_radius(10)
        .inner_margin(12)
}

fn group(ui: &mut Ui, title: &str, add: impl FnOnce(&mut Ui)) {
    ui.label(RichText::new(title).family(bold()));
    card(ui).show(ui, |ui| {
        ui.set_width(ui.available_width());
        add(ui);
    });
    ui.add_space(10.0);
}

fn row(ui: &mut Ui, label: &str, add: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        let size = vec2(96.0, ui.spacing().interact_size.y);
        ui.allocate_ui_with_layout(size, Layout::left_to_right(Align::Center), |ui| {
            ui.set_min_size(size);
            ui.label(label);
        });
        add(ui);
    });
}

fn text(ui: &mut Ui, value: &mut String, hint: &str, limit: usize) {
    let width = ui.available_width();
    let edit = TextEdit::singleline(value).hint_text(hint.to_owned()).char_limit(limit);
    ui.add(edit.desired_width(width));
}

fn style(ctx: &Context) {
    // Use the system's own font. San Francisco is one variable file, Segoe has a file per weight.
    let mut fonts = FontDefinitions::default();
    let fallback = fonts.families[&FontFamily::Proportional].clone();
    fonts.families.insert(bold(), fallback);
    for (family, name, path, weight) in [
        (
            FontFamily::Proportional,
            "system",
            ["/System/Library/Fonts/SFNS.ttf", r"C:\Windows\Fonts\segoeui.ttf"],
            400.0,
        ),
        (
            bold(),
            "system bold",
            ["/System/Library/Fonts/SFNS.ttf", r"C:\Windows\Fonts\seguisb.ttf"],
            600.0,
        ),
    ] {
        if let Some(bytes) = path.iter().find_map(|p| std::fs::read(p).ok()) {
            let mut font = FontData::from_owned(bytes);
            font.tweak.coords = epaint::text::VariationCoords::new([(b"wght", weight)]);
            fonts.font_data.insert(name.into(), Arc::new(font));
            fonts.families.get_mut(&family).unwrap().insert(0, name.into());
        }
    }
    ctx.set_fonts(fonts);

    for (theme, sidebar, panel, card, line, control, hover, body, weak) in [
        (
            Theme::Light,
            0xE9E9EC,
            0xF5F5F7,
            0xFFFFFF,
            0xDEDEE3,
            0xEDEDF0,
            0xE0E0E5,
            0x1D1D1F,
            0x6A6A70,
        ),
        (
            Theme::Dark,
            0x1A1A1D,
            0x222225,
            0x2C2C30,
            0x3B3B40,
            0x3A3A3F,
            0x48484E,
            0xECECEE,
            0xA2A2A9,
        ),
    ] {
        let color = |hex: u32| Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8);
        ctx.style_mut_of(theme, |style| {
            style.spacing.item_spacing = vec2(8.0, 8.0);
            style.spacing.button_padding = vec2(10.0, 4.0);
            style.spacing.interact_size.y = 26.0;
            for size in [TextStyle::Body, TextStyle::Button] {
                style.text_styles.insert(size, FontId::proportional(14.0));
            }
            let v = &mut style.visuals;
            v.extreme_bg_color = color(sidebar);
            v.panel_fill = color(panel);
            v.window_fill = color(card);
            v.window_stroke = Stroke::new(1.0, color(line));
            v.text_edit_bg_color = Some(color(panel));
            v.weak_text_color = Some(color(weak));
            let dark = theme == Theme::Dark;
            v.error_fg_color = color(if dark { 0xFF7B7B } else { 0xC0282D });
            v.warn_fg_color = color(if dark { 0xE8B75A } else { 0x8F5700 });
            v.selection.bg_fill = ACCENT;
            v.selection.stroke = Stroke::new(1.0, Color32::WHITE);
            v.hyperlink_color = color(if dark { 0x9AA4FF } else { 0x4450D8 });
            v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, color(line));
            for (widget, fill) in [
                (&mut v.widgets.noninteractive, panel),
                (&mut v.widgets.inactive, control),
                (&mut v.widgets.hovered, hover),
                (&mut v.widgets.active, hover),
                (&mut v.widgets.open, hover),
            ] {
                widget.bg_fill = color(fill);
                widget.weak_bg_fill = color(fill);
                widget.fg_stroke.color = color(body);
                widget.corner_radius = CornerRadius::same(6);
                widget.expansion = 0.0;
            }
            v.widgets.inactive.bg_stroke = Stroke::new(1.0, color(line));
        });
    }
}
