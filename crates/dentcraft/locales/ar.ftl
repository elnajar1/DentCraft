# DentCraft interface text, Arabic.
#
# UX5a scope: Case setup dialog, the four Guided stages, step names, Guided/Expert mode, and
# Next / Back / Skip. All other strings fall back to English.

## Browser sections (Case setup)

section-case = الحالة
section-teeth = الأسنان
section-material = المادة
section-scans = المسح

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
recent-cases-title = الحالات الأخيرة
recent-cases-not-found = غير موجود
teeth-units =
    { $count ->
        [one] { $count } وحدة
        [two] { $count } وحدتان
        [few] { $count } وحدات
       *[other] { $count } وحدة
    }
teeth-empty-hint = انقر على سن لإضافة ترميم.
about-support-short = بدعم من 4K Dental Models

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
role-upper = الفك العلوي
role-lower = الفك السفلي
role-upper-pre-op = الفك العلوي (قبل التحضير)
role-lower-pre-op = الفك السفلي (قبل التحضير)
role-bite = تسجيل العضة
role-other = أخرى

## Guided & Expert mode

mode-guided = موجّه
mode-expert = خبير

## Guided stages & navigation

guided-stage-scans = المسح
guided-stage-margin = خط الإنهاء
guided-stage-auto = التصميم التلقائي
guided-stage-check = المراجعة والتصدير
guided-stage-progress = المرحلة { $current } من { $total } · { $stage }
guided-stages-complete = اكتملت جميع المراحل ({ $total })
workflow-back = السابق
workflow-skip = تخطّي
workflow-start = بدء
workflow-next = التالي
workflow-finish = إنهاء

## Workflow step titles

step-title-scans = المسح
step-title-orient = التوجيه
step-title-margin = خط الإنهاء
step-title-axis = محور الإدخال
step-title-inner = السطح الداخلي
step-title-anatomy = شكل السن
step-title-pontic = قاعدة السن التعويضي
step-title-occlusion = الإطباق ونقاط التماس
step-title-connectors = الوصلات
step-title-finish = الإنهاء والتصدير
