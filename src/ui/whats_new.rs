//! "What's new": after an update, the changelog of the versions since the one last opened, read
//! from the CHANGELOG.md built into the executable (no network).

use egui::{Color32, RichText, Ui, vec2};

use crate::app::App;
use crate::theme;

const CHANGELOG: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/CHANGELOG.md"));

/// One version's notes: its number, date and the lines under its heading.
#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub version: String,
    pub date: String,
    pub body: String,
}

/// The releases newer than `seen` up to `current`, newest first.
pub fn since(seen: &str, current: &str) -> Vec<Release> {
    releases(CHANGELOG).into_iter().filter(|r| newer(&r.version, seen) && !newer(&r.version, current)).collect()
}

/// The notes of `version` alone (for someone updating from a version that didn't keep track).
pub fn of(version: &str) -> Vec<Release> {
    releases(CHANGELOG).into_iter().filter(|r| r.version == version).collect()
}

fn releases(changelog: &str) -> Vec<Release> {
    let mut out: Vec<Release> = Vec::new();
    for line in changelog.lines() {
        if let Some(heading) = line.strip_prefix("## [") {
            let Some((version, rest)) = heading.split_once(']') else { continue };
            if version.eq_ignore_ascii_case("unreleased") {
                out.push(Release { version: String::new(), date: String::new(), body: String::new() });
                continue;
            }
            let date = rest.trim().trim_start_matches('-').trim().to_owned();
            out.push(Release { version: version.to_owned(), date, body: String::new() });
        } else if line.starts_with('[') && line.contains("]: http") {
            // The compare links at the end.
            continue;
        } else if let Some(last) = out.last_mut() {
            last.body.push_str(line);
            last.body.push('\n');
        }
    }
    out.into_iter()
        .filter(|r| !r.version.is_empty())
        .map(|mut r| {
            r.body = r.body.trim().to_owned();
            r
        })
        .filter(|r| !r.body.is_empty())
        .collect()
}

fn parse(version: &str) -> Option<[u64; 3]> {
    let mut parts = version.trim_start_matches('v').split('.').map(|p| p.parse::<u64>().ok());
    Some([parts.next()??, parts.next()??, parts.next()??])
}

fn newer(a: &str, b: &str) -> bool {
    matches!((parse(a), parse(b)), (Some(a), Some(b)) if a > b)
}

/// One changelog entry: a bullet and its text, its continuation lines joined.
enum Line {
    Group(String),
    Item(String),
}

fn lines(body: &str) -> Vec<Line> {
    let mut out: Vec<Line> = Vec::new();
    for line in body.lines() {
        let trimmed = line.trim();
        if let Some(group) = trimmed.strip_prefix("### ") {
            out.push(Line::Group(group.to_owned()));
        } else if let Some(item) = trimmed.strip_prefix("- ") {
            out.push(Line::Item(item.to_owned()));
        } else if !trimmed.is_empty()
            && let Some(Line::Item(item)) = out.last_mut()
        {
            item.push(' ');
            item.push_str(trimmed);
        }
    }
    out
}

/// Called once at start: shows the notes when this version is newer than the last one opened,
/// and remembers this one.
pub fn check(app: &mut App, settings_existed: bool) {
    let current = env!("CARGO_PKG_VERSION");
    let notes = match app.settings.last_version.as_deref() {
        Some(seen) => since(seen, current),
        // Settings from before this was kept: an update from an older version.
        None if settings_existed => of(current),
        // A first start: nothing new to tell.
        None => Vec::new(),
    };
    if app.settings.last_version.as_deref() != Some(current) {
        let mut settings = app.settings.clone();
        settings.last_version = Some(current.to_owned());
        app.set_settings(settings);
    }
    if !notes.is_empty() {
        app.whats_new = Some(notes);
    }
}

pub fn show(app: &mut App, ctx: &egui::Context) {
    let Some(notes) = app.whats_new.as_ref() else { return };
    let mut close = false;
    let title = match notes.first() {
        Some(release) => t!("What's new in Chigocord {version}", version = release.version),
        None => t!("What's new").to_owned(),
    };
    let modal = egui::Modal::new(egui::Id::unique("whats-new"))
        .frame(theme::dialog())
        .show(ctx, |ui| {
            ui.set_width(520.0);
            ui.spacing_mut().item_spacing = vec2(0.0, 6.0);
            ui.label(RichText::new(title).font(theme::bold(22.0)).color(theme::BRIGHT));
            ui.label(RichText::new(t!("Here is what changed since you last opened it.")).size(14.0).color(theme::MUTED));
            ui.add_space(theme::space::M);
            let room = (ctx.content_rect().height() - 220.0).max(160.0);
            egui::ScrollArea::vertical().max_height(room).auto_shrink([false, true]).show(ui, |ui| {
                for (i, release) in notes.iter().enumerate() {
                    if i > 0 {
                        ui.add_space(theme::space::L);
                    }
                    release_view(ui, release, notes.len() > 1);
                }
            });
            ui.add_space(theme::space::L);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let button = egui::Button::new(RichText::new(t!("Got it")).color(Color32::WHITE)).fill(theme::ACCENT).min_size(vec2(96.0, 36.0));
                if ui.add(button).clicked() {
                    close = true;
                }
            });
        });
    if close || modal.should_close() {
        app.whats_new = None;
    }
}

fn release_view(ui: &mut Ui, release: &Release, with_heading: bool) {
    if with_heading {
        ui.label(RichText::new(format!("{} · {}", release.version, release.date)).font(theme::bold(15.0)).color(theme::BRIGHT));
    }
    let no_refs = |_: crate::markup::Ref| String::new();
    for line in lines(&release.body) {
        match line {
            Line::Group(group) => {
                ui.add_space(theme::space::S);
                ui.label(RichText::new(group.to_uppercase()).font(theme::bold(12.0)).color(group_color(&group)));
            }
            Line::Item(item) => {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = theme::space::S;
                    ui.label(RichText::new("•").size(15.0).color(theme::FAINT));
                    ui.vertical(|ui| {
                        let blocks = crate::markup::parse(&item, &no_refs);
                        if let Some(link) = crate::markup::show(ui, &blocks, theme::TEXT) {
                            ui.ctx().open_url(egui::OpenUrl::new_tab(link));
                        }
                    });
                });
            }
        }
    }
}

fn group_color(group: &str) -> Color32 {
    match group {
        "Added" => theme::GREEN,
        "Fixed" | "Security" => theme::YELLOW,
        "Removed" => theme::RED,
        _ => theme::ACCENT,
    }
}

#[cfg(test)]
mod tests {
    use crate::ui::whats_new::*;

    const SAMPLE: &str = "# Changelog\n\n## [Unreleased]\n\n### Added\n\n- Soon.\n\n## [0.3.0] - 2026-12-12\n\n### Added\n\n- A picker\n  that wraps.\n- Two.\n\n## [0.2.2] - 2026-12-11\n\n### Fixed\n\n- Paste.\n\n[Unreleased]: https://x/compare\n[0.3.0]: https://x/compare\n";

    #[test]
    fn reads_released_versions_only() {
        let all = releases(SAMPLE);
        assert_eq!(all.iter().map(|r| r.version.as_str()).collect::<Vec<_>>(), ["0.3.0", "0.2.2"]);
        assert_eq!(all[0].date, "2026-12-12");
        assert!(!all[1].body.contains("compare"));
    }

    #[test]
    fn joins_wrapped_items() {
        let all = releases(SAMPLE);
        let items: Vec<String> = lines(&all[0].body)
            .into_iter()
            .filter_map(|l| match l {
                Line::Item(item) => Some(item),
                Line::Group(_) => None,
            })
            .collect();
        assert_eq!(items, ["A picker that wraps.", "Two."]);
    }

    #[test]
    fn compares_versions() {
        assert!(newer("0.3.0", "0.2.2"));
        assert!(newer("0.10.0", "0.9.9"));
        assert!(!newer("0.2.2", "0.2.2"));
        assert!(!newer("unreleased", "0.2.2"));
    }

    #[test]
    fn the_built_in_changelog_has_this_version() {
        assert!(!of(env!("CARGO_PKG_VERSION")).is_empty(), "CHANGELOG.md needs a section for this version");
    }
}
