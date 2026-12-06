//! Receipt template rendering (placeholders + styled field / HTML lines).

use chrono::Local;

use crate::models::ReceiptField;
use super::receipt_pdf::ReceiptPrintPayload;

#[derive(Debug, Clone)]
pub struct RenderedLine {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub font_size: f64,
    pub align: String,
    /// Hex `#RRGGBB` — ignored for Mini thermal.
    pub color: String,
}

impl RenderedLine {
    fn plain(text: impl Into<String>, font_size: f64) -> Self {
        Self {
            text: text.into(),
            bold: false,
            italic: false,
            font_size,
            align: "left".into(),
            color: "#000000".into(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ReceiptContext {
    pub org_name: String,
    pub org_address: String,
    pub member_name: String,
    pub card_number: String,
    pub member_uid: String,
    pub day: String,
    pub month: String,
    pub year: String,
    pub period_label: String,
    pub received_amount: String,
    pub previous_debt: String,
    pub new_balance: String,
    pub printed_at: String,
    pub payment_date: String,
    pub year_total_due: String,
    pub surplus_line: String,
    pub payment_method: String,
}

fn money(v: f64) -> String {
    format!("{v:.2} €")
}

impl ReceiptContext {
    pub fn from_payload(p: &ReceiptPrintPayload, org_address: &str) -> Self {
        let printed_at = Local::now().format("%d/%m/%Y %H:%M").to_string();
        let (day, month) = split_period(&p.period_label, p.year);
        let payment_date = if p.payment_date.trim().is_empty() {
            Local::now().format("%d/%m/%Y").to_string()
        } else {
            p.payment_date.clone()
        };
        let year_total = if p.year_total_due > 0.001 {
            p.year_total_due
        } else {
            0.0
        };
        let surplus_line = match p.surplus_received {
            Some(s) if s > 0.001 => format!("Surplus reçus : {}", money(s)),
            _ => String::new(),
        };
        Self {
            org_name: p.org_name.clone(),
            org_address: if p.org_address.is_empty() {
                org_address.to_string()
            } else {
                p.org_address.clone()
            },
            member_name: p.member_name.clone(),
            card_number: p.card_number.clone(),
            member_uid: p.member_uid.clone(),
            day,
            month,
            year: p.year.to_string(),
            period_label: p.period_label.clone(),
            received_amount: money(p.amount),
            previous_debt: money(p.debt_before),
            new_balance: money(p.total_paid_year),
            printed_at,
            payment_date,
            year_total_due: money(year_total),
            surplus_line,
            payment_method: if p.payment_method.trim().is_empty() {
                "—".into()
            } else {
                p.payment_method.clone()
            },
        }
    }

    pub fn substitute(&self, tpl: &str) -> String {
        tpl.replace("{{ORG.NAME}}", &self.org_name)
            .replace("{{ORG.ADDRESS}}", &self.org_address)
            .replace("{{USER.NAME}}", &self.member_name)
            .replace("{{USER.CARD}}", &self.card_number)
            .replace("{{USER.UID}}", &self.member_uid)
            .replace("{{COTISATION.DAY}}", &self.day)
            .replace("{{COTISATION.MONTH}}", &self.month)
            .replace("{{COTISATION.YEAR}}", &self.year)
            .replace("{{COTISATION.PERIOD}}", &self.period_label)
            .replace("{{RECEIVED_AMOUNT}}", &self.received_amount)
            .replace("{{REMAINING_DEBT}}", &self.previous_debt)
            .replace("{{PREVIOUS_DEBT}}", &self.previous_debt)
            .replace("{{NEW_BALANCE}}", &self.new_balance)
            .replace("{{DATE}}", &self.printed_at)
            .replace("{{PAYMENT_DATE}}", &self.payment_date)
            .replace("{{YEAR_TOTAL_DUE}}", &self.year_total_due)
            .replace("{{SURPLUS_LINE}}", &self.surplus_line)
            .replace("{{PAYMENT_METHOD}}", &self.payment_method)
    }
}

fn split_period(label: &str, _year: i32) -> (String, String) {
    let months_fr = [
        ("janvier", "01"),
        ("février", "02"),
        ("fevrier", "02"),
        ("mars", "03"),
        ("avril", "04"),
        ("mai", "05"),
        ("juin", "06"),
        ("juillet", "07"),
        ("août", "08"),
        ("aout", "08"),
        ("septembre", "09"),
        ("octobre", "10"),
        ("novembre", "11"),
        ("décembre", "12"),
        ("decembre", "12"),
    ];
    let lower = label.to_lowercase();
    for (name, num) in months_fr {
        if lower.contains(name) {
            return ("01".into(), num.into());
        }
    }
    if let Some((a, b)) = label.split_once('/') {
        let a = a.trim();
        let b = b.trim();
        if a.len() <= 2 && b.len() == 4 {
            let m = a.parse::<i32>().unwrap_or(1);
            return ("01".into(), format!("{m:02}"));
        }
        if a.len() <= 2 && b.len() <= 2 {
            return (a.into(), b.into());
        }
    }
    ("01".into(), "01".into())
}

fn html_unescape(s: &str) -> String {
    s.replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
}

/// Very small HTML → lines parser (div/p/br/center + b/i/span styles).
pub fn html_to_lines(html: &str, default_size: f64, allow_color: bool) -> Vec<RenderedLine> {
    let mut lines: Vec<RenderedLine> = Vec::new();
    let mut cur = RenderedLine::plain(String::new(), default_size);
    let mut buf = String::new();
    let mut align_stack: Vec<String> = Vec::new();
    let mut bold_depth: usize = 0;
    let mut italic_depth: usize = 0;
    let chars: Vec<char> = html.chars().collect();
    let mut i = 0;

    let current_align = |stack: &[String]| -> String {
        stack.last().cloned().unwrap_or_else(|| "left".into())
    };

    let flush_buf = |buf: &mut String, cur: &mut RenderedLine, bold_depth: usize, italic_depth: usize| {
        if !buf.is_empty() {
            let text = html_unescape(buf);
            if !text.trim().is_empty() {
                if bold_depth > 0 {
                    cur.bold = true;
                }
                if italic_depth > 0 {
                    cur.italic = true;
                }
            }
            cur.text.push_str(&text);
            buf.clear();
        }
    };

    let push_line = |lines: &mut Vec<RenderedLine>,
                     cur: &mut RenderedLine,
                     default_size: f64,
                     next_align: String,
                     bold_depth: usize,
                     italic_depth: usize,
                     keep_style: bool| {
        let text = cur.text.trim_end().to_string();
        let (font_size, color) = if keep_style {
            (cur.font_size, cur.color.clone())
        } else {
            (default_size, "#000000".into())
        };
        lines.push(RenderedLine {
            text,
            bold: cur.bold,
            italic: cur.italic,
            font_size: cur.font_size,
            align: cur.align.clone(),
            color: if allow_color {
                cur.color.clone()
            } else {
                "#000000".into()
            },
        });
        *cur = RenderedLine {
            text: String::new(),
            bold: bold_depth > 0,
            italic: italic_depth > 0,
            font_size,
            align: next_align,
            color,
        };
    };

    while i < chars.len() {
        if chars[i] == '<' {
            flush_buf(&mut buf, &mut cur, bold_depth, italic_depth);
            let end = chars[i..].iter().position(|c| *c == '>').map(|p| i + p);
            let Some(end) = end else { break };
            let tag: String = chars[i + 1..end].iter().collect::<String>().to_lowercase();
            let tag_name = tag.split_whitespace().next().unwrap_or("");
            match tag_name {
                "br" | "br/" => {
                    let next_align = current_align(&align_stack);
                    push_line(
                        &mut lines,
                        &mut cur,
                        default_size,
                        next_align,
                        bold_depth,
                        italic_depth,
                        true,
                    );
                }
                "/p" | "/div" | "/li" | "/center" => {
                    align_stack.pop();
                    let next_align = current_align(&align_stack);
                    if !cur.text.is_empty() || lines.is_empty() {
                        push_line(
                            &mut lines,
                            &mut cur,
                            default_size,
                            next_align,
                            bold_depth,
                            italic_depth,
                            false,
                        );
                    } else {
                        cur.align = next_align;
                    }
                }
                "b" | "strong" => {
                    bold_depth += 1;
                    cur.bold = true;
                }
                "/b" | "/strong" => {
                    bold_depth = bold_depth.saturating_sub(1);
                }
                "i" | "em" => {
                    italic_depth += 1;
                    cur.italic = true;
                }
                "/i" | "/em" => {
                    italic_depth = italic_depth.saturating_sub(1);
                }
                "center" => {
                    if !cur.text.is_empty() {
                        let next_align = current_align(&align_stack);
                        push_line(
                            &mut lines,
                            &mut cur,
                            default_size,
                            next_align,
                            bold_depth,
                            italic_depth,
                            false,
                        );
                    }
                    align_stack.push("center".into());
                    cur.align = "center".into();
                }
                "p" | "div" | "li" => {
                    if !cur.text.is_empty() {
                        let next_align = current_align(&align_stack);
                        push_line(
                            &mut lines,
                            &mut cur,
                            default_size,
                            next_align,
                            bold_depth,
                            italic_depth,
                            false,
                        );
                    }
                    let inherited = extract_style_align(&tag)
                        .unwrap_or_else(|| current_align(&align_stack));
                    align_stack.push(inherited.clone());
                    cur.align = inherited;
                    if let Some(size) = extract_style_font_size(&tag) {
                        cur.font_size = size;
                    }
                    if allow_color {
                        if let Some(color) = extract_style_color(&tag) {
                            cur.color = color;
                        }
                    }
                }
                "span" => {
                    if let Some(align) = extract_style_align(&tag) {
                        cur.align = align;
                    }
                    if let Some(size) = extract_style_font_size(&tag) {
                        cur.font_size = size;
                    }
                    if allow_color {
                        if let Some(color) = extract_style_color(&tag) {
                            cur.color = color;
                        }
                    }
                }
                _ => {}
            }
            i = end + 1;
            continue;
        }
        buf.push(chars[i]);
        i += 1;
    }
    flush_buf(&mut buf, &mut cur, bold_depth, italic_depth);
    if !cur.text.is_empty() || lines.is_empty() {
        let next_align = current_align(&align_stack);
        push_line(
            &mut lines,
            &mut cur,
            default_size,
            next_align,
            bold_depth,
            italic_depth,
            false,
        );
    }
    // Drop trailing empties beyond one
    while lines.len() > 1 && lines.last().map(|l| l.text.is_empty()).unwrap_or(false) {
        lines.pop();
    }
    lines
}

fn extract_style_color(tag: &str) -> Option<String> {
    let lower = tag.to_lowercase();
    let key = "color:";
    let idx = lower.find(key)?;
    let rest = &tag[idx + key.len()..];
    let val = rest
        .split([';', '"', '\'', ' '])
        .next()?
        .trim()
        .to_string();
    if val.starts_with('#') {
        Some(val)
    } else {
        None
    }
}

fn extract_style_font_size(tag: &str) -> Option<f64> {
    let lower = tag.to_lowercase();
    let key = "font-size:";
    let idx = lower.find(key)?;
    let rest = &tag[idx + key.len()..];
    let raw = rest.split([';', '"', '\'', ' ']).next()?.trim();
    let num: String = raw.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
    num.parse().ok()
}

fn extract_style_align(tag: &str) -> Option<String> {
    // Strip all whitespace so `text-align: center;` and `text-align:center` both match.
    let compact: String = tag
        .to_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    if compact.contains("text-align:center")
        || compact.contains("align=\"center\"")
        || compact.contains("align='center'")
        || compact.contains("align=center")
    {
        Some("center".into())
    } else if compact.contains("text-align:right")
        || compact.contains("align=\"right\"")
        || compact.contains("align='right'")
        || compact.contains("align=right")
    {
        Some("right".into())
    } else if compact.contains("text-align:left")
        || compact.contains("align=\"left\"")
        || compact.contains("align='left'")
        || compact.contains("align=left")
    {
        Some("left".into())
    } else {
        None
    }
}

fn parse_markup_line(raw: &str, default_size: f64) -> RenderedLine {
    let t = raw.trim_end();
    let trimmed = t.trim();
    if trimmed.is_empty() {
        return RenderedLine::plain(String::new(), default_size);
    }
    if let Some(inner) = trimmed
        .strip_prefix("**")
        .and_then(|s| s.strip_suffix("**"))
    {
        return RenderedLine {
            text: inner.to_string(),
            bold: true,
            italic: false,
            font_size: default_size,
            align: "left".into(),
            color: "#000000".into(),
        };
    }
    if let Some(inner) = trimmed.strip_prefix('*').and_then(|s| s.strip_suffix('*')) {
        if !inner.contains('*') {
            return RenderedLine {
                text: inner.to_string(),
                bold: false,
                italic: true,
                font_size: default_size,
                align: "left".into(),
                color: "#000000".into(),
            };
        }
    }
    RenderedLine::plain(t.to_string(), default_size)
}

pub fn render_template(
    tpl: &str,
    ctx: &ReceiptContext,
    default_size: f64,
    allow_color: bool,
) -> Vec<RenderedLine> {
    let filled = ctx.substitute(tpl);
    if filled.contains('<') && (filled.contains("<div") || filled.contains("<p") || filled.contains("<br"))
    {
        html_to_lines(&filled, default_size, allow_color)
    } else {
        filled
            .lines()
            .map(|line| parse_markup_line(line, default_size))
            .collect()
    }
}

pub fn render_fields(
    fields: &[ReceiptField],
    ctx: &ReceiptContext,
    allow_color: bool,
) -> Vec<RenderedLine> {
    let mut sorted = fields.to_vec();
    sorted.sort_by_key(|f| f.position);
    sorted
        .into_iter()
        .map(|f| {
            let text = ctx.substitute(&f.content);
            RenderedLine {
                text,
                bold: f.bold,
                italic: f.italic,
                font_size: if f.font_size > 0.0 { f.font_size } else { 10.0 },
                align: if f.align.is_empty() {
                    "left".into()
                } else {
                    f.align
                },
                color: if allow_color && !f.color.is_empty() {
                    f.color
                } else {
                    "#000000".into()
                },
            }
        })
        .collect()
}

pub fn fields_to_template(fields: &[ReceiptField]) -> String {
    let mut sorted = fields.to_vec();
    sorted.sort_by_key(|f| f.position);
    sorted
        .into_iter()
        .map(|f| {
            let style = format!(
                "font-size:{}pt;text-align:{};color:{}",
                f.font_size,
                if f.align.is_empty() { "left" } else { &f.align },
                if f.color.is_empty() { "#000000" } else { &f.color }
            );
            let mut inner = html_escape(&f.content);
            if f.bold {
                inner = format!("<b>{inner}</b>");
            }
            if f.italic {
                inner = format!("<i>{inner}</i>");
            }
            if inner.is_empty() {
                format!("<div style=\"{style}\"><br></div>")
            } else {
                format!("<div style=\"{style}\">{inner}</div>")
            }
        })
        .collect::<Vec<_>>()
        .join("")
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

pub fn resolve_lines(
    mode: &str,
    template: &str,
    fields: &[ReceiptField],
    ctx: &ReceiptContext,
    default_size: f64,
    allow_color: bool,
) -> Vec<RenderedLine> {
    if mode.eq_ignore_ascii_case("fields") {
        render_fields(fields, ctx, allow_color)
    } else {
        render_template(template, ctx, default_size, allow_color)
    }
}

pub fn to_thermal_ascii(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            'à' | 'á' | 'â' | 'ä' | 'ã' => 'a',
            'À' | 'Á' | 'Â' | 'Ä' | 'Ã' => 'A',
            'è' | 'é' | 'ê' | 'ë' => 'e',
            'È' | 'É' | 'Ê' | 'Ë' => 'E',
            'ì' | 'í' | 'î' | 'ï' => 'i',
            'Ì' | 'Í' | 'Î' | 'Ï' => 'I',
            'ò' | 'ó' | 'ô' | 'ö' | 'õ' => 'o',
            'Ò' | 'Ó' | 'Ô' | 'Ö' | 'Õ' => 'O',
            'ù' | 'ú' | 'û' | 'ü' => 'u',
            'Ù' | 'Ú' | 'Û' | 'Ü' => 'U',
            'ç' => 'c',
            'Ç' => 'C',
            'ñ' => 'n',
            'Ñ' => 'N',
            '€' => 'E',
            '—' | '–' => '-',
            '’' | '‘' | '`' => '\'',
            '«' | '»' => '"',
            '°' => 'o',
            c if c.is_ascii() => c,
            _ => '?',
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_to_lines_preserves_css_center_with_space_and_bold() {
        let html = r#"<div style="text-align: center;"><b>NDIMBELENTÉ</b></div><div style="text-align: center;">Ligne 1<br>Ligne 2</div><div>Gauche</div>"#;
        let lines = html_to_lines(html, 9.0, false);
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[0].text, "NDIMBELENTÉ");
        assert_eq!(lines[0].align, "center");
        assert!(lines[0].bold);
        assert_eq!(lines[1].text, "Ligne 1");
        assert_eq!(lines[1].align, "center");
        assert!(!lines[1].bold);
        assert_eq!(lines[2].text, "Ligne 2");
        assert_eq!(lines[2].align, "center");
        assert_eq!(lines[3].text, "Gauche");
        assert_eq!(lines[3].align, "left");
    }

    #[test]
    fn html_to_lines_inherits_nested_center_alignment() {
        let html = r#"<div style="text-align: center;"><div>A</div><div>B</div></div><center>C</center>"#;
        let lines = html_to_lines(html, 9.0, false);
        assert_eq!(lines.len(), 3);
        assert!(lines.iter().all(|l| l.align == "center"));
    }
}
