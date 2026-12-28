//! Shared notation for the song overview and the live, time-accurate strip.
use super::*;

/// Untimed entries in a timed song share the preceding marker. The first
/// part covers the lead-in when only later parts have explicit times.
pub fn part_starts(song: &Song) -> impl Iterator<Item = f64> + '_ {
    song.parts.iter().scan(0.0, |previous, part| {
        *previous = part.at_seconds.unwrap_or(*previous).max(0.0);
        Some(*previous)
    })
}

pub fn section_fill(index: usize) -> Color32 {
    if index % 2 == 0 {
        theme::UNIT_FACE
    } else {
        theme::DARK_PANEL_HI
    }
}

/// Remove a redundant leading `MM:SS · ` (or `M:SS - `) prefix from a timed
/// section's name when rendering compact timeline blocks.
pub fn strip_leading_timestamp(name: &str) -> &str {
    let s = name.trim_start();
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() && bytes[i].is_ascii_digit() && i < 2 {
        i += 1;
    }
    if i == 0 || i + 3 > bytes.len() || bytes[i] != b':' {
        return name;
    }
    if !bytes[i + 1].is_ascii_digit() || !bytes[i + 2].is_ascii_digit() {
        return name;
    }
    i += 3;
    if i + 3 <= bytes.len() && bytes[i] == b':' && bytes[i + 1].is_ascii_digit() && bytes[i + 2].is_ascii_digit() {
        i += 3;
    }
    let rest = s[i..].trim_start();
    let Some(ch) = rest.chars().next() else {
        return name;
    };
    if !matches!(ch, '·' | '•' | '-' | '–' | '—') {
        return name;
    }
    let after = rest[ch.len_utf8()..].trim();
    if after.is_empty() {
        name
    } else {
        after
    }
}

/// Keep the section code if its description will not fit. An ordinal is
/// more useful than two different names truncated to the same prefix.
pub fn compact_label(
    p: &egui::Painter,
    name: &str,
    index: usize,
    size: f32,
    width: f32,
    ink: Color32,
) -> Option<Arc<egui::Galley>> {
    let fits = |s: &str| {
        let g = p.layout_no_wrap(s.to_owned(), theme::medium_font(size), ink);
        (g.size().x <= width).then_some(g)
    };
    if !name.is_empty() {
        if let Some(g) = fits(name) {
            return Some(g);
        }
        if let Some((head, _)) = name.split_once('·') {
            if let Some(g) = fits(head.trim()) {
                return Some(g);
            }
        }
    }
    fits(&format!("{:02}", index + 1))
}
