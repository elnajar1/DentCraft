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

## Guided & Expert mode

mode-guided = Guiado
mode-expert = Experto
mode-switch-tip = Cambie entre modo Guiado y Experto. Guiado muestra cuatro etapas con una acción principal a la vez; Experto muestra todos los pasos, todos los parámetros y la selección de objetos en la vista.

## Workflow panel

guided-stage-scans = Escaneos
guided-stage-margin = Margen
guided-stage-auto = Diseño automático
guided-stage-check = Revisar y exportar
guided-stage-progress = Etapa { $current } de { $total } · { $stage }
guided-stages-complete = Las { $total } etapas completas
workflow-step-progress = Paso { $current } de { $total }
workflow-steps-complete = { $total } de { $total } pasos completos
workflow-more = Más
workflow-optional = Opcional
workflow-teeth = Dientes
workflow-back = Atrás
workflow-skip = Omitir
workflow-start = Iniciar
workflow-next = Siguiente
workflow-finish = Finalizar
workflow-all-done = Todos los pasos están completos
workflow-complete-title = Diseño completo
workflow-complete-body = Los { $total } pasos están completos u omitidos. Cambie al modo Experto para volver a un paso.
workflow-complete-body-guided = Las { $total } etapas están completas. Cambie al modo Experto para volver a cualquier paso.
workflow-scans-ready = Escaneo de arcada cargado. Revise la función de cada escaneo en Configuración del caso.
workflow-needs-jaw-scan = Importe un escaneo de arcada superior o inferior para continuar.
workflow-needs-restoration = Añada una restauración en el odontograma para continuar.
workflow-add-restoration = Añada una restauración en Configuración del caso desde la barra de herramientas.

## Automatic design

auto-design-start-guided = Diseñar automáticamente
auto-design-start-expert = Diseñar con valores predeterminados
auto-design-tip = Ejecutar eje de inserción, superficie interna, anatomía y contactos con los valores predeterminados del material
auto-design-running-guided = Diseñando automáticamente: { $stage }
auto-design-running-expert = Diseño predeterminado: { $stage }
auto-design-cancel = Cancelar
auto-design-cancel-tip = Detener el diseño automático y conservar el trabajo realizado
auto-stage-axis = Buscando eje de inserción…
auto-stage-inner = Generando superficie interna…
auto-stage-anatomy = Colocando anatomía de la corona…
auto-stage-contacts = Adaptando contactos y oclusión…

## Workflow step titles & summaries

step-title-scans = Escaneos
step-title-orient = Orientación
step-title-margin = Línea de terminación
step-title-axis = Eje de inserción
step-title-inner = Superficie interna
step-title-anatomy = Anatomía
step-title-pontic = Base del póntico
step-title-occlusion = Oclusión y contactos
step-title-connectors = Conectores
step-title-finish = Finalizar y exportar

step-summary-scans = Cargue los escaneos de la arcada, el antagonista y la mordida y asigne su función.
step-summary-orient = Defina el plano oclusal y la línea media para alinear todas las vistas.
step-summary-margin = Trace la línea de terminación de la preparación en cada troquel.
step-summary-axis = Elija el eje de inserción y revise las zonas retentivas.
step-summary-inner = Genere la superficie interna con el espacio para cemento y el sellado marginal.
step-summary-anatomy = Coloque la forma dental y ajústela al espacio y a los dientes vecinos.
step-summary-pontic = Adapte la base del póntico en su contacto con la encía.
step-summary-occlusion = Ajuste los contactos con el antagonista y los dientes vecinos.
step-summary-connectors = Revise el tamaño de los conectores entre las unidades del puente.
step-summary-finish = Revise que las coronas estén cerradas y expórtelas.

## Step controls

orient-auto = Orientar automáticamente
orient-reset = Restablecer
axis-tilt = Inclinación oclusal
axis-undercut-area = Área retentiva
axis-min-draft = Expulsividad mín.
axis-clear-note = Sin zonas retentivas dentro del margen — listo para continuar.
axis-drag-hint = Arrastre la punta de la flecha para inclinar el eje.
axis-best = Mejor eje
axis-from-view = Desde la vista
axis-margin-step = Paso de margen
inner-cement-gap = Espacio para cemento
inner-seal-gap = Espacio de sellado
inner-seal-width = Ancho del sellado
inner-transition-width = Ancho de transición
inner-reset = Restablecer al material
inner-section = Sección
inner-axis-step = Paso de eje de inserción
anatomy-width = Ancho (MD)
anatomy-depth = Profundidad (VL)
anatomy-height = Altura
anatomy-cusp-height = Altura cuspídea
anatomy-wear = Desgaste
anatomy-rotation = Rotación
anatomy-offset-mesial = Desplaz. mesial
anatomy-offset-facial = Desplaz. vestibular
anatomy-offset-occlusal = Desplaz. oclusal
anatomy-min-thickness = Grosor mín.
anatomy-thickened = Engrosado
anatomy-reset = Restablecer
anatomy-inner-step = Paso de superficie interna
pontic-base-type = Tipo de base
pontic-gingiva-clearance = Espacio gingival
pontic-target-gap = Espacio objetivo
pontic-reset = Restablecer
contact-proximal = Contacto proximal
contact-occlusal = Espacio oclusal
contact-adapt = Adaptar
contact-adapt-tip = Adaptar la corona a sus dientes vecinos y al antagonista
contact-outdated = Desactualizado — pulse Adaptar
contact-mesial = Contacto mesial
contact-distal = Contacto distal
contact-min-occlusal = Distancia oclusal mín.
contact-moved-area = Área modificada
contact-no-neighbour = sin vecino
contact-no-antagonist = sin antagonista
contact-no-antagonist-note = No hay escaneo antagonista: se omite la oclusión
contact-review = Revisar
contact-map-ref = Referencia del mapa
contact-ref-all = Todas las superficies
contact-ref-antagonist = Antagonista
contact-ref-mesial = Mesial
contact-ref-distal = Distal
contact-anatomy-step = Paso de anatomía
export-stl = Exportar STL…
export-open-folder = Abrir carpeta
export-simplify = Simplificar (error máx. 0.002 mm)
export-no-restorations = El caso no tiene restauraciones.
export-status-written = Escrito
export-status-failed = Error
export-status-ready = Listo
export-status-missing-crown = Falta la corona
margin-hint = Haga clic en la parte superior de la preparación
margin-manual-hint = Haga clic en 4–8 puntos a lo largo de la línea de terminación alrededor del diente. La línea sigue el borde entre ellos.
margin-magnetic-hint = Haga clic a lo largo de la línea de terminación: cada segmento se ajusta a la arista más marcada. Mantenga Ctrl para suspender el ajuste.
margin-drag-guide-hint = Arrastre un punto sobre la superficie. Haga clic en el escaneo para añadir un punto guía, o en la línea para añadir un control.
margin-drag-hint = Arrastre un punto sobre la superficie. Haga clic en la línea para añadir un punto; Supr elimina uno.
margin-length = Longitud
margin-waypoints =
    { $count ->
        [one] { $count } punto de trazado
       *[other] { $count } puntos de trazado
    }
margin-guides =
    { $count ->
        [one] { $count } punto guía
       *[other] { $count } puntos guía
    }
margin-magnetic-snap = Ajuste magnético
margin-shift-line = Desplazar línea
margin-magnetic-trace = Trazado magnético
margin-trace-hand = Trazar a mano
margin-detect-again = Detectar de nuevo
margin-clear = Borrar
axis-needs-margin = Trace primero la línea de terminación
inner-needs-axis = Defina primero el eje de inserción
contact-no-crown = Este diente aún no tiene corona.

## Technical term tooltips (one plain sentence each)

term-margin-line-tip = El borde del diente preparado donde la corona se une al diente.
term-insertion-axis-tip = La dirección recta en la que la corona entra sobre el diente preparado.
term-undercut-tip = Una zona cóncava de la preparación que impediría que la corona asiente por este eje.
term-draft-tip = El ángulo de convergencia de las paredes de la preparación a lo largo del eje de inserción.
term-cement-gap-tip = El espacio que se deja dentro de la corona para el cemento dental.
term-seal-tip = La banda estrecha junto al margen que ajusta de forma ceñida para evitar filtraciones.
term-antagonist-tip = El diente opuesto que muerde contra esta corona.
term-proximal-contact-tip = La fuerza con la que la corona toca los dientes vecinos a cada lado.
term-occlusal-clearance-tip = El espacio entre la superficie de mordida de la corona y el diente opuesto.
