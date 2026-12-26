use std::time::Duration;

use ratatui::text::Span;

/// Formats a latency with three significant digits.
pub(crate) fn latency(latency: Option<Duration>) -> String {
    let Some(latency) = latency else {
        return "-".into();
    };
    let millis = latency.as_secs_f64() * 1000.0;
    match millis {
        ..10.0 => format!("{millis:.2} ms"),
        ..100.0 => format!("{millis:.1} ms"),
        ..1000.0 => format!("{millis:.0} ms"),
        _ => format!("{:.2} s", millis / 1000.0),
    }
}

/// Splits `text` into lines of at most `width` columns.
///
/// Replaces control characters, because a response could otherwise send
/// commands to the terminal.
pub(crate) fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines = Vec::new();
    for line in text.lines() {
        let mut current = String::new();
        let mut used = 0;
        for c in line.chars() {
            let c = match c {
                '\t' => ' ',
                c if c.is_control() => '\u{fffd}',
                c => c,
            };
            let columns = if c.is_ascii() {
                1
            } else {
                Span::raw(c.to_string()).width()
            };
            if used + columns > width && !current.is_empty() {
                lines.push(std::mem::take(&mut current));
                used = 0;
            }
            current.push(c);
            used += columns;
        }
        lines.push(current);
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn latencies_have_a_fitting_unit() {
        let format = |micros| latency(Some(Duration::from_micros(micros)));
        assert_eq!(format(0), "0.00 ms");
        assert_eq!(format(1_234), "1.23 ms");
        assert_eq!(format(12_345), "12.3 ms");
        assert_eq!(format(123_456), "123 ms");
        assert_eq!(format(1_234_567), "1.23 s");
        assert_eq!(latency(None), "-");
    }

    #[test]
    fn wraps_by_columns_and_removes_control_characters() {
        assert_eq!(wrap("abcde\n\nfg", 2), ["ab", "cd", "e", "", "fg"]);
        assert_eq!(wrap("\u{4f60}\u{597d}!", 3), ["\u{4f60}", "\u{597d}!"]);
        assert_eq!(wrap("\u{1b}[2J\ta", 80), ["\u{fffd}[2J a"]);
        assert_eq!(wrap("ab", 0), ["a", "b"]);
    }
}
