//! OS-agnostic ESC/POS byte builder for thermal Mini(POS) printers (58mm / 80mm / etc.).

use super::receipt_template::{to_thermal_ascii, RenderedLine};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CutMode {
    None,
    Partial,
    Full,
}

pub fn resolve_cols(mini_width_mm: f64) -> usize {
    // Standard ESC/POS Font A (12x24 dots):
    // 80mm roll (72mm printable, 576 dots) => 48 chars/line
    // 58mm roll (48mm printable, 384 dots) => 32 chars/line
    if mini_width_mm >= 72.0 {
        48
    } else {
        32
    }
}

pub fn resolve_cut_mode(auto_cut: &str) -> CutMode {
    match auto_cut.trim().to_ascii_lowercase().as_str() {
        "off" | "none" | "false" => CutMode::None,
        "full" => CutMode::Full,
        _ => CutMode::Partial,
    }
}

pub fn wrap_thermal(text: &str, cols: usize) -> Vec<String> {
    let ascii = to_thermal_ascii(text);
    if ascii.is_empty() {
        return vec![String::new()];
    }
    let chars: Vec<char> = ascii.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if chars.len() - i <= cols {
            out.push(chars[i..].iter().collect());
            break;
        }
        let hard = i + cols;
        let mut end = hard;
        for j in (i + cols / 3..hard).rev() {
            if chars[j] == ' ' {
                end = j;
                break;
            }
        }
        out.push(
            chars[i..end]
                .iter()
                .collect::<String>()
                .trim_end()
                .to_string(),
        );
        i = if end < hard { end + 1 } else { end };
        while i < chars.len() && chars[i] == ' ' {
            i += 1;
        }
    }
    if out.is_empty() {
        out.push(String::new());
    }
    out
}

fn expand_separator(text: &str, cols: usize) -> String {
    let trimmed = text.trim();
    if trimmed.len() >= 20
        && trimmed.len() < cols
        && trimmed.chars().all(|c| c == '-' || c == '=')
    {
        let ch = trimmed.chars().next().unwrap_or('-');
        return std::iter::repeat(ch).take(cols).collect();
    }
    text.to_string()
}

pub fn build_escpos(lines: &[RenderedLine], cols: usize, cut_mode: CutMode) -> Vec<u8> {
    let mut buf: Vec<u8> = Vec::with_capacity(512);
    // Initialize printer
    buf.extend_from_slice(&[0x1B, 0x40]);
    // Select Font A, left align, denser line spacing
    buf.extend_from_slice(&[0x1B, 0x4D, 0x00]); // ESC M 0 font A
    buf.extend_from_slice(&[0x1B, 0x33, 0x28]); // ESC 3 n line spacing (~3.1mm)

    // Skip leading empty lines so accidental blank lines at the top of a template
    // never add unnecessary top margin on thermal paper.
    let first_non_empty = lines
        .iter()
        .position(|l| !l.text.trim().is_empty())
        .unwrap_or(lines.len());

    for line in &lines[first_non_empty..] {
        let align = match line.align.as_str() {
            "center" => 1u8,
            "right" => 2u8,
            _ => 0u8,
        };
        buf.extend_from_slice(&[0x1B, 0x61, align]); // ESC a n

        if line.text.trim().is_empty() {
            buf.push(b'\n');
            continue;
        }
        if line.bold {
            buf.extend_from_slice(&[0x1B, 0x45, 0x01]);
        }
        let expanded = expand_separator(&line.text, cols);
        // Avoid double-height (causes ghosting on many 58mm heads)
        for wrapped in wrap_thermal(&expanded, cols) {
            buf.extend_from_slice(wrapped.as_bytes());
            buf.push(b'\n');
        }
        if line.bold {
            buf.extend_from_slice(&[0x1B, 0x45, 0x00]);
        }
    }

    match cut_mode {
        CutMode::None => {
            buf.extend_from_slice(b"\n\n\n");
        }
        CutMode::Partial => {
            // Feed past cutter blade, then 3-byte GS V 1 (partial cut).
            // Using Function A (0x1D 0x56 0x01) avoids printable parameter bytes
            // so printers without a cutter silently ignore it without printing garbage.
            buf.extend_from_slice(b"\n\n\n\n");
            buf.extend_from_slice(&[0x1D, 0x56, 0x01]);
        }
        CutMode::Full => {
            // Feed past cutter blade, then 3-byte GS V 0 (full cut).
            buf.extend_from_slice(b"\n\n\n\n");
            buf.extend_from_slice(&[0x1D, 0x56, 0x00]);
        }
    }
    buf
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(text: &str, align: &str, bold: bool) -> RenderedLine {
        RenderedLine {
            text: text.into(),
            bold,
            italic: false,
            font_size: 9.0,
            align: align.into(),
            color: "#000000".into(),
        }
    }

    #[test]
    fn escpos_80mm_auto_cut_center_and_leading_blank_trim() {
        let lines = vec![
            line("", "left", false),
            line("NDIMBELENTE", "center", true),
            line("------------------------------", "left", false),
        ];
        assert_eq!(resolve_cols(80.0), 48);
        assert_eq!(resolve_cut_mode("on"), CutMode::Partial);

        let bytes = build_escpos(&lines, 48, CutMode::Partial);
        let expected_prefix: &[u8] = &[
            0x1B, 0x40, 0x1B, 0x4D, 0x00, 0x1B, 0x33, 0x28, 0x1B, 0x61, 0x01,
        ];
        assert!(bytes.starts_with(expected_prefix));
        let sep = "-".repeat(48);
        assert!(String::from_utf8_lossy(&bytes).contains(&sep));
        assert!(bytes.ends_with(&[b'\n', b'\n', b'\n', b'\n', 0x1D, 0x56, 0x01]));
    }

    #[test]
    fn escpos_58mm_auto_cut_stays_off() {
        let lines = vec![line("Bonjour", "left", false)];
        assert_eq!(resolve_cols(58.0), 32);
        assert_eq!(resolve_cut_mode("off"), CutMode::None);

        let bytes = build_escpos(&lines, 32, CutMode::None);
        assert!(!bytes.windows(2).any(|w| w == [0x1D, 0x56]));
        assert!(bytes.ends_with(b"\n\n\n"));
    }
}
