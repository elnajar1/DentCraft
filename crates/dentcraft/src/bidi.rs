//! Bidirectional text ordering and runtime Arabic system font loading for `epaint` 0.37.
//!
//! `epaint` 0.37 splits each paragraph into runs by font face (`segment_into_runs`) and shapes
//! each run with `harfrust` after `buffer.guess_segment_properties()`. With the bundled
//! `Ubuntu-Light` as primary font and an Arabic-capable system font as fallback, every
//! contiguous Arabic-script word is shaped by `harfrust` as an RTL Arabic run — so `harfrust`
//! already joins Arabic letters (`init`/`medi`/`fina`/`isol`), forms ligatures (`لا`), positions
//! marks and reverses glyphs *within* that run. However, `epaint` places runs strictly
//! left-to-right without running UAX #9.
//!
//! This module runs the Unicode Bidirectional Algorithm (`unicode-bidi`) so runs appear in
//! visual left-to-right order, mirrors paired brackets in RTL runs (Rule L4), and keeps each
//! contiguous Arabic-script token in logical character order so `harfrust` shapes and reverses
//! it once rather than twice.

use std::borrow::Cow;
use std::path::PathBuf;
use std::sync::Arc;

use eframe::egui;
use unicode_bidi::{BidiInfo, Level};

/// Name used for the runtime Arabic fallback font inside [`egui::FontDefinitions`].
pub const ARABIC_FONT_NAME: &str = "system-arabic";

/// Whether `c` belongs to an Arabic Unicode block (letters, marks, tatweel, Arabic punctuation)
/// that resolves to the Arabic fallback font and is shaped RTL by `harfrust`.
fn is_arabic_script(c: char) -> bool {
    matches!(
        c,
        '\u{0600}'..='\u{06FF}'
            | '\u{0750}'..='\u{077F}'
            | '\u{0870}'..='\u{08FF}'
            | '\u{FB50}'..='\u{FDFF}'
            | '\u{FE70}'..='\u{FEFF}'
    )
}

/// Whether `text` contains any right-to-left script character that requires bidi reordering.
/// Fast-paths pure ASCII so English and Spanish strings skip all work.
pub fn has_rtl(text: &str) -> bool {
    !text.is_ascii()
        && text
            .chars()
            .any(|c| is_arabic_script(c) || matches!(c, '\u{0590}'..='\u{05FF}' | '\u{200F}'))
}

/// Turns a logical string into the visual string `epaint` 0.37 must draw.
///
/// Strings without right-to-left characters are returned byte-identical. Explicit `\n` line
/// breaks keep their top-to-bottom line order, with each line reordered independently.
pub fn reorder(logical: &str) -> String {
    if !has_rtl(logical) {
        return logical.to_owned();
    }
    let mut out = String::with_capacity(logical.len());
    for (i, line) in logical.split('\n').enumerate() {
        if i > 0 {
            out.push('\n');
        }
        reorder_single_line(line, &mut out);
    }
    out
}

/// Reorders a single logical line (containing no `\n`) for `epaint` 0.37.
pub fn reorder_line(logical: &str) -> String {
    if !has_rtl(logical) {
        return logical.to_owned();
    }
    let mut out = String::with_capacity(logical.len());
    reorder_single_line(logical, &mut out);
    out
}

const LRM: char = '\u{200E}';

fn reorder_single_line(line: &str, out: &mut String) {
    if !has_rtl(line) {
        out.push_str(line);
        return;
    }
    let (marked, has_synthetic_lrm) = mark_number_with_unit(line);
    let bidi = BidiInfo::new(&marked, Some(Level::rtl()));
    for para in &bidi.paragraphs {
        let (levels, runs) = bidi.visual_runs(para, para.range.clone());
        for run in runs {
            let slice = &marked[run.clone()];
            let rtl = levels.get(run.start).is_some_and(|l| l.is_rtl());
            if rtl {
                push_rtl_run(slice, out);
            } else if has_synthetic_lrm {
                for ch in slice.chars() {
                    if ch != LRM {
                        out.push(ch);
                    }
                }
            } else {
                out.push_str(slice);
            }
        }
    }
}

/// Inserts a temporary Left-to-Right Mark (U+200E) before any signed number, so the sign stays
/// on its left, and before any number followed by whitespace and a Latin/SI unit (e.g. `2.5 mm`,
/// `-0.05 mm`, `9 mm²`).
///
/// Under UAX #9 Rule W2, European digits following Arabic letters become Arabic Numbers (AN),
/// which causes the space between the number and a Latin unit to resolve RTL and flip `2.5 mm`
/// into `mm 2.5`. The temporary LRM keeps the number+unit as one LTR run and is stripped from
/// the output.
fn mark_number_with_unit(line: &str) -> (Cow<'_, str>, bool) {
    let mut positions = Vec::new();
    let mut prev_alnum = false;
    let mut iter = line.char_indices().peekable();
    while let Some((idx, ch)) = iter.next() {
        let is_sign = matches!(ch, '+' | '-' | '\u{2212}');
        let starts_num = !prev_alnum
            && (ch.is_ascii_digit()
                || (is_sign && iter.peek().is_some_and(|&(_, n)| n.is_ascii_digit())));
        if starts_num && (is_sign || number_followed_by_latin_unit(&line[idx..])) {
            positions.push(idx);
        }
        prev_alnum = ch.is_alphanumeric();
    }
    if positions.is_empty() {
        return (Cow::Borrowed(line), false);
    }
    let mut marked = String::with_capacity(line.len() + positions.len() * LRM.len_utf8());
    let mut last = 0;
    for pos in positions {
        marked.push_str(&line[last..pos]);
        marked.push(LRM);
        last = pos;
    }
    marked.push_str(&line[last..]);
    (Cow::Owned(marked), true)
}

/// True when `s` starts with an optional sign and ASCII number followed by space and a Latin or
/// micrometre unit (e.g. `2.5 mm`, `-0.05 mm`, `50 µm`).
fn number_followed_by_latin_unit(s: &str) -> bool {
    let mut chars = s.chars().peekable();
    if chars
        .peek()
        .is_some_and(|&c| matches!(c, '+' | '-' | '\u{2212}'))
    {
        chars.next();
    }
    let mut saw_digit = false;
    let mut ended_on_digit = false;
    while let Some(&c) = chars.peek() {
        if c.is_ascii_digit() {
            saw_digit = true;
            ended_on_digit = true;
            chars.next();
        } else if saw_digit && matches!(c, '.' | ',') {
            ended_on_digit = false;
            chars.next();
        } else {
            break;
        }
    }
    if !ended_on_digit {
        return false;
    }
    let mut saw_space = false;
    while let Some(&c) = chars.peek() {
        if matches!(c, ' ' | '\u{00A0}') {
            saw_space = true;
            chars.next();
        } else {
            break;
        }
    }
    saw_space
        && chars
            .peek()
            .is_some_and(|&c| c.is_ascii_alphabetic() || matches!(c, '\u{00B5}' | '\u{03BC}'))
}

/// Emits an odd-level (RTL) run in visual left-to-right order for `epaint`.
///
/// Contiguous Arabic-script spans stay in logical character order (because `epaint` routes them
/// to the Arabic fallback font where `harfrust` shapes and reverses them), while non-Arabic
/// tokens (spaces, ASCII punctuation, brackets) are reversed individually and brackets mirrored.
fn push_rtl_run(slice: &str, out: &mut String) {
    let mut tokens: Vec<&str> = Vec::new();
    let mut arabic_start: Option<usize> = None;

    for (idx, ch) in slice.char_indices() {
        let end = idx + ch.len_utf8();
        let in_arabic = is_arabic_script(ch)
            || (arabic_start.is_some() && matches!(ch, '\u{200C}' | '\u{200D}'));
        if in_arabic {
            if arabic_start.is_none() {
                arabic_start = Some(idx);
            }
        } else {
            if let Some(start) = arabic_start.take() {
                tokens.push(&slice[start..idx]);
            }
            tokens.push(&slice[idx..end]);
        }
    }
    if let Some(start) = arabic_start {
        tokens.push(&slice[start..]);
    }

    for token in tokens.into_iter().rev() {
        let mut chars = token.chars();
        if let (Some(ch), None) = (chars.next(), chars.next())
            && !is_arabic_script(ch)
        {
            out.push(mirror_bracket(ch));
            continue;
        }
        out.push_str(token);
    }
}

/// UAX #9 Rule L4 bracket mirroring for characters inside an RTL run.
fn mirror_bracket(ch: char) -> char {
    match ch {
        '(' => ')',
        ')' => '(',
        '[' => ']',
        ']' => '[',
        '{' => '}',
        '}' => '{',
        '<' => '>',
        '>' => '<',
        '«' => '»',
        '»' => '«',
        '‹' => '›',
        '›' => '‹',
        _ => ch,
    }
}

/// Wraps `logical` to `max_width` in logical reading order using `measure`, then reorders each
/// wrapped line independently so the first line stays on top and reads right-to-left.
pub fn wrap_and_reorder(
    logical: &str,
    max_width: f32,
    mut measure: impl FnMut(&str) -> f32,
) -> String {
    if !max_width.is_finite() || max_width <= 0.0 {
        return reorder(logical);
    }
    let mut lines: Vec<String> = Vec::new();
    for paragraph in logical.split('\n') {
        if paragraph.is_empty() {
            lines.push(String::new());
            continue;
        }
        let mut current = String::new();
        for word in paragraph.split_whitespace() {
            if current.is_empty() {
                current.push_str(word);
            } else {
                let candidate = format!("{current} {word}");
                if measure(&candidate) <= max_width {
                    current = candidate;
                } else {
                    lines.push(reorder_line(&current));
                    current.clear();
                    current.push_str(word);
                }
            }
        }
        lines.push(reorder_line(&current));
    }
    lines.join("\n")
}

/// Candidate system font paths that support Arabic, in preference order for the host OS.
fn arabic_font_candidates() -> Vec<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        let fonts_dir = std::env::var_os("WINDIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
            .join("Fonts");
        vec![fonts_dir.join("segoeui.ttf"), fonts_dir.join("tahoma.ttf")]
    }
    #[cfg(target_os = "macos")]
    {
        vec![
            PathBuf::from("/System/Library/Fonts/GeezaPro.ttc"),
            PathBuf::from("/System/Library/Fonts/Supplemental/Arial.ttf"),
            PathBuf::from("/Library/Fonts/Arial.ttf"),
        ]
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        vec![
            PathBuf::from("/usr/share/fonts/truetype/noto/NotoSansArabic-Regular.ttf"),
            PathBuf::from("/usr/share/fonts/noto/NotoSansArabic-Regular.ttf"),
            PathBuf::from("/usr/share/fonts/google-noto/NotoSansArabic-Regular.ttf"),
            PathBuf::from("/usr/share/fonts/opentype/noto/NotoSansArabic-Regular.ttf"),
            PathBuf::from("/usr/share/fonts/truetype/noto/NotoNaskhArabic-Regular.ttf"),
            PathBuf::from("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf"),
            PathBuf::from("/usr/share/fonts/TTF/DejaVuSans.ttf"),
            PathBuf::from("/usr/share/fonts/dejavu-sans-fonts/DejaVuSans.ttf"),
            PathBuf::from("/usr/share/fonts/dejavu/DejaVuSans.ttf"),
        ]
    }
}

/// Returns `true` if `bytes` parse as a valid TrueType/OpenType font covering Arabic glyphs.
fn font_supports_arabic(bytes: &[u8]) -> bool {
    if bytes.len() < 12 {
        return false;
    }
    let valid_magic = matches!(
        &bytes[0..4],
        [0x00, 0x01, 0x00, 0x00] | b"OTTO" | b"ttcf" | b"true"
    );
    if !valid_magic {
        return false;
    }
    let bytes = bytes.to_vec();
    std::panic::catch_unwind(move || {
        let mut defs = egui::FontDefinitions::empty();
        defs.font_data.insert(
            ARABIC_FONT_NAME.to_owned(),
            Arc::new(egui::FontData::from_owned(bytes)),
        );
        defs.families.insert(
            egui::FontFamily::Proportional,
            vec![ARABIC_FONT_NAME.to_owned()],
        );
        let mut fonts =
            egui::epaint::text::Fonts::new(egui::epaint::text::TextOptions::default(), defs);
        let font_id = egui::FontId::proportional(14.0);
        fonts.has_glyph(&font_id, 'ع') && fonts.has_glyph(&font_id, 'ت')
    })
    .unwrap_or(false)
}

/// Loads the first readable, valid Arabic-capable font file from `paths`.
pub fn load_arabic_font_from(paths: &[PathBuf]) -> Option<Vec<u8>> {
    for path in paths {
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        if font_supports_arabic(&bytes) {
            return Some(bytes);
        }
    }
    None
}

/// Builds [`egui::FontDefinitions`] with a runtime Arabic system font appended as a fallback,
/// or `None` when none of the platform candidates are available.
pub fn arabic_font_definitions() -> Option<egui::FontDefinitions> {
    let bytes = load_arabic_font_from(&arabic_font_candidates())?;
    let mut defs = egui::FontDefinitions::default();
    defs.font_data.insert(
        ARABIC_FONT_NAME.to_owned(),
        Arc::new(egui::FontData::from_owned(bytes)),
    );
    for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
        if let Some(list) = defs.families.get_mut(&family) {
            list.push(ARABIC_FONT_NAME.to_owned());
        }
    }
    Some(defs)
}

/// Installs an Arabic-capable system font as a fallback family on `ctx`.
/// Returns `true` when installed; otherwise logs one line and returns `false`.
pub fn install_arabic_font(ctx: &egui::Context) -> bool {
    match arabic_font_definitions() {
        Some(defs) => {
            ctx.set_fonts(defs);
            true
        }
        None => {
            eprintln!("dentcraft: no Arabic-capable system font found; Arabic disabled");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::epaint::text::{Fonts, TextOptions};
    use eframe::egui::{Color32, FontId};

    #[test]
    fn pure_arabic_reorders_words_and_keeps_letters_logical_for_harfrust() {
        // Single word stays logical so harfrust joins letters and outputs RTL glyphs once.
        assert_eq!(reorder_line("تاج"), "تاج");
        // Multi-word phrases put the first logical word rightmost (last in string).
        assert_eq!(reorder_line("خط الإنهاء"), "الإنهاء خط");
        assert_eq!(reorder_line("السن المحضّر"), "المحضّر السن");
        assert_eq!(
            reorder_line("نقطة التماس مع السن المجاور"),
            "المجاور السن مع التماس نقطة"
        );
    }

    #[test]
    fn arabic_with_numbers_and_units_keeps_number_order() {
        assert_eq!(reorder_line("السن 33"), "33 السن");
        assert_eq!(reorder_line("أقل سُمك 2.5 mm"), "2.5 mm سُمك أقل");
        assert_eq!(reorder_line("الإزاحة -0.05 mm"), "-0.05 mm الإزاحة");
        assert_eq!(reorder_line("تاج (2.5 mm)"), "(2.5 mm) تاج");
        assert_eq!(
            reorder_line("المرحلة 1 من 4 · المسح"),
            "المسح · 4 من 1 المرحلة"
        );
    }

    #[test]
    fn arabic_with_latin_words_keeps_latin_order() {
        assert_eq!(reorder_line("ملف STL"), "STL ملف");
        assert_eq!(
            reorder_line("أو أسقط ملفات STL أو PLY أو OBJ في النافذة."),
            ".النافذة في OBJ أو PLY أو STL ملفات أسقط أو"
        );
    }

    #[test]
    fn arabic_with_brackets_mirrors_correctly() {
        // Arabic inside brackets.
        assert_eq!(
            reorder_line("زيركونيا (أحادي الكتلة)"),
            "(الكتلة أحادي) زيركونيا"
        );
        assert_eq!(reorder_line("السن [المحضّر]"), "[المحضّر] السن");
        // Numbers and Latin inside brackets.
        assert_eq!(reorder_line("تاج (33)"), "(33) تاج");
        assert_eq!(reorder_line("تاج (STL)"), "(STL) تاج");
        assert_eq!(reorder_line("PMMA (مؤقت)"), "(مؤقت) PMMA");
        // Unclosed opening bracket mirrors to visually open leftward.
        assert_eq!(reorder_line("تاج ("), ") تاج");
    }

    #[test]
    fn wrapped_text_keeps_first_line_on_top_and_reorders_each_line() {
        let logical = "اختر الأسنان وأضف المسح واختر المادة";
        // Measure each character as 10 units so 3 words (~18 chars) fit in 200 units,
        // forcing a wrap onto two lines.
        let wrapped = wrap_and_reorder(logical, 200.0, |s| s.chars().count() as f32 * 10.0);
        let lines: Vec<&str> = wrapped.lines().collect();
        assert_eq!(lines.len(), 2, "expected 2 lines, got {lines:?}");
        // Top line holds the first three logical words, reordered RTL.
        assert_eq!(lines[0], "وأضف الأسنان اختر");
        // Bottom line holds the remaining words, reordered RTL.
        assert_eq!(lines[1], "المادة واختر المسح");
    }

    #[test]
    fn english_and_spanish_are_byte_identical() {
        for sample in [
            "Case setup",
            "Choose the teeth, add the scans, and pick a material.",
            "Configuración del caso",
            "Añada el escaneo de la arcada preparada",
            "Zirconio 3Y monolítico (2.5 mm)",
            "STL, PLY or OBJ",
            "Step 2 of 4 · Margin line",
        ] {
            assert!(!has_rtl(sample));
            assert_eq!(reorder(sample), sample);
            assert_eq!(reorder_line(sample), sample);
        }
    }

    #[test]
    fn missing_font_candidates_return_none_without_panicking() {
        assert!(load_arabic_font_from(&[]).is_none());
        assert!(load_arabic_font_from(&[PathBuf::from("/nonexistent/arabic.ttf")]).is_none());
        assert!(!font_supports_arabic(b"not a font file at all"));
    }

    /// End-to-end test against `epaint` 0.37 + `harfrust`: verifies that Arabic letters are
    /// shaped into joined forms (not isolated glyphs) and laid out in visual right-to-left order
    /// while numbers, Latin words and brackets keep their expected on-screen positions.
    #[test]
    fn epaint_joins_arabic_letters_and_places_runs_in_visual_order() {
        let Some(defs) = arabic_font_definitions() else {
            // Host environment has no system Arabic font installed.
            return;
        };
        let mut fonts = Fonts::new(TextOptions::default(), defs);
        let mut view = fonts.with_pixels_per_point(1.0);
        let font_id = FontId::proportional(14.0);

        // 1. Joined forms: 'خ' inside "خط" is shaped as initial 'خـ', so its atlas glyph differs
        //    from standalone isolated 'خ'.
        let isolated = view.layout_no_wrap("خ".to_owned(), font_id.clone(), Color32::WHITE);
        let joined = view.layout_no_wrap(reorder_line("خط"), font_id.clone(), Color32::WHITE);
        let iso_glyph = isolated.rows[0]
            .row
            .glyphs
            .iter()
            .find(|g| g.chr == 'خ' && !g.uv_rect.is_nothing())
            .expect("isolated خ glyph");
        let joined_kha = joined.rows[0]
            .row
            .glyphs
            .iter()
            .find(|g| g.chr == 'خ' && !g.uv_rect.is_nothing())
            .expect("joined خ glyph");
        let joined_ta = joined.rows[0]
            .row
            .glyphs
            .iter()
            .find(|g| g.chr == 'ط' && !g.uv_rect.is_nothing())
            .expect("joined ط glyph");
        assert_ne!(
            iso_glyph.uv_rect, joined_kha.uv_rect,
            "harfrust must substitute a joined glyph for خ in خط"
        );
        // Right-to-left inside the word: 'خ' sits to the right of 'ط'.
        assert!(
            joined_kha.pos.x > joined_ta.pos.x,
            "expected خ ({}) to the right of ط ({})",
            joined_kha.pos.x,
            joined_ta.pos.x
        );

        // 2. Multi-word pure Arabic: in "خط الإنهاء", "خط" sits to the right of "الإنهاء".
        let phrase =
            view.layout_no_wrap(reorder_line("خط الإنهاء"), font_id.clone(), Color32::WHITE);
        let visible: Vec<_> = phrase.rows[0]
            .row
            .glyphs
            .iter()
            .filter(|g| !g.uv_rect.is_nothing() || g.advance_width > 0.0)
            .collect();
        let kha_x = visible.iter().find(|g| g.chr == 'خ').unwrap().pos.x;
        let hamza_x = visible.iter().find(|g| g.chr == 'ء').unwrap().pos.x;
        assert!(
            kha_x > hamza_x,
            "expected first word خط ({kha_x}) to the right of last word الإنهاء ({hamza_x})"
        );

        // 3. Arabic with a number ("السن 33"): "33" sits left of "السن" and reads LTR.
        let with_num =
            view.layout_no_wrap(reorder_line("السن 33"), font_id.clone(), Color32::WHITE);
        let glyphs = &with_num.rows[0].row.glyphs;
        let three_xs: Vec<f32> = glyphs
            .iter()
            .filter(|g| g.chr == '3' && !g.uv_rect.is_nothing())
            .map(|g| g.pos.x)
            .collect();
        let sin_x = glyphs
            .iter()
            .find(|g| g.chr == 'س' && !g.uv_rect.is_nothing())
            .unwrap()
            .pos
            .x;
        assert_eq!(three_xs.len(), 2);
        assert!(three_xs[0] < three_xs[1], "digits must stay LTR");
        assert!(three_xs[1] < sin_x, "number must sit to the left of السن");

        // 4. Arabic with a Latin word ("ملف STL"): S < T < L < م.
        let with_latin =
            view.layout_no_wrap(reorder_line("ملف STL"), font_id.clone(), Color32::WHITE);
        let glyphs = &with_latin.rows[0].row.glyphs;
        let pos_of = |c: char| {
            glyphs
                .iter()
                .find(|g| g.chr == c && !g.uv_rect.is_nothing())
                .unwrap()
                .pos
                .x
        };
        assert!(pos_of('S') < pos_of('T'));
        assert!(pos_of('T') < pos_of('L'));
        assert!(pos_of('L') < pos_of('م'));

        // 5. Arabic with brackets ("زيركونيا (أحادي الكتلة)"): '(' leftmost, ')' between الكتلة/أحادي and زيركونيا.
        let with_brackets = view.layout_no_wrap(
            reorder_line("زيركونيا (أحادي الكتلة)"),
            font_id.clone(),
            Color32::WHITE,
        );
        let glyphs = &with_brackets.rows[0].row.glyphs;
        let pos_of = |c: char| {
            glyphs
                .iter()
                .find(|g| g.chr == c && !g.uv_rect.is_nothing())
                .unwrap()
                .pos
                .x
        };
        assert!(pos_of('(') < pos_of('ت'));
        assert!(pos_of('ت') < pos_of(')'));
        assert!(pos_of(')') < pos_of('ز'));

        // 6. Arabic with measurement and unit ("أقل سُمك 2.5 mm"): 2 < . < 5 < m < س.
        let with_unit =
            view.layout_no_wrap(reorder_line("أقل سُمك 2.5 mm"), font_id, Color32::WHITE);
        let glyphs = &with_unit.rows[0].row.glyphs;
        let pos_of = |c: char| {
            glyphs
                .iter()
                .find(|g| g.chr == c && !g.uv_rect.is_nothing())
                .unwrap()
                .pos
                .x
        };
        assert!(pos_of('2') < pos_of('.'));
        assert!(pos_of('.') < pos_of('5'));
        assert!(pos_of('5') < pos_of('m'));
        assert!(pos_of('m') < pos_of('س'));
    }

    #[test]
    fn a_minus_sign_stays_on_the_left_of_its_number() {
        assert_eq!(reorder("المسافة -0.1 – +0.3 mm"), "-0.1 – +0.3 mm المسافة");
        assert_eq!(reorder("الإزاحة -0.5"), "-0.5 الإزاحة");
    }
}
