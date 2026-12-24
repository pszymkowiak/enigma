#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::{Path, PathBuf};

use eframe::egui;
use enigma_core::config::EnigmaConfig;
use enigma_core::manifest::ManifestDb;
use enigma_core::types::BackupRecord;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Dashboard,
    Backups,
    Keys,
    Providers,
    Settings,
}

struct EnigmaApp {
    tab: Tab,
    config_dir: String,
    config: Option<EnigmaConfig>,
    backups: Vec<BackupRecord>,
    chunk_count: u64,
    chunk_bytes: u64,
    status_msg: String,
    is_error: bool,
}

impl Default for EnigmaApp {
    fn default() -> Self {
        let default_dir = EnigmaConfig::default_base_dir()
            .unwrap_or_else(|_| PathBuf::from(".enigma"))
            .display()
            .to_string();
        let mut app = Self {
            tab: Tab::Dashboard,
            config_dir: default_dir,
            config: None,
            backups: Vec::new(),
            chunk_count: 0,
            chunk_bytes: 0,
            status_msg: String::new(),
            is_error: false,
        };
        app.reload();
        app
    }
}

impl EnigmaApp {
    fn reload(&mut self) {
        let base_dir = PathBuf::from(self.config_dir.trim());
        let config_path = EnigmaConfig::default_path(&base_dir);
        match EnigmaConfig::load(&config_path) {
            Ok(cfg) => {
                let db_path = Path::new(&cfg.enigma.db_path);
                match ManifestDb::open(db_path) {
                    Ok(db) => {
                        self.backups = db.list_backups().unwrap_or_default();
                        let (cnt, bytes) = db.chunk_stats().unwrap_or((0, 0));
                        self.chunk_count = cnt;
                        self.chunk_bytes = bytes;
                        self.status_msg = format!("Loaded {}", config_path.display());
                        self.is_error = false;
                    }
                    Err(e) => {
                        self.backups.clear();
                        self.chunk_count = 0;
                        self.chunk_bytes = 0;
                        self.status_msg = format!("Config loaded, DB error: {e}");
                        self.is_error = true;
                    }
                }
                self.config = Some(cfg);
            }
            Err(e) => {
                self.config = None;
                self.backups.clear();
                self.chunk_count = 0;
                self.chunk_bytes = 0;
                self.status_msg = format!("No Enigma config found ({e}) — run `enigma setup`");
                self.is_error = false;
            }
        }
    }

    fn render_sidebar(&mut self, ctx: &egui::Context) {
        egui::SidePanel::left("sidebar")
            .resizable(false)
            .default_width(180.0)
            .show(ctx, |ui| {
                ui.add_space(8.0);
                ui.heading("Enigma");
                ui.label(
                    egui::RichText::new(format!("v{}", env!("CARGO_PKG_VERSION")))
                        .small()
                        .weak(),
                );
                ui.separator();

                let nav = [
                    (Tab::Dashboard, "Dashboard"),
                    (Tab::Backups, "Backups"),
                    (Tab::Keys, "Key Managers"),
                    (Tab::Providers, "Providers"),
                    (Tab::Settings, "Settings"),
                ];
                for (tab, label) in nav {
                    if ui.selectable_label(self.tab == tab, label).clicked() {
                        self.tab = tab;
                    }
                }

                ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                    ui.add_space(6.0);
                    ui.label(egui::RichText::new("100% Rust · egui").small().weak());
                    if ui.button("Refresh").clicked() {
                        self.reload();
                    }
                });
            });
    }

    fn render_dashboard(&self, ui: &mut egui::Ui) {
        ui.heading("Dashboard");
        ui.add_space(8.0);

        let key_mgrs = self
            .config
            .as_ref()
            .map(|c| 1 + c.enigma.key_replicas.len())
            .unwrap_or(0);
        let providers = self.config.as_ref().map(|c| c.providers.len()).unwrap_or(0);

        ui.horizontal_wrapped(|ui| {
            stat_card(ui, "Backups", &self.backups.len().to_string());
            stat_card(ui, "Chunks", &self.chunk_count.to_string());
            stat_card(ui, "Stored Size", &format_bytes(self.chunk_bytes));
            stat_card(ui, "Key Managers", &key_mgrs.to_string());
            stat_card(ui, "Providers", &providers.to_string());
        });

        ui.add_space(16.0);
        ui.separator();
        ui.heading("Latest Backup");
        if let Some(latest) = self.backups.first() {
            egui::Grid::new("latest_backup_grid")
                .num_columns(2)
                .spacing([16.0, 6.0])
                .show(ui, |ui| {
                    ui.strong("ID");
                    ui.monospace(&latest.id);
                    ui.end_row();

                    ui.strong("Source");
                    ui.label(&latest.source_path);
                    ui.end_row();

                    ui.strong("Status");
                    ui.label(format!("{:?}", latest.status));
                    ui.end_row();

                    ui.strong("Files / Size");
                    ui.label(format!(
                        "{} files ({})",
                        latest.total_files,
                        format_bytes(latest.total_bytes)
                    ));
                    ui.end_row();

                    ui.strong("Created");
                    ui.label(&latest.created_at);
                    ui.end_row();
                });
        } else {
            ui.label("No backups recorded yet. Run `enigma backup <path>` to create one.");
        }
    }

    fn render_backups(&self, ui: &mut egui::Ui) {
        ui.heading("Backups");
        ui.add_space(8.0);
        if self.backups.is_empty() {
            ui.label("No backups found in manifest database.");
            return;
        }
        egui::ScrollArea::both().show(ui, |ui| {
            egui::Grid::new("backups_table")
                .striped(true)
                .num_columns(6)
                .spacing([14.0, 6.0])
                .show(ui, |ui| {
                    ui.strong("ID");
                    ui.strong("Source");
                    ui.strong("Status");
                    ui.strong("Files");
                    ui.strong("Size");
                    ui.strong("Created");
                    ui.end_row();

                    for b in &self.backups {
                        let short_id: String = b.id.chars().take(12).collect();
                        ui.monospace(short_id);
                        ui.label(&b.source_path);
                        ui.label(format!("{:?}", b.status));
                        ui.label(b.total_files.to_string());
                        ui.label(format_bytes(b.total_bytes));
                        ui.label(&b.created_at);
                        ui.end_row();
                    }
                });
        });
    }

    fn render_keys(&self, ui: &mut egui::Ui) {
        ui.heading("Key Managers & Replication");
        ui.add_space(8.0);
        let Some(cfg) = &self.config else {
            ui.label("Load a valid configuration first.");
            return;
        };

        let policy = cfg.enigma.key_write_policy.as_deref().unwrap_or("all");
        ui.label(format!("Write policy: {policy}"));
        ui.add_space(8.0);

        egui::Grid::new("key_managers_grid")
            .striped(true)
            .num_columns(3)
            .spacing([16.0, 6.0])
            .show(ui, |ui| {
                ui.strong("Role");
                ui.strong("Name");
                ui.strong("Type");
                ui.end_row();

                ui.label("PRIMARY");
                ui.label("default");
                ui.monospace(&cfg.enigma.key_provider);
                ui.end_row();

                for r in &cfg.enigma.key_replicas {
                    ui.label("REPLICA");
                    ui.label(&r.name);
                    ui.monospace(&r.provider_type);
                    ui.end_row();
                }
            });

        ui.add_space(12.0);
        ui.label(
            egui::RichText::new(
                "CLI: `enigma keys status` · `enigma keys sync` · `enigma keys rotate`",
            )
            .small()
            .weak(),
        );
    }

    fn render_providers(&self, ui: &mut egui::Ui) {
        ui.heading("Storage Providers");
        ui.add_space(8.0);
        let Some(cfg) = &self.config else {
            ui.label("Load a valid configuration first.");
            return;
        };
        if cfg.providers.is_empty() {
            ui.label("No storage providers configured yet. Run `enigma setup` to add backends.");
            return;
        }
        egui::Grid::new("providers_grid")
            .striped(true)
            .num_columns(5)
            .spacing([14.0, 6.0])
            .show(ui, |ui| {
                ui.strong("Name");
                ui.strong("Type");
                ui.strong("Bucket / Path");
                ui.strong("Region");
                ui.strong("Weight");
                ui.end_row();

                for p in &cfg.providers {
                    ui.label(&p.name);
                    ui.monospace(format!("{:?}", p.provider_type));
                    ui.label(&p.bucket);
                    ui.label(p.region.as_deref().unwrap_or("-"));
                    ui.label(p.weight.to_string());
                    ui.end_row();
                }
            });
    }

    fn render_settings(&mut self, ui: &mut egui::Ui) {
        ui.heading("Settings");
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.label("Config directory:");
            ui.text_edit_singleline(&mut self.config_dir);
            if ui.button("Load").clicked() {
                self.reload();
            }
        });

        if let Some(cfg) = &self.config {
            ui.add_space(12.0);
            egui::Grid::new("settings_grid")
                .num_columns(2)
                .spacing([16.0, 6.0])
                .show(ui, |ui| {
                    ui.strong("Database");
                    ui.monospace(&cfg.enigma.db_path);
                    ui.end_row();

                    ui.strong("Compression");
                    ui.label(format!(
                        "{} (level {})",
                        if cfg.enigma.compression.enabled {
                            "enabled"
                        } else {
                            "disabled"
                        },
                        cfg.enigma.compression.level
                    ));
                    ui.end_row();

                    ui.strong("Replication factor");
                    ui.label(cfg.enigma.replication_factor.to_string());
                    ui.end_row();

                    ui.strong("Distribution");
                    ui.label(format!("{:?}", cfg.enigma.distribution));
                    ui.end_row();
                });
        }
    }
}

impl eframe::App for EnigmaApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.render_sidebar(ctx);

        egui::TopBottomPanel::bottom("status_bar").show(ctx, |ui| {
            let color = if self.is_error {
                egui::Color32::from_rgb(235, 95, 95)
            } else {
                ui.visuals().weak_text_color()
            };
            ui.colored_label(color, &self.status_msg);
        });

        egui::CentralPanel::default().show(ctx, |ui| match self.tab {
            Tab::Dashboard => self.render_dashboard(ui),
            Tab::Backups => self.render_backups(ui),
            Tab::Keys => self.render_keys(ui),
            Tab::Providers => self.render_providers(ui),
            Tab::Settings => self.render_settings(ui),
        });
    }
}

fn stat_card(ui: &mut egui::Ui, label: &str, value: &str) {
    egui::Frame::group(ui.style())
        .inner_margin(12.0)
        .show(ui, |ui| {
            ui.set_min_width(130.0);
            ui.vertical(|ui| {
                ui.label(egui::RichText::new(label).small().weak());
                ui.label(egui::RichText::new(value).strong().size(20.0));
            });
        });
}

fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut val = bytes as f64;
    let mut unit = 0;
    while val >= 1024.0 && unit < UNITS.len() - 1 {
        val /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{val:.1} {}", UNITS[unit])
    }
}

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1024.0, 680.0])
            .with_min_inner_size([720.0, 480.0]),
        ..Default::default()
    };

    eframe::run_native(
        "Enigma",
        options,
        Box::new(|cc| {
            cc.egui_ctx.set_visuals(egui::Visuals::dark());
            Ok(Box::new(EnigmaApp::default()))
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::format_bytes;

    #[test]
    fn formats_bytes_human_readable() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1024), "1.0 KiB");
        assert_eq!(format_bytes(5 * 1024 * 1024), "5.0 MiB");
    }
}
