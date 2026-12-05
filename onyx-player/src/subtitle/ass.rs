//! Advanced SubStation Alpha (.ass/.ssa) parser.
//!
//! Implemented subset: Script Info resolution, V4+ styles, Dialogue timing,
//! `\an` alignment, `\pos`, `\fs`, `\c`/`\1c`, `\b`, `\i`, `\N`/`\n` breaks.
//! Everything else inside `{...}` is removed from the visible text (see the
//! module docs in `mod.rs` for the rationale).

use std::collections::HashMap;

use super::{Align, Cue};

#[derive(Debug, Clone)]
struct Style {
    font_size: f32,
    primary: [u8; 3],
    bold: bool,
    italic: bool,
    align: i32,
}

impl Default for Style {
    fn default() -> Self {
        Self {
            font_size: 48.0,
            primary: [255, 255, 255],
            bold: false,
            italic: false,
            align: 2,
        }
    }
}

#[derive(Debug, Default)]
pub struct AssDoc {
    pub cues: Vec<Cue>,
    pub play_res: (f32, f32),
}

/// Parse an ASS/SSA document.
pub fn parse(text: &str) -> AssDoc {
    let mut doc = AssDoc {
        play_res: (0.0, 0.0),
        cues: Vec::new(),
    };
    let mut section = String::new();
    let mut styles: HashMap<String, Style> = HashMap::new();
    let mut style_fields: Vec<String> = Vec::new();
    let mut event_fields: Vec<String> = Vec::new();

    for raw in text.lines() {
        let line = raw.trim_end_matches('\r');
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with(';') {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            section = trimmed[1..trimmed.len() - 1].to_ascii_lowercase();
            continue;
        }

        match section.as_str() {
            "script info" => {
                if let Some((k, v)) = trimmed.split_once(':') {
                    match k.trim().to_ascii_lowercase().as_str() {
                        "playresx" => doc.play_res.0 = v.trim().parse().unwrap_or(0.0),
                        "playresy" => doc.play_res.1 = v.trim().parse().unwrap_or(0.0),
                        _ => {}
                    }
                }
            }
            "v4+ styles" | "v4 styles" => {
                if let Some(rest) = trimmed.strip_prefix("Format:") {
                    style_fields = split_csv(rest);
                } else if let Some(rest) = trimmed.strip_prefix("Style:") {
                    let values = split_csv_n(rest, style_fields.len().max(1));
                    let get = |name: &str| -> Option<&str> {
                        style_fields
                            .iter()
                            .position(|f| f.eq_ignore_ascii_case(name))
                            .and_then(|i| values.get(i))
                            .map(|s| s.trim())
                    };
                    let name = get("Name").unwrap_or("Default").to_string();
                    let mut st = Style::default();
                    if let Some(v) = get("Fontsize").and_then(|v| v.parse::<f32>().ok()) {
                        if v > 0.0 {
                            st.font_size = v;
                        }
                    }
                    if let Some(v) = get("PrimaryColour") {
                        st.primary = parse_ass_color(v);
                    }
                    if let Some(v) = get("Bold") {
                        st.bold = v.trim() == "-1" || v.eq_ignore_ascii_case("true") || v == "1";
                    }
                    if let Some(v) = get("Italic") {
                        st.italic = v.trim() == "-1" || v.eq_ignore_ascii_case("true") || v == "1";
                    }
                    if let Some(v) = get("Alignment").and_then(|v| v.parse::<i32>().ok()) {
                        st.align = v;
                    }
                    styles.insert(name, st);
                }
            }
            "events" => {
                if let Some(rest) = trimmed.strip_prefix("Format:") {
                    event_fields = split_csv(rest);
                } else if trimmed.starts_with("Dialogue:") || trimmed.starts_with("Comment:") {
                    // Comments are not displayed.
                    if trimmed.starts_with("Comment:") {
                        continue;
                    }
                    let rest = &trimmed["Dialogue:".len()..];
                    let values = split_csv_n(rest, event_fields.len().max(10));
                    let idx = |name: &str| {
                        event_fields
                            .iter()
                            .position(|f| f.eq_ignore_ascii_case(name))
                    };
                    let get = |name: &str| -> Option<&str> {
                        idx(name).and_then(|i| values.get(i)).map(|s| s.trim())
                    };
                    // Fall back to the canonical field order when Format is absent.
                    let start = get("Start").or_else(|| values.get(1).map(|s| s.trim()));
                    let end = get("End").or_else(|| values.get(2).map(|s| s.trim()));
                    let style_name = get("Style").or_else(|| values.get(3).map(|s| s.trim()));
                    let text_field = get("Text")
                        .or_else(|| values.last().map(|s| s.as_str()))
                        .unwrap_or("");

                    let (Some(start), Some(end)) = (start, end) else {
                        continue;
                    };
                    let (Some(start_ms), Some(end_ms)) =
                        (parse_ass_time(start), parse_ass_time(end))
                    else {
                        continue;
                    };
                    if end_ms <= start_ms {
                        continue;
                    }

                    let style = style_name
                        .and_then(|n| styles.get(n))
                        .cloned()
                        .unwrap_or_default();

                    let parsed = parse_override_tags(text_field);
                    let text_out = parsed.text.trim().to_string();
                    if text_out.is_empty() {
                        continue;
                    }

                    let align_n = parsed.align.unwrap_or(style.align).clamp(1, 9);
                    let mut cue = Cue::new(start_ms, end_ms, text_out);
                    cue.align = Align::from_an(align_n);
                    cue.pos = parsed.pos;
                    cue.font_scale = parsed
                        .font_size
                        .map(|fs| (fs / style.font_size.max(1.0)).clamp(0.2, 6.0))
                        .unwrap_or(1.0);
                    cue.color = parsed.color.or(Some(style.primary));
                    cue.bold = parsed.bold.unwrap_or(style.bold);
                    cue.italic = parsed.italic.unwrap_or(style.italic);
                    doc.cues.push(cue);
                }
            }
            _ => {}
        }
    }
    doc
}

/// Split a `Format:` list.
fn split_csv(s: &str) -> Vec<String> {
    s.split(',').map(|p| p.trim().to_string()).collect()
}

/// Split into at most `n` fields so the final field (Text) keeps its commas.
fn split_csv_n(s: &str, n: usize) -> Vec<String> {
    s.splitn(n.max(1), ',').map(|p| p.to_string()).collect()
}

/// `0:00:01.23` → 1230 ms.
fn parse_ass_time(s: &str) -> Option<i64> {
    let parts: Vec<&str> = s.trim().split(':').collect();
    if parts.len() != 3 {
        return None;
    }
    let h: i64 = parts[0].parse().ok()?;
    let m: i64 = parts[1].parse().ok()?;
    let (sec_str, cs_str) = parts[2].split_once('.').unwrap_or((parts[2], "0"));
    let sec: i64 = sec_str.parse().ok()?;
    let cs = format!("{:0<2}", cs_str);
    let cs: i64 = cs.get(..2)?.parse().ok()?;
    Some(((h * 60 + m) * 60 + sec) * 1000 + cs * 10)
}

/// `&HAABBGGRR` or `&HBBGGRR&` → RGB.
fn parse_ass_color(s: &str) -> [u8; 3] {
    let t = s
        .trim()
        .trim_start_matches('&')
        .trim_start_matches('H')
        .trim_start_matches('h')
        .trim_end_matches('&');
    let v = u32::from_str_radix(t, 16).unwrap_or(0x00FF_FFFF);
    // ASS packs the value as `AABBGGRR`, i.e. red is the *lowest* byte and blue
    // the highest of the low 24 bits.
    [
        (v & 0xFF) as u8,
        ((v >> 8) & 0xFF) as u8,
        ((v >> 16) & 0xFF) as u8,
    ]
}

#[derive(Default)]
struct ParsedText {
    text: String,
    align: Option<i32>,
    pos: Option<(f32, f32)>,
    font_size: Option<f32>,
    color: Option<[u8; 3]>,
    bold: Option<bool>,
    italic: Option<bool>,
}

/// Extract the visible text and a handful of override tags.
fn parse_override_tags(input: &str) -> ParsedText {
    let mut out = ParsedText::default();
    let mut buf = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();

    while let Some(ch) = chars.next() {
        match ch {
            '{' => {
                // Capture the block.
                let mut block = String::new();
                for c in chars.by_ref() {
                    if c == '}' {
                        break;
                    }
                    block.push(c);
                }
                apply_block(&block, &mut out);
            }
            '\\' => {
                // Escaped break or hard space.
                match chars.peek().copied() {
                    Some('N') | Some('n') => {
                        chars.next();
                        buf.push('\n');
                    }
                    Some('h') => {
                        chars.next();
                        buf.push(' ');
                    }
                    _ => buf.push('\\'),
                }
            }
            _ => buf.push(ch),
        }
    }
    out.text = buf;
    out
}

/// Parse one `{...}` override block (which may contain several `\tags`).
fn apply_block(block: &str, out: &mut ParsedText) {
    for seg in block.split('\\').map(str::trim).filter(|s| !s.is_empty()) {
        let lower = seg.to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix("an") {
            if let Ok(n) = rest.trim().parse::<i32>() {
                out.align = Some(n);
            }
        } else if let Some(rest) = lower.strip_prefix("pos(") {
            let inner = rest.trim_end_matches(')');
            let mut it = inner.split(',');
            if let (Some(x), Some(y)) = (it.next(), it.next()) {
                if let (Ok(x), Ok(y)) = (x.trim().parse::<f32>(), y.trim().parse::<f32>()) {
                    out.pos = Some((x, y));
                }
            }
        } else if let Some(rest) = lower.strip_prefix("fs") {
            if let Ok(v) = rest.trim().parse::<f32>() {
                if v > 0.0 {
                    out.font_size = Some(v);
                }
            }
        } else if lower.starts_with("1c&h") || lower.starts_with("c&h") {
            // Colour tag: everything after the '&' is the value.
            if let Some(idx) = lower.find("&h") {
                out.color = Some(parse_ass_color(&seg[idx..]));
            }
        } else if lower == "b1" {
            out.bold = Some(true);
        } else if lower == "b0" {
            out.bold = Some(false);
        } else if lower == "i1" {
            out.italic = Some(true);
        } else if lower == "i0" {
            out.italic = Some(false);
        }
        // All other tags (\k, \t, \p, \fad, \move, ...) are intentionally ignored.
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times() {
        assert_eq!(parse_ass_time("0:00:01.23"), Some(1230));
        assert_eq!(parse_ass_time("1:02:03.45"), Some(3_723_450));
    }

    #[test]
    fn colors() {
        // &H00FF0000 -> blue in BGR
        assert_eq!(parse_ass_color("&H00FF0000"), [0, 0, 255]);
        assert_eq!(parse_ass_color("&H0000FF&"), [255, 0, 0]);
    }

    #[test]
    fn overrides() {
        let p = parse_override_tags("{\\an8\\fs96}hello\\Nworld");
        assert_eq!(p.align, Some(8));
        assert_eq!(p.font_size, Some(96.0));
        assert_eq!(p.text, "hello\nworld");
    }
}
