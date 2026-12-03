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
    save_formation, update_settings,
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
    show_rules: bool,
    show_settings: bool,
    /// Whether the ACA/APA settings were edited and are to be saved on exit.
    settings_dirty: bool,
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
            show_rules: false,
            show_settings: false,
            settings_dirty: false,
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
            if ui.add(egui::Button::new("Refresh").min_size(egui::vec2(64.0, 22.0))).clicked() {
                self.send(Command::Refresh);
            }
            if ui.button("Rules").clicked() {
                self.show_rules = true;
            }
            if ui.button("ACA / APA settings").clicked() {
                self.show_settings = true;
            }
            ui.separator();
            if let Some(error) = &self.error {
                ui.add(egui::Label::new(RichText::new(error).color(gap(ui))).truncate());
            } else if let Some(view) = &self.view {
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
            missing: usize,
            score: i32,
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
                        missing: line.missing,
                        score: line.gap_score,
                    })
            })
            .collect();

        // Keep one line free under the table, so the summary stays visible instead of being pushed out of the window.
        // Positions short of depth are scored by how far their uncovered weak players fall below the floor, worst first.
        let mut gaps: Vec<(&str, i32, usize)> = self
            .counts
            .iter()
            .zip(rows.iter())
            .filter_map(|((position, _), row)| {
                let row = row.as_ref()?;
                (row.missing > 0).then_some((position.as_str(), row.score, row.missing))
            })
            .collect();
        gaps.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
        let gaps: Vec<String> =
            gaps.iter().map(|(position, score, missing)| format!("{position} {score} (x{missing})")).collect();
        let footer = ui.text_style_height(&egui::TextStyle::Body) + 8.0;

        let spacing = 10.0;
        let position_width = 58.0;
        let starters_width = 52.0;
        let filled_width = 56.0;
        let level_width = 42.0;

        let mut changed = false;
        egui::ScrollArea::both()
            .id_salt("positions")
            .auto_shrink([false, true])
            .max_height((ui.available_height() - footer).max(80.0))
            .show(ui, |ui| {
                egui::Grid::new("positions").num_columns(5).striped(true).spacing([spacing, ROW_SPACING]).show(
                    ui,
                    |ui| {
                        heading(ui, position_width, "Pos", Align::LEFT);
                        heading(ui, starters_width, "Starters", Align::RIGHT);
                        heading(ui, filled_width, "Filled", Align::RIGHT);
                        heading(ui, level_width, "High", Align::RIGHT);
                        heading(ui, level_width, "Low", Align::RIGHT);
                        ui.end_row();

                        for (group, positions) in POSITION_GROUPS {
                            group_row(ui, group, &[position_width, starters_width, filled_width, level_width * 2.0]);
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
                                    }
                                    None => {
                                        number_cell(ui, filled_width, "-");
                                        number_cell(ui, level_width, "-");
                                        number_cell(ui, level_width, "-");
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
        let name_width = 160.0;
        let age_width = 40.0;
        let number_width = 36.0;

        ui.horizontal(|ui| {
            ui.label(RichText::new("Sell candidates").strong());
            ui.label(RichText::new(squad.sell.len().to_string()).strong().color(muted(ui)));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(RichText::new("oldest first").small().color(muted(ui)));
            });
        });
        ui.add_space(3.0);
        egui::ScrollArea::both().id_salt("sell").auto_shrink([false, false]).show(ui, |ui| {
            egui::Grid::new("sell").num_columns(6).striped(true).spacing([spacing, ROW_SPACING]).show(ui, |ui| {
                heading(ui, name_width, "Name", Align::LEFT);
                heading(ui, age_width, "Age", Align::RIGHT);
                heading(ui, number_width, "CA", Align::RIGHT);
                heading(ui, number_width, "PA", Align::RIGHT);
                heading(ui, number_width, "ACA", Align::RIGHT);
                heading(ui, number_width, "APA", Align::RIGHT);
                ui.end_row();
                if squad.sell.is_empty() {
                    ui.add_sized([name_width, ROW_HEIGHT], egui::Label::new(RichText::new("nobody").color(muted(ui))));
                    for width in [age_width, number_width, number_width, number_width, number_width] {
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
                    ui.end_row();
                }
            });
        });
    }

    fn rules_body(&self, ui: &mut egui::Ui) {
        let settings = &self.settings;
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.label(
                "The window reads the human manager's clubs, their teams and B teams, and never writes to the game; it \
                 only writes formation.json and the shared settings file. It reconnects every 3 seconds while the game \
                 is missing, reads the squad every 30 seconds, and Refresh reads at once.",
            );
            ui.add_space(4.0);
            ui.strong("ACA and APA");
            ui.label(format!(
                "CA after N years = round(CA + {} × 12 × N), so {} CA a year. An unknown age, or an age at or above {}, \
                 is just CA.",
                settings.monthly_gain,
                settings.monthly_gain * 12,
                settings.max_age
            ));
            ui.label(format!(
                "APA = min(PA, CA after (max_age − age), CA after {} years): never above PA, never past {}, and at most \
                 {} years ahead.",
                number(settings.apa_shortfall_years),
                settings.max_age,
                number(settings.apa_shortfall_years)
            ));
            ui.label(format!(
                "ACA = max(CA, min(CA after {} years, the age cap, APA)). The age cap is 70% × PA at age {} or younger, \
                 80% × PA from {}.1 through {}, 90% × PA from {}.1 through {}, and PA itself from {}.1 on.",
                number(settings.aca_growth_years),
                settings.cap.age70,
                settings.cap.age70,
                settings.cap.age80,
                settings.cap.age80,
                settings.cap.age90,
                settings.cap.age90
            ));
            ui.add_space(4.0);
            ui.strong("Depth");
            ui.label(
                "Edit the Starters column. The counts must add up to 11; otherwise the previous formation stays in use. \
                 All 15 positions are shown, and a count of 0 leaves a position unused, needing nobody. The goalkeeper \
                 needs 2 players; every other used position needs 2 per starter plus 2.",
            );
            ui.label(
                "Players are ranked by ACA, then APA. A player fills every position he can play (a rating of 15 or \
                 more), so one player can hold several slots: Filled counts slots, while in squad counts distinct \
                 players.",
            );
            ui.label(
                "The floor is the highest APA in the lowest 20% of the filled slots, a player holding several positions \
                 counting once per slot. A filled player at or below the floor is weak, and a weak player is covered by \
                 a left-over player who can play the position with a higher APA, one cover per weak player.",
            );
            ui.label(
                "High and Low are the highest and lowest APA in the position. Needs depth at the bottom of the window \
                 scores every position short of depth: floor − APA + 1 for each weak player still without a cover, \
                 added up. The worst positions come first.",
            );
            ui.add_space(4.0);
            ui.strong("Sell");
            ui.label(format!(
                "Only a left-over player is listed: older than {}, or older than {} with an APA at or below the floor. An \
                 unknown age is never listed, and the list is oldest first.",
                settings.max_age,
                number(settings.sell_age())
            ));
            ui.label(
                "A player on the transfer list is left out, since his club is already selling him. A player on loan at \
                 another club is out of the squad, and so out of Sell; a player on loan here stays.",
            );
            ui.label(
                "A player with a transfer or loan away agreed is left out, and a player with one to the club agreed is \
                 added, as the game will have the squad on the day of the move. Depth and Sell share this list.",
            );
            ui.add_space(4.0);
            ui.strong("Settings");
            ui.label(
                "The formation is read from `%APPDATA%\\fm27-growth\\formation.json` at start and the last valid one is \
                 saved there when the window closes. The ACA and APA parameters are shared with the growth window \
                 through `settings.json`; they can also be edited here under ACA / APA settings and are saved when this \
                 window closes.",
            );
        });
    }

    /// The inputs of ACA and APA, editable; a valid edit is sent to the worker at once and saved when the window closes.
    fn settings_body(&mut self, ui: &mut egui::Ui) {
        ui.label(
            RichText::new("These are the inputs of ACA and APA, shared with the growth window through settings.json.")
                .small()
                .color(muted(ui)),
        );
        ui.add_space(4.0);
        let mut changed = false;
        egui::Grid::new("aca_apa_settings").num_columns(2).spacing([14.0, 6.0]).show(ui, |ui| {
            ui.label("CA gain per month");
            changed |= ui.add(egui::DragValue::new(&mut self.settings.monthly_gain).range(1..=50)).changed();
            ui.end_row();

            ui.label("Max age (no growth at or above)");
            changed |= ui.add(egui::DragValue::new(&mut self.settings.max_age).speed(1.0).range(0..=60)).changed();
            ui.end_row();

            ui.label("Sell age (weak left-over players over this)");
            let mut sell_age = self.settings.sell_age().round() as u16;
            let response = ui.add(egui::DragValue::new(&mut sell_age).speed(1.0).range(0..=60));
            if response.changed() {
                self.settings.sell_age = Some(sell_age);
            }
            changed |= response.changed();
            ui.end_row();

            ui.label("APA growth years");
            changed |= ui
                .add(
                    egui::DragValue::new(&mut self.settings.apa_shortfall_years)
                        .speed(0.1)
                        .range(0.1..=10.0)
                        .max_decimals(1),
                )
                .changed();
            ui.end_row();

            ui.label("ACA growth years");
            changed |= ui
                .add(
                    egui::DragValue::new(&mut self.settings.aca_growth_years)
                        .speed(0.1)
                        .range(0.1..=10.0)
                        .max_decimals(1),
                )
                .changed();
            ui.end_row();

            for (label, age) in [
                ("70% of PA through age", &mut self.settings.cap.age70),
                ("80% of PA through age", &mut self.settings.cap.age80),
                ("90% of PA through age", &mut self.settings.cap.age90),
            ] {
                ui.label(label);
                changed |= ui.add(egui::DragValue::new(age).speed(1.0).range(0..=60)).changed();
                ui.end_row();
            }
        });

        ui.add_space(6.0);
        ui.strong("Formulas");
        let settings = &self.settings;
        let a_year = settings.monthly_gain * 12;
        ui.label(format!("CA after N years = CA + {a_year} × N, so {a_year} CA a year."));
        ui.label(format!(
            "APA = min(PA, CA at age {}, CA after {} years).",
            settings.max_age,
            number(settings.apa_shortfall_years)
        ));
        ui.label(format!(
            "ACA = max(CA, min(CA after {} years, the age cap, APA)).",
            number(settings.aca_growth_years)
        ));
        ui.label(format!(
            "Age cap: 70% of PA through {}, 80% through {}, 90% through {}, PA itself after.",
            settings.cap.age70, settings.cap.age80, settings.cap.age90
        ));
        ui.label(format!(
            "Sell: over {}, or over {} with APA at or below the floor.",
            settings.max_age,
            number(settings.sell_age())
        ));

        if let Err(error) = self.settings.validate() {
            ui.add_space(4.0);
            ui.label(RichText::new(error).color(gap(ui)));
        }
        if changed {
            self.settings_dirty = true;
            if self.settings.validate().is_ok() {
                self.send(Command::Settings(self.settings.clone()));
            }
        }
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
fn group_row(ui: &mut egui::Ui, name: &str, widths: &[f32]) {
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

        if self.show_settings {
            let mut open = self.show_settings;
            egui::Window::new("ACA / APA settings")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .default_width(380.0)
                .show(ui.ctx(), |ui| self.settings_body(ui));
            self.show_settings = open;
        }

        ui.ctx().request_repaint_after(Duration::from_millis(200));
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        // Save the last valid formation, never an unfinished edit. It is read back at the next start.
        let counts = parse_formation(&self.settings.formation)
            .map_or_else(|_| default_counts(), |formation| position_counts(&formation));
        let _ = save_formation(&counts);
        // The growth window shares this file. Save only the ACA/APA inputs this window owns, and only when they changed,
        // so a stale copy never overwrites what the other window wrote.
        if self.settings_dirty && self.settings.validate().is_ok() {
            let settings = &self.settings;
            update_settings(|saved| {
                saved.monthly_gain = settings.monthly_gain;
                saved.max_age = settings.max_age;
                saved.apa_shortfall_years = settings.apa_shortfall_years;
                saved.aca_growth_years = settings.aca_growth_years;
                saved.cap = settings.cap;
                saved.sell_age = settings.sell_age;
            });
        }
    }
}
