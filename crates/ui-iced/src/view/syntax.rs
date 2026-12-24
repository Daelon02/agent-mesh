use super::{
    selectable::{Rich, Run},
    *,
};
use std::sync::OnceLock;
use syntect::{easy::HighlightLines, parsing::SyntaxSet};
use two_face::theme::{EmbeddedLazyThemeSet, EmbeddedThemeName};

static SYNTAX: OnceLock<SyntaxSet> = OnceLock::new();
static THEMES: OnceLock<EmbeddedLazyThemeSet> = OnceLock::new();

pub(super) fn highlight(language: &str, body: &str) -> Arc<Rich> {
    let token = language
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let token = match token.as_str() {
        "typescript" => "ts",
        "javascript" => "js",
        "shell" | "bash" => "sh",
        "c++" => "cpp",
        "python" => "py",
        "rust" => "rs",
        x => x,
    };
    let mono = |value: &str| Run {
        font: Font::MONOSPACE,
        ..Run::plain(value.into())
    };
    let fallback = || Rich::new(vec![mono(body)]);
    if matches!(token, "code" | "" | "text" | "txt") {
        return fallback();
    }
    let set = SYNTAX.get_or_init(two_face::syntax::extra_newlines);
    let Some(syntax) = set.find_syntax_by_token(token) else {
        return fallback();
    };
    let mut highlighter = HighlightLines::new(
        syntax,
        THEMES
            .get_or_init(two_face::theme::extra)
            .get(EmbeddedThemeName::Nord),
    );
    let mut parts: Vec<Run> = Vec::new();
    for line in body.split_inclusive('\n') {
        // Bound the work of regex grammars on minified/generated lines.
        if line.len() > 16384 {
            parts.push(mono(line));
            continue;
        }
        let Ok(tokens) = highlighter.highlight_line(line, set) else {
            return fallback();
        };
        for (style, s) in tokens {
            let c = style.foreground;
            let color = Some(Color::from_rgb8(c.r, c.g, c.b));
            if let Some(last) = parts.last_mut().filter(|r| r.color == color) {
                last.value.push_str(s);
            } else {
                parts.push(Run { color, ..mono(s) });
            }
        }
    }
    Rich::new(parts)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn known_grammars_and_plain_fallback() {
        for name in [
            "rs", "python", "ts", "js", "json", "sql", "bash", "toml", "yaml", "html", "css", "go",
            "c", "c++",
        ] {
            let body = "let value = 42;\n";
            let parsed = highlight(name, body);
            assert!(parsed.parts.iter().any(|p| p.color.is_some()), "{name}");
            assert_eq!(
                parsed
                    .parts
                    .iter()
                    .map(|p| p.value.as_str())
                    .collect::<String>(),
                body
            );
        }
        assert!(highlight("unknown-lang", "ї").parts[0].color.is_none());
        assert!(highlight("rust", "let v = 3;").parts.len() > 1);
    }
}
