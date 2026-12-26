use super::*;
use crate::context::Input;
use iced::widget::{column, text_editor};

impl App {
    pub(super) fn token_meter(
        &self,
        id: ChatId,
        input: &text_editor::Content,
        narrow: bool,
    ) -> Ui<'static> {
        let l = self.language();
        let mut b = self.feed.data.budgets.get(&id).copied().unwrap_or_default();
        b.prompt_tokens = estimated_tokens(&composer::prompt(input));
        let total = b.total();
        let warn = self
            .settings
            .values
            .compaction
            .auto_compact_threshold
            .is_some_and(|n| total >= n.saturating_sub(n / 5));
        let count = if total >= 1000 {
            format!("{:.1}k", total as f32 / 1000.)
        } else {
            total.to_string()
        };
        let tip=localized!(l,
            "Estimated tokens\nSystem {} · Memory {} · Skills {} · MCP {}\nSummary {} · History {} · RAG {} · Draft {}\nMCP uses discovered tools. RAG uses local text matches.",
            "Оцінка токенів\nСистема {} · Пам’ять {} · Навички {} · MCP {}\nПідсумок {} · Історія {} · RAG {} · Чернетка {}\nMCP враховує знайдені інструменти. RAG враховує локальні текстові збіги.",
            b.system_tokens,b.memory_tokens,b.skills_tokens,b.mcp_tokens,b.summary_tokens,b.history_tokens,b.rag_tokens,b.prompt_tokens);
        let (label, msg) = if self.context.pending.contains_key(&id) {
            (l.tr("Cancel"), Msg::Context(Input::Cancel(id)))
        } else {
            (
                if l == UiLanguage::English {
                    "Compact"
                } else {
                    "Стиснути"
                },
                Msg::Context(Input::Compact(id)),
            )
        };
        let text = if narrow {
            format!("~{count}")
        } else {
            localized!(l, "~{count} tok · {label}", "~{count} ток. · {label}")
        };
        let color = if warn { AMBER } else { MUTED };
        let pill = button(iced::widget::text(text).size(12))
            .padding([4, 7])
            .style(move |_, s| btn(RAISED, color, s))
            .on_press_maybe(
                (!self.feed.data.active(id) && !self.context.editors.contains_key(&id))
                    .then_some(msg),
            );
        rail::tip(pill.into(), format!("{tip}\n{label}"))
    }

    pub(super) fn summary_panel(&self, id: ChatId) -> Ui<'_> {
        let l = self.language();
        let d = &self.feed.data;
        let mut content = column![title(l.tr("Chat Summary"), 15)]
            .spacing(8)
            .width(Fill);
        if self.context.pending.contains_key(&id) {
            content = content.push(row![
                note(l.tr("Compacting…")),
                link(l.tr("Cancel"), Msg::Context(Input::Cancel(id)))
            ]);
        } else if let Some(editor) = self.context.editors.get(&id) {
            content = content
                .push(
                    text_editor(editor)
                        .height(200)
                        .size(13)
                        .on_action(move |a| Msg::Context(Input::Text(id, a))),
                )
                .push(
                    row![
                        action(l.tr("Save"), Msg::Context(Input::Save(id))),
                        link(l.tr("Cancel"), Msg::Context(Input::Discard(id)))
                    ]
                    .spacing(5),
                );
        } else {
            if let Some(s) = d.summaries.get(&id) {
                let expanded = self.context.expanded.contains(&id);
                content = content
                    .push(
                        text(if expanded {
                            s.summary_text.clone()
                        } else {
                            short(&s.summary_text, 100)
                        })
                        .size(13)
                        .width(Fill),
                    )
                    .push(link(
                        l.tr(if expanded {
                            "Collapse summary"
                        } else {
                            "Expand summary"
                        }),
                        Msg::Context(Input::Toggle(id)),
                    ));
                if !d.active(id) {
                    content = content.push(
                        row![
                            soft(l.tr("Edit"), Msg::Context(Input::Edit(id))),
                            danger(l.tr("Clear"), Msg::Context(Input::Clear(id)))
                        ]
                        .spacing(4),
                    );
                }
            } else {
                content = content.push(note(l.tr("No saved summary")));
            }
            if !d.active(id) {
                content = content.push(soft(l.tr("Compact now"), Msg::Context(Input::Compact(id))));
            }
        }
        container(content)
            .padding(10)
            .width(Fill)
            .style(|_| panel(PANEL))
            .into()
    }
}
