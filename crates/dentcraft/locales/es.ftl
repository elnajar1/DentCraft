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
undo-tip = Deshacer { $action }  (Ctrl+Z)
undo-empty = Nada que deshacer
redo-tip = Rehacer { $action }  (Ctrl+Y)
redo-empty = Nada que rehacer
case-not-saved = Aún no guardado
case-unsaved = Sin guardar
theme-toggle-tip = Cambiar entre tema oscuro y claro
language-tip = Idioma de la interfaz
help-menu = Ayuda
help-menu-tip = Acerca de DentCraft y actualizaciones
help-about = Acerca de DentCraft…
help-check-updates = Buscar actualizaciones

## View menu and view names

view-label = Vista
view-tip = Vista de cámara
view-custom = Personalizada
view-occlusal = Oclusal
view-facial = Vestibular
view-lingual = Lingual
view-left = Izquierda
view-right = Derecha
view-bottom = Inferior
view-preset-tip = Vista { $view }  ({ $key })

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

## Dialogs, viewport and status bar

viewport-drop-title = Arrastre escaneos STL, PLY u OBJ aquí
viewport-drop-subtitle = Arcadas superior e inferior, registros de mordida y escaneos preoperatorios
viewport-no-gpu = Vista 3D no disponible: no se encontró una GPU compatible
toast-dismiss = Cerrar
discard-title = ¿Descartar los cambios sin guardar?
discard-body-new = “{ $name }” tiene cambios sin guardar. Se perderán al iniciar un caso nuevo.
discard-body-open = “{ $name }” tiene cambios sin guardar. Se perderán al abrir otro caso.
discard-confirm = Descartar cambios
discard-cancel = Seguir editando
close-title = ¿Guardar los cambios en “{ $name }” antes de cerrar?
close-body = El caso tiene cambios sin guardar. Se perderán si cierra sin guardar.
close-dont-save = No guardar
recovery-title = DentCraft se cerró de forma inesperada.
recovery-prompt = ¿Restaurar su último caso sin guardar (guardado a las { $time })?
recovery-restore = Restaurar
recovery-discard = Descartar
action-ok = Aceptar
status-hover-hint = Pase el cursor sobre un escaneo para medir su posición
status-frame-ms = fotograma { $ms } ms
status-objects =
    { $count ->
        [one] { $count } objeto
       *[other] { $count } objetos
    }

## Toolbar, workspace and scene menus

toolbar-new-tip = Nuevo caso: iniciar un caso vacío
toolbar-open-tip = Abrir: un caso .dentcraft y sus escaneos
toolbar-save-to-tip = Guardar en { $path }
toolbar-save-tip = Guardar el caso como un archivo .dentcraft
toolbar-import-tip = Importar escaneos: añadir archivos STL, PLY u OBJ al caso
toolbar-case-setup-tip = Configuración del caso: dientes y restauraciones, material y escaneos
toolbar-design = Diseño
toolbar-design-tip = Pasos del flujo de trabajo y herramientas de diseño
toolbar-tools = Útiles
toolbar-tools-tip = Medición, encuadre, mapas de color y visibilidad de escaneos
toolbar-maps = Mapas
toolbar-maps-tip = Mapas de color en la vista: grosor de pared, contactos proximales y espacio oclusal
design-back-tip = Volver a abrir el paso anterior
design-next-tip = Completar este paso
design-skip-tip = Omitir este paso
design-skip-disabled = Solo se pueden omitir los pasos opcionales
design-esc-leaves = Esc sale
design-orient = Orientar
design-orient-tip = Hallar el plano oclusal y la línea media de la arcada
design-orient-disabled = El caso no tiene paso de Orientación
design-margin = Margen
design-margin-tip = Trazar la línea de terminación en el diente actual
design-margin-disabled = No hay corona, cofia, inlay, onlay ni carilla en el caso
design-axis-tip = Definir el eje de inserción del diente actual
design-axis-disabled = El caso no tiene paso de Eje de inserción
design-inner-tip = Generar la superficie interna del diente actual
design-inner-disabled = El caso no tiene paso de Superficie interna
design-anatomy-tip = Colocar y dar forma a la corona del diente actual
design-anatomy-disabled = El caso no tiene paso de Anatomía
design-pontic-tip = Dar forma al póntico donde se une a la encía
design-pontic-disabled = No hay póntico en el caso
design-contacts = Contactos
design-contacts-tip = Adaptar la corona a sus dientes vecinos y al antagonista
design-contacts-disabled = El caso no tiene paso de Oclusión y contactos
design-export = Exportar STL
design-export-tip = Guardar las coronas terminadas como archivos STL
tools-measure = Medir
tools-measure-tip = Medir entre dos puntos en los escaneos  (Esc o Supr borra)
tools-fit-all = Encuadrar todo
tools-fit-all-tip = Encuadrar la escena en la vista  (F fuera de los pasos por diente o doble clic)
tools-fit-tooth = Encuadrar diente
tools-fit-tooth-tip = Encuadrar el diente en diseño  (F)
tools-fit-tooth-disabled = Disponible en los pasos por diente
tools-show-upper = Mostrar arcada superior
tools-show-upper-tip = Mostrar u ocultar los escaneos de la arcada superior
tools-show-upper-disabled = No hay escaneo de arcada superior en el caso
tools-show-lower = Mostrar arcada inferior
tools-show-lower-tip = Mostrar u ocultar los escaneos de la arcada inferior
tools-show-lower-disabled = No hay escaneo de arcada inferior en el caso
maps-disabled = Disponible desde el paso de Anatomía una vez generada una corona
map-thickness = Grosor de pared
map-contacts = Contactos proximales
map-occlusion = Espacio oclusal
map-thickness-tip = Grosor de pared entre la superficie externa e interna de la corona (en rojo bajo el mínimo)
map-contacts-tip = Distancia con signo desde la corona a los dientes vecinos mesial y distal
map-occlusion-tip = Espacio oclusal con signo desde la corona al antagonista
map-hide = Ocultar mapa de color
map-hide-tip = Desactivar el mapa de color activo
map-status-computing = Calculando mapa de color…
map-status-no-crown = Aún no se ha generado ninguna corona
map-status-no-inner = Superficie interna no disponible
map-status-no-neighbour = No hay superficie vecina cerca de la corona
map-status-no-antagonist = No hay escaneo de la arcada antagonista
map-min-range = Mín. { $min }–{ $max } mm
map-min-single = Mín. { $val } mm
map-min-tip = El rojo marca las zonas por debajo del grosor requerido (rampa cervical 0.08 mm, pared { $wall } mm, oclusal { $occlusal } mm)
map-readout-thickness = Grosor { $value } mm
map-readout-thickness-tooth = { $tooth } · Grosor { $value } mm
map-readout-thickness-below = Grosor { $value } mm (< { $min } mm mín.)
map-readout-thickness-below-tooth = { $tooth } · Grosor { $value } mm (< { $min } mm mín.)
map-readout-thickness-none = Grosor —
map-readout-thickness-none-tooth = { $tooth } · Grosor —
map-readout-contact = Contacto { $value } mm
map-readout-contact-tooth = { $tooth } · Contacto { $value } mm
map-readout-no-neighbour = Sin vecino
map-readout-no-neighbour-tooth = { $tooth } · Sin vecino
map-readout-occlusion = Oclusión { $value } mm
map-readout-occlusion-tooth = { $tooth } · Oclusión { $value } mm
map-readout-no-antagonist = Sin antagonista
map-readout-no-antagonist-tooth = { $tooth } · Sin antagonista
workspace-switcher-tip = Espacio de trabajo: { $title }. Cambiar espacio de trabajo
workspace-heading = ESPACIO DE TRABAJO
workspace-footer = Cada espacio de trabajo opera sobre el mismo caso, escaneos y dientes; solo cambia la barra de herramientas. Los espacios planeados están en la hoja de ruta.
workspace-status-current = Actual
workspace-status-available = Disponible
workspace-status-planned = Planeado
workspace-crown-bridge = Coronas y puentes
workspace-crown-bridge-desc = Coronas, puentes, inlays, onlays y carillas sobre dientes preparados
workspace-model-builder = Modelos
workspace-model-builder-desc = Modelos imprimibles con bases, troqueles y etiquetas
workspace-implant = Implantes
workspace-implant-desc = Pilares personalizados, coronas atornilladas y barras
workspace-splint = Férulas
workspace-splint-desc = Placas miorrelajantes y férulas oclusales
workspace-denture = Prótesis
workspace-denture-desc = Prótesis totales y parciales
workspace-smile-design = Diseño de sonrisa
workspace-smile-design-desc = Vistas previas de sonrisa y maquetas a partir de fotos
workspace-tabs-crown-bridge = Archivo · Diseño · Útiles · Vistas
expert-pin = Fijar
expert-pin-tip = Mantener abierta la barra de Experto
context-fit-view = Encuadrar vista
context-fit-tooth = Encuadrar diente actual
selection-count = { $count } seleccionados
selection-fit = Encuadrar selección
selection-hide = Ocultar selección
selection-clear = Limpiar selección
selection-edit-tooth = Editar diente { $tooth }
selection-copy-settings = Copiar ajustes de { $source } a { $count } dientes seleccionados
selection-copy-settings-tip = Copia los ajustes de este paso y luego revise los dientes modificados con Siguiente. Anatomía conserva la posición de cada diente. Deshacer revierte todo el grupo.

## Objects panel

objects-title = Objetos
objects-show-all = Mostrar todo
objects-show-all-tip = Mostrar todos los objetos
objects-auto-hide = Ocultar arcada opuesta por detrás
objects-auto-hide-tip = Ocultar la arcada opuesta al mirarla desde atrás
objects-empty = Aún no hay escaneos. Impórtelos o arrastre archivos STL, PLY u OBJ aquí.
objects-hidden = Ocultos ({ $count })
objects-hide-group = Ocultar el grupo
objects-show-group = Mostrar el grupo
objects-transparency-tip = Clic derecho para la transparencia del grupo
objects-group-transparency = Transparencia de { $group }
part-margins = Márgenes
part-inners = Superficies internas
part-crowns = Coronas
part-margin-item = Margen { $tooth }
part-inner-item = Superficie interna { $tooth }
part-crown-item = Corona { $tooth }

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
margin-busy-preparing = Preparando escaneo…
margin-busy-tracing = Trazando margen…
margin-fallback-note = Revise este margen: se encontró con una búsqueda alternativa y podría quedar por encima de la línea de terminación.
margin-err-unusable = No se puede trazar este escaneo: no tiene superficie utilizable aquí. Revise el escaneo o vuelva a cargarlo.
margin-err-guide = No se pudo incluir ese punto guía. Haga clic más cerca de la línea de terminación o arrastre un control.
margin-err-trace = No se pudo trazar el margen por estos puntos. Mueva los controles sobre la línea de terminación o pulse Detectar de nuevo.
margin-bubble-section = Sección · { $span } mm
margin-bubble-free = Libre (Ctrl)
margin-bubble-snap = Ajuste
margin-magnetic-snap-tip = Ajustar cada segmento trazado a la arista de mayor curvatura cercana (mantenga Ctrl para suspender)
margin-cancel-tip = Descartar el trazado (Esc)
margin-magnetic-trace-tip = Trazar segmentos que se ajustan a la arista más marcada (mantenga Ctrl para suspender)
margin-trace-hand-tip = Haga clic en puntos a lo largo de la línea de terminación; la línea sigue el borde entre ellos
margin-detect-again-tip = Proponer de nuevo el margen desde el último clic
margin-clear-tip = Borrar el margen de este diente
margin-nudge-down-tip = Bajar todo el margen 0.05 mm (-)
margin-nudge-up-tip = Subir todo el margen 0.05 mm (+)

## Errors and next actions

error-no-margin-there = No se encontró ninguna línea de terminación en ese punto. Haga clic más cerca de la línea de terminación o trácela a mano.
error-scan-unloaded = El escaneo ya no está en la escena. Impórtelo de nuevo e inténtelo otra vez.
error-no-jaw-orient = No hay ningún escaneo de arcada para orientar. Importe un escaneo de arcada superior o inferior e inténtelo de nuevo.
error-no-preparation = No se encontró la preparación dentro del margen. Compruebe que el margen rodee el diente preparado o vuélvalo a trazar.
error-no-jaw-tooth = Ningún escaneo de arcada cubre este diente. Importe el escaneo correspondiente o asigne su función en Configuración del caso.
error-scan-unusable = No se pudo usar este escaneo ({ $reason }). Vuelva a importarlo o pruebe con otro escaneo.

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
chip-hover = { $tooth } · { $kind }
chip-hover-margin-done = { $tooth } · { $kind } · margen listo
chip-hover-axis-done = { $tooth } · { $kind } · eje definido
chip-hover-inner-done = { $tooth } · { $kind } · superficie interna generada
chip-hover-anatomy-done = { $tooth } · { $kind } · corona generada
chip-hover-contacts-done = { $tooth } · { $kind } · contactos listos
chip-hover-done = { $tooth } · { $kind } · listo
chip-hover-needs-trace = { $tooth } · { $kind } · necesita su trazado
step-apply-other-teeth = Aplicar a otros { $count } dientes
step-apply-other-teeth-tip = Copia { $what } del diente actual y luego revise los dientes modificados con Siguiente. Deshacer revierte todo el grupo.
step-params-inner = ajustes de superficie interna
step-params-anatomy = forma anatómica (conservando la posición de cada diente)
step-params-pontic = ajustes de base del póntico
step-params-contacts = objetivos de contacto
step-params-default = ajustes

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
step-title-sculpt = Esculpir
step-title-connectors = Conectores
step-title-thickness = Grosor mínimo
step-title-finish = Finalizar y exportar

step-summary-scans = Cargue los escaneos de la arcada, el antagonista y la mordida y asigne su función.
step-summary-orient = Defina el plano oclusal y la línea media para alinear todas las vistas.
step-summary-margin = Trace la línea de terminación de la preparación en cada troquel.
step-summary-axis = Elija el eje de inserción y revise las zonas retentivas.
step-summary-inner = Genere la superficie interna con el espacio para cemento y el sellado marginal.
step-summary-anatomy = Coloque la forma dental y ajústela al espacio y a los dientes vecinos.
step-summary-pontic = Adapte la base del póntico en su contacto con la encía.
step-summary-occlusion = Ajuste los contactos con el antagonista y los dientes vecinos.
step-summary-sculpt = Perfeccione la forma con herramientas de modelado libre.
step-summary-connectors = Revise el tamaño de los conectores entre las unidades del puente.
step-summary-thickness = Revise y corrija el grosor mínimo del material.
step-summary-finish = Revise que las coronas estén cerradas y expórtelas.

## Step controls

orient-auto = Orientar automáticamente
orient-auto-tip = Hallar el plano oclusal y la línea media a partir del escaneo de la arcada
orient-reset = Restablecer
orient-reset-tip = Quitar la orientación
orient-busy = Buscando el plano oclusal…
orient-hint-framed = Flecha azul: dirección oclusal. Flecha roja: hacia los dientes anteriores.
orient-hint-unframed = Halle el plano oclusal y la línea media de la arcada para alinear todas las vistas.
orient-estimated-note = Frente de la arcada estimado — revise la vista y pulse Restablecer si es incorrecto
axis-tilt = Inclinación oclusal
axis-undercut-area = Área retentiva
axis-min-draft = Expulsividad mín.
axis-clear-note = Sin zonas retentivas dentro del margen — listo para continuar.
axis-drag-hint = Arrastre la punta de la flecha para inclinar el eje.
axis-best = Mejor eje
axis-best-tip = Buscar el eje con menos retención y mayor expulsividad
axis-from-view = Desde la vista
axis-from-view-tip = Insertar según la dirección actual de la vista
axis-margin-step = Paso de margen
axis-busy-prep = Buscando la preparación…
axis-busy-undercuts = Calculando zonas retentivas…
axis-bridge-common = Un eje para el puente ({ $count } pilares)
axis-bridge-common-tip = Compartir un eje de inserción entre todos los pilares (desmarque para fresado de 5 ejes o impresión)
axis-undercut-legend = Retención 0 – { $max } mm
inner-cement-gap = Espacio para cemento
inner-seal-gap = Espacio de sellado
inner-seal-width = Ancho del sellado
inner-transition-width = Ancho de transición
inner-param-overridden = • { $param }
inner-reset-param-tip = Restablecer { $param } al valor del material
inner-reset = Restablecer al material
inner-reset-tip = Usar el espacio para cemento y el sellado del material
inner-section = Sección
inner-section-tip = Cortar la vista por la preparación a lo largo del eje
inner-axis-step = Paso de eje de inserción
inner-axis-step-tip = Abrir el paso de Eje de inserción en este diente
inner-busy = Calculando superficie interna…
anatomy-width = Ancho (MD)
anatomy-depth = Profundidad (VL)
anatomy-height = Altura
anatomy-cusp-height = Altura cuspídea
anatomy-wear = Desgaste
anatomy-rotation = Rotación
anatomy-offset-mesial = Desplaz. mesial
anatomy-offset-facial = Desplaz. vestibular
anatomy-offset-occlusal = Desplaz. oclusal
anatomy-dir-distal = Distal
anatomy-dir-mesial = Mesial
anatomy-dir-lingual = Lingual
anatomy-dir-facial = Vestibular
anatomy-dir-cervical = Cervical
anatomy-dir-occlusal = Oclusal
anatomy-nudge-tip = { $direction } { $step } mm
anatomy-min-thickness = Grosor mín.
anatomy-thickened = Engrosado
anatomy-reset = Restablecer
anatomy-reset-tip = Volver a la forma de la biblioteca y la colocación automática
anatomy-inner-step = Paso de superficie interna
anatomy-inner-step-tip = Abrir el paso de Superficie interna en este diente
anatomy-busy = Generando corona…
anatomy-crowns-from = Coronas de: { $library }
anatomy-pontic-note = Los pónticos llegan con los puentes
pontic-base-type = Tipo de base
pontic-kind-ovate = Ovoide
pontic-kind-ridge-lap = Silla de montar modificada
pontic-kind-sanitary = Higiénico
pontic-hint-ovate = Base convexa que asienta suavemente sobre el reborde.
pontic-hint-ridge-lap = Contacta la vertiente vestibular del reborde; aliviado por lingual para el hilo dental.
pontic-hint-sanitary = Espacio higiénico de ~2 mm sobre el reborde para facilitar la limpieza.
pontic-gingiva-clearance = Espacio gingival
pontic-clearance-tip = Distancia con signo a la encía: negativo presiona ligeramente el tejido, positivo deja espacio
pontic-target-gap = Espacio objetivo
pontic-underside-mean = Media inferior
pontic-contact-mean = Media de contacto
pontic-min-distance = Distancia mín.
pontic-shortfall = Déficit: { $amount } mm por debajo del objetivo
pontic-reset = Restablecer
pontic-reset-tip = Volver al tipo de base predeterminado y 0.00 mm de espacio
pontic-needs-jaw-scan = Cargue un escaneo de esta arcada para dar forma a la base del póntico.
pontic-busy = Modelando base del póntico…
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
contact-review-value = Revisar · { $value }
contact-review-tip = La distancia medida está fuera del objetivo elegido. Inspeccione esta superficie en el mapa de distancias.
contact-map-ref = Referencia del mapa
contact-ref-all = Todas las superficies
contact-ref-antagonist = Antagonista
contact-ref-mesial = Mesial
contact-ref-distal = Distal
contact-anatomy-step = Paso de anatomía
contact-thin-warning = La oclusión requiere una corona más delgada de lo que permite el material — reduzca el contacto antagonista o ajuste la preparación
contact-fold-note = La adaptación de contactos plegaría la corona — se conserva la corona original; inspeccione el mapa de distancias.
contact-no-reference = No hay superficie de referencia cerca de esta corona
contact-distance-legend = Distancia { $min } – { $max } mm
contacts-busy-adapting = Adaptando corona…
contacts-busy-measuring = Midiendo distancias…
connectors-busy = Midiendo…
connectors-material-min = Mínimo del material
connectors-empty = No hay conectores definidos en este caso.
connectors-row-title = Conector { $a }–{ $b }
connectors-min-area = Área mín.
connectors-min-area-value = (mín. { $area } mm²)
connector-status-ok = Correcto
connector-status-marginal = Límite
connector-status-too-small = Muy pequeño
connector-status-pending = Pendiente
connector-status-unavailable = No disponible
connector-status-error = Error
connector-raise-note = Por debajo del mínimo — aumente el tamaño del conector para incrementar su sección.
connector-marginal-note = Cerca del mínimo del material — considere aumentar el tamaño del conector.
connector-red-summary = Uno o más conectores están por debajo del mínimo del material. Aumente el tamaño del conector para corregirlo; aún puede continuar.
connector-pontic-unavailable-both = La geometría del póntico para las unidades { $a } y { $b } aún no está disponible.
connector-pontic-unavailable-one = La geometría del póntico para la unidad { $tooth } aún no está disponible.
connector-pontic-unavailable-build = La geometría del póntico para la unidad { $pontic } aún no está disponible; genere primero la unidad { $other }.
connector-pending-both = Genere primero las unidades { $a } y { $b } para medir.
connector-pending-one = Genere primero la unidad { $tooth } para medir.
export-stl = Exportar STL…
export-stl-tip = Elegir una carpeta y guardar un STL por corona
export-stl-disabled = Aún no se ha generado ninguna corona
export-zip = Exportar ZIP…
export-zip-tip = Guardar un STL por unidad y metadatos JSON abiertos en un archivo ZIP
export-multi-zip = ZIP de varios casos…
export-multi-zip-tip = Empaquetar uno o más casos .dentcraft listos en un solo archivo ZIP
export-open-folder = Abrir carpeta
export-open-folder-tip = Mostrar los archivos en el explorador de archivos
export-simplify = Simplificar (error máx. 0.002 mm)
export-simplify-tip = Menos triángulos; el margen permanece exactamente en su lugar
export-axis-z = Alinear eje de inserción a +Z (CAM)
export-axis-z-tip = Rotar las mallas exportadas para que el eje de inserción sea +Z (0, 0, 1) para CAM
export-warning = Advertencia: { $warning }
export-open-case-left-out = Se omitió el archivo del caso abierto: el caso abierto ya está en el ZIP
export-no-restorations = El caso no tiene restauraciones.
export-status-written = Escrito
export-status-failed = Error
export-status-ready = Listo
export-status-missing-crown = Falta la corona
export-row-title = { $tooth } { $kind }
export-crown-info = { $triangles } triángulos · mín. { $thickness } mm
export-crown-written = { $triangles } triángulos escritos · { $size }
export-anatomy-tip = Genere la corona de este diente en el paso de Anatomía
export-starting = Iniciando exportación…
export-simplifying = Simplificando { $tooth }… { $current }/{ $total }
export-writing = Escribiendo { $tooth }… { $current }/{ $total }
export-preparing-cases = Preparando casos…
export-preparing-case = Preparando { $name }…
export-building-case = Generando { $name }… { $current }/{ $total }
export-packaging-zip = Empaquetando ZIP…
export-writing-zip = Escribiendo ZIP…
export-simplify-failed = Error al simplificar: { $reason }
export-write-failed = Error al escribir: { $reason }
export-zip-failed = Error al exportar ZIP: { $reason }
export-summary =
    { $files ->
        [one] Se escribió { $files } archivo, { $size }
       *[other] Se escribieron { $files } archivos, { $size }
    }
export-summary-failed =
    { $files ->
        [one] Se escribió { $files } archivo, { $size } · { $failed } falló
       *[other] Se escribieron { $files } archivos, { $size } · { $failed } fallaron
    }
export-zip-summary =
    { $files ->
        [one] Se escribió { $name } ({ $files } malla, { $size })
       *[other] Se escribió { $name } ({ $files } mallas, { $size })
    }
export-zip-summary-failed =
    { $files ->
        [one] Se escribió { $name } ({ $files } malla, { $size }) · { $failed } falló
       *[other] Se escribió { $name } ({ $files } mallas, { $size }) · { $failed } fallaron
    }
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
