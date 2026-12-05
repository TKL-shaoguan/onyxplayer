//! SubRip (.srt) and WebVTT-ish parser.

use super::{Align, Cue};

/// Parse SRT text into cues. Tolerant of CRLF, BOM (removed by the caller),
/// missing indices, dot-separated milliseconds and 2-part timestamps.
pub fn parse(text: &str) -> Vec<Cue> {
    let mut cues = Vec::new();
    let mut lines = text.lines().peekable();

    while let Some(line) = lines.next() {
        // Skip blank lines and the optional numeric index.
        let trimmed = line.trim();
        if trimmed.is_empty() || !trimmed.contains("-->") {
            continue;
        }
        let (start_ms, end_ms) = match parse_timing(trimmed) {
            Some(v) => v,
            None => continue,
        };

        // Collect text until a blank line or the next timing line.
        let mut body = String::new();
        while let Some(next) = lines.peek() {
            let t = next.trim();
            if t.is_empty() || t.contains("-->") {
                break;
            }
            if !body.is_empty() {
                body.push('\n');
            }
            body.push_str(&strip_inline_tags(next.trim_end()));
            lines.next();
        }
        let body = body.trim().to_string();
        if body.is_empty() {
            continue;
        }
        let mut cue = Cue::new(start_ms, end_ms, body);
        cue.align = Align::BottomCenter;
        cues.push(cue);

        // Consume the separating blank line so the next iteration sees timing.
        if let Some(next) = lines.peek() {
            if next.trim().is_empty() {
                lines.next();
            }
        }
    }
    cues
}

/// `00:00:01,000 --> 00:00:04,000` (also `.` and 2-part variants).
fn parse_timing(line: &str) -> Option<(i64, i64)> {
    let (left, right) = line.split_once("-->")?;
    let start = parse_timestamp(left.trim())?;
    // The end side may carry legacy coordinates after the time; take the token.
    let end_token = right.split_whitespace().next()?;
    let end = parse_timestamp(end_token)?;
    if end <= start {
        return None;
    }
    Some((start, end))
}

/// Parse `HH:MM:SS,mmm`, `MM:SS.mmm` or `HH:MM:SS.mmm`.
fn parse_timestamp(s: &str) -> Option<i64> {
    let s = s.trim();
    let normalised = s.replace(',', ".");
    let parts: Vec<&str> = normalised.split(':').collect();
    let (h, m, rest) = match parts.as_slice() {
        [h, m, rest] => (h.parse::<i64>().ok()?, m.parse::<i64>().ok()?, *rest),
        [m, rest] => (0, m.parse::<i64>().ok()?, *rest),
        _ => return None,
    };
    let (sec_str, ms_str) = match rest.split_once('.') {
        Some((a, b)) => (a, b),
        None => (rest, "0"),
    };
    let sec = sec_str.parse::<i64>().ok()?;
    // Pad/truncate the fraction to milliseconds.
    let frac = format!("{:0<3}", ms_str);
    let ms = frac.get(..3)?.parse::<i64>().ok()?;
    Some(((h * 60 + m) * 60 + sec) * 1000 + ms)
}

/// Remove simple HTML-ish tags (`<i>`, `<font ...>`) that SRT files sometimes
/// carry, keeping the text.
fn strip_inline_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for ch in s.chars() {
        match ch {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            c if !in_tag => out.push(c),
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_dot_and_comma() {
        assert_eq!(parse_timestamp("00:00:01,500"), Some(1500));
        assert_eq!(parse_timestamp("00:00:01.500"), Some(1500));
        assert_eq!(parse_timestamp("01:02"), Some(62_000));
    }

    #[test]
    fn strips_tags() {
        assert_eq!(strip_inline_tags("<i>hi</i>"), "hi");
    }
}
