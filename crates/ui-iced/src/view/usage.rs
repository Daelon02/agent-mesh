use super::*;
use iced::widget::column;

fn price(lang: UiLanguage, u: ApiUsage) -> String {
    if u.requests == 0 {
        return "$0.00".into();
    }
    if u.priced == 0 {
        return localized!(lang, "Cost unavailable", "Вартість невідома");
    }
    let amount = usd(u.cost_nanos);
    if u.priced == u.requests {
        amount
    } else {
        localized!(lang, "{amount} (partial)", "{amount} (частково)")
    }
}
pub(super) fn usd(cost: u64) -> String {
    let dollars = cost / 1_000_000_000;
    let nanos = cost % 1_000_000_000;
    let digits = format!("{nanos:09}");
    let decimals = digits.trim_end_matches('0').len().max(2);
    format!("≈ ${dollars}.{}", &digits[..decimals])
}
fn tokens(lang: UiLanguage, u: ApiUsage) -> String {
    if u.reported == 0 && u.requests > 0 {
        return localized!(lang, "Tokens unavailable", "Кількість токенів невідома");
    }
    let total = u.total_tokens();
    let label = localized!(lang, "Tokens · {total}", "Токенів · {total}");
    if u.requests == u.reported {
        label
    } else {
        format!("{label}+")
    }
}
fn split(lang: UiLanguage, u: ApiUsage) -> String {
    let input = u.input_tokens;
    let output = u.output_tokens;
    let cached = u.cached_tokens;
    localized!(
        lang,
        "Input {input}   ·   Output {output}   ·   Cached {cached}",
        "Вхід {input}   ·   Вихід {output}   ·   З кешу {cached}"
    )
}

pub(super) fn receipt(lang: UiLanguage, u: ApiUsage) -> Ui<'static> {
    let mut label = format!("{}   ·   {}", tokens(lang, u), price(lang, u));
    if u.reported > 0 {
        label.push_str(&format!("   ·   {}", split(lang, u)))
    }
    let detail = localized!(
        lang,
        "Standard API rates in USD · Requests priced {}/{}",
        "Стандартні тарифи API у USD · Оцінено запитів {}/{}",
        u.priced,
        u.requests
    );
    rail::tip(text(label).size(12).color(MUTED).into(), detail)
}

pub(super) fn spending(lang: UiLanguage, stats: ApiSpending) -> Ui<'static> {
    let u = stats.usage;
    let count = stats.replies;
    let mut details = column![text(localized!(
        lang,
        "Replies · {count}     {}",
        "Відповідей · {count}     {}",
        tokens(lang, u)
    ))
    .size(14)]
    .spacing(4);
    if u.reported > 0 {
        details = details.push(text(split(lang, u)).size(12).color(MUTED))
    }
    let mut cost = column![text(price(lang, u)).size(17).color(ACCENT)]
        .align_x(iced::Alignment::End)
        .spacing(4);
    if u.priced != u.requests {
        cost = cost.push(
            text(localized!(
                lang,
                "Requests priced · {}/{}",
                "Оцінено запитів · {}/{}",
                u.priced,
                u.requests
            ))
            .size(12)
            .color(AMBER),
        )
    }
    container(
        row![details, horizontal_space(), cost]
            .align_y(Center)
            .spacing(12),
    )
    .width(Fill)
    .padding([10, 12])
    .style(|_| surface(SIDE, 8.))
    .into()
}

#[test]
fn no_charge_is_distinct_from_missing_usage() {
    let mut u = ApiUsage::unreported();
    assert_eq!(price(UiLanguage::English, u), "Cost unavailable");
    assert_eq!(
        tokens(UiLanguage::Ukrainian, u),
        "Кількість токенів невідома"
    );
    u.add_round(ApiUsage {
        requests: 1,
        priced: 1,
        reported: 1,
        cost_nanos: 75,
        ..Default::default()
    });
    assert_eq!(price(UiLanguage::English, u), "≈ $0.000000075 (partial)");
}
