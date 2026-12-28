# DentCraft interface text, Spanish (neutral Latin American).
#
# Dental terminology reviewed by a practising dentist; see docs/i18n/glossary-es.md.
# Address form: usted. A message missing here is shown in English.

## App bar

file-menu = Archivo
file-menu-tip = Acciones de archivo del caso e informe de diseño
file-new = Nuevo caso
file-open = Abrir caso…
file-save = Guardar
file-import = Importar escaneos…
file-save-report = Guardar informe de diseño…
language-tip = Idioma de la interfaz
help-menu = Ayuda
help-menu-tip = Acerca de DentCraft y actualizaciones
help-about = Acerca de DentCraft…
help-check-updates = Buscar actualizaciones

## About

about-title = Acerca de DentCraft
about-version = Versión { $version } · { $date } ({ $hash })
about-licence = Licencia: { $licence }
about-support = Desarrollado con el apoyo de 4K Dental Models
about-support-short = Con el apoyo de 4K Dental Models
about-website = 4kdental.com/DentCraft
about-github = Repositorio en GitHub
about-updates = Buscar actualizaciones
about-credits-heading = Créditos
about-credits-crates = Construido con Rust, eframe/egui, wgpu, glam, spade, rayon, fluent-bundle, resvg y Manifold (Apache-2.0, booleanos de malla). Tokens de diseño e iconos adaptados de SolidCraft (Apache-2.0).
about-credits-library = Biblioteca dental: { $library } (respaldo paramétrico basado en literatura pública de anatomía dental).
about-brand-note = Las marcas de 4K Dental Models son marcas registradas de 4K Dental Models (todos los derechos reservados; excluidas de MIT/Apache-2.0).
about-disclaimer = Software de investigación: no es un dispositivo médico aprobado ni certificado.
about-close = Cerrar

## Browser sections

section-case = Caso
section-teeth = Dientes
section-material = Material
section-scans = Escaneos
section-workflow = Flujo de trabajo
section-step = Paso

## Case setup

case-setup-title = Configuración del caso
case-setup-intro = Elija los dientes, añada los escaneos y seleccione un material.
case-setup-start = Iniciar diseño
case-setup-start-tip = Cerrar la configuración del caso e ir al primer paso pendiente
case-setup-close = Cerrar
case-setup-close-tip = Cerrar la configuración del caso; la barra de herramientas la vuelve a abrir
case-setup-missing-teeth = Elija un diente
case-setup-missing-jaw-scan = Añada el escaneo de la arcada preparada
case-setup-loading-scans = Cargando escaneos…
case-name-hint = Nombre del caso
teeth-units =
    { $count ->
        [one] { $count } unidad
       *[other] { $count } unidades
    }
teeth-empty-hint = Haga clic en un diente para añadir una restauración.

## Tooth chart

restoration-crown = Corona
restoration-coping = Cofia
restoration-inlay = Inlay
restoration-onlay = Onlay
restoration-veneer = Carilla
restoration-pontic = Póntico
restoration-none = Sin restauración
chart-bridge = Puente
# Derecha e izquierda del paciente.
chart-side-right = D
chart-side-left = I
chart-tooth-hover = { $tooth } · { $kind }
chart-connect = Unir { $a }–{ $b } en un puente
chart-disconnect = Separar { $a }–{ $b }
tooth-menu-title = Diente { $tooth }
tooth-description =
    { $tooth_type ->
        [incisor] Incisivo
        [canine] Canino
        [premolar] Premolar
       *[molar] Molar
    } { $quadrant ->
        [1] superior derecho
        [2] superior izquierdo
        [3] inferior izquierdo
       *[4] inferior derecho
    }

## Case issues

issue-duplicate-tooth = El diente { $tooth } tiene más de una restauración
issue-connector-not-adjacent = El conector { $a }–{ $b } une dientes que no son contiguos
issue-connector-without-units = El conector { $a }–{ $b } necesita una corona, cofia o póntico en ambos dientes
issue-floating-pontic = El póntico { $tooth } no está unido a ninguna unidad vecina
issue-missing-jaw-scan =
    No hay escaneo de la arcada { $arch ->
        [upper] superior
       *[lower] inferior
    }, donde se restaura el diente { $tooth }

## Material

material-zirconia = Zirconio 3Y monolítico
material-zirconia-4y = Zirconio 4Y monolítico
material-zirconia-5y = Zirconio 5Y monolítico
material-lithium-disilicate = Disilicato de litio
material-printed-resin = Resina impresa (permanente)
material-pmma = PMMA (provisional)
material-wax = Cera / resina calcinable
material-cement-gap = Espacio para cemento
material-min-occlusal = Grosor oclusal mín.
material-min-wall = Grosor axial mín.
material-min-connector = Sección mín. de conector
material-more = Más

## Scans

scans-add = Añadir escaneos…
scans-drop-hint = O arrastre archivos STL, PLY u OBJ a la ventana.
scans-drop-release = Suelte para importar
scans-import-tip = Importar escaneos…
scans-empty = Aún no hay escaneos. Importe o arrastre archivos STL, PLY u OBJ.
scan-colour = Color
scan-remove = Quitar de la escena
scan-hide = Ocultar
scan-show = Mostrar
scan-loading = Cargando…
scan-opacity = Opacidad
scan-triangles = { $count } triángulos
scan-collapsed-dropped = Caras degeneradas descartadas al importar: { $count }
role-upper = Arcada superior
role-lower = Arcada inferior
role-upper-pre-op = Arcada superior (preoperatoria)
role-lower-pre-op = Arcada inferior (preoperatoria)
role-bite = Registro de mordida
role-other = Otro

## Margin step

margin-trace-note = No se encontró el margen automáticamente: haz clic en puntos a lo largo de la línea de terminación alrededor del diente y luego en el primer punto o en Cerrar margen.
margin-trace-note-kept = No se encontró todo el margen automáticamente: se conservaron {$count} puntos como inicio de tu trazado. Arrástralos o haz clic a lo largo de la línea de terminación para añadir más y luego en el primer punto o en Cerrar margen.
margin-needs-trace = necesita tu trazado
margin-close = Cerrar margen
margin-close-tip = Cerrar el contorno y guardar el margen trazado (Intro)
margin-undo-point = Deshacer punto
margin-undo-point-tip = Quitar el último punto (Ctrl+Z)
