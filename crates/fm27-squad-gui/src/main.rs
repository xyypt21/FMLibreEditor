//! A standalone window for FM27 squad depth: ACA/APA, the gaps a formation leaves, and whom the sell rules allow.
//!
//! It connects by itself, reads every 30 seconds, and only reads the game. The rules live in `fm27-growth-model` beside
//! the growth window's, and both windows share one settings file.
//!
//! ```text
//! cargo run -p fm27-squad-gui
//! ```

#![cfg_attr(windows, windows_subsystem = "windows")]

mod worker;

use std::sync::mpsc::{Receiver, Sender};
use std::time::Duration;

use eframe::egui;
use egui::{Align, Color32, RichText};
use fm27_growth_model::{
    DEFAULT_FORMATION, GrowthSettings, formation_text, load_formation, load_settings, parse_formation, position_counts,
    save_formation,
};

use worker::{Command, Event, SquadView};

const GAP_COLOR: Color32 = Color32::from_rgb(0xb0, 0x00, 0x20);
const GAP_COLOR_DARK: Color32 = Color32::from_rgb(0xff, 0x7b, 0x72);
const GOOD_COLOR: Color32 = Color32::from_rgb(0x1a, 0x7f, 0x37);
const GOOD_COLOR_DARK: Color32 = Color32::from_rgb(0x5c, 0xc9, 0x8a);
const MUTED_COLOR: Color32 = Color32::from_rgb(0x5f, 0x63, 0x68);
const MUTED_COLOR_DARK: Color32 = Color32::from_rgb(0x9a, 0x9f, 0xa5);

/// The height of one table row, and the gap between rows.
const ROW_HEIGHT: f32 = 16.0;
const ROW_SPACING: f32 = 2.0;

/// The positions table, grouped: keepers, defenders, midfield, attack. Every one of the 15 positions appears once.
const POSITION_GROUPS: [(&str, &[&str]); 4] = [
    ("Keeper", &["GK", "SW"]),
    ("Defence", &["DL", "DC", "DR", "WBL", "WBR"]),
    ("Midfield", &["DM", "MC"]),
    ("Attack", &["ML", "MR", "AML", "AMC", "AMR", "ST"]),
];

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1120.0, 780.0]).with_min_inner_size([900.0, 600.0]),
        ..Default::default()
    };
    eframe::run_native(
        "FM27 Squad Gaps",
        options,
        Box::new(|cc| {
            install_fonts(&cc.egui_ctx);
            install_style(&cc.egui_ctx);
            Ok(Box::new(App::new()))
        }),
    )
}

/// Adds a Windows CJK font as a fallback, so Chinese club and player names do not render as boxes.
fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    for path in [r"C:\Windows\Fonts\msyh.ttc", r"C:\Windows\Fonts\simhei.ttf", r"C:\Windows\Fonts\simsun.ttc"] {
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        fonts.font_data.insert("cjk".to_owned(), egui::FontData::from_owned(bytes).into());
        for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
            fonts.families.entry(family).or_default().push("cjk".to_owned());
        }
        break;
    }
    ctx.set_fonts(fonts);
}

/// Tightens the default spacing so two tables fit without scrolling the window itself.
fn install_style(ctx: &egui::Context) {
    ctx.all_styles_mut(|style| {
        style.spacing.item_spacing = egui::vec2(8.0, ROW_SPACING + 2.0);
        style.spacing.button_padding = egui::vec2(8.0, 3.0);
        style.spacing.interact_size.y = 18.0;
    });
}

fn muted(ui: &egui::Ui) -> Color32 {
    if ui.visuals().dark_mode { MUTED_COLOR_DARK } else { MUTED_COLOR }
}

fn gap(ui: &egui::Ui) -> Color32 {
    if ui.visuals().dark_mode { GAP_COLOR_DARK } else { GAP_COLOR }
}

fn good(ui: &egui::Ui) -> Color32 {
    if ui.visuals().dark_mode { GOOD_COLOR_DARK } else { GOOD_COLOR }
}

struct App {
    commands: Sender<Command>,
    events: Receiver<Event>,
    settings: GrowthSettings,
    /// The starters of every position, in the game's order; edited in the positions table.
    counts: Vec<(String, u8)>,
    formation_error: Option<String>,
    view: Option<SquadView>,
    status: String,
    error: Option<String>,
    paused: bool,
    show_rules: bool,
}

impl App {
    fn new() -> Self {
        let mut settings = load_settings();
        // The formation file is the source; an older settings file and then the default fill the gap.
        let counts = load_formation()
            .or_else(|| parse_formation(&settings.formation).ok().map(|formation| position_counts(&formation)))
            .unwrap_or_else(default_counts);
        // Keep the worker's copy valid and in the game's order.
        settings.formation = formation_text(&counts);
        let (commands, events) = worker::spawn(settings.clone());
        Self {
            commands,
            events,
            counts,
            settings,
            formation_error: None,
            view: None,
            status: "Looking for the game…".to_owned(),
            error: None,
            paused: false,
            show_rules: false,
        }
    }

    fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }

    /// Applies the edited starters when they add up to 11; otherwise the last valid formation stays in use.
    fn apply_counts(&mut self) {
        let starters: u32 = self.counts.iter().map(|(_, count)| u32::from(*count)).sum();
        if starters != 11 {
            self.formation_error =
                Some(format!("the starters must add up to 11, not {starters}; the previous formation stays in use"));
            return;
        }
        self.formation_error = None;
        self.settings.formation = formation_text(&self.counts);
        self.send(Command::Settings(self.settings.clone()));
    }

    fn on_event(&mut self, event: Event) {
        match event {
            Event::Status(status) => self.status = status,
            Event::Connected => {}
            Event::Report(result) => match *result {
                Ok(view) => {
                    self.error = None;
                    self.view = Some(view);
                }
                Err(error) => self.error = Some(error),
            },
        }
    }

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        ui.add_space(3.0);
        ui.horizontal(|ui| {
            let pause = if self.paused { "Resume" } else { "Pause" };
            if ui.add(egui::Button::new(pause).min_size(egui::vec2(64.0, 22.0))).clicked() {
                self.paused = !self.paused;
                self.send(Command::Pause(self.paused));
            }
            if ui.add_enabled(!self.paused, egui::Button::new("Refresh")).clicked() {
                self.send(Command::Refresh);
            }
            if ui.button("Rules").clicked() {
                self.show_rules = true;
            }
            ui.separator();
            if let Some(error) = &self.error {
                ui.add(egui::Label::new(RichText::new(error).color(gap(ui))).truncate());
            } else if let Some(view) = &self.view {
                let state = if self.paused { "paused" } else { "live" };
                ui.label(RichText::new(state).color(muted(ui)));
                ui.label(RichText::new("·").color(muted(ui)));
                ui.label(RichText::new(format!("updated {}", view.updated)).color(muted(ui)));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if let Some(date) = &view.date {
                        ui.label(RichText::new(format!("date {date}")).monospace().color(muted(ui)));
                    }
                });
            } else {
                ui.spinner();
                ui.label(RichText::new(&self.status).color(muted(ui)));
            }
        });

        if let Some(view) = &self.view {
            ui.horizontal_wrapped(|ui| {
                let floor = view.squad.floor.map_or_else(|| "-".to_owned(), |floor| floor.to_string());
                metric_strip(
                    ui,
                    &[
                        ("players", view.players.to_string()),
                        ("in squad", view.squad.unique.to_string()),
                        ("floor", floor),
                        ("loaned out", view.squad.loaned_out.len().to_string()),
                        ("leaving", view.leaving.to_string()),
                        ("joining", view.joining.to_string()),
                    ],
                );
                if let Some(error) = &view.transfer_error {
                    ui.colored_label(gap(ui), format!("transfers not read: {error}"));
                }
            });
        }
        ui.add_space(2.0);
    }

    fn positions_panel(&mut self, ui: &mut egui::Ui) {
        let starters: u32 = self.counts.iter().map(|(_, count)| u32::from(*count)).sum();
        ui.horizontal(|ui| {
            ui.label(RichText::new("Formation").strong());
            ui.label(RichText::new(format!("{starters}/11")).strong().color(if starters == 11 {
                good(ui)
            } else {
                gap(ui)
            }));
            ui.label(RichText::new("Starters editable · 0 = unused").small().color(muted(ui)));
        });
        if let Some(error) = &self.formation_error {
            ui.label(RichText::new(format!("Formation: {error}")).small().color(gap(ui)));
        }
        ui.add_space(3.0);

        struct Row {
            filled: usize,
            quota: usize,
            highest: Option<i32>,
            weakest: Option<i32>,
            weak: usize,
            missing: usize,
            covered: bool,
            status: String,
        }
        // The last report, matched to the positions in editing order, so the counts can change without borrowing the
        // view while the table is edited.
        let rows: Vec<Option<Row>> = self
            .counts
            .iter()
            .map(|(position, _)| {
                self.view
                    .as_ref()
                    .and_then(|view| view.squad.positions.iter().find(|line| &line.position == position))
                    .map(|line| Row {
                        filled: line.count(),
                        quota: line.quota,
                        highest: line.highest_apa(),
                        weakest: line.weakest_apa(),
                        weak: line.weak,
                        missing: line.missing,
                        covered: !line.covers.is_empty(),
                        status: line.status(),
                    })
            })
            .collect();

        // Keep one line free under the table, so the summary stays visible instead of being pushed out of the window.
        let gaps: Vec<String> = self
            .counts
            .iter()
            .zip(rows.iter())
            .filter_map(|((position, _), row)| {
                let row = row.as_ref()?;
                (row.missing > 0).then(|| format!("{position} x{}", row.missing))
            })
            .collect();
        let footer = ui.text_style_height(&egui::TextStyle::Body) + 8.0;

        let spacing = 10.0;
        let position_width = 58.0;
        let starters_width = 52.0;
        let filled_width = 56.0;
        let level_width = 42.0;
        let status_width = (ui.available_width()
            - position_width
            - starters_width
            - filled_width
            - level_width * 2.0
            - spacing * 5.0
            - 14.0)
            .max(110.0);

        let mut changed = false;
        egui::ScrollArea::both()
            .id_salt("positions")
            .auto_shrink([false, true])
            .max_height((ui.available_height() - footer).max(80.0))
            .show(ui, |ui| {
                egui::Grid::new("positions").num_columns(6).striped(true).spacing([spacing, ROW_SPACING]).show(
                    ui,
                    |ui| {
                        heading(ui, position_width, "Pos", Align::LEFT);
                        heading(ui, starters_width, "Starters", Align::RIGHT);
                        heading(ui, filled_width, "Filled", Align::RIGHT);
                        heading(ui, level_width, "High", Align::RIGHT);
                        heading(ui, level_width, "Low", Align::RIGHT);
                        heading(ui, status_width, "Status", Align::LEFT);
                        ui.end_row();

                        for (group, positions) in POSITION_GROUPS {
                            group_row(
                                ui,
                                group,
                                [position_width, starters_width, filled_width, level_width * 2.0, status_width],
                            );
                            for position in positions {
                                let Some(index) = self.counts.iter().position(|(key, _)| key == position) else {
                                    continue;
                                };
                                ui.add_sized(
                                    [position_width, ROW_HEIGHT],
                                    egui::Label::new(RichText::new(*position).strong()),
                                );
                                changed |= ui
                                    .add_sized(
                                        [starters_width, 18.0],
                                        egui::DragValue::new(&mut self.counts[index].1).range(0..=11),
                                    )
                                    .changed();
                                match &rows[index] {
                                    Some(row) => {
                                        number_cell(ui, filled_width, format!("{}/{}", row.filled, row.quota));
                                        number_cell(
                                            ui,
                                            level_width,
                                            row.highest.map_or_else(|| "-".to_owned(), |apa| apa.to_string()),
                                        );
                                        number_cell(
                                            ui,
                                            level_width,
                                            row.weakest.map_or_else(|| "-".to_owned(), |apa| apa.to_string()),
                                        );
                                        let color = if row.quota == 0 {
                                            Some(muted(ui))
                                        } else if row.missing > 0 || row.filled == 0 || row.filled < row.quota {
                                            Some(gap(ui))
                                        } else if row.weak > 0 && row.covered {
                                            Some(good(ui))
                                        } else {
                                            None
                                        };
                                        let text = match color {
                                            Some(color) => RichText::new(&row.status).color(color),
                                            None => RichText::new(&row.status),
                                        };
                                        ui.add_sized([status_width, ROW_HEIGHT], egui::Label::new(text).truncate());
                                    }
                                    None => {
                                        number_cell(ui, filled_width, "-");
                                        number_cell(ui, level_width, "-");
                                        number_cell(ui, level_width, "-");
                                        ui.add_sized(
                                            [status_width, ROW_HEIGHT],
                                            egui::Label::new(RichText::new("waiting").color(muted(ui))),
                                        );
                                    }
                                }
                                ui.end_row();
                            }
                        }
                    },
                );
            });
        if changed {
            self.apply_counts();
        }

        ui.add_space(4.0);
        if self.view.is_none() {
            ui.label(RichText::new("Needs depth: waiting for a game read").color(muted(ui)));
        } else if gaps.is_empty() {
            ui.label(RichText::new("Needs depth: none").color(good(ui)));
        } else {
            ui.label(RichText::new(format!("Needs depth: {}", gaps.join(", "))).color(gap(ui)));
        }
    }

    fn sell_panel(&mut self, ui: &mut egui::Ui) {
        let Some(view) = &self.view else {
            ui.label(RichText::new("Sell candidates").strong());
            ui.add_space(4.0);
            ui.label(RichText::new("Waiting for a game read").small().color(muted(ui)));
            return;
        };
        let squad = &view.squad;

        let spacing = 8.0;
        let name_width = 148.0;
        let age_width = 40.0;
        let number_width = 36.0;
        let reason_width =
            (ui.available_width() - name_width - age_width - number_width * 4.0 - spacing * 6.0 - 16.0).max(110.0);

        ui.horizontal(|ui| {
            ui.label(RichText::new("Sell candidates").strong());
            ui.label(RichText::new(squad.sell.len().to_string()).strong().color(muted(ui)));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(RichText::new("oldest first").small().color(muted(ui)));
            });
        });
        ui.add_space(3.0);
        egui::ScrollArea::both().id_salt("sell").auto_shrink([false, false]).show(ui, |ui| {
            egui::Grid::new("sell").num_columns(7).striped(true).spacing([spacing, ROW_SPACING]).show(ui, |ui| {
                heading(ui, name_width, "Name", Align::LEFT);
                heading(ui, age_width, "Age", Align::RIGHT);
                heading(ui, number_width, "CA", Align::RIGHT);
                heading(ui, number_width, "PA", Align::RIGHT);
                heading(ui, number_width, "ACA", Align::RIGHT);
                heading(ui, number_width, "APA", Align::RIGHT);
                heading(ui, reason_width, "Reason", Align::LEFT);
                ui.end_row();
                if squad.sell.is_empty() {
                    ui.add_sized([name_width, ROW_HEIGHT], egui::Label::new(RichText::new("nobody").color(muted(ui))));
                    for width in [age_width, number_width, number_width, number_width, number_width, reason_width] {
                        ui.add_sized([width, ROW_HEIGHT], egui::Label::new(""));
                    }
                    ui.end_row();
                }
                for sale in &squad.sell {
                    let player = &sale.player;
                    ui.add_sized([name_width, ROW_HEIGHT], egui::Label::new(RichText::new(&player.name)).truncate());
                    number_cell(ui, age_width, player.age.map_or_else(|| "-".to_owned(), |age| format!("{age:.1}")));
                    number_cell(ui, number_width, player.ca.to_string());
                    number_cell(ui, number_width, player.pa.to_string());
                    number_cell(ui, number_width, player.aca.to_string());
                    number_cell(ui, number_width, player.apa.to_string());
                    ui.add_sized(
                        [reason_width, ROW_HEIGHT],
                        egui::Label::new(RichText::new(&sale.reason).color(muted(ui))).truncate(),
                    );
                    ui.end_row();
                }
            });
        });
    }

    fn rules_body(&self, ui: &mut egui::Ui) {
        let settings = &self.settings;
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.label(
                "The window reads the human manager's clubs, their teams and B teams, and never writes to the game. \
                 It refreshes every 30 seconds; Pause stops the reads, Refresh reads at once.",
            );
            ui.add_space(4.0);
            ui.strong("ACA and APA");
            ui.label(format!(
                "CA after N years = round(CA + {} × 12 × N). An unknown age or an age at or above {} is just CA.",
                settings.monthly_gain, settings.max_age
            ));
            ui.label(format!(
                "APA = min(PA, CA after (max_age − age), CA after {} years).",
                number(settings.apa_shortfall_years)
            ));
            ui.label(format!(
                "ACA = max(CA, min(CA after {} years, the age cap, APA)). The age cap is the same stepped one the growth window uses.",
                number(settings.aca_growth_years)
            ));
            ui.add_space(4.0);
            ui.strong("Depth");
            ui.label(
                "Edit the Starters column; the counts must add up to 11. Every position is shown, and a count of 0 leaves it unused. \
                 The goalkeeper needs 2 players; every other used position gets 2 per starter plus 2. \
                 Players are ranked by ACA, then APA; one player can fill every position he can play (rated 15 or more).",
            );
            ui.label(
                "The floor is the highest of the lowest 20% of the selected players' APA. A selected player at or below it is weak. \
                 A weak player is covered by a left-over player who can play the position with a higher APA.",
            );
            ui.add_space(4.0);
            ui.strong("Sell");
            ui.label(format!(
                "A left-over player can be sold when he is older than {}, or older than {} with an APA at or below the floor.",
                settings.max_age,
                number(f32::from(settings.max_age) - settings.apa_shortfall_years)
            ));
            ui.label("Players on loan at another club are left out of the squad; players on loan here stay.");
            ui.label(
                "A player with a transfer or loan away agreed is left out, and a player with a transfer or loan to the \
                 club agreed is added, as the game will have the squad on the day of the move.",
            );
            ui.add_space(4.0);
            ui.strong("Settings");
            ui.label(
                "The formation is read from `%APPDATA%\\fm27-growth\\formation.json` at start and saved there when the \
                 window closes. The growth settings are shared with the growth window and are edited there.",
            );
        });
    }
}

/// A compact `name value` pair for the summary strip.
fn metric_strip(ui: &mut egui::Ui, metrics: &[(&str, String)]) {
    for (index, (name, value)) in metrics.iter().enumerate() {
        if index > 0 {
            ui.label(RichText::new("·").color(muted(ui)));
        }
        ui.label(RichText::new(*name).small().color(muted(ui)));
        ui.label(RichText::new(value).strong());
    }
}

fn heading(ui: &mut egui::Ui, width: f32, text: &str, align: Align) {
    let text = RichText::new(text).small().strong().color(muted(ui));
    ui.add_sized([width, ROW_HEIGHT], egui::Label::new(text).halign(align));
}

fn number_cell(ui: &mut egui::Ui, width: f32, text: impl Into<String>) {
    let text = RichText::new(text.into()).monospace();
    ui.add_sized([width, ROW_HEIGHT], egui::Label::new(text).halign(Align::RIGHT));
}

/// A full-width group label, with the other columns left empty so the grid keeps its alignment.
fn group_row(ui: &mut egui::Ui, name: &str, widths: [f32; 5]) {
    let text = RichText::new(name).small().strong().color(muted(ui));
    ui.add_sized([widths[0], ROW_HEIGHT], egui::Label::new(text));
    for width in widths.iter().skip(1) {
        ui.add_sized([*width, ROW_HEIGHT], egui::Label::new(""));
    }
    ui.end_row();
}

fn number(value: f32) -> String {
    if value.fract() == 0.0 { format!("{value:.0}") } else { format!("{value}") }
}

/// The default formation as editable counts.
fn default_counts() -> Vec<(String, u8)> {
    parse_formation(DEFAULT_FORMATION).map_or_else(|_| Vec::new(), |formation| position_counts(&formation))
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        while let Ok(event) = self.events.try_recv() {
            self.on_event(event);
        }

        egui::Panel::top("top").show(ui, |ui| self.top_bar(ui));
        // Half the width for the sell candidates on the right, the other half for the positions.
        let half = (ui.available_width() * 0.5).max(300.0);
        egui::Panel::right("sell_half").exact_size(half).show(ui, |ui| {
            ui.add_space(2.0);
            self.sell_panel(ui);
        });
        egui::CentralPanel::default_margins().show(ui, |ui| self.positions_panel(ui));

        if self.show_rules {
            let mut open = self.show_rules;
            egui::Window::new("Squad rules")
                .open(&mut open)
                .collapsible(false)
                .resizable(true)
                .default_width(560.0)
                .default_height(500.0)
                .show(ui.ctx(), |ui| self.rules_body(ui));
            self.show_rules = open;
        }

        ui.ctx().request_repaint_after(Duration::from_millis(200));
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        // Save the last valid formation, never an unfinished edit. It is read back at the next start.
        let counts = parse_formation(&self.settings.formation)
            .map_or_else(|_| default_counts(), |formation| position_counts(&formation));
        let _ = save_formation(&counts);
    }
}
