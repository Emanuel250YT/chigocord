//! "Leaving Chigocord": a masked link (`[label](address)`) can read as anything, so it names the
//! site it really opens and asks first, as Discord does. Plain addresses open straight away.

use egui::{Color32, RichText, vec2};

use crate::theme;

fn id() -> egui::Id {
    egui::Id::unique("leaving-link")
}

/// Asks before opening `url`.
pub fn ask(ctx: &egui::Context, url: &str) {
    ctx.data_mut(|data| data.insert_temp(id(), url.to_owned()));
}

/// The host a link opens, as people read it (`www.example.com`).
pub fn host(url: &str) -> Option<String> {
    reqwest::Url::parse(url).ok()?.host_str().map(str::to_owned)
}

pub fn show(ctx: &egui::Context) {
    let Some(url) = ctx.data(|data| data.get_temp::<String>(id())) else { return };
    let host = host(&url).unwrap_or_else(|| url.clone());
    let mut close = false;
    let mut visit = false;
    let modal = egui::Modal::new(egui::Id::unique("leaving-link-modal")).frame(theme::dialog()).show(ctx, |ui| {
        ui.set_width(420.0);
        ui.label(RichText::new(t!("Leaving Chigocord")).font(theme::bold(20.0)).color(theme::BRIGHT));
        ui.add_space(theme::space::S);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            // One sentence, so languages keep their word order; the site is drawn bold where its blank is.
            let sentence = t!("This link goes to {site}. Are you sure you want to go there?");
            let (before, after) = sentence.split_once("{site}").unwrap_or((sentence, ""));
            ui.label(RichText::new(before).size(14.0).color(theme::TEXT));
            ui.label(RichText::new(&host).font(theme::bold(14.0)).color(theme::BRIGHT));
            ui.label(RichText::new(after).size(14.0).color(theme::TEXT));
        });
        ui.add_space(theme::space::M);
        egui::Frame::new().fill(theme::RAIL).corner_radius(theme::radius::SMALL).inner_margin(egui::Margin::same(theme::space::S as i8)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.add(egui::Label::new(RichText::new(&url).monospace().size(12.5).color(theme::MUTED)).wrap());
        });
        ui.add_space(theme::space::L);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let button = egui::Button::new(RichText::new(t!("Visit Site")).color(Color32::WHITE)).fill(theme::ACCENT).min_size(vec2(96.0, 36.0));
            visit = ui.add(button).clicked();
            close = ui.add(egui::Button::new(t!("Go Back")).frame(false).min_size(vec2(80.0, 36.0))).clicked();
        });
    });
    if modal.should_close() {
        close = true;
    }
    if visit {
        ctx.open_url(egui::OpenUrl::new_tab(&url));
    }
    if visit || close {
        ctx.data_mut(|data| data.remove::<String>(id()));
    }
}

#[cfg(test)]
mod tests {
    use crate::ui::leaving::host;

    #[test]
    fn names_the_real_site() {
        assert_eq!(host("https://evil.example/discord.com/gift").as_deref(), Some("evil.example"));
        assert_eq!(host("https://discord.com@evil.example/x").as_deref(), Some("evil.example"));
        assert_eq!(host("not a url"), None);
    }
}
