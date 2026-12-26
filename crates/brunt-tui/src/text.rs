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

/// Formats a latency at the end of an axis, without digits it does not need.
pub(crate) fn axis_latency(millis: f64) -> String {
    if millis < 1000.0 {
        format!("{} ms", round(millis))
    } else {
        format!("{} s", round(millis / 1000.0))
    }
}

/// Formats a number at the end of an axis, without digits it does not need.
pub(crate) fn axis_number(number: f64) -> String {
    match number {
        ..1e3 => round(number).to_string(),
        ..1e6 => format!("{}k", round(number / 1e3)),
        _ => format!("{}M", round(number / 1e6)),
    }
}

/// Removes the tiny errors of calculations with floating point numbers.
fn round(number: f64) -> f64 {
    (number * 1e6).round() / 1e6
}

/// Cuts off what does not fit into one line of `width` columns.
pub(crate) fn shorten(text: &str, width: usize) -> String {
    let mut line = one_line(text);
    if Span::raw(&line).width() > width {
        line = wrap(&line, width.saturating_sub(1)).swap_remove(0);
        line.push('…');
    }
    line
}

/// Joins all lines, for text from files that must not break the layout.
pub(crate) fn one_line(text: &str) -> String {
    wrap(text, usize::MAX).join(" ")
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
    fn axes_have_no_unneeded_digits() {
        assert_eq!(axis_latency(0.1 + 0.2), "0.3 ms");
        assert_eq!(axis_latency(30.0), "30 ms");
        assert_eq!(axis_latency(1500.0), "1.5 s");
        assert_eq!(axis_number(800.0), "800");
        assert_eq!(axis_number(1000.0), "1k");
        assert_eq!(axis_number(300_000.0), "300k");
        assert_eq!(axis_number(1_500_000.0), "1.5M");
    }

    #[test]
    fn shortens_only_what_does_not_fit() {
        assert_eq!(shorten("abc", 3), "abc");
        assert_eq!(shorten("abcd", 3), "ab…");
        assert_eq!(shorten("\u{4f60}\u{597d}!", 4), "\u{4f60}…");
        assert_eq!(shorten("a\nb", 3), "a b");
        assert_eq!(shorten("", 0), "");
    }

    #[test]
    fn wraps_by_columns_and_removes_control_characters() {
        assert_eq!(wrap("abcde\n\nfg", 2), ["ab", "cd", "e", "", "fg"]);
        assert_eq!(wrap("\u{4f60}\u{597d}!", 3), ["\u{4f60}", "\u{597d}!"]);
        assert_eq!(wrap("\u{1b}[2J\ta", 80), ["\u{fffd}[2J a"]);
        assert_eq!(wrap("ab", 0), ["a", "b"]);
    }
}
