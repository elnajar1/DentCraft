# UX5b: the whole interface in Arabic

Phase 3b slice 5, part b. UX5a added `Language::Arabic`, `bidi.rs` and a partial `locales/ar.ftl`. Translate the rest.

1. Translate every key of `locales/en.ftl` that `ar.ftl` lacks.
2. Text still hard-coded in English in the top bar, View menu and view names, toolbar menus (Design, Tools, Maps), Objects panel, status bar, the workflow step descriptions and every step's buttons and field labels moves to `en.ftl`, `es.ftl` and `ar.ftl`. English output stays the same, letter for letter. File names, tooth numbers, units and the DentCraft name are not translated. Error texts that come from the library crates may stay English.
3. Long texts go through `wrapped_label` with the logical string; a string is never reordered twice.
4. Clear standard Arabic a dental technician understands, short, no word-by-word translation, and exactly these terms: crown تاج; bridge جسر; pontic سن تعويضي; abutment دعامة; connector وصلة; coping قلنسوة; veneer قشرة; inlay حشوة داخلية; onlay حشوة مغطية; preparation السن المحضّر; margin line خط الإنهاء; insertion axis محور الإدخال; undercut غؤور; draft زاوية الميل; inner surface السطح الداخلي; cement gap فراغ الأسمنت; seal منطقة الإحكام; anatomy شكل السن; cusp حدبة; occlusion الإطباق; occlusal surface السطح الإطباقي; occlusal clearance المسافة الإطباقية; antagonist السن المقابل; proximal contact نقطة التماس مع السن المجاور; minimum thickness أقل سُمك; mesial أنسي; distal وحشي; facial شفوي; lingual لساني; scan المسح; tooth library مكتبة الأسنان; export تصدير; opacity العتامة.
5. In Arabic, the tooltip of a technical term ends with its English name in brackets.

Tests: `ar.ftl` and `en.ftl` have the same keys and variables; a table test that every message whose English text contains one of the terms above contains the Arabic term, with a short explicit list of exceptions; no visible label is cut off at 1200x760 in Arabic in the Margin, Anatomy, Contacts and Export steps. Do not mirror the layout (UX5c). Do not change `docs/plan.md`.
