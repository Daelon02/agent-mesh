use super::*;
use crate::api::Input as Api;
use iced::widget::column;
const VENDORS: [ApiVendor; 3] = [ApiVendor::OpenAi, ApiVendor::Gemini, ApiVendor::Anthropic];

impl App {
    fn guardrails(&self) -> Ui<'static> {
        let lang = self.language();
        let values = &self.settings.values;
        let mut choices = vec![Choice(None, lang.tr("Use active chat model").into())];
        for service in self.api.profiles.iter().filter(|s| s.configured) {
            for m in service
                .models
                .iter()
                .filter(|m| validate_embedding_model(&m.model_id.0).is_ok())
            {
                let model = UtilityModelConfig {
                    service_id: service.config.id,
                    model: m.model_id.clone(),
                };
                choices.push(Choice(
                    Some(model),
                    format!(
                        "{} · {}",
                        short(&service.config.name, 23),
                        short(&m.model_id.0, 38)
                    ),
                ));
            }
        }
        let mut head = row![
            title(lang.tr("API budget guardrails"), 17),
            horizontal_space()
        ]
        .spacing(6)
        .align_y(Center);
        if let Some(spent) = self.api.today {
            let reached =
                |limit: Option<u32>| limit.is_some_and(|v| spent >= u64::from(v) * 10_000_000);
            if reached(values.api_budget.daily_limit_cents) {
                head = head.push(badge(lang.tr("Limit reached"), RED))
            } else if reached(values.api_budget.daily_warn_cents) {
                head = head.push(badge(lang.tr("Warning"), AMBER))
            }
            head = head.push(note(format!(
                "{} · {}",
                lang.tr("Today (UTC)"),
                usage::usd(spent)
            )));
        }
        let inputs = row([
            "Daily warning ($)",
            "Daily hard limit ($)",
            "Per-chat limit ($)",
        ]
        .into_iter()
        .enumerate()
        .map(|(i, label)| {
            column![
                note(lang.tr(label)),
                text_input(lang.tr("Off"), &self.settings.budget[i])
                    .style(field_style)
                    .padding(9)
                    .size(15)
                    .on_input(move |s| Msg::Settings(Input::Budget(i, s)))
            ]
            .spacing(6)
            .width(Fill)
            .into()
        }))
        .spacing(12);
        card(
            column![
                head,
                inputs,
                row![
                    note(lang.tr("Leave blank to disable a limit.")),
                    horizontal_space(),
                    action(lang.tr("Save"), Msg::Settings(Input::SaveBudget))
                ]
                .align_y(Center),
                iced::widget::rule::horizontal(8),
                title(lang.tr("Utility model"), 17),
                note(lang.tr("Earlier chat turns are sent to this model for compaction.")),
                pick(
                    choices,
                    Some(values.utility_model.clone()),
                    lang.tr("Unavailable · using active chat model"),
                    |m| Msg::Settings(Input::Utility(m))
                )
            ]
            .spacing(11),
        )
    }
    pub(super) fn api_preferences(&self) -> Ui<'_> {
        let lang = self.language();
        let s = &self.api;
        let selected = s.selected();
        let mut profiles = column![row![
            title(lang.tr("Profiles"), 17),
            horizontal_space(),
            link(lang.tr("+ New profile"), Msg::Api(Api::Edit(None)))
        ]
        .align_y(Center)]
        .spacing(10);
        if !s.profiles.is_empty() {
            profiles=profiles.push(note(localized!(lang,
            "Completed replies in Agent Mesh · Estimated USD at standard rates. Discounts, free tiers and custom pricing may differ.",
            "Завершені відповіді в Agent Mesh · Оцінка в USD за стандартними тарифами без урахування знижок, безкоштовних квот і власних тарифів.")));
        }
        for p in &s.profiles {
            let id = p.config.id;
            let (status, color) = if p.configured {
                ("Configured", ACCENT)
            } else {
                ("Not set", AMBER)
            };
            profiles = profiles
                .push(
                    row![
                        badge(p.config.vendor.to_string(), MANUAL),
                        tab(
                            &short(&p.config.name, 26),
                            Msg::Api(Api::Edit(Some(id))),
                            s.editing == Some(id)
                        ),
                        horizontal_space(),
                        note(localized!(
                            lang,
                            "Models · {}",
                            "Моделей · {}",
                            p.models.len()
                        )),
                        badge(lang.tr(status), color),
                        link(lang.tr("Edit"), Msg::Api(Api::Edit(Some(id)))),
                        (!s.busy)
                            .then(|| danger(lang.tr("Delete"), Msg::Open(Dialog::RemoveApi(id))))
                    ]
                    .align_y(Center)
                    .spacing(8),
                )
                .push(usage::spending(lang, p.spending))
        }
        let vendors = row(VENDORS
            .into_iter()
            .map(|v| tab(&v.to_string(), Msg::Api(Api::Vendor(v)), v == s.vendor())))
        .spacing(5);
        let changed = selected.is_some_and(|p| {
            p.config.vendor != s.vendor()
                || p.config.base_url.as_deref().unwrap_or_default() != s.base.trim()
        });
        let mut form = column![
            row![
                title(
                    if selected.is_some() {
                        lang.tr("Edit profile")
                    } else {
                        lang.tr("New profile")
                    },
                    17
                ),
                horizontal_space(),
                vendors
            ]
            .align_y(Center),
            section(lang.tr("Name")),
            field(lang.tr("Profile name"), &s.name, |x| Msg::Api(Api::Name(x))),
            section(lang.tr("Base URL")),
            field(
                lang.tr("Optional · official endpoint by default"),
                &s.base,
                |x| Msg::Api(Api::Base(x))
            )
        ]
        .spacing(10);
        if changed {
            form = form.push(
                text(lang.tr("Changing the vendor or URL removes the saved key and models."))
                    .color(AMBER)
                    .size(14),
            )
        }
        if !s.base.trim().is_empty() {
            form = form.push(note(lang.tr(
                "Only use a trusted endpoint. It receives your key and chat content.",
            )))
        }
        let hint = if !changed && selected.is_some_and(|p| p.configured) {
            "Leave blank to keep the current key"
        } else {
            "API Key"
        };
        form = form.push(section(lang.tr("API Key"))).push(
            text_input(lang.tr(hint), &s.key)
                .style(field_style)
                .padding(10)
                .size(15)
                .secure(true)
                .on_input(|x| Msg::Api(Api::Key(x.into()))),
        );
        let mut controls = row![].spacing(8).align_y(Center);
        if s.busy {
            controls = controls.push(note(lang.tr("Working…")))
        } else {
            controls = controls.push(action(lang.tr("Save"), Msg::Api(Api::Save)));
            if s.clean() && selected.is_some_and(|p| p.configured) {
                controls = controls.push(soft(lang.tr("Test & Fetch Models"), Msg::Api(Api::Test)))
            } else {
                controls = controls.push(note(lang.tr("Save a key to test the connection.")))
            }
            if let Some(profile) = selected {
                controls = controls.push(horizontal_space()).push(danger(
                    lang.tr("Delete"),
                    Msg::Open(Dialog::RemoveApi(profile.config.id)),
                ))
            }
        }
        form = form.push(controls);
        let mut body = column![
            note(lang.tr("API usage is billed separately from subscriptions.")),
            self.guardrails(),
            card(profiles),
            card(form)
        ]
        .spacing(14);
        if let Some(p) = selected.filter(|p| !p.models.is_empty() && !changed) {
            let mut models = column![title(lang.tr("Available models"), 17)].spacing(8);
            for m in &p.models {
                models = models.push(
                    text(if m.display_name == m.model_id.0 {
                        m.display_name.clone()
                    } else {
                        format!("{}  ·  {}", m.display_name, m.model_id)
                    })
                    .size(14),
                );
            }
            body = body.push(card(models))
        }
        body.into()
    }
    pub(in crate::view) fn api_agent(&self, f: &Form) -> Ui<'static> {
        let lang = self.language();
        let vendors = row(VENDORS.into_iter().map(|v| {
            tab(
                &v.to_string(),
                Msg::Api(Api::AgentVendor(v)),
                v.provider() == f.provider,
            )
        }))
        .spacing(5);
        let mut fields = column![
            vendors,
            note(lang.tr("API usage is billed separately from subscriptions."))
        ]
        .spacing(8);
        let profiles = self
            .api
            .profiles
            .iter()
            .filter(|p| p.configured && p.config.vendor.provider() == f.provider)
            .collect::<Vec<_>>();
        let mut controls = row![].align_y(Center).spacing(6);
        if !profiles.is_empty() {
            let choices = profiles
                .iter()
                .map(|p| Choice(p.config.id, short(&p.config.name, 30)))
                .collect();
            controls = controls.push(pick(
                choices,
                f.api_service,
                lang.tr("Select an API service"),
                |id| Msg::Api(Api::Select(id)),
            ));
        } else {
            controls = controls.push(note(lang.tr("No configured profiles")))
        }
        fields = fields.push(controls.push(link(lang.tr("API Services"), Msg::Api(Api::Open))));
        if let Some(p) = profiles.iter().find(|p| Some(p.config.id) == f.api_service) {
            if !p.models.is_empty() {
                fields = fields.push(pick(
                    p.models
                        .iter()
                        .map(|m| Choice(m.model_id.clone(), short(&m.display_name, 45)))
                        .collect(),
                    f.api_model.clone(),
                    lang.tr("Default model"),
                    |m| Msg::Api(Api::Model(m)),
                ))
            } else {
                fields = fields.push(note(
                    lang.tr("Fetch models in API Services or refresh them in chat."),
                ))
            }
        }
        fields.into()
    }
}
