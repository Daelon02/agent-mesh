//! Read-only provider quotas. A missing counter is never treated as zero.
use crate::{failure, AppResult};
use serde_json::Value;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Default)]
pub struct Usage {
    pub plan: Option<String>,
    pub limits: Vec<Limit>,
    pub credits: Option<f64>,
}

#[derive(Clone)]
pub struct Limit {
    pub label: String,
    pub left: Remaining,
    pub reset: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Remaining {
    Percent(f64),
    Count(u64, Option<u64>),
}

impl Remaining {
    pub fn fraction(self) -> Option<f32> {
        match self {
            Self::Percent(v) => Some(v as f32 / 100.),
            Self::Count(n, Some(total)) if total > 0 => Some((n as f32 / total as f32).min(1.)),
            _ => None,
        }
    }
}

fn label(s: &str) -> Option<String> {
    let s = s.trim();
    (!s.is_empty()
        && s.len() <= 64
        && s.chars()
            .all(|c| c.is_alphanumeric() || " _-.:+()/".contains(c)))
    .then(|| s.to_owned())
}

fn number(v: &Value) -> Option<f64> {
    v.as_f64()
        .or_else(|| v.as_str()?.parse().ok())
        .filter(|n| n.is_finite())
}

fn percent(n: f64) -> Option<Remaining> {
    (0.0..=100.).contains(&n).then_some(Remaining::Percent(n))
}

fn reset(seconds: u64) -> String {
    let mins = seconds.div_ceil(60);
    match mins {
        0 => "now".into(),
        1..60 => format!("in {mins}m"),
        60..1440 => format!("in {}h {}m", mins / 60, mins % 60),
        _ => format!("in {}d {}h", mins / 1440, mins / 60 % 24),
    }
}

fn until(epoch: u64) -> Option<String> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    Some(reset(epoch.saturating_sub(now)))
}

fn window(minutes: Option<u64>, fallback: &str) -> String {
    match minutes {
        Some(10080) => "Weekly".into(),
        Some(1440) => "Daily".into(),
        Some(m) if m > 0 && m % 60 == 0 => format!("{} hour", m / 60),
        Some(m) if m > 0 => format!("{m} min"),
        _ => fallback.into(),
    }
}

impl Usage {
    pub fn empty(&self) -> bool {
        self.plan.is_none() && self.limits.is_empty() && self.credits.is_none()
    }
    // Codex app-server and optional local bridge. Only extract quota metadata.
    pub(crate) fn from_json(value: &Value) -> Self {
        let data = value.get("rateLimits").unwrap_or(value);
        let mut result = Self {
            plan: data
                .get("planType")
                .or_else(|| data.get("plan"))
                .or_else(|| data.get("subscriptionType"))
                .and_then(Value::as_str)
                .and_then(label),
            credits: number(&data["credits"]["balance"]).or_else(|| number(&data["credits"])),
            ..Self::default()
        };
        for (key, name) in [("primary", "Primary"), ("secondary", "Secondary")] {
            let v = &data[key];
            if let Some(left) = number(&v["usedPercent"]).and_then(|n| percent(100. - n)) {
                result.limits.push(Limit {
                    label: window(v["windowDurationMins"].as_u64(), name),
                    left,
                    reset: v["resetsAt"].as_u64().and_then(until),
                });
            }
        }
        if let Some(limits) = data["limits"].as_array() {
            result.limits.extend(limits.iter().take(32).filter_map(|v| {
                let left = number(&v["remaining_percent"])
                    .and_then(percent)
                    .or_else(|| {
                        Some(Remaining::Count(
                            v["remaining"].as_u64()?,
                            v["limit"].as_u64(),
                        ))
                    })?;
                Some(Limit {
                    label: label(v["label"].as_str()?)?,
                    left,
                    reset: v["resets_at"].as_u64().and_then(until),
                })
            }));
        }
        result
    }

    pub(crate) fn agy(output: &[u8]) -> AppResult<Self> {
        let text = std::str::from_utf8(output).map_err(|_| failure("Invalid quota response"))?;
        let mut result = Self::default();
        for line in text.lines().take(100) {
            let line = line.trim();
            if let Some((name, value)) = line.split_once(':') {
                match name.trim().to_ascii_lowercase().as_str() {
                    "plan" | "subscription" => {
                        result.plan = label(value);
                        continue;
                    }
                    "credits" | "ai credits" | "credit balance" => {
                        result.credits = value.trim().parse::<f64>().ok().filter(|n| n.is_finite());
                        continue;
                    }
                    _ => {}
                }
            }
            let cells: Vec<_> = line
                .split(['|', '│', '\t'])
                .flat_map(|s| s.split("  "))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            let Some((i, left)) = cells.iter().enumerate().skip(1).find_map(|(i, s)| {
                let left = if let Some(raw) = s.strip_suffix('%') {
                    percent(raw.trim().parse().ok()?)?
                } else if let Some((left, total)) = s.split_once('/') {
                    Remaining::Count(left.trim().parse().ok()?, Some(total.trim().parse().ok()?))
                } else if i >= 2 {
                    Remaining::Count(s.parse().ok()?, None)
                } else {
                    return None;
                };
                Some((i, left))
            }) else {
                continue;
            };
            if let Some(name) = label(&cells[..i].join(" / ")) {
                result.limits.push(Limit {
                    label: name,
                    left,
                    reset: cells.get(i + 1).and_then(|s| label(s)),
                });
            }
        }
        if result.empty() {
            return Err(failure("The CLI did not report quota data"));
        }
        Ok(result)
    }
}

pub(crate) struct ObservedLimit {
    pub label: &'static str,
    left: Remaining,
    resets_at: Option<u64>,
    observed: std::time::Instant,
}

impl ObservedLimit {
    pub fn current(&self) -> Option<Limit> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
        if self.resets_at.is_some_and(|at| at <= now) || self.observed.elapsed().as_secs() >= 600 {
            return None;
        }
        Some(Limit {
            label: self.label.into(),
            left: self.left,
            reset: self.resets_at.and_then(until),
        })
    }
}

pub(crate) fn claude_limit(event: &Value) -> Option<ObservedLimit> {
    let v = &event["rate_limit_info"];
    let kind = v
        .get("rateLimitType")
        .or_else(|| v.get("rate_limit_type"))?
        .as_str()?;
    let title = match kind {
        "five_hour" => "5 hour",
        "seven_day" => "Weekly",
        "seven_day_opus" => "Weekly · Opus",
        "seven_day_sonnet" => "Weekly · Sonnet",
        _ => return None,
    };
    let left = percent((1. - number(&v["utilization"])?) * 100.)?;
    let resets_at = v
        .get("resetsAt")
        .or_else(|| v.get("resets_at"))
        .and_then(Value::as_u64);
    Some(ObservedLimit {
        label: title,
        left,
        resets_at,
        observed: std::time::Instant::now(),
    })
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub enum Source {
    Codex,
    Antigravity,
    Claude,
}

impl Source {
    pub const ALL: [Self; 3] = [Self::Codex, Self::Antigravity, Self::Claude];

    pub fn name(self) -> &'static str {
        match self {
            Self::Codex => "Codex",
            Self::Antigravity => "Antigravity",
            Self::Claude => "Claude",
        }
    }
}

pub async fn manage(source: Source) -> AppResult<()> {
    let target = match source {
        Source::Codex => env!("AGENT_MESH_CODEX_MANAGE_USAGE"),
        Source::Claude => env!("AGENT_MESH_CLAUDE_MANAGE_USAGE"),
        Source::Antigravity => env!("AGENT_MESH_GOOGLE_MANAGE_USAGE"),
    };
    crate::oauth::open_usage_page(target).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn quota_distinguishes_missing_zero_and_remaining() {
        let report = Usage::from_json(&json!({"rateLimits":{"planType":"pro",
            "primary":{"windowDurationMins":300,"usedPercent":100},
            "secondary":{"windowDurationMins":10080,"usedPercent":65},
            "credits":{"hasCredits":false,"balance":"0"}}}));
        assert_eq!(report.plan.as_deref(), Some("pro"));
        assert_eq!(report.limits[0].left, Remaining::Percent(0.));
        assert_eq!(report.limits[1].label, "Weekly");
        assert_eq!(report.limits[1].left, Remaining::Percent(35.));
        assert_eq!(report.credits, Some(0.));
        assert!(Usage::from_json(
            &json!({"primary":{"usedPercent":-1},"credits":{"balance":null}})
        )
        .empty());
    }

    #[test]
    fn agy_preserves_model_groups_and_time_windows() -> AppResult<()> {
        let report=Usage::agy(b"Google AI\nGemini Pro   5 hours   35%   23m\nGemini Flash  Weekly   40/50   5d\nCredits: 1.5")?;
        assert_eq!(report.limits.len(), 2);
        assert_eq!(report.limits[0].left, Remaining::Percent(35.));
        assert_eq!(report.limits[0].reset.as_deref(), Some("23m"));
        assert_eq!(report.limits[1].left, Remaining::Count(40, Some(50)));
        assert_eq!(report.credits, Some(1.5));
        assert!(Usage::agy(b"No access").is_err());
        Ok(())
    }
}
