use gtk4::prelude::*;

use super::{MainWindow, ServerContext};
use crate::competition::MatchFormat;
use crate::services::{TemplateFormat, select_overlay};

impl MainWindow {
    /// The selection key whose template `/` serves: that of the match on
    /// the table (for MTFV with its format), or the chosen competition while
    /// there is none (ADR 0012).
    fn overlay_source(context: &ServerContext) -> Option<String> {
        context.overlay.overlay_key().or_else(|| {
            context
                .runtime
                .block_on(async { context.settings.read().await.competition })
                .map(|c| c.key().to_owned())
        })
    }

    /// Follows the template `/` serves, which the match on the table (or the
    /// chosen competition) decides: open pages reload with it, a Kickertool
    /// match takes its format, the Frei form shows its fields.
    pub(super) fn follow_overlay(context: &ServerContext) {
        let templates = context.overlays.templates();
        let source = Self::overlay_source(context);
        let selected = select_overlay(&templates, source.as_deref());
        context.template_format.set(selected.and_then(|t| t.format));
        context
            .overlay
            .set_selected_template(selected.map(|t| t.id.clone()));
        Self::show_overlay_tooltip(context);
        Self::adapt_frei_form(context, &templates);
        Self::apply_template_format(context);
    }

    /// A Kickertool match takes the format of the template on air: a race
    /// template makes it a race to the configured target, a set template a
    /// set match (MTFV formats come from the league, a Frei match's kind is
    /// chosen in its panel). Called on every change, so a new match follows
    /// too; it only acts on a mismatch.
    pub(super) fn apply_template_format(context: &ServerContext) {
        let Some(wanted) = context.template_format.get() else {
            return;
        };
        let Some(current) = context
            .match_services
            .store
            .scoreboard()
            .filter(|s| s.competition == "kickertool")
            .and_then(|s| s.match_format)
        else {
            return;
        };
        let wanted = match wanted {
            TemplateFormat::Sets => MatchFormat::Sets {},
            TemplateFormat::Race => {
                let (target, segment) = context.race_settings();
                MatchFormat::Race { target, segment }
            }
        };
        if current != wanted {
            Self::run_command(context, |m, revision| m.set_format(wanted, revision));
        }
    }

    /// The server's URL, and that of the template on air, for an OBS source
    /// that should not follow the app.
    pub(super) fn show_overlay_tooltip(context: &ServerContext) {
        let button = &context.overlay_button;
        if !button.is_sensitive() {
            button.set_tooltip_text(None);
            return;
        }
        let port = context
            .runtime
            .block_on(async { context.settings.read().await.port });
        let url = Self::overlay_url(port);
        let selected = context.overlay.selected_template();
        let tooltip = match selected.and_then(|id| context.overlays.get(&id)) {
            Some(t) => format!("{url}\nVorlage „{}“: {url}/overlay/{}", t.name, t.id),
            None => url,
        };
        button.set_tooltip_text(Some(&tooltip));
    }

    /// Disables the Frei fields the template for Frei has no placeholder
    /// for. They stay visible, so the layout does not jump.
    fn adapt_frei_form(context: &ServerContext, templates: &[crate::services::OverlayTemplate]) {
        let kind = context
            .runtime
            .block_on(async { context.settings.read().await.frei_kind });
        let Some(template) = select_overlay(templates, Some(kind.overlay_key())) else {
            return;
        };
        let f = &context.frei;
        let fields = [
            (&f.tournament, "tournamentName"),
            (&f.discipline, "disciplineName"),
            (&f.round, "roundName"),
            (&f.group, "groupName"),
        ];
        let unused = format!("Wird von der Vorlage „{}“ nicht angezeigt", template.name);
        for (entry, placeholder) in fields {
            let used = template.uses(placeholder);
            entry.set_sensitive(used);
            entry.set_tooltip_text((!used).then_some(unused.as_str()));
        }
    }
}
