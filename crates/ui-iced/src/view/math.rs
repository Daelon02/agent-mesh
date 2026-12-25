//! Small, bounded TeX layout for chat. Unknown commands stay visible.
use super::*;
use iced::widget::{column, Space};
use pulldown_cmark::{Event, Parser, Tag};
use std::borrow::Cow;

pub(super) fn normalize(input: &str) -> Cow<'_, str> {
    if !input.contains(r"\(") && !input.contains(r"\[") {
        return Cow::Borrowed(input);
    }
    let mut out = String::with_capacity(input.len());
    let mut offset = 0;
    for (event, range) in Parser::new(input).into_offset_iter() {
        if matches!(event, Event::Code(_) | Event::Start(Tag::CodeBlock(_)))
            && range.start >= offset
        {
            delimiters(&input[offset..range.start], &mut out);
            out.push_str(&input[range.clone()]);
            offset = range.end;
        }
    }
    delimiters(&input[offset..], &mut out);
    Cow::Owned(out)
}
fn delimiters(mut s: &str, out: &mut String) {
    while let Some(i) = s.find('\\') {
        out.push_str(&s[..i]);
        s = &s[i..];
        if let Some(after) = s.strip_prefix(r"\\") {
            out.push_str(r"\\");
            s = after;
            continue;
        }
        let (end, delim) = if s.starts_with(r"\(") {
            (r"\)", "$")
        } else if s.starts_with(r"\[") {
            (r"\]", "$$")
        } else {
            out.push('\\');
            s = &s[1..];
            continue;
        };
        let Some((body, rest)) = s[2..].split_once(end) else {
            break;
        };
        out.push_str(delim);
        out.push_str(body);
        out.push_str(delim);
        s = rest;
    }
    out.push_str(s);
}

#[derive(Debug, PartialEq)]
pub(super) enum Expr {
    Text(String),
    Row(Vec<Expr>),
    Fraction(Box<Expr>, Box<Expr>),
    Root(Box<Expr>),
    Script {
        base: Box<Expr>,
        sup: Option<Box<Expr>>,
        sub: Option<Box<Expr>>,
    },
    Matrix {
        round: bool,
        rows: Vec<Vec<Expr>>,
    },
}

fn symbol(command: &str) -> Option<char> {
    const LETTERS:&str="alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron pi rho sigma tau upsilon phi chi psi omega Alpha Beta Gamma Delta Epsilon Zeta Eta Theta Iota Kappa Lambda Mu Nu Xi Omicron Pi Rho Sigma Tau Upsilon Phi Chi Psi Omega sum prod int infty pm times cdot le ge ne approx to Rightarrow in forall exists partial nabla leq geq neq rightarrow div equiv varepsilon varphi";
    let index = LETTERS.split_whitespace().position(|c| c == command)?;
    "αβγδεζηθικλμνξοπρστυφχψωΑΒΓΔΕΖΗΘΙΚΛΜΝΞΟΠΡΣΤΥΦΧΨΩ∑∏∫∞±×·≤≥≠≈→⇒∈∀∃∂∇≤≥≠→÷≡ϵϕ"
        .chars()
        .nth(index)
}

struct Reader<'a> {
    rest: &'a str,
}
impl<'a> Reader<'a> {
    fn next(&mut self) -> Option<char> {
        let c = self.rest.chars().next()?;
        self.rest = &self.rest[c.len_utf8()..];
        Some(c)
    }
    fn group(&mut self, depth: usize) -> Option<Expr> {
        self.rest = self.rest.trim_start();
        let ch = self.next()?;
        if ch == '{' {
            self.row(depth + 1, true)
        } else {
            self.atom(ch, depth + 1)
        }
    }
    fn atom(&mut self, ch: char, depth: usize) -> Option<Expr> {
        if depth > 48 {
            return None;
        }
        if ch == '{' {
            return self.row(depth + 1, true);
        }
        if ch != '\\' {
            return Some(Expr::Text(ch.to_string()));
        }
        let n = self
            .rest
            .bytes()
            .take_while(u8::is_ascii_alphabetic)
            .count();
        if n == 0 {
            return Some(Expr::Text(self.next()?.to_string()));
        }
        let (name, rest) = self.rest.split_at(n);
        self.rest = rest;
        Some(match name {
            "frac" | "dfrac" => {
                Expr::Fraction(Box::new(self.group(depth)?), Box::new(self.group(depth)?))
            }
            "sqrt" => Expr::Root(Box::new(self.group(depth)?)),
            "text" | "mathrm" => {
                let s = self.rest.trim_start().strip_prefix('{')?;
                let (value, tail) = s.split_once('}')?;
                self.rest = tail;
                Expr::Text(value.into())
            }
            "begin" => {
                let (round, s, end) = if let Some(s) = self.rest.strip_prefix("{pmatrix}") {
                    (true, s, r"\end{pmatrix}")
                } else {
                    (
                        false,
                        self.rest.strip_prefix("{bmatrix}")?,
                        r"\end{bmatrix}",
                    )
                };
                let (body, tail) = s.split_once(end)?;
                self.rest = tail;
                let rows = body
                    .split(r"\\")
                    .map(|line| {
                        line.split('&')
                            .map(|item| Reader { rest: item.trim() }.row(depth + 1, false))
                            .collect()
                    })
                    .collect::<Option<Vec<Vec<_>>>>()?;
                // Keep column layout linear even on malformed, ragged arrays.
                if rows.windows(2).any(|pair| pair[0].len() != pair[1].len()) {
                    return None;
                }
                Expr::Matrix { round, rows }
            }
            "left" | "right" => Expr::Text(String::new()),
            _ => Expr::Text(symbol(name).map_or_else(|| format!(r"\{name}"), |s| s.to_string())),
        })
    }
    fn row(&mut self, depth: usize, braced: bool) -> Option<Expr> {
        if depth > 48 {
            return None;
        }
        let mut items = Vec::new();
        loop {
            let Some(ch) = self.next() else {
                if braced {
                    return None;
                }
                break;
            };
            if ch == '}' && braced {
                break;
            }
            let mut atom = self.atom(ch, depth)?;
            let (mut sup, mut sub) = (None, None);
            while self.rest.starts_with(['^', '_']) {
                let kind = self.next()?;
                let arg = Some(Box::new(self.group(depth)?));
                if kind == '^' {
                    sup = arg;
                } else {
                    sub = arg;
                }
            }
            if sup.is_some() || sub.is_some() {
                atom = Expr::Script {
                    base: Box::new(atom),
                    sup,
                    sub,
                };
            }
            if let (Some(Expr::Text(prev)), Expr::Text(s)) = (items.last_mut(), &atom) {
                prev.push_str(s);
            } else {
                items.push(atom);
            }
        }
        Some(Expr::Row(items))
    }
}
pub(super) fn parse(s: &str) -> Expr {
    Reader { rest: s }
        .row(0, false)
        .unwrap_or_else(|| Expr::Text(s.into()))
}

fn glyph(s: impl Into<String>, size: u16) -> Ui<'static> {
    text(s.into())
        .size(f32::from(size))
        .shaping(text::Shaping::Advanced)
        .into()
}
fn bar() -> Ui<'static> {
    container(Space::new().width(Fill).height(1))
        .style(|_| surface(TEXT, 0.))
        .into()
}
pub(super) fn render(expr: &Expr, size: u16) -> Ui<'static> {
    let small = (size * 3 / 4).max(10);
    match expr {
        Expr::Text(s) => glyph(s, size),
        Expr::Row(items) => iced::widget::row(items.iter().map(|a| render(a, size)))
            .align_y(Center)
            .into(),
        Expr::Fraction(a, b) => column![render(a, small), bar(), render(b, small)]
            .width(iced::Length::Shrink)
            .align_x(Center)
            .padding([1, 4])
            .spacing(2)
            .into(),
        Expr::Root(a) => row![
            glyph("√", size + 4),
            stack![
                container(render(a, size)).padding(iced::Padding::ZERO.top(1)),
                bar()
            ]
        ]
        .align_y(Center)
        .into(),
        Expr::Script { base, sup, sub } => {
            let slot = |s: &Option<Box<Expr>>| {
                s.as_ref().map_or_else(
                    || Space::new().width(0).height(f32::from(small)).into(),
                    |e| render(e, small),
                )
            };
            row![render(base, size), column![slot(sup), slot(sub)]]
                .align_y(Center)
                .into()
        }
        Expr::Matrix { round, rows } => {
            let (l, r) = if *round { ("(", ")") } else { ("[", "]") };
            let height = size.saturating_mul(rows.len().min(8) as u16);
            let cols = rows.iter().map(Vec::len).max().unwrap_or_default();
            let mut grid = iced::widget::Row::new().spacing(12);
            for i in 0..cols {
                grid = grid.push(
                    iced::widget::column(
                        rows.iter()
                            .filter_map(|row| row.get(i))
                            .map(|a| render(a, size)),
                    )
                    .spacing(4)
                    .align_x(Center),
                );
            }
            row![glyph(l, height), grid, glyph(r, height)]
                .spacing(4)
                .align_y(Center)
                .into()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn structures() -> AppResult<()> {
        let Expr::Row(items) = parse(r"\frac{\sqrt{\alpha}}{x_i^{2}}") else {
            return Err(AppError::Validation("row".into()));
        };
        assert!(
            matches!(&items[0],Expr::Fraction(a,b) if format!("{a:?}").contains("Root") && format!("{a:?}").contains('α') && format!("{b:?}").contains("Script"))
        );
        for name in ["pmatrix", "bmatrix"] {
            let value = format!(r"\begin{{{name}}}1&2\\3&\Omega\end{{{name}}}");
            assert!(
                matches!(parse(&value),Expr::Row(ref v) if matches!(&v[0],Expr::Matrix{rows,..} if rows.len()==2 && rows[1].len()==2))
            );
        }
        Ok(())
    }
    #[test]
    fn protect_code() {
        let input = "\\(x\\) and `\\(raw\\) $y$`\n\n~~~\n\\[z\\]\n~~~\n\n\\[a\\]";
        assert_eq!(
            normalize(input),
            "$x$ and `\\(raw\\) $y$`\n\n~~~\n\\[z\\]\n~~~\n\n$$a$$"
        );
    }
}
