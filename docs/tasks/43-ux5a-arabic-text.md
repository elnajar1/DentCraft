# UX5a: Arabic text that reads correctly

Phase 3b slice 5, part a. Add `Language::Arabic` (`ar`, "العربية", short "ع") to `crates/dentcraft/src/i18n.rs` with `locales/ar.ftl`, selectable in the language menu and with `--lang ar`.

egui 0.37 does not reorder bidirectional text. Read how epaint 0.37 lays out text (harfrust is in Cargo.lock) and find out whether it joins Arabic letters by itself. Then add one small module (`bidi.rs`) that turns a logical string into what egui must draw, so that:
1. letters are joined and the line reads right to left;
2. numbers, units, tooth numbers and Latin words inside an Arabic sentence keep their own order ("السن 33", "2.5 mm", "ملف STL"); brackets mirror correctly;
3. wrapped text keeps its line order (first line on top): wrap in logical order first, then reorder each line.
Apply it in one place, where localised strings leave `i18n.rs`, or at the painting helper in `widgets.rs` when wrapping needs the width; never twice on the same string. English and Spanish output must stay byte-identical.

Use well-known crates with a licence compatible with MIT OR Apache-2.0 (for example `unicode-bidi`), check their real API, and record name and licence in a comment in Cargo.toml like the others. Font: do not add a font file. Load an Arabic-capable system font at run time (Windows: Segoe UI or Tahoma; macOS: Geeza Pro or Arial; Linux: Noto Sans Arabic or DejaVu Sans) as a fallback family; when none is found, leave Arabic out of the menu and log one line.

Translate only the strings of the Case setup dialog, the four Guided stages, the step names and Next / Back / Skip in this task; other strings fall back to English. Use exactly the terms below:
crown تاج; bridge جسر; pontic سن تعويضي; abutment دعامة; connector وصلة; coping قلنسوة; veneer قشرة; preparation السن المحضّر; margin line خط الإنهاء; insertion axis محور الإدخال; inner surface السطح الداخلي; cement gap فراغ الأسمنت; anatomy شكل السن; occlusion الإطباق; antagonist السن المقابل; proximal contact نقطة التماس مع السن المجاور; minimum thickness أقل سُمك; upper jaw الفك العلوي; lower jaw الفك السفلي; scans المسح; material المادة; export تصدير; Guided موجّه; Expert خبير; Next التالي; Back السابق; Skip تخطّي; automatic design التصميم التلقائي; check and export المراجعة والتصدير.

Tests: joined forms and order for a pure Arabic string, Arabic with a number, with a Latin word, with brackets, and a string that wraps on two lines; English and Spanish unchanged; every key in `ar.ftl` exists in `en.ftl` with the same variables; the language choice is saved and restored. Do not change `docs/plan.md` and do not mirror the layout (that is UX5c).
