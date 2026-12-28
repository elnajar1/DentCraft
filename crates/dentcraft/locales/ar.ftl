# DentCraft interface text, Arabic.
#
# Standard dental-laboratory Arabic. Technical term tooltips end with the English term in brackets.

## App bar

file-menu = ملف
file-menu-tip = إجراءات ملف الحالة وتقرير التصميم
file-new = حالة جديدة
file-open = فتح حالة…
file-save = حفظ
file-import = استيراد المسح…
file-save-report = حفظ تقرير التصميم…
undo-tip = تراجع عن { $action }  (Ctrl+Z)
undo-empty = لا يوجد ما يمكن التراجع عنه
redo-tip = إعادة { $action }  (Ctrl+Y)
redo-empty = لا يوجد ما يمكن إعادته
case-not-saved = لم يُحفظ بعد
case-unsaved = غير محفوظ
theme-toggle-tip = التبديل بين المظهر الداكن والفاتح
language-tip = لغة الواجهة
help-menu = مساعدة
help-menu-tip = حول DentCraft والتحديثات
help-about = حول DentCraft…
help-check-updates = التحقق من التحديثات

## View menu and view names

view-label = العرض
view-tip = عرض الكاميرا
view-custom = مخصّص
view-occlusal = إطباقي
view-facial = شفوي
view-lingual = لساني
view-left = يسار
view-right = يمين
view-bottom = سفلي
view-preset-tip = عرض { $view }  ({ $key })

## About

about-title = حول DentCraft
about-version = الإصدار { $version } · { $date } ({ $hash })
about-licence = الترخيص: { $licence }
about-support = طُوِّر بدعم من 4K Dental Models
about-support-short = بدعم من 4K Dental Models
about-website = 4kdental.com/DentCraft
about-github = مستودع GitHub
about-updates = التحقق من التحديثات
about-credits-heading = الشكر والتقدير
about-credits-crates = مبني باستخدام Rust وeframe/egui وwgpu وglam وspade وrayon وfluent-bundle وresvg وManifold (Apache-2.0، العمليات البوليانية للشبكات). عناصر واجهة المستخدم والأيقونات مقتبسة من SolidCraft (Apache-2.0).
about-credits-library = مكتبة الأسنان: { $library } (نموذج بديل قياسي من مراجع شكل السن وتشريح الأسنان العامة).
about-brand-note = علامات 4K Dental Models هي علامات تجارية مملوكة لشركة 4K Dental Models (جميع الحقوق محفوظة؛ ومستثناة من MIT/Apache-2.0).
about-disclaimer = برنامج بحثي — ليس جهازاً طبياً معتمداً أو مرخّصاً.
about-close = إغلاق

## Dialogs, viewport and status bar

viewport-drop-title = أسقط ملفات المسح STL أو PLY أو OBJ هنا
viewport-drop-subtitle = الفك العلوي والسفلي وتسجيل العضة وملفات المسح قبل التحضير
viewport-no-gpu = العرض ثلاثي الأبعاد غير متاح: لم يُعثر على بطاقة رسوميات متوافقة
toast-dismiss = إغلاق
discard-title = تجاهل التغييرات غير المحفوظة؟
discard-body-new = تحتوي الحالة “{ $name }” على تغييرات غير محفوظة، وستُفقد عند بدء حالة جديدة.
discard-body-open = تحتوي الحالة “{ $name }” على تغييرات غير محفوظة، وستُفقد عند فتح حالة أخرى.
discard-confirm = تجاهل التغييرات
discard-cancel = متابعة التحرير
close-title = حفظ التغييرات في “{ $name }” قبل الإغلاق؟
close-body = تحتوي الحالة على تغييرات غير محفوظة، وستُفقد عند الإغلاق دون حفظ.
close-dont-save = عدم الحفظ
recovery-title = أُغلق DentCraft بشكل غير متوقع.
recovery-prompt = استعادة آخر حالة غير محفوظة (حُفظت الساعة { $time })؟
recovery-restore = استعادة
recovery-discard = تجاهل
action-ok = موافق
status-hover-hint = مرّر المؤشر فوق المسح لقياس الإحداثيات
status-frame-ms = الإطار { $ms } ms
status-objects =
    { $count ->
        [one] { $count } عنصر
        [two] { $count } عنصران
        [few] { $count } عناصر
       *[other] { $count } عنصر
    }

## Toolbar, workspace and scene menus

toolbar-new-tip = حالة جديدة: بدء حالة فارغة جديدة
toolbar-open-tip = فتح: ملف حالة .dentcraft وملفات المسح الخاصة به
toolbar-save-to-tip = حفظ في { $path }
toolbar-save-tip = حفظ الحالة كملف .dentcraft
toolbar-import-tip = استيراد المسح: إضافة ملفات STL أو PLY أو OBJ إلى الحالة
toolbar-case-setup-tip = إعداد الحالة: الأسنان والترميمات والمادة والمسح
toolbar-design = تصميم
toolbar-design-tip = خطوات سير العمل وأدوات التصميم
toolbar-tools = أدوات
toolbar-tools-tip = القياس وتوسيط العرض وخرائط الألوان وإظهار المسح
toolbar-maps = خرائط
toolbar-maps-tip = خرائط الألوان: سُمك الجدار ونقطة التماس مع السن المجاور والمسافة الإطباقية
design-back-tip = العودة إلى الخطوة السابقة
design-next-tip = إنهاء هذه الخطوة
design-skip-tip = تخطّي هذه الخطوة
design-skip-disabled = يمكن تخطّي الخطوات الاختيارية فقط
design-esc-leaves = Esc للخروج
design-orient = توجيه
design-orient-tip = تحديد المستوى الإطباقي وخط المنتصف للفك
design-orient-disabled = لا تحتوي الحالة على خطوة التوجيه
design-margin = خط الإنهاء
design-margin-tip = تتبّع خط الإنهاء على السن الحالي
design-margin-disabled = لا يوجد تاج أو قلنسوة أو حشوة داخلية أو حشوة مغطية أو قشرة في الحالة
design-axis-tip = تحديد محور الإدخال للسن الحالي
design-axis-disabled = لا تحتوي الحالة على خطوة محور الإدخال
design-inner-tip = بناء السطح الداخلي للسن الحالي
design-inner-disabled = لا تحتوي الحالة على خطوة السطح الداخلي
design-anatomy-tip = وضع وتشكيل التاج للسن الحالي
design-anatomy-disabled = لا تحتوي الحالة على خطوة شكل السن
design-pontic-tip = تشكيل السن التعويضي عند التقائه باللثة
design-pontic-disabled = لا يوجد سن تعويضي في الحالة
design-contacts = نقاط التماس
design-contacts-tip = ملاءمة التاج مع الأسنان المجاورة والسن المقابل
design-contacts-disabled = لا تحتوي الحالة على خطوة الإطباق ونقاط التماس
design-export = تصدير STL
design-export-tip = تصدير التيجان المكتملة كملفات STL
tools-measure = قياس
tools-measure-tip = قياس المسافة بين نقطتين على المسح  (Esc أو Delete للمسح)
tools-fit-all = احتواء الكل
tools-fit-all-tip = إظهار كامل المشهد في العرض  (F خارج خطوات السن، أو نقر مزدوج)
tools-fit-tooth = توسيط السن
tools-fit-tooth-tip = توسيط السن الجاري تصميمه  (F)
tools-fit-tooth-disabled = متاح في الخطوات الخاصة بكل سن
tools-show-upper = إظهار الفك العلوي
tools-show-upper-tip = إظهار أو إخفاء مسح الفك العلوي
tools-show-upper-disabled = لا يوجد مسح للفك العلوي في الحالة
tools-show-lower = إظهار الفك السفلي
tools-show-lower-tip = إظهار أو إخفاء مسح الفك السفلي
tools-show-lower-disabled = لا يوجد مسح للفك السفلي في الحالة
maps-disabled = متاح بدءاً من خطوة شكل السن بعد بناء التاج
map-thickness = سُمك الجدار
map-contacts = نقطة التماس مع السن المجاور
map-occlusion = المسافة الإطباقية
map-thickness-tip = سُمك جدار التاج بين السطح الخارجي والداخلي (ما دون الحد الأدنى باللون الأحمر)
map-contacts-tip = المسافة بين التاج والأسنان المجاورة في الاتجاه الأنسي والوحشي
map-occlusion-tip = المسافة الإطباقية بين التاج والسن المقابل
map-hide = إخفاء خريطة الألوان
map-hide-tip = إيقاف خريطة الألوان النشطة
map-status-computing = جارٍ حساب خريطة الألوان…
map-status-no-crown = لم يُبنَ أي تاج بعد
map-status-no-inner = السطح الداخلي غير متاح
map-status-no-neighbour = لا يوجد سطح مجاور قرب التاج
map-status-no-antagonist = لا يوجد مسح للفك المقابل
map-min-range = الأدنى { $min }–{ $max } mm
map-min-single = الأدنى { $val } mm
map-min-tip = يشير اللون الأحمر إلى المناطق الأقل من السُمك المطلوب (تدرّج عنقي 0.08 mm، جدار { $wall } mm، إطباقي { $occlusal } mm)
map-readout-thickness = السُمك { $value } mm
map-readout-thickness-tooth = { $tooth } · السُمك { $value } mm
map-readout-thickness-below = السُمك { $value } mm (< { $min } mm الأدنى)
map-readout-thickness-below-tooth = { $tooth } · السُمك { $value } mm (< { $min } mm الأدنى)
map-readout-thickness-none = السُمك —
map-readout-thickness-none-tooth = { $tooth } · السُمك —
map-readout-contact = التماس { $value } mm
map-readout-contact-tooth = { $tooth } · التماس { $value } mm
map-readout-no-neighbour = لا يوجد سن مجاور
map-readout-no-neighbour-tooth = { $tooth } · لا يوجد سن مجاور
map-readout-occlusion = الإطباق { $value } mm
map-readout-occlusion-tooth = { $tooth } · الإطباق { $value } mm
map-readout-no-antagonist = لا يوجد سن مقابل
map-readout-no-antagonist-tooth = { $tooth } · لا يوجد سن مقابل
workspace-switcher-tip = مساحة العمل: { $title }. تغيير مساحة العمل
workspace-heading = مساحة العمل
workspace-footer = تعمل كل مساحة عمل على نفس الحالة والمسح والأسنان؛ يتغيّر شريط الأدوات فقط. المساحات المخطّط لها ضمن خارطة الطريق.
workspace-status-current = الحالي
workspace-status-available = متاح
workspace-status-planned = قريباً
workspace-crown-bridge = تاج وجسر
workspace-crown-bridge-desc = التيجان والجسور والحشوات الداخلية والمغطية والقشور على الأسنان المحضّرة
workspace-model-builder = بناء النماذج
workspace-model-builder-desc = نماذج قابلة للطباعة بقواعد ودعامات وتسميات
workspace-implant = الزرعات
workspace-implant-desc = دعامات مخصّصة وتيجان مثبتة ببراغي وقضبان
workspace-splint = الجبائر
workspace-splint-desc = واقيات ليلية وجبائر إطباقية
workspace-denture = أطقم الأسنان
workspace-denture-desc = أطقم أسنان كاملة وجزئية
workspace-smile-design = تصميم الابتسامة
workspace-smile-design-desc = معاينات الابتسامة ونماذج تجريبية من الصور
workspace-tabs-crown-bridge = ملف · تصميم · أدوات · العروض
expert-pin = تثبيت
expert-pin-tip = إبقاء شريط الخبير مفتوحاً
context-fit-view = توسيط العرض
context-fit-tooth = توسيط السن الحالي
selection-count = المحدّد: { $count }
selection-fit = توسيط المحدّد
selection-hide = إخفاء المحدّد
selection-clear = إلغاء التحديد
selection-edit-tooth = تعديل السن { $tooth }
selection-copy-settings = نسخ الإعدادات من { $source } إلى { $count } أسنان محدّدة
selection-copy-settings-tip = نسخ إعدادات هذه الخطوة ثم مراجعة الأسنان المعدّلة بزر التالي. يحافظ شكل السن على موضع كل سن. التراجع يلغي المجموعة كاملة.

## Objects panel

objects-title = العناصر
objects-show-all = إظهار الكل
objects-show-all-tip = إظهار جميع العناصر
objects-auto-hide = إخفاء الفك المقابل من الخلف
objects-auto-hide-tip = إخفاء الفك المقابل عند النظر إليه من الخلف
objects-empty = لا يوجد مسح بعد. استورد الملفات أو أسقط ملفات STL أو PLY أو OBJ هنا.
objects-hidden = مخفية ({ $count })
objects-hide-group = إخفاء المجموعة
objects-show-group = إظهار المجموعة
objects-transparency-tip = انقر بزر الفأرة الأيمن لضبط شفافية المجموعة
objects-group-transparency = شفافية { $group }
part-margins = خطوط الإنهاء
part-inners = الأسطح الداخلية
part-crowns = التيجان
part-margin-item = خط الإنهاء { $tooth }
part-inner-item = السطح الداخلي { $tooth }
part-crown-item = تاج { $tooth }

## Browser sections

section-case = الحالة
section-teeth = الأسنان
section-material = المادة
section-scans = المسح
section-workflow = سير العمل
section-step = الخطوة

## Case setup

case-setup-title = إعداد الحالة
case-setup-intro = اختر الأسنان، وأضف المسح، واختر المادة.
case-setup-start = بدء التصميم
case-setup-start-tip = إغلاق إعداد الحالة والانتقال إلى أول خطوة تصميم غير مكتملة
case-setup-close = إغلاق
case-setup-close-tip = إغلاق إعداد الحالة؛ يمكن فتحه مجدداً من شريط الأدوات
case-setup-missing-teeth = اختر سناً
case-setup-missing-jaw-scan = أضف مسح فك السن المحضّر
case-setup-loading-scans = جارٍ تحميل المسح…
case-name-hint = اسم الحالة
teeth-units =
    { $count ->
        [one] { $count } وحدة
        [two] { $count } وحدتان
        [few] { $count } وحدات
       *[other] { $count } وحدة
    }
teeth-empty-hint = انقر على سن لإضافة ترميم.

## Tooth chart

restoration-crown = تاج
restoration-coping = قلنسوة
restoration-inlay = حشوة داخلية
restoration-onlay = حشوة مغطية
restoration-veneer = قشرة
restoration-pontic = سن تعويضي
restoration-none = بدون ترميم
chart-bridge = جسر
# يمين ويسار المريض، على جانبي خط المنتصف.
chart-side-right = ي
chart-side-left = س
chart-tooth-hover = { $tooth } · { $kind }
chart-connect = ربط { $a }–{ $b } في جسر
chart-disconnect = فصل { $a }–{ $b }
tooth-menu-title = السن { $tooth }
tooth-description =
    { $tooth_type ->
        [incisor] قاطع
        [canine] ناب
        [premolar] ضاحك
       *[molar] ضرس
    } { $quadrant ->
        [1] علوي أيمن
        [2] علوي أيسر
        [3] سفلي أيسر
       *[4] سفلي أيمن
    }

## Case issues

issue-duplicate-tooth = السن { $tooth } لديه أكثر من ترميم
issue-connector-not-adjacent = الوصلة { $a }–{ $b } تربط أسناناً غير متجاورة
issue-connector-without-units = الوصلة { $a }–{ $b } تحتاج إلى تاج أو قلنسوة أو سن تعويضي على كلا السنين
issue-floating-pontic = السن التعويضي { $tooth } غير متصل بوحدة مجاورة
issue-missing-jaw-scan =
    لا يوجد مسح في { $arch ->
        [upper] الفك العلوي
       *[lower] الفك السفلي
    }، حيث يتم ترميم السن { $tooth }

## Material

material-zirconia = زيركونيا 3Y (أحادي الكتلة)
material-zirconia-4y = زيركونيا 4Y (أحادي الكتلة)
material-zirconia-5y = زيركونيا 5Y (أحادي الكتلة)
material-lithium-disilicate = ثنائي سيليكات الليثيوم
material-printed-resin = راتنج مطبوع (دائم)
material-pmma = PMMA (مؤقت)
material-wax = شمع / راتنج قابل للحرق
material-cement-gap = فراغ الأسمنت
material-min-occlusal = أقل سُمك إطباقي
material-min-wall = أقل سُمك جداري
material-min-connector = أقل مقطع للوصلة
material-more = المزيد

## Scans

scans-add = إضافة المسح…
scans-drop-hint = أو أسقط ملفات STL أو PLY أو OBJ في النافذة.
scans-drop-release = أفلت للاستيراد
scans-import-tip = استيراد المسح…
scans-empty = لا يوجد مسح بعد. استورد أو أسقط ملفات STL أو PLY أو OBJ.
scan-colour = اللون
scan-remove = إزالة من المشهد
scan-hide = إخفاء
scan-show = إظهار
scan-loading = جارٍ التحميل…
scan-opacity = العتامة
scan-triangles = { $count } مثلث
scan-collapsed-dropped = مثلثات منعدمة المساحة أُزيلت عند الاستيراد: { $count }
role-upper = الفك العلوي
role-lower = الفك السفلي
role-upper-pre-op = الفك العلوي (قبل التحضير)
role-lower-pre-op = الفك السفلي (قبل التحضير)
role-bite = تسجيل العضة
role-other = أخرى

## Margin step

margin-trace-note = تعذّر كشف خط الإنهاء تلقائياً: انقر نقاطاً على امتداد خط الإنهاء حول السن، ثم انقر النقطة الأولى أو إغلاق خط الإنهاء.
margin-trace-note-kept = تعذّر كشف خط الإنهاء بالكامل تلقائياً: تم الاحتفاظ بـ {$count} نقاط كبداية لتتبّعك. اسحبها أو انقر على خط الإنهاء لإضافة المزيد، ثم انقر النقطة الأولى أو إغلاق خط الإنهاء.
margin-needs-trace = يحتاج تتبّعاً يدوياً
margin-close = إغلاق خط الإنهاء
margin-close-tip = إغلاق المسار وحفظ خط الإنهاء المتتبَّع (Enter)
margin-undo-point = تراجع عن نقطة
margin-undo-point-tip = حذف آخر نقطة (Ctrl+Z)
margin-busy-preparing = جارٍ تجهيز المسح…
margin-busy-tracing = جارٍ تتبّع خط الإنهاء…
margin-fallback-note = راجع خط الإنهاء هذا: تم إيجاده ببحث بديل وقد يقع فوق خط الإنهاء الفعلي.
margin-err-unusable = لا يمكن تتبّع هذا المسح: لا يوجد سطح صالح هنا. راجع المسح أو أعد تحميله.
margin-err-guide = تعذّر إدراج هذه النقطة الإرشادية. انقر أقرب إلى خط الإنهاء أو اسحب أحد المقابض.
margin-err-trace = تعذّر تمرير خط الإنهاء بهذه النقاط. حرّك المقابض على خط الإنهاء أو اضغط إعادة الكشف.
margin-bubble-section = مقطع · { $span } mm
margin-bubble-free = حر (Ctrl)
margin-bubble-snap = التقاط
margin-magnetic-snap-tip = التقاط كل جزء متتبَّع إلى أوضح حافة قريبة (اضغط Ctrl لتعليق الالتقاط)
margin-cancel-tip = إلغاء التتبّع (Escape)
margin-magnetic-trace-tip = تتبّع أجزاء تلتقط أوضح حافة انحناء (اضغط Ctrl لتعليق الالتقاط)
margin-trace-hand-tip = انقر نقاطاً على امتداد خط الإنهاء؛ يتبع الخط الحافة بينها
margin-detect-again-tip = اقتراح خط الإنهاء مجدداً من آخر نقرة
margin-clear-tip = حذف خط الإنهاء لهذا السن
margin-nudge-down-tip = تحريك خط الإنهاء بالكامل لأسفل 0.05 mm (-)
margin-nudge-up-tip = تحريك خط الإنهاء بالكامل لأعلى 0.05 mm (+)

## Errors and next actions

error-no-margin-there = لم يُعثر على خط الإنهاء في هذا الموضع. انقر أقرب إلى خط الإنهاء أو تتبّعه يدوياً.
error-scan-unloaded = لم يعد المسح موجوداً في المشهد. استورده مجدداً ثم أعد المحاولة.
error-no-jaw-orient = لا يوجد مسح للفك لتوجيهه. استورد مسح الفك العلوي أو السفلي ثم أعد المحاولة.
error-no-preparation = تعذّر إيجاد السن المحضّر داخل خط الإنهاء. تأكد أن خط الإنهاء يحيط بالسن المحضّر أو أعد رسمه.
error-no-jaw-tooth = لا يغطي المسح هذا السن. استورد مسح الفك المطابق أو حدّد دوره في إعداد الحالة.
error-scan-unusable = تعذّر استخدام هذا المسح ({ $reason }). أعد استيراده أو جرّب ملف مسح آخر.

## Guided & Expert mode

mode-guided = موجّه
mode-expert = خبير
mode-switch-tip = التبديل بين الوضع الموجّه والخبير. يعرض الوضع الموجّه أربع مراحل بإجراء رئيسي واحد في كل مرة؛ ويعرض وضع الخبير كل الخطوات والمعاملات وتحديد العناصر في المشهد.

## Workflow panel

guided-stage-scans = المسح
guided-stage-margin = خط الإنهاء
guided-stage-auto = التصميم التلقائي
guided-stage-check = المراجعة والتصدير
guided-stage-progress = المرحلة { $current } من { $total } · { $stage }
guided-stages-complete = اكتملت جميع المراحل ({ $total })
workflow-step-progress = الخطوة { $current } من { $total }
workflow-steps-complete = اكتملت { $total } من { $total } خطوات
workflow-more = المزيد
workflow-optional = اختياري
workflow-teeth = الأسنان
workflow-back = السابق
workflow-skip = تخطّي
workflow-start = بدء
workflow-next = التالي
workflow-finish = إنهاء
workflow-all-done = اكتملت جميع الخطوات
workflow-complete-title = اكتمل التصميم
workflow-complete-body = اكتملت جميع الخطوات ({ $total }) أو تم تخطّيها. بدّل إلى وضع الخبير لمراجعة أي خطوة.
workflow-complete-body-guided = اكتملت جميع المراحل ({ $total }). بدّل إلى وضع الخبير لمراجعة أي خطوة.
workflow-scans-ready = تم تحميل مسح الفك. راجع دور كل ملف في إعداد الحالة من شريط الأدوات.
workflow-needs-jaw-scan = استورد مسح الفك العلوي أو السفلي للمتابعة.
workflow-needs-restoration = أضف ترميماً في مخطط الأسنان للمتابعة.
workflow-add-restoration = أضف ترميماً من إعداد الحالة في شريط الأدوات.
chip-hover = { $tooth } · { $kind }
chip-hover-margin-done = { $tooth } · { $kind } · تم خط الإنهاء
chip-hover-axis-done = { $tooth } · { $kind } · تم محور الإدخال
chip-hover-inner-done = { $tooth } · { $kind } · تم بناء السطح الداخلي
chip-hover-anatomy-done = { $tooth } · { $kind } · تم بناء التاج
chip-hover-contacts-done = { $tooth } · { $kind } · تمت نقاط التماس
chip-hover-done = { $tooth } · { $kind } · مكتمل
chip-hover-needs-trace = { $tooth } · { $kind } · يحتاج تتبّعاً يدوياً
step-apply-other-teeth = تطبيق على { $count } أسنان أخرى
step-apply-other-teeth-tip = نسخ { $what } من السن الحالي ثم مراجعة الأسنان المعدّلة بزر التالي. التراجع يلغي المجموعة كاملة.
step-params-inner = إعدادات السطح الداخلي
step-params-anatomy = شكل السن (مع حفظ موضع كل سن)
step-params-pontic = إعدادات قاعدة السن التعويضي
step-params-contacts = قيم نقاط التماس
step-params-default = الإعدادات

## Automatic design

auto-design-start-guided = تصميم تلقائي
auto-design-start-expert = تصميم بالافتراضي
auto-design-tip = تشغيل محور الإدخال والسطح الداخلي وشكل السن ونقاط التماس بالقيم الافتراضية للمادة
auto-design-running-guided = تصميم تلقائي: { $stage }
auto-design-running-expert = تصميم بالافتراضي: { $stage }
auto-design-cancel = إلغاء
auto-design-cancel-tip = إيقاف التصميم التلقائي مع حفظ العمل المنجز
auto-stage-axis = جارٍ تحديد محور الإدخال…
auto-stage-inner = جارٍ بناء السطح الداخلي…
auto-stage-anatomy = جارٍ وضع شكل السن للتاج…
auto-stage-contacts = جارٍ ملاءمة نقاط التماس والإطباق…

## Workflow step titles & summaries

step-title-scans = المسح
step-title-orient = التوجيه
step-title-margin = خط الإنهاء
step-title-axis = محور الإدخال
step-title-inner = السطح الداخلي
step-title-anatomy = شكل السن
step-title-pontic = قاعدة السن التعويضي
step-title-occlusion = الإطباق ونقاط التماس
step-title-sculpt = النحت
step-title-connectors = الوصلات
step-title-thickness = أقل سُمك
step-title-finish = الإنهاء والتصدير

step-summary-scans = تحميل مسح الفك والسن المقابل وتسجيل العضة وتحديد دور كل منها.
step-summary-orient = تحديد المستوى الإطباقي وخط المنتصف لتتوافق جميع العروض.
step-summary-margin = ارسم خط الإنهاء على كل سن محضّر.
step-summary-axis = اختيار محور الإدخال وفحص وجود أي غؤور.
step-summary-inner = بناء السطح الداخلي مع فراغ الأسمنت ومنطقة الإحكام عند خط الإنهاء.
step-summary-anatomy = وضع شكل السن وملاءمته للفراغ والأسنان المجاورة.
step-summary-pontic = تشكيل قاعدة السن التعويضي عند التقائها باللثة.
step-summary-occlusion = ضبط نقاط التماس مع السن المقابل والأسنان المجاورة.
step-summary-sculpt = تحسين الشكل بأدوات النحت الحر.
step-summary-connectors = ضبط حجم وموضع الوصلات بين وحدات الجسر.
step-summary-thickness = فحص وضبط أقل سُمك للمادة.
step-summary-finish = دمج التصميم والتأكد من إغلاقه وتصدير الملفات.

## Step controls

orient-auto = توجيه تلقائي
orient-auto-tip = تحديد المستوى الإطباقي وخط المنتصف من مسح الفك
orient-reset = إعادة ضبط
orient-reset-tip = إزالة التوجيه
orient-busy = جارٍ تحديد المستوى الإطباقي…
orient-hint-framed = السهم الأزرق: اتجاه الإطباق. السهم الأحمر: نحو الأسنان الأمامية.
orient-hint-unframed = حدّد المستوى الإطباقي وخط المنتصف للفك لتتوافق جميع العروض.
orient-estimated-note = تم تقدير مقدمة القوس — راجع العرض واستخدم إعادة ضبط إذا كان غير صحيح
axis-tilt = الميل عن الإطباق
axis-undercut-area = مساحة الغؤور
axis-min-draft = الحد الأدنى لزاوية الميل
axis-clear-note = لا يوجد غؤور داخل خط الإنهاء — جاهز للمتابعة.
axis-drag-hint = اسحب رأس السهم لإمالة محور الإدخال.
axis-best = أفضل محور
axis-best-tip = البحث عن المحور بأقل غؤور وأكبر زاوية ميل
axis-from-view = من العرض
axis-from-view-tip = الإدخال في اتجاه العرض الحالي
axis-margin-step = خطوة خط الإنهاء
axis-busy-prep = جارٍ تحديد السن المحضّر…
axis-busy-undercuts = جارٍ حساب الغؤور…
axis-bridge-common = محور موحّد للجسر ({ $count } دعامة)
axis-bridge-common-tip = مشاركة محور الإدخال نفسه لجميع الدعامات (أزل التحديد للتفريز خماسي المحاور أو الطباعة)
axis-undercut-legend = غؤور 0 – { $max } mm
inner-cement-gap = فراغ الأسمنت
inner-seal-gap = فراغ منطقة الإحكام
inner-seal-width = عرض منطقة الإحكام
inner-transition-width = عرض منطقة الانتقال
inner-param-overridden = • { $param }
inner-reset-param-tip = إعادة { $param } إلى القيمة الافتراضية للمادة
inner-reset = إعادة ضبط للمادة
inner-reset-tip = استخدام فراغ الأسمنت ومنطقة الإحكام للمادة
inner-section = مقطع عرضي
inner-section-tip = قطع العرض عبر السن المحضّر على امتداد المحور
inner-axis-step = خطوة محور الإدخال
inner-axis-step-tip = فتح خطوة محور الإدخال لهذا السن
inner-busy = جارٍ حساب السطح الداخلي…
anatomy-width = العرض (MD)
anatomy-depth = العمق (BL)
anatomy-height = الارتفاع
anatomy-cusp-height = ارتفاع الحدبة
anatomy-wear = التآكل
anatomy-rotation = الدوران
anatomy-offset-mesial = الإزاحة الأنسية
anatomy-offset-facial = الإزاحة الشفوية
anatomy-offset-occlusal = الإزاحة الإطباقية
anatomy-dir-distal = وحشي
anatomy-dir-mesial = أنسي
anatomy-dir-lingual = لساني
anatomy-dir-facial = شفوي
anatomy-dir-cervical = عنقي
anatomy-dir-occlusal = إطباقي
anatomy-nudge-tip = { $direction } { $step } mm
anatomy-min-thickness = أقل سُمك
anatomy-thickened = المساحة المسمّكة
anatomy-reset = إعادة ضبط
anatomy-reset-tip = العودة إلى شكل المكتبة والموضع التلقائي
anatomy-inner-step = خطوة السطح الداخلي
anatomy-inner-step-tip = فتح خطوة السطح الداخلي لهذا السن
anatomy-busy = جارٍ بناء التاج…
anatomy-crowns-from = التيجان من: { $library }
anatomy-pontic-note = الأسنان التعويضية تُصمَّم مع الجسور
pontic-base-type = نوع القاعدة
pontic-kind-ovate = بيضاوي
pontic-kind-ridge-lap = متراكب معدّل
pontic-kind-sanitary = صحي
pontic-hint-ovate = سطح سفلي محدّب يستقر برفق على الحافة اللثوية.
pontic-hint-ridge-lap = يلامس المنحدر الشفوي للحافة مع فراغ لساني لتسهيل التنظيف.
pontic-hint-sanitary = فراغ صحي بنحو 2 mm فوق الحافة اللثوية لسهولة التنظيف.
pontic-gingiva-clearance = خلوص اللثة
pontic-clearance-tip = المسافة عن اللثة: القيم السالبة تضغط قليلاً على النسيج، والموجبة تترك فراغاً
pontic-target-gap = الفراغ المستهدف
pontic-underside-mean = متوسط السطح السفلي
pontic-contact-mean = متوسط التماس
pontic-min-distance = أقل مسافة
pontic-shortfall = نقص بمقدار { $amount } mm عن الهدف
pontic-reset = إعادة ضبط
pontic-reset-tip = العودة إلى نوع قاعدة السن التعويضي الافتراضي وخلوص 0.00 mm
pontic-needs-jaw-scan = حمّل مسح الفك الخاص بهذه القوس لتشكيل قاعدة السن التعويضي.
pontic-busy = جارٍ تشكيل قاعدة السن التعويضي…
contact-proximal = نقطة التماس مع السن المجاور
contact-occlusal = المسافة الإطباقية
contact-adapt = ملاءمة
contact-adapt-tip = ملاءمة التاج مع الأسنان المجاورة والسن المقابل
contact-outdated = غير محدّث — اضغط ملاءمة
contact-mesial = التماس الأنسي
contact-distal = التماس الوحشي
contact-min-occlusal = أقل مسافة إطباقية
contact-moved-area = المساحة المعدّلة
contact-no-neighbour = بدون سن مجاور
contact-no-antagonist = بدون سن مقابل
contact-no-antagonist-note = لا يوجد مسح للفك المقابل: تم تخطّي الإطباق
contact-review = مراجعة
contact-review-value = مراجعة · { $value }
contact-review-tip = المسافة المقاسة خارج الهدف المحدّد. افحص هذا السطح في خريطة المسافات.
contact-map-ref = مرجع الخريطة
contact-ref-all = جميع الأسطح
contact-ref-antagonist = السن المقابل
contact-ref-mesial = أنسي
contact-ref-distal = وحشي
contact-anatomy-step = خطوة شكل السن
contact-thin-warning = يتطلّب الإطباق تاجاً أرق مما تسمح به المادة — قلّل تلامس السن المقابل أو عدّل السن المحضّر
contact-fold-note = ملاءمة التماس قد تطوي سطح التاج — تم الاحتفاظ بالتاج الأصلي؛ افحص خريطة المسافات.
contact-no-reference = لا يوجد سطح مرجعي قرب هذا التاج
contact-distance-legend = المسافة { $min } – { $max } mm
contacts-busy-adapting = جارٍ ملاءمة التاج…
contacts-busy-measuring = جارٍ قياس المسافات…
connectors-busy = جارٍ القياس…
connectors-material-min = الحد الأدنى للمادة
connectors-empty = لا توجد وصلات معرّفة في هذه الحالة.
connectors-row-title = الوصلة { $a }–{ $b }
connectors-min-area = أقل مساحة
connectors-min-area-value = (أقل حد { $area } mm²)
connector-status-ok = مقبول
connector-status-marginal = حدّي
connector-status-too-small = صغيرة جداً
connector-status-pending = قيد الانتظار
connector-status-unavailable = غير متاح
connector-status-error = خطأ
connector-raise-note = أقل من الحد الأدنى — ارفع حجم الوصلة لزيادة مساحة مقطعها.
connector-marginal-note = قريبة من الحد الأدنى للمادة — يُنصح بزيادة حجم الوصلة.
connector-red-summary = توجد وصلة أو أكثر أقل من الحد الأدنى للمادة. ارفع حجم الوصلة للإصلاح؛ ويمكنك المتابعة.
connector-pontic-unavailable-both = شكل السن التعويضي للوحدتين { $a } و{ $b } غير متاح بعد.
connector-pontic-unavailable-one = شكل السن التعويضي للوحدة { $tooth } غير متاح بعد.
connector-pontic-unavailable-build = شكل السن التعويضي للوحدة { $pontic } غير متاح بعد؛ ابنِ الوحدة { $other } أولاً.
connector-pending-both = ابنِ الوحدتين { $a } و{ $b } أولاً للقياس.
connector-pending-one = ابنِ الوحدة { $tooth } أولاً للقياس.
export-stl = تصدير STL…
export-stl-tip = اختر مجلداً لتصدير ملف STL لكل تاج
export-stl-disabled = لم يُبنَ أي تاج بعد
export-zip = تصدير ZIP…
export-zip-tip = حفظ ملفات STL لكل وحدة وبيانات JSON المفتوحة في أرشيف ZIP واحد
export-multi-zip = ZIP لعدة حالات…
export-multi-zip-tip = تجميع حالة .dentcraft جاهزة أو أكثر في أرشيف ZIP واحد
export-open-folder = فتح المجلد
export-open-folder-tip = إظهار الملفات في متصفح الملفات
export-simplify = تبسيط (أقصى خطأ 0.002 mm)
export-simplify-tip = عدد أقل من المثلثات مع بقاء خط الإنهاء في موضعه تماماً
export-axis-z = محاذاة محور الإدخال إلى +Z (CAM)
export-axis-z-tip = تدوير الشبكات المصدّرة بحيث يكون محور الإدخال +Z (0, 0, 1) لأغراض CAM
export-warning = تحذير: { $warning }
export-open-case-left-out = تم استبعاد ملف الحالة المفتوحة لأنها مدرجة بالفعل في ZIP
export-no-restorations = لا تحتوي الحالة على ترميمات.
export-status-written = تم التصدير
export-status-failed = فشل
export-status-ready = جاهز
export-status-missing-crown = التاج غير موجود
export-row-title = { $tooth } { $kind }
export-crown-info = { $triangles } مثلث · أقل سُمك { $thickness } mm
export-crown-written = { $triangles } مثلث تم تصديرها · { $size }
export-anatomy-tip = ابنِ تاج هذا السن في خطوة شكل السن
export-starting = جارٍ بدء التصدير…
export-simplifying = جارٍ تبسيط { $tooth }… { $current }/{ $total }
export-writing = جارٍ كتابة { $tooth }… { $current }/{ $total }
export-preparing-cases = جارٍ تجهيز الحالات…
export-preparing-case = جارٍ تجهيز { $name }…
export-building-case = جارٍ بناء { $name }… { $current }/{ $total }
export-packaging-zip = جارٍ حزم ملف ZIP…
export-writing-zip = جارٍ كتابة ملف ZIP…
export-simplify-failed = فشل التبسيط: { $reason }
export-write-failed = فشل الكتابة: { $reason }
export-zip-failed = فشل تصدير ZIP: { $reason }
export-summary =
    { $files ->
        [one] تم تصدير { $files } ملف، { $size }
        [two] تم تصدير ملفين، { $size }
        [few] تم تصدير { $files } ملفات، { $size }
       *[other] تم تصدير { $files } ملف، { $size }
    }
export-summary-failed =
    { $files ->
        [one] تم تصدير { $files } ملف، { $size } · فشل { $failed }
        [two] تم تصدير ملفين، { $size } · فشل { $failed }
        [few] تم تصدير { $files } ملفات، { $size } · فشل { $failed }
       *[other] تم تصدير { $files } ملف، { $size } · فشل { $failed }
    }
export-zip-summary =
    { $files ->
        [one] تم تصدير { $name } (شبكة واحدة، { $size })
        [two] تم تصدير { $name } (شبكتان، { $size })
        [few] تم تصدير { $name } ({ $files } شبكات، { $size })
       *[other] تم تصدير { $name } ({ $files } شبكة، { $size })
    }
export-zip-summary-failed =
    { $files ->
        [one] تم تصدير { $name } (شبكة واحدة، { $size }) · فشل { $failed }
        [two] تم تصدير { $name } (شبكتان، { $size }) · فشل { $failed }
        [few] تم تصدير { $name } ({ $files } شبكات، { $size }) · فشل { $failed }
       *[other] تم تصدير { $name } ({ $files } شبكة، { $size }) · فشل { $failed }
    }
margin-hint = انقر أعلى السن المحضّر
margin-manual-hint = انقر 4–8 نقاط على امتداد خط الإنهاء حول السن. يتبع الخط الحافة بينها.
margin-magnetic-hint = انقر على امتداد خط الإنهاء: يلتقط كل جزء الحافة الأوضح. اضغط Ctrl لتعليق الالتقاط.
margin-drag-guide-hint = اسحب نقطة على السطح. انقر على المسح لإضافة نقطة إرشادية، أو على الخط لإضافة مقبض.
margin-drag-hint = اسحب نقطة على السطح. انقر على الخط لإضافة نقطة؛ ومفتاح Delete لحذفها.
margin-length = الطول
margin-waypoints =
    { $count ->
        [one] { $count } نقطة مسار
        [two] { $count } نقطتا مسار
        [few] { $count } نقاط مسار
       *[other] { $count } نقطة مسار
    }
margin-guides =
    { $count ->
        [one] { $count } نقطة إرشادية
        [two] { $count } نقطتان إرشاديتان
        [few] { $count } نقاط إرشادية
       *[other] { $count } نقطة إرشادية
    }
margin-magnetic-snap = التقاط مغناطيسي
margin-shift-line = إزاحة الخط
margin-magnetic-trace = تتبّع مغناطيسي
margin-trace-hand = تتبّع يدوي
margin-detect-again = إعادة الكشف
margin-clear = إزالة
axis-needs-margin = تتبّع خط الإنهاء أولاً
inner-needs-axis = حدّد محور الإدخال أولاً
contact-no-crown = هذا السن لا يحتوي على تاج بعد.

## Technical term tooltips (one plain sentence each)

term-margin-line-tip = الحافة على السن المحضّر حيث يلتقي التاج بالسن (Margin line)
term-insertion-axis-tip = الاتجاه المستقيم الذي ينزلق فيه التاج فوق السن المحضّر (Insertion axis)
term-undercut-tip = منطقة غائرة في السن المحضّر تمنع استقرار التاج على هذا المحور، وتُعرف بالغؤور (Undercut)
term-draft-tip = زاوية الميل لجدران السن المحضّر نحو الخارج على امتداد محور الإدخال (Draft)
term-cement-gap-tip = الفراغ المتروك داخل التاج لمادة الأسمنت السني، وهو فراغ الأسمنت (Cement gap)
term-seal-tip = الشريط الضيّق عند خط الإنهاء الذي ينطبق بإحكام لمنع التسرب، وهو منطقة الإحكام (Seal)
term-antagonist-tip = السن المقابل الذي يُطبق على هذا التاج (Antagonist)
term-proximal-contact-tip = مدى تلامس التاج مع الأسنان المجاورة على الجانبين عند نقطة التماس مع السن المجاور (Proximal contact)
term-occlusal-clearance-tip = المسافة الإطباقية بين السطح الإطباقي للتاج والسن المقابل (Occlusal clearance)
