//! The Connectors step for bridges: measures each connector's minimum cross-section area across
//! the connector region and compares it against `Material::min_connector_area`.
//!
//! Each connector reports its measured area (mm²), the material minimum (mm²), and a
//! green / amber / red state (`Ok` / `Marginal` / `BelowMinimum`). A red state is highlighted
//! with guidance to raise the connector size, and never blocks continuing through the workflow.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use dentcraft_case::{Case, Connector, Fdi, RestorationKind};
use dentcraft_design::{
    ConnectorCheck, ConnectorStatus, Crown, DesignError, check_units_connector_area,
};
use dentcraft_mesh::TriMesh;
use dentcraft_render::Overlay;
use eframe::egui;
use glam::DVec3;

use crate::i18n::{self, tr, tr_logical};
use crate::theme::Palette;
use crate::tools::rgb;

/// Actionable guidance shown on a connector that falls below the material minimum.
#[cfg(test)]
pub const RAISE_CONNECTOR_NOTE: &str =
    "Below minimum \u{2014} raise the connector size to increase its cross-section area.";
/// Gentle note shown on a connector that meets the minimum with less than 10 % margin.
#[cfg(test)]
pub const MARGINAL_CONNECTOR_NOTE: &str =
    "Close to the material minimum \u{2014} consider raising the connector size.";

/// Display state of a single connector row in the Connectors step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectorRowState {
    /// Measured minimum cross-section area compared against the material minimum.
    Measured(ConnectorStatus),
    /// Waiting for one or both abutment crowns to be built.
    Pending,
    /// One or both missing endpoints are pontics, whose geometry is not available yet.
    Unavailable,
    /// Measurement failed (for example an empty, degenerate or invalid unit mesh).
    Error,
}

/// One connector's measured cross-section row in the Connectors step card.
#[derive(Clone, Debug, PartialEq)]
pub struct ConnectorRow {
    pub connector: Connector,
    /// Measured minimum closed cross-section area in mm², or `None` when not measured.
    pub area_mm2: Option<f64>,
    /// Required minimum cross-section area from the active material, in mm².
    pub min_area_mm2: f64,
    /// Current display state: traffic-light status, pending, unavailable pontic, or error.
    pub state: ConnectorRowState,
    /// Guidance, missing-unit, pontic-availability, or measurement-error note.
    pub note: Option<String>,
    /// Closed 3D loop(s) at the bottleneck slice, drawn in the viewport during this step.
    pub min_loops: Vec<Vec<DVec3>>,
}

/// What the Connectors step's card shows.
#[derive(Clone, Debug, PartialEq)]
pub struct ConnectorsCard {
    pub material_name: String,
    pub min_area_mm2: f64,
    pub rows: Vec<ConnectorRow>,
    pub busy: Option<String>,
    pub error: Option<String>,
}

impl ConnectorsCard {
    /// True when at least one measured connector is below the material minimum (red).
    pub fn has_below_minimum(&self) -> bool {
        self.rows
            .iter()
            .any(|row| row.state == ConnectorRowState::Measured(ConnectorStatus::BelowMinimum))
    }
}

/// Colour for a connector row state in the active palette.
pub fn status_color(state: ConnectorRowState, p: &Palette) -> egui::Color32 {
    match state {
        ConnectorRowState::Measured(ConnectorStatus::Ok) => p.ok,
        ConnectorRowState::Measured(ConnectorStatus::Marginal) => p.warning,
        ConnectorRowState::Measured(ConnectorStatus::BelowMinimum) | ConnectorRowState::Error => {
            p.danger
        }
        ConnectorRowState::Pending | ConnectorRowState::Unavailable => p.text_dim,
    }
}

/// Short badge label for a connector row state.
pub fn status_label(state: ConnectorRowState) -> String {
    tr!(match state {
        ConnectorRowState::Measured(ConnectorStatus::Ok) => "connector-status-ok",
        ConnectorRowState::Measured(ConnectorStatus::Marginal) => "connector-status-marginal",
        ConnectorRowState::Measured(ConnectorStatus::BelowMinimum) => "connector-status-too-small",
        ConnectorRowState::Pending => "connector-status-pending",
        ConnectorRowState::Unavailable => "connector-status-unavailable",
        ConnectorRowState::Error => "connector-status-error",
    })
}

/// Sorts connectors along the arch for consistent display.
pub fn ordered_connectors(connectors: &[Connector]) -> Vec<Connector> {
    let mut out = connectors.to_vec();
    out.sort_by_key(|c| (c.a.arch() as u8, c.a.arch_index(), c.b.arch_index()));
    out
}

/// Combines multiple triangle meshes into one mesh by concatenating vertices and offsetting
/// triangle indices.
#[cfg(test)]
pub fn combine_meshes(meshes: &[&TriMesh]) -> TriMesh {
    let vertex_count = meshes.iter().map(|m| m.positions.len()).sum();
    let tri_count = meshes.iter().map(|m| m.triangles.len()).sum();
    let mut positions = Vec::with_capacity(vertex_count);
    let mut triangles = Vec::with_capacity(tri_count);
    for mesh in meshes {
        let base = positions.len() as u32;
        positions.extend_from_slice(&mesh.positions);
        triangles.extend(
            mesh.triangles
                .iter()
                .map(|&[a, b, c]| [a + base, b + base, c + base]),
        );
    }
    TriMesh::new(positions, triangles)
}

fn measurement_error_note(err: &DesignError) -> String {
    let detail = match err {
        DesignError::EmptyRegion => "mesh has no triangles".to_owned(),
        DesignError::DegenerateRegion => "mesh has only zero-area triangles".to_owned(),
        DesignError::InvalidMesh => {
            "mesh has invalid triangle indices or non-finite vertices".to_owned()
        }
        DesignError::InvalidAxis => "unit centres coincide or are non-finite".to_owned(),
        other => other.to_string(),
    };
    format!("Could not measure connector: {detail}. Rebuild or inspect the unit meshes.")
}

fn row_from_check(
    connector: Connector,
    min_area_mm2: f64,
    result: Result<ConnectorCheck, DesignError>,
) -> ConnectorRow {
    match result {
        Ok(check) => {
            let note = match check.status {
                ConnectorStatus::Ok => None,
                ConnectorStatus::Marginal => Some(tr_logical!("connector-marginal-note")),
                ConnectorStatus::BelowMinimum => Some(tr_logical!("connector-raise-note")),
            };
            ConnectorRow {
                connector,
                area_mm2: Some(check.area_mm2),
                min_area_mm2,
                state: ConnectorRowState::Measured(check.status),
                note,
                min_loops: check.measurement.min_slice.loops,
            }
        }
        Err(err) => ConnectorRow {
            connector,
            area_mm2: None,
            min_area_mm2,
            state: ConnectorRowState::Error,
            note: Some(measurement_error_note(&err)),
            min_loops: Vec::new(),
        },
    }
}

/// Evaluates one connector on a single merged or connected mesh between two unit centres.
#[cfg(test)]
pub fn evaluate_connector_on_mesh(
    connector: Connector,
    mesh: &TriMesh,
    center_a: DVec3,
    center_b: DVec3,
    min_area_mm2: f64,
) -> ConnectorRow {
    row_from_check(
        connector,
        min_area_mm2,
        dentcraft_design::check_connector_area(mesh, center_a, center_b, min_area_mm2),
    )
}

/// Evaluates every connector in `connectors` against `min_area_mm2` using the available unit
/// meshes and whether each endpoint is a pontic.
pub fn evaluate_connectors(
    connectors: &[Connector],
    min_area_mm2: f64,
    is_pontic: impl Fn(Fdi) -> bool,
    unit_mesh: impl Fn(Fdi) -> Option<Arc<TriMesh>>,
) -> Vec<ConnectorRow> {
    ordered_connectors(connectors)
        .into_iter()
        .map(|connector| {
            let mesh_a = unit_mesh(connector.a);
            let mesh_b = unit_mesh(connector.b);
            match (mesh_a, mesh_b) {
                (Some(a), Some(b)) => row_from_check(
                    connector,
                    min_area_mm2,
                    check_units_connector_area(&a, &b, min_area_mm2),
                ),
                (has_a, has_b) => missing_unit_row(
                    connector,
                    min_area_mm2,
                    has_a.is_some(),
                    has_b.is_some(),
                    is_pontic(connector.a),
                    is_pontic(connector.b),
                ),
            }
        })
        .collect()
}

fn missing_unit_row(
    connector: Connector,
    min_area_mm2: f64,
    has_a: bool,
    has_b: bool,
    pontic_a: bool,
    pontic_b: bool,
) -> ConnectorRow {
    let missing_pontic_a = !has_a && pontic_a;
    let missing_pontic_b = !has_b && pontic_b;
    let (state, note) = match (missing_pontic_a, missing_pontic_b, has_a, has_b) {
        (true, true, _, _) => (
            ConnectorRowState::Unavailable,
            tr_logical!(
                "connector-pontic-unavailable-both",
                a = connector.a.to_string(),
                b = connector.b.to_string()
            ),
        ),
        (true, false, _, true) => (
            ConnectorRowState::Unavailable,
            tr_logical!(
                "connector-pontic-unavailable-one",
                tooth = connector.a.to_string()
            ),
        ),
        (true, false, _, false) => (
            ConnectorRowState::Unavailable,
            tr_logical!(
                "connector-pontic-unavailable-build",
                pontic = connector.a.to_string(),
                other = connector.b.to_string()
            ),
        ),
        (false, true, true, _) => (
            ConnectorRowState::Unavailable,
            tr_logical!(
                "connector-pontic-unavailable-one",
                tooth = connector.b.to_string()
            ),
        ),
        (false, true, false, _) => (
            ConnectorRowState::Unavailable,
            tr_logical!(
                "connector-pontic-unavailable-build",
                pontic = connector.b.to_string(),
                other = connector.a.to_string()
            ),
        ),
        (false, false, false, false) => (
            ConnectorRowState::Pending,
            tr_logical!(
                "connector-pending-both",
                a = connector.a.to_string(),
                b = connector.b.to_string()
            ),
        ),
        (false, false, false, true) => (
            ConnectorRowState::Pending,
            tr_logical!("connector-pending-one", tooth = connector.a.to_string()),
        ),
        (false, false, true, false) => (
            ConnectorRowState::Pending,
            tr_logical!("connector-pending-one", tooth = connector.b.to_string()),
        ),
        (false, false, true, true) => (ConnectorRowState::Pending, String::new()),
    };
    ConnectorRow {
        connector,
        area_mm2: None,
        min_area_mm2,
        state,
        note: (!note.is_empty()).then_some(note),
        min_loops: Vec::new(),
    }
}

fn is_case_pontic(case: &Case, tooth: Fdi) -> bool {
    case.unit(tooth)
        .is_some_and(|u| u.kind == RestorationKind::Pontic)
}

#[derive(Clone)]
struct MeasureKey {
    connectors: Vec<Connector>,
    min_area_bits: u64,
    pontics: Vec<(Fdi, bool)>,
    crowns: Vec<(Fdi, Option<Arc<Crown>>)>,
}

impl PartialEq for MeasureKey {
    fn eq(&self, other: &Self) -> bool {
        self.connectors == other.connectors
            && self.min_area_bits == other.min_area_bits
            && self.pontics == other.pontics
            && self.crowns.len() == other.crowns.len()
            && self
                .crowns
                .iter()
                .zip(&other.crowns)
                .all(|((ta, ca), (tb, cb))| {
                    ta == tb
                        && match (ca, cb) {
                            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                            (None, None) => true,
                            _ => false,
                        }
                })
    }
}

struct MeasureReply {
    generation: u64,
    result: Result<Vec<ConnectorRow>, String>,
}

/// App state for the Connectors step: caches cross-section measurements on a background worker.
pub struct ConnectorsStep {
    key: Option<MeasureKey>,
    rows: Vec<ConnectorRow>,
    error: Option<String>,
    generation: u64,
    pending: Option<u64>,
    tx: Sender<MeasureReply>,
    rx: Receiver<MeasureReply>,
    repaint: Option<egui::Context>,
}

impl ConnectorsStep {
    pub fn new(repaint: Option<egui::Context>) -> Self {
        let (tx, rx) = channel();
        Self {
            key: None,
            rows: Vec::new(),
            error: None,
            generation: 0,
            pending: None,
            tx,
            rx,
            repaint,
        }
    }

    /// Forgets the open case's cached measurements.
    pub fn reset(&mut self) {
        *self = Self::new(self.repaint.take());
    }

    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }

    /// Polls background results and spawns a measurement worker when the connectors, material
    /// minimum or unit crowns changed.
    pub fn update(&mut self, case: &Case, crown: impl Fn(Fdi) -> Option<Arc<Crown>>) {
        while let Ok(reply) = self.rx.try_recv() {
            if reply.generation != self.generation {
                continue;
            }
            self.pending = None;
            match reply.result {
                Ok(rows) => {
                    self.rows = rows;
                    self.error = None;
                }
                Err(err) => {
                    self.error = Some(err);
                }
            }
        }

        let connectors = ordered_connectors(&case.connectors);
        let teeth: BTreeSet<Fdi> = connectors.iter().flat_map(|c| [c.a, c.b]).collect();
        let pontics: Vec<(Fdi, bool)> = teeth
            .iter()
            .map(|&t| (t, is_case_pontic(case, t)))
            .collect();
        let crowns: Vec<(Fdi, Option<Arc<Crown>>)> =
            teeth.into_iter().map(|t| (t, crown(t))).collect();
        let key = MeasureKey {
            connectors: connectors.clone(),
            min_area_bits: case.material.min_connector_area.to_bits(),
            pontics: pontics.clone(),
            crowns: crowns.clone(),
        };

        if self.key.as_ref() == Some(&key) {
            return;
        }
        self.key = Some(key);
        self.error = None;

        // Avoid spawning a worker when no connector has both units built yet.
        let any_pair_ready = connectors.iter().any(|c| {
            let has = |t: Fdi| {
                crowns
                    .iter()
                    .find(|(f, _)| *f == t)
                    .is_some_and(|(_, cr)| cr.is_some())
            };
            has(c.a) && has(c.b)
        });
        let min_area = case.material.min_connector_area;
        if !any_pair_ready {
            self.generation += 1;
            self.pending = None;
            self.rows = connectors
                .iter()
                .map(|&connector| {
                    let has = |t: Fdi| {
                        crowns
                            .iter()
                            .find(|(f, _)| *f == t)
                            .is_some_and(|(_, cr)| cr.is_some())
                    };
                    let pontic = |t: Fdi| pontics.iter().any(|&(f, p)| f == t && p);
                    missing_unit_row(
                        connector,
                        min_area,
                        has(connector.a),
                        has(connector.b),
                        pontic(connector.a),
                        pontic(connector.b),
                    )
                })
                .collect();
            return;
        }

        self.generation += 1;
        let generation = self.generation;
        self.pending = Some(generation);
        let tx = self.tx.clone();
        let repaint = self.repaint.clone();
        crate::crash::spawn_worker(
            "connectors",
            move || {
                evaluate_connectors(
                    &connectors,
                    min_area,
                    |tooth| pontics.iter().any(|&(f, p)| f == tooth && p),
                    |tooth| {
                        crowns
                            .iter()
                            .find(|(f, _)| *f == tooth)
                            .and_then(|(_, cr)| cr.as_ref())
                            .map(|cr| Arc::new(cr.mesh.clone()))
                    },
                )
            },
            move |result| {
                let _ = tx.send(MeasureReply { generation, result });
                if let Some(ctx) = repaint {
                    ctx.request_repaint();
                }
            },
        );
    }

    /// Builds the card shown in the floating wizard for the Connectors step.
    pub fn card(&self, case: &Case) -> ConnectorsCard {
        let rows = if self.key.is_some() {
            self.rows.clone()
        } else {
            evaluate_connectors(
                &case.connectors,
                case.material.min_connector_area,
                |t| is_case_pontic(case, t),
                |_| None,
            )
        };
        ConnectorsCard {
            material_name: i18n::material_name(&case.material),
            min_area_mm2: case.material.min_connector_area,
            rows,
            busy: self.busy().then(|| tr!("connectors-busy")),
            error: self.error.clone(),
        }
    }

    /// Viewport polylines highlighting each connector's minimum cross-section loop in its status
    /// colour (green / amber / red).
    pub fn overlays(&self, palette: &Palette) -> Vec<Overlay> {
        let mut out = Vec::new();
        for row in &self.rows {
            let color = rgb(status_color(row.state, palette));
            for loop_pts in &row.min_loops {
                if loop_pts.len() >= 3 {
                    out.push(Overlay::Polyline {
                        points: loop_pts.iter().map(|p| p.as_vec3()).collect(),
                        closed: true,
                        color,
                        width_px: 2.5,
                    });
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use std::f64::consts::{PI, TAU};

    use dentcraft_case::Material;

    use super::*;

    fn t(code: u8) -> Fdi {
        Fdi::new(code).unwrap()
    }

    fn box_mesh(min: DVec3, max: DVec3) -> TriMesh {
        let positions = (0..8)
            .map(|i| {
                DVec3::new(
                    if i & 1 == 0 { min.x } else { max.x },
                    if (i >> 1) & 1 == 0 { min.y } else { max.y },
                    if (i >> 2) & 1 == 0 { min.z } else { max.z },
                )
            })
            .collect();
        let quads = [
            [0, 2, 3, 1],
            [4, 5, 7, 6],
            [0, 1, 5, 4],
            [2, 6, 7, 3],
            [0, 4, 6, 2],
            [1, 3, 7, 5],
        ];
        let triangles = quads
            .iter()
            .flat_map(|[a, b, c, d]| [[*a, *b, *c], [*a, *c, *d]])
            .collect();
        TriMesh::new(positions, triangles)
    }

    fn cylinder_mesh(x0: f64, x1: f64, radius: f64, segments: usize) -> TriMesh {
        let mut positions = Vec::new();
        let mut triangles = Vec::new();
        positions.push(DVec3::new(x0, 0.0, 0.0));
        let r0 = 1u32;
        for i in 0..segments {
            let (s, c) = (TAU * i as f64 / segments as f64).sin_cos();
            positions.push(DVec3::new(x0, radius * c, radius * s));
        }
        let r1 = positions.len() as u32;
        for i in 0..segments {
            let (s, c) = (TAU * i as f64 / segments as f64).sin_cos();
            positions.push(DVec3::new(x1, radius * c, radius * s));
        }
        let c1 = positions.len() as u32;
        positions.push(DVec3::new(x1, 0.0, 0.0));
        let n = segments as u32;
        for i in 0..n {
            let j = (i + 1) % n;
            triangles.push([0, r0 + j, r0 + i]);
            triangles.push([r0 + i, r0 + j, r1 + j]);
            triangles.push([r0 + i, r1 + j, r1 + i]);
            triangles.push([c1, r1 + i, r1 + j]);
        }
        TriMesh::new(positions, triangles)
    }

    #[test]
    fn evaluates_green_amber_and_red_rows_with_guidance_notes() {
        let min = Material::zirconia().min_connector_area; // 9.0 mm²
        let c = Connector::new(t(14), t(15));
        let left = box_mesh(DVec3::new(-6.0, -4.0, -4.0), DVec3::new(-2.0, 4.0, 4.0));
        let right = box_mesh(DVec3::new(2.0, -4.0, -4.0), DVec3::new(6.0, 4.0, 4.0));

        // Green: r = 2.0 -> ~12.57 mm² >= 9.9 mm²
        let green_mesh = combine_meshes(&[&left, &cylinder_mesh(-2.5, 2.5, 2.0, 48), &right]);
        let green = evaluate_connector_on_mesh(
            c,
            &green_mesh,
            DVec3::new(-4.0, 0.0, 0.0),
            DVec3::new(4.0, 0.0, 0.0),
            min,
        );
        assert_eq!(
            green.state,
            ConnectorRowState::Measured(ConnectorStatus::Ok)
        );
        assert!(green.note.is_none());
        assert!((green.area_mm2.unwrap() - PI * 4.0).abs() / (PI * 4.0) < 0.02);

        // Amber: r = 1.73 -> ~9.40 mm² in [9.0, 9.9)
        let amber_mesh = combine_meshes(&[&left, &cylinder_mesh(-2.5, 2.5, 1.73, 48), &right]);
        let amber = evaluate_connector_on_mesh(
            c,
            &amber_mesh,
            DVec3::new(-4.0, 0.0, 0.0),
            DVec3::new(4.0, 0.0, 0.0),
            min,
        );
        assert_eq!(
            amber.state,
            ConnectorRowState::Measured(ConnectorStatus::Marginal)
        );
        assert_eq!(amber.note.as_deref(), Some(MARGINAL_CONNECTOR_NOTE));

        // Red: r = 1.4 -> ~6.16 mm² < 9.0 mm²
        let red_mesh = combine_meshes(&[&left, &cylinder_mesh(-2.5, 2.5, 1.4, 48), &right]);
        let red = evaluate_connector_on_mesh(
            c,
            &red_mesh,
            DVec3::new(-4.0, 0.0, 0.0),
            DVec3::new(4.0, 0.0, 0.0),
            min,
        );
        assert_eq!(
            red.state,
            ConnectorRowState::Measured(ConnectorStatus::BelowMinimum)
        );
        assert_eq!(red.note.as_deref(), Some(RAISE_CONNECTOR_NOTE));
        assert!(!red.min_loops.is_empty());
    }

    #[test]
    fn separated_unit_meshes_report_zero_area_and_missing_units_report_pending() {
        let min = Material::zirconia().min_connector_area;
        let c1 = Connector::new(t(14), t(15));
        let c2 = Connector::new(t(15), t(16));
        let m14 = Arc::new(box_mesh(
            DVec3::new(-6.0, -3.0, -3.0),
            DVec3::new(-2.0, 3.0, 3.0),
        ));
        let m15 = Arc::new(box_mesh(
            DVec3::new(2.0, -3.0, -3.0),
            DVec3::new(6.0, 3.0, 3.0),
        ));

        let rows = evaluate_connectors(
            &[c1, c2],
            min,
            |_| false,
            |tooth| match tooth.code() {
                14 => Some(m14.clone()),
                15 => Some(m15.clone()),
                _ => None,
            },
        );
        assert_eq!(rows.len(), 2);
        // Arch order: 16–15 first (arch_index 2–3), then 15–14 (arch_index 3–4).
        let row_15_16 = rows.iter().find(|r| r.connector == c2).unwrap();
        assert_eq!(row_15_16.state, ConnectorRowState::Pending);
        assert_eq!(row_15_16.area_mm2, None);
        assert!(row_15_16.note.as_deref().unwrap().contains("16"));

        let row_14_15 = rows.iter().find(|r| r.connector == c1).unwrap();
        assert_eq!(
            row_14_15.state,
            ConnectorRowState::Measured(ConnectorStatus::BelowMinimum)
        );
        assert_eq!(row_14_15.area_mm2, Some(0.0));
        assert_eq!(row_14_15.note.as_deref(), Some(RAISE_CONNECTOR_NOTE));
    }

    #[test]
    fn laterally_offset_separated_units_report_zero_area_in_step() {
        let min = Material::zirconia().min_connector_area;
        let c = Connector::new(t(14), t(15));
        // Exact failing case from review #1: 0.5 mm apart in X and laterally offset in Y so
        // their projections overlap along the centre line without ever touching.
        let m14 = Arc::new(box_mesh(
            DVec3::new(-2.5, -4.0, -4.0),
            DVec3::new(2.5, 4.0, 4.0),
        ));
        let m15 = Arc::new(box_mesh(
            DVec3::new(3.0, 0.0, -4.0),
            DVec3::new(8.0, 8.0, 4.0),
        ));

        let rows = evaluate_connectors(
            &[c],
            min,
            |_| false,
            |tooth| match tooth.code() {
                14 => Some(m14.clone()),
                15 => Some(m15.clone()),
                _ => None,
            },
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].area_mm2, Some(0.0));
        assert_eq!(
            rows[0].state,
            ConnectorRowState::Measured(ConnectorStatus::BelowMinimum)
        );
        assert_eq!(rows[0].note.as_deref(), Some(RAISE_CONNECTOR_NOTE));
    }

    #[test]
    fn pontic_bridge_reports_unavailable_geometry_instead_of_build_prompt() {
        let mut case = Case::new("bridge-14-15-16");
        case.set_unit(t(14), RestorationKind::Crown);
        case.set_unit(t(15), RestorationKind::Pontic);
        case.set_unit(t(16), RestorationKind::Crown);

        let crown_14 = Arc::new(box_mesh(
            DVec3::new(-8.0, -3.0, -3.0),
            DVec3::new(-4.0, 3.0, 3.0),
        ));
        let crown_16 = Arc::new(box_mesh(
            DVec3::new(4.0, -3.0, -3.0),
            DVec3::new(8.0, 3.0, 3.0),
        ));

        let rows = evaluate_connectors(
            &case.connectors,
            case.material.min_connector_area,
            |tooth| is_case_pontic(&case, tooth),
            |tooth| match tooth.code() {
                14 => Some(crown_14.clone()),
                16 => Some(crown_16.clone()),
                _ => None,
            },
        );
        assert_eq!(rows.len(), 2);
        for row in &rows {
            assert_eq!(row.state, ConnectorRowState::Unavailable);
            assert_eq!(status_label(row.state), "Unavailable");
            assert_eq!(row.area_mm2, None);
            let note = row.note.as_deref().unwrap();
            assert!(
                note.contains("Pontic geometry") && note.contains("not available yet"),
                "unexpected pontic note: {note}"
            );
            assert!(
                !note.contains("Build unit 15"),
                "must not tell the user to build a pontic: {note}"
            );
        }

        // Also check through ConnectorsStep::update when no pair is built yet.
        let mut step = ConnectorsStep::new(None);
        step.update(&case, |_| None);
        let card = step.card(&case);
        assert!(!card.has_below_minimum());
        assert_eq!(card.rows.len(), 2);
        for row in &card.rows {
            assert_eq!(row.state, ConnectorRowState::Unavailable);
            let note = row.note.as_deref().unwrap();
            assert!(note.contains("Pontic geometry"));
            assert!(!note.contains("Build unit 15"));
        }
    }

    #[test]
    fn measurement_errors_report_error_state_instead_of_undersized() {
        let min = Material::zirconia().min_connector_area;
        let c = Connector::new(t(14), t(15));
        let valid = Arc::new(box_mesh(
            DVec3::new(2.0, -3.0, -3.0),
            DVec3::new(6.0, 3.0, 3.0),
        ));
        let empty = Arc::new(TriMesh::default());
        let degenerate = Arc::new(TriMesh::new(
            vec![DVec3::ZERO, DVec3::X, DVec3::X * 2.0],
            vec![[0, 1, 2]],
        ));
        let bad_idx = Arc::new(TriMesh::new(
            vec![DVec3::ZERO, DVec3::X, DVec3::Y],
            vec![[0, 1, 99]],
        ));
        let bad_pos = Arc::new(TriMesh::new(
            vec![DVec3::NAN, DVec3::X, DVec3::Y],
            vec![[0, 1, 2]],
        ));

        for (label, broken) in [
            ("empty", empty),
            ("degenerate", degenerate),
            ("bad_idx", bad_idx),
            ("bad_pos", bad_pos),
        ] {
            // Single-mesh path.
            let direct = evaluate_connector_on_mesh(
                c,
                &broken,
                DVec3::new(-4.0, 0.0, 0.0),
                DVec3::new(4.0, 0.0, 0.0),
                min,
            );
            assert_eq!(direct.state, ConnectorRowState::Error, "{label} direct");
            assert_eq!(direct.area_mm2, None, "{label} direct area");
            assert_eq!(status_label(direct.state), "Error");
            let note = direct.note.as_deref().unwrap();
            assert!(
                note.contains("Could not measure connector"),
                "{label} direct note: {note}"
            );
            assert_ne!(note, RAISE_CONNECTOR_NOTE);

            // Two-unit step path.
            let rows = evaluate_connectors(
                &[c],
                min,
                |_| false,
                |tooth| match tooth.code() {
                    14 => Some(broken.clone()),
                    15 => Some(valid.clone()),
                    _ => None,
                },
            );
            assert_eq!(rows[0].state, ConnectorRowState::Error, "{label} step");
            assert_eq!(rows[0].area_mm2, None, "{label} step area");
            let step_note = rows[0].note.as_deref().unwrap();
            assert!(
                step_note.contains("Could not measure connector"),
                "{label} step note: {step_note}"
            );
            assert_ne!(step_note, RAISE_CONNECTOR_NOTE);

            let card = ConnectorsCard {
                material_name: "Zirconia".to_owned(),
                min_area_mm2: min,
                rows,
                busy: None,
                error: None,
            };
            assert!(
                !card.has_below_minimum(),
                "{label}: measurement error must not show undersized-connector banner"
            );
        }
    }
}
