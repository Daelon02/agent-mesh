//! Standard, on-demand text/image input and text output estimates in USD.
//! Rate snapshot, December 2026. Store the computed amount, never reprice history.
//! https://developers.openai.com/api/docs/pricing
//! https://ai.google.dev/gemini-api/docs/pricing
//! https://platform.claude.com/docs/en/about-claude/pricing
use core_domain::{ApiUsage, ApiVendor};
use serde_json::Value;

struct Tokens {
    input: u64,
    output: u64,
    cached: u64,
    short_write: u64,
    long_write: u64,
}

// Integer nanodollars per token, e.g. $2.50 / million = 2500.
// Context thresholds apply to each request, not the sum of all MCP rounds.
fn rates(vendor: ApiVendor, model: &str, input: u64) -> Option<(u64, u64, u64)> {
    let model = model.strip_prefix("models/").unwrap_or(model);
    let name = match model.rsplit_once('-') {
        Some((base, date)) if date.len() == 8 && date.bytes().all(|b| b.is_ascii_digit()) => base,
        Some((base, day)) if day.len() == 2 && day.bytes().all(|b| b.is_ascii_digit()) => base
            .rsplit_once('-')
            .and_then(|(stem, month)| {
                let (id, year) = stem.rsplit_once('-')?;
                (month.len() == 2
                    && year.len() == 4
                    && month
                        .bytes()
                        .chain(year.bytes())
                        .all(|b| b.is_ascii_digit()))
                .then_some(id)
            })
            .unwrap_or(model),
        _ => model,
    };
    let (normal, cache, out) = match vendor {
        ApiVendor::OpenAi => {
            let rate = match name {
                "gpt-6.3-astra" | "gpt-6.2-astra" => (8000, 400, 40000),
                "gpt-6-astra" => (10000, 1000, 50000),
                "gpt-5.4-pro" | "gpt-5.5-pro" => (30000, 30000, 180000),
                "gpt-6.2-sol" => (2000, 100, 10000),
                "gpt-6.1-terra" => (1000, 50, 5000),
                "gpt-6-luna" => (100, 10, 500),
                "gpt-5.5" => (5000, 500, 30000),
                "gpt-5.4" => (2500, 250, 15000),
                "gpt-5.4-mini" => (750, 75, 4500),
                "gpt-5.4-nano" => (200, 20, 1250),
                "gpt-5.2" | "gpt-5.3-codex" => (1750, 175, 14000),
                "gpt-5.1" | "gpt-5" => (1250, 125, 10000),
                "gpt-5-mini" => (250, 25, 2000),
                "gpt-5-nano" => (50, 5, 400),
                "gpt-4o" => (2500, 1250, 10000),
                "gpt-4o-mini" => (150, 75, 600),
                "gpt-4.1" | "o3" => (2000, 500, 8000),
                "gpt-4.1-mini" => (400, 100, 1600),
                "gpt-4.1-nano" => (100, 25, 400),
                "o4-mini" => (1100, 275, 4400),
                _ => return None,
            };
            if input > 272_000
                && (name.starts_with("gpt-6")
                    || matches!(name, "gpt-5.4" | "gpt-5.5" | "gpt-5.4-pro" | "gpt-5.5-pro"))
            {
                (rate.0 * 2, rate.1 * 2, rate.2 * 3 / 2)
            } else {
                rate
            }
        }
        ApiVendor::Gemini => match name {
            "gemini-4-carbon" => (4000, 200, 20000),
            "gemini-4-neon" => (3000, 150, 15000),
            "gemini-4-hydrogen" | "gemini-helium" => (1500, 75, 7500),
            "gemini-3.8-flash" => (750, 75, 3750),
            "gemini-3.5-flash-lite" | "gemini-2.5-flash" => (300, 30, 2500),
            "gemini-3.1-flash-lite" => (250, 25, 1500),
            "gemini-3.1-pro-preview" if input > 200_000 => (4000, 400, 18000),
            "gemini-3.1-pro-preview" => (2000, 200, 12000),
            "gemini-2.5-pro" if input > 200_000 => (2500, 250, 15000),
            "gemini-2.5-pro" => (1250, 125, 10000),
            "gemini-2.5-flash-lite" => (100, 10, 400),
            _ => return None,
        },
        ApiVendor::Anthropic => match name {
            "claude-fable-5-2" | "claude-mythos-5-2" => (8000, 200, 40000),
            "claude-fable-5-1" | "claude-mythos-5-1" => (10000, 250, 50000),
            "claude-fable-5" | "claude-mythos-5" => (10000, 1000, 50000),
            "claude-opus-5-6" | "claude-opus-5-5" => (4000, 200, 20000),
            "claude-sonnet-5-6" | "claude-sonnet-5-5" => (2000, 100, 10000),
            "claude-haiku-5-5" if input > 100_000 => (500, 50, 2500),
            "claude-haiku-5-5" => (100, 10, 500),
            "claude-sonnet-5" => (2000, 200, 10000),
            "claude-opus-5" | "claude-opus-4-8" | "claude-opus-4-7" | "claude-opus-4-6"
            | "claude-opus-4-5" => (5000, 500, 25000),
            "claude-opus-4" | "claude-opus-4-1" => (15000, 1500, 75000),
            "claude-sonnet-4" | "claude-sonnet-4-5" | "claude-sonnet-4-6" => (3000, 300, 15000),
            "claude-haiku-4-5" => (1000, 100, 5000),
            _ => return None,
        },
    };
    Some((normal, cache, out))
}

fn count(v: &Value) -> Option<u64> {
    v.as_u64().filter(|n| *n <= 100_000_000)
}
fn optional(v: &Value) -> Option<u64> {
    if v.is_null() {
        Some(0)
    } else {
        count(v)
    }
}
fn parse(vendor: ApiVendor, u: &Value) -> Option<Tokens> {
    let t = match vendor {
        ApiVendor::OpenAi => {
            let d = &u["input_tokens_details"];
            let writes = &d["cache_write_tokens_details"];
            let long_write = optional(&writes["ttl_12h_tokens"])?;
            let short_write =
                if writes["ttl_30m_tokens"].is_null() && !d["cache_write_tokens"].is_null() {
                    count(&d["cache_write_tokens"])?.checked_sub(long_write)?
                } else {
                    optional(&writes["ttl_30m_tokens"])?
                };
            Tokens {
                input: count(&u["input_tokens"])?,
                output: count(&u["output_tokens"])?,
                cached: optional(&d["cached_tokens"])?,
                short_write,
                long_write,
            }
        }
        ApiVendor::Gemini => {
            let input = count(&u["promptTokenCount"])? + optional(&u["toolUsePromptTokenCount"])?;
            let output = if let Some(total) = count(&u["totalTokenCount"]) {
                total.checked_sub(input)?
            } else {
                count(&u["candidatesTokenCount"])? + optional(&u["thoughtsTokenCount"])?
            };
            Tokens {
                input,
                output,
                cached: optional(&u["cachedContentTokenCount"])?,
                short_write: 0,
                long_write: 0,
            }
        }
        ApiVendor::Anthropic => {
            let cached = optional(&u["cache_read_input_tokens"])?;
            let long_write = optional(&u["cache_creation"]["ephemeral_1h_input_tokens"])?;
            let writes = if u["cache_creation_input_tokens"].is_null() {
                long_write + optional(&u["cache_creation"]["ephemeral_5m_input_tokens"])?
            } else {
                count(&u["cache_creation_input_tokens"])?
            };
            Tokens {
                input: count(&u["input_tokens"])? + cached + writes,
                output: count(&u["output_tokens"])?,
                cached,
                short_write: writes.checked_sub(long_write)?,
                long_write,
            }
        }
    };
    (t.cached + t.short_write + t.long_write <= t.input).then_some(t)
}
pub(super) fn measure(vendor: ApiVendor, model: &str, usage: &Value) -> ApiUsage {
    let Some(t) = parse(vendor, usage) else {
        return ApiUsage::unreported();
    };
    let mut result = ApiUsage {
        input_tokens: t.input,
        output_tokens: t.output,
        cached_tokens: t.cached,
        reported: 1,
        ..ApiUsage::unreported()
    };
    if let Some((base, read, out)) = rates(vendor, model, t.input) {
        let regular = t.input - t.cached - t.short_write - t.long_write;
        let long_multiplier = if vendor == ApiVendor::OpenAi { 5 } else { 4 };
        result.cost_nanos = regular * base
            + t.cached * read
            + t.output * out
            + t.short_write * base * 5 / 4
            + t.long_write * base * long_multiplier / 2;
        result.priced = 1;
    }
    result
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn cached_and_reasoning_tokens_are_not_double_counted() {
        let u = measure(
            ApiVendor::OpenAi,
            "gpt-4o-mini-2024-07-18",
            &json!({
                "input_tokens":1000,"input_tokens_details":{"cached_tokens":400},
                "output_tokens":200,"output_tokens_details":{"reasoning_tokens":50}
            }),
        );
        assert_eq!(u.total_tokens(), 1200);
        assert_eq!(u.cost_nanos, 240000);
        let u = measure(
            ApiVendor::OpenAi,
            "gpt-6-astra",
            &json!({
                "input_tokens":100,"input_tokens_details":{"cache_write_tokens":40,"cached_tokens":10},"output_tokens":2
            }),
        );
        assert_eq!(u.cost_nanos, 1_110_000);
        let u = measure(
            ApiVendor::Gemini,
            "models/gemini-4-neon",
            &json!({
                "promptTokenCount":100,"toolUsePromptTokenCount":2,"thoughtsTokenCount":4,
                "candidatesTokenCount":6,"cachedContentTokenCount":20,"totalTokenCount":112
            }),
        );
        assert_eq!(u.total_tokens(), 112);
        assert_eq!(u.output_tokens, 10);
        assert_eq!(u.cost_nanos, 399000);
        let u = measure(
            ApiVendor::Anthropic,
            "claude-sonnet-4-5-20250929",
            &json!({
                "input_tokens":10,"cache_read_input_tokens":20,"cache_creation_input_tokens":10,
                "cache_creation":{"ephemeral_1h_input_tokens":4,"ephemeral_5m_input_tokens":6},"output_tokens":2
            }),
        );
        assert_eq!(u.input_tokens, 40);
        assert_eq!(u.cost_nanos, 112500);
    }

    #[test]
    fn long_context_and_partial_estimates() {
        let mut u = measure(
            ApiVendor::OpenAi,
            "gpt-5.4",
            &json!({"input_tokens":272000,"output_tokens":1}),
        );
        assert_eq!(u.cost_nanos, 680015000);
        let long = measure(
            ApiVendor::OpenAi,
            "gpt-5.4",
            &json!({"input_tokens":272001,"output_tokens":1}),
        );
        assert_eq!(long.cost_nanos, 1360027500);
        u.add_round(measure(
            ApiVendor::OpenAi,
            "gpt-5.4-special",
            &json!({"input_tokens":7,"output_tokens":5}),
        ));
        u.add_round(measure(
            ApiVendor::OpenAi,
            "gpt-5.4",
            &json!({"input_tokens":-1}),
        ));
        assert_eq!((u.requests, u.reported, u.priced), (3, 2, 1));
        assert_eq!(u.total_tokens(), 272013);
        assert_eq!(u.cost_nanos, 680015000);
    }
}
