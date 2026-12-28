//! A design case: which teeth get which restoration, the scans they are designed on, and the
//! material that sets the design limits.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{Design, Fdi, InvalidMaterial, Material};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RestorationKind {
    /// Full anatomic crown on a prepared tooth.
    Crown,
    /// Reduced framework of even thickness, to be veneered.
    Coping,
    Inlay,
    Onlay,
    Veneer,
    /// Replacement tooth carried by its bridge neighbours.
    Pontic,
}

impl RestorationKind {
    pub const ALL: [RestorationKind; 6] = [
        Self::Crown,
        Self::Coping,
        Self::Inlay,
        Self::Onlay,
        Self::Veneer,
        Self::Pontic,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Crown => "Crown",
            Self::Coping => "Coping",
            Self::Inlay => "Inlay",
            Self::Onlay => "Onlay",
            Self::Veneer => "Veneer",
            Self::Pontic => "Pontic",
        }
    }

    /// Whether the unit sits on a prepared tooth (and so needs a margin line).
    pub fn has_preparation(self) -> bool {
        self != Self::Pontic
    }

    /// Whether the unit can be part of a bridge.
    pub fn can_connect(self) -> bool {
        matches!(self, Self::Crown | Self::Coping | Self::Pontic)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unit {
    pub tooth: Fdi,
    pub kind: RestorationKind,
}

/// A connector joins two neighbouring units into a bridge. Stored with `a < b`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Connector {
    pub a: Fdi,
    pub b: Fdi,
}

impl Connector {
    pub fn new(x: Fdi, y: Fdi) -> Self {
        if x.arch_index() <= y.arch_index() {
            Self { a: x, b: y }
        } else {
            Self { a: y, b: x }
        }
    }

    pub fn touches(&self, tooth: Fdi) -> bool {
        self.a == tooth || self.b == tooth
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScanRole {
    /// Upper jaw as it is now (with preparations, if any).
    Upper,
    Lower,
    /// Jaw scans taken before preparation, used as a shape reference.
    UpperPreOp,
    LowerPreOp,
    /// Buccal bite scan that places the two jaws relative to each other.
    Bite,
    Other,
}

impl ScanRole {
    pub const ALL: [ScanRole; 6] = [
        Self::Upper,
        Self::Lower,
        Self::UpperPreOp,
        Self::LowerPreOp,
        Self::Bite,
        Self::Other,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Upper => "Upper jaw",
            Self::Lower => "Lower jaw",
            Self::UpperPreOp => "Upper jaw (pre-op)",
            Self::LowerPreOp => "Lower jaw (pre-op)",
            Self::Bite => "Bite registration",
            Self::Other => "Other",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Scan {
    pub role: ScanRole,
    /// Path of the mesh file, relative to the case file when saved next to it.
    pub file: PathBuf,
}

/// An export the user accepted despite a failing quality check, kept in the case as a record.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct QualityOverride {
    pub tooth: Fdi,
    /// The check's snake_case key, e.g. `min_thickness`.
    pub check: String,
    pub measured: f64,
    /// The message the user was shown when accepting.
    pub message: String,
    /// When the override was accepted, in seconds since the Unix epoch.
    pub time_unix_s: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Case {
    pub name: String,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub units: Vec<Unit>,
    #[serde(default)]
    pub connectors: Vec<Connector>,
    #[serde(default)]
    pub scans: Vec<Scan>,
    #[serde(default)]
    pub material: Material,
    /// The user's design decisions (file version 2 and later).
    #[serde(default, skip_serializing_if = "Design::is_empty")]
    pub design: Design,
    /// Failing quality checks the user accepted when exporting anyway.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub quality_overrides: Vec<QualityOverride>,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CaseIssue {
    #[error("tooth {0} has more than one restoration")]
    DuplicateTooth(Fdi),
    #[error("connector {0}–{1} joins teeth that are not neighbours")]
    ConnectorNotAdjacent(Fdi, Fdi),
    #[error("connector {0}–{1} needs a crown, coping or pontic on both teeth")]
    ConnectorWithoutUnits(Fdi, Fdi),
    #[error("pontic {0} is not connected to a neighbouring unit")]
    FloatingPontic(Fdi),
    #[error("no scan for the {0} arch, where tooth {1} is restored")]
    MissingJawScan(&'static str, Fdi),
}

/// A change [`Case::repair`] made to a hand-edited, old or damaged case so it opens cleanly.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CaseRepair {
    #[error("removed a second restoration on tooth {0}")]
    DuplicateUnit(Fdi),
    #[error("removed connector {0}–{1}, which cannot join those teeth")]
    Connector(Fdi, Fdi),
    #[error("cleared the margin of tooth {0}, which had fewer than 3 valid points")]
    Margin(Fdi),
    #[error("cleared the insertion axis of tooth {0}, which was zero or invalid")]
    InsertionAxis(Fdi),
}

impl CaseRepair {
    /// One note for the user listing `repairs` ("Opened with 2 fixes: ..."), or `None` when the
    /// case needed none.
    pub fn note(repairs: &[CaseRepair]) -> Option<String> {
        if repairs.is_empty() {
            return None;
        }
        let list: Vec<String> = repairs.iter().map(ToString::to_string).collect();
        let fixes = if repairs.len() == 1 { "fix" } else { "fixes" };
        Some(format!(
            "Opened with {} {fixes}: {}",
            repairs.len(),
            list.join("; ")
        ))
    }
}

impl Case {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            notes: String::new(),
            units: Vec::new(),
            connectors: Vec::new(),
            scans: Vec::new(),
            material: Material::default(),
            design: Design::default(),
            quality_overrides: Vec::new(),
        }
    }

    pub fn unit(&self, tooth: Fdi) -> Option<&Unit> {
        self.units.iter().find(|u| u.tooth == tooth)
    }

    /// Sets or replaces the restoration on a tooth. Connectors that no longer fit are dropped.
    /// Setting a pontic automatically connects it to adjacent connectable units; setting a
    /// connectable unit next to an existing pontic connects them too.
    pub fn set_unit(&mut self, tooth: Fdi, kind: RestorationKind) {
        match self.units.iter_mut().find(|u| u.tooth == tooth) {
            Some(unit) => unit.kind = kind,
            None => self.units.push(Unit { tooth, kind }),
        }
        if !kind.can_connect() {
            self.connectors.retain(|c| !c.touches(tooth));
            return;
        }
        let neighbours: Vec<Fdi> = self
            .units
            .iter()
            .filter(|u| u.tooth != tooth && u.tooth.is_adjacent(tooth) && u.kind.can_connect())
            .filter(|u| kind == RestorationKind::Pontic || u.kind == RestorationKind::Pontic)
            .map(|u| u.tooth)
            .collect();
        for neighbour in neighbours {
            self.set_connected(tooth, neighbour, true);
        }
    }

    pub fn remove_unit(&mut self, tooth: Fdi) {
        self.units.retain(|u| u.tooth != tooth);
        self.connectors.retain(|c| !c.touches(tooth));
    }

    pub fn is_connected(&self, x: Fdi, y: Fdi) -> bool {
        self.connectors.contains(&Connector::new(x, y))
    }

    /// Connects or disconnects two units. Returns false when they cannot be connected.
    pub fn set_connected(&mut self, x: Fdi, y: Fdi, connected: bool) -> bool {
        let connector = Connector::new(x, y);
        if !connected {
            self.connectors.retain(|c| *c != connector);
            return true;
        }
        if !self.can_join(x, y) {
            return false;
        }
        if !self.connectors.contains(&connector) {
            self.connectors.push(connector);
        }
        true
    }

    /// Whether a connector may join `x` and `y`: neighbours that both carry a connectable unit.
    fn can_join(&self, x: Fdi, y: Fdi) -> bool {
        let both_connectable = [x, y]
            .iter()
            .all(|t| self.unit(*t).is_some_and(|u| u.kind.can_connect()));
        x.is_adjacent(y) && both_connectable
    }

    /// Repairs a hand-edited, old or damaged case in place and returns what it changed: keeps
    /// the first unit per tooth, drops connectors [`Case::set_connected`] would refuse, and
    /// clears margins with fewer than 3 or non-finite points and insertion axes that are zero
    /// or non-finite, so their design steps simply redo them. A material with a minimum
    /// thickness, cement gap or connector area that is not a positive number is rejected
    /// before anything is changed.
    pub fn repair(&mut self) -> Result<Vec<CaseRepair>, InvalidMaterial> {
        self.material.check()?;
        let mut repairs = Vec::new();

        let mut seen = std::collections::HashSet::new();
        self.units.retain(|u| {
            let first = seen.insert(u.tooth);
            if !first {
                repairs.push(CaseRepair::DuplicateUnit(u.tooth));
            }
            first
        });

        for c in std::mem::take(&mut self.connectors) {
            if !self.set_connected(c.a, c.b, true) {
                repairs.push(CaseRepair::Connector(c.a, c.b));
            }
        }

        for (&tooth, design) in &mut self.design.teeth {
            let bad_margin = design
                .margin
                .as_ref()
                .is_some_and(|m| m.len() < 3 || m.iter().any(|p| !p.is_finite()));
            if bad_margin {
                design.margin = None;
                repairs.push(CaseRepair::Margin(tooth));
            }
            if design
                .insertion_axis
                .is_some_and(|a| a.try_normalize().is_none())
            {
                design.insertion_axis = None;
                repairs.push(CaseRepair::InsertionAxis(tooth));
            }
        }
        Ok(repairs)
    }

    /// Groups of connected units, each ordered along the arch. Single units are their own group.
    pub fn bridges(&self) -> Vec<Vec<Fdi>> {
        let mut teeth: Vec<Fdi> = self.units.iter().map(|u| u.tooth).collect();
        teeth.sort_by_key(|t| (t.arch() as u8, t.arch_index()));
        let mut groups: Vec<Vec<Fdi>> = Vec::new();
        for tooth in teeth {
            match groups.last_mut() {
                Some(group) if self.is_connected(*group.last().unwrap(), tooth) => {
                    group.push(tooth)
                }
                _ => groups.push(vec![tooth]),
            }
        }
        groups
    }

    /// Prepared abutment teeth in the same multi-unit bridge as `tooth`, ordered along the arch.
    /// Returns an empty list when `tooth` is a single unit or has fewer than two abutments.
    pub fn bridge_abutments(&self, tooth: Fdi) -> Vec<Fdi> {
        let Some(group) = self
            .bridges()
            .into_iter()
            .find(|g| g.len() > 1 && g.contains(&tooth))
        else {
            return Vec::new();
        };
        let abutments: Vec<Fdi> = group
            .into_iter()
            .filter(|&t| self.unit(t).is_some_and(|u| u.kind.has_preparation()))
            .collect();
        if abutments.len() >= 2 {
            abutments
        } else {
            Vec::new()
        }
    }

    pub fn scan(&self, role: ScanRole) -> Option<&Scan> {
        self.scans.iter().find(|s| s.role == role)
    }

    pub fn validate(&self) -> Vec<CaseIssue> {
        let mut issues = Vec::new();
        for (i, unit) in self.units.iter().enumerate() {
            if self.units[..i].iter().any(|u| u.tooth == unit.tooth) {
                issues.push(CaseIssue::DuplicateTooth(unit.tooth));
            }
        }
        for c in &self.connectors {
            if !c.a.is_adjacent(c.b) {
                issues.push(CaseIssue::ConnectorNotAdjacent(c.a, c.b));
            }
            let connectable = |t: Fdi| self.unit(t).is_some_and(|u| u.kind.can_connect());
            if !connectable(c.a) || !connectable(c.b) {
                issues.push(CaseIssue::ConnectorWithoutUnits(c.a, c.b));
            }
        }
        for unit in &self.units {
            if unit.kind == RestorationKind::Pontic
                && !self.connectors.iter().any(|c| c.touches(unit.tooth))
            {
                issues.push(CaseIssue::FloatingPontic(unit.tooth));
            }
        }
        if !self.scans.is_empty() {
            for unit in &self.units {
                let (role, arch) = match unit.tooth.arch() {
                    crate::Arch::Upper => (ScanRole::Upper, "upper"),
                    crate::Arch::Lower => (ScanRole::Lower, "lower"),
                };
                if self.scan(role).is_none() {
                    issues.push(CaseIssue::MissingJawScan(arch, unit.tooth));
                }
            }
        }
        issues
    }
}

/// On-disk form of a case: a versioned JSON document (`.dentcraft`).
#[derive(Serialize, Deserialize)]
struct CaseFile {
    format: String,
    version: u32,
    case: Case,
}

const FORMAT: &str = "dentcraft-case";
/// 2 added the design section; version 1 files load with an empty design.
const VERSION: u32 = 2;

#[derive(Debug, thiserror::Error)]
pub enum CaseFileError {
    #[error("cannot read or write {path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("{path} is not a valid DentCraft case: {source}")]
    Parse {
        path: PathBuf,
        source: serde_json::Error,
    },
    #[error("{path} is not a DentCraft case file")]
    WrongFormat { path: PathBuf },
    #[error("{path} was written by a newer DentCraft (case version {version})")]
    TooNew { path: PathBuf, version: u32 },
    #[error("{path} cannot be opened: {source}")]
    Material {
        path: PathBuf,
        source: InvalidMaterial,
    },
}

impl Case {
    pub fn to_json(&self) -> String {
        let file = CaseFile {
            format: FORMAT.into(),
            version: VERSION,
            case: self.clone(),
        };
        serde_json::to_string_pretty(&file).expect("a case always serializes")
    }

    pub fn save(&self, path: &Path) -> Result<(), CaseFileError> {
        std::fs::write(path, self.to_json()).map_err(|source| CaseFileError::Io {
            path: path.into(),
            source,
        })
    }

    /// Reads a case file and repairs it (see [`Case::repair`]).
    pub fn load(path: &Path) -> Result<Case, CaseFileError> {
        Self::load_with_repairs(path).map(|(case, _)| case)
    }

    /// Reads a case file, repairs it (see [`Case::repair`]) and returns what was repaired, so
    /// the caller can tell the user.
    pub fn load_with_repairs(path: &Path) -> Result<(Case, Vec<CaseRepair>), CaseFileError> {
        let text = std::fs::read_to_string(path).map_err(|source| CaseFileError::Io {
            path: path.into(),
            source,
        })?;
        let file: CaseFile =
            serde_json::from_str(&text).map_err(|source| CaseFileError::Parse {
                path: path.into(),
                source,
            })?;
        if file.format != FORMAT {
            return Err(CaseFileError::WrongFormat { path: path.into() });
        }
        if file.version > VERSION {
            return Err(CaseFileError::TooNew {
                path: path.into(),
                version: file.version,
            });
        }
        let mut case = file.case;
        let repairs = case.repair().map_err(|source| CaseFileError::Material {
            path: path.into(),
            source,
        })?;
        Ok((case, repairs))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A saved case must reload bit for bit: the saved-case ZIP export rebuilds crowns from the
    /// reloaded margin, and one ULP of drift changes the rebuilt mesh.
    #[test]
    fn case_json_round_trips_every_f64_exactly() {
        let mut state = 0x9E37_79B9_7F4A_7C15_u64;
        let mut next = || {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            ((state >> 11) as f64 / (1u64 << 53) as f64 - 0.5) * 40.0
        };
        let margin: Vec<glam::DVec3> = (0..4000)
            .map(|_| glam::DVec3::new(next(), next(), next()))
            .collect();
        let tooth = crate::Fdi::new(36).unwrap();
        let mut case = Case::new("Round trip");
        case.design.teeth.entry(tooth).or_default().margin = Some(margin.clone());
        let text = case.to_json();
        let back: CaseFile = serde_json::from_str(&text).unwrap();
        let reloaded = back.case.design.teeth[&tooth].margin.clone().unwrap();
        let drifted = margin.iter().zip(&reloaded).filter(|(a, b)| a != b).count();
        assert_eq!(drifted, 0, "{drifted} margin points changed on reload");
    }

    fn t(code: u8) -> Fdi {
        Fdi::new(code).unwrap()
    }

    fn three_unit_bridge() -> Case {
        let mut case = Case::new("bridge");
        case.set_unit(t(14), RestorationKind::Crown);
        case.set_unit(t(15), RestorationKind::Pontic);
        case.set_unit(t(16), RestorationKind::Crown);
        assert!(case.set_connected(t(14), t(15), true));
        assert!(case.set_connected(t(16), t(15), true));
        case
    }

    #[test]
    fn bridge_groups_follow_connectors() {
        let mut case = three_unit_bridge();
        case.set_unit(t(21), RestorationKind::Veneer);
        assert_eq!(case.bridges(), vec![vec![t(16), t(15), t(14)], vec![t(21)]]);
        assert!(case.validate().is_empty());
    }

    #[test]
    fn rejects_connectors_that_cannot_exist() {
        let mut case = three_unit_bridge();
        case.set_unit(t(21), RestorationKind::Veneer);
        case.set_unit(t(11), RestorationKind::Crown);
        assert!(
            !case.set_connected(t(11), t(21), true),
            "veneers cannot connect"
        );
        assert!(!case.set_connected(t(14), t(16), true), "not neighbours");
        assert!(!case.set_connected(t(13), t(14), true), "13 has no unit");
    }

    #[test]
    fn changing_a_unit_to_unconnectable_drops_its_connectors() {
        let mut case = three_unit_bridge();
        case.set_unit(t(14), RestorationKind::Inlay);
        assert_eq!(case.connectors, vec![Connector::new(t(15), t(16))]);
        case.remove_unit(t(16));
        assert_eq!(case.validate(), vec![CaseIssue::FloatingPontic(t(15))]);
    }

    #[test]
    fn reports_missing_jaw_scan_only_once_scans_exist() {
        let mut case = three_unit_bridge();
        assert!(case.validate().is_empty());
        case.scans.push(Scan {
            role: ScanRole::Lower,
            file: "lower.stl".into(),
        });
        assert_eq!(case.validate().len(), 3);
        case.scans.push(Scan {
            role: ScanRole::Upper,
            file: "upper.stl".into(),
        });
        assert!(case.validate().is_empty());
    }

    fn temp_file(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("dentcraft-case-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("case.dentcraft")
    }

    fn designed_bridge() -> Case {
        let mut case = three_unit_bridge();
        case.design.jaw_frame = Some(crate::JawFrame {
            origin: [1.0, 2.0, 3.0],
            occlusal: [0.0, 0.0, 1.0],
            forward: [0.0, 1.0, 0.0],
            upper: Some(true),
        });
        let tooth = case.design.teeth.entry(t(14)).or_default();
        tooth.margin = Some(vec![
            glam::DVec3::new(0.5, 0.25, -1.0),
            glam::DVec3::new(1.0 / 3.0, 2.0, 0.0),
            glam::DVec3::new(-4.0, 1e-9, 7.5),
        ]);
        tooth.insertion_axis = Some(glam::DVec3::new(0.0, 0.1, 0.995));
        tooth.inner_surface.cement_gap = Some(0.07);
        tooth.inner_surface.seal_width = Some(0.8);
        tooth.anatomy.cusp_height = 0.8;
        tooth.anatomy.rotation_deg = 7.5;
        tooth.anatomy.offset = [0.1, 0.0, -0.3];
        case.design
            .teeth
            .entry(t(16))
            .or_default()
            .inner_surface
            .seal_gap = Some(0.02);
        case
    }

    #[test]
    fn version_2_round_trips_the_design_exactly() {
        let case = designed_bridge();
        let path = temp_file("v2");
        case.save(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"version\": 2"), "{text}");
        assert_eq!(Case::load(&path).unwrap(), case);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn the_frames_jaw_is_optional_in_the_file() {
        let path = temp_file("jaw");
        let mut case = designed_bridge();
        case.design.jaw_frame.as_mut().unwrap().upper = Some(false);
        case.save(&path).unwrap();
        assert_eq!(Case::load(&path).unwrap(), case);
        case.design.jaw_frame.as_mut().unwrap().upper = None;
        case.save(&path).unwrap();
        assert!(!std::fs::read_to_string(&path).unwrap().contains("upper"));
        assert_eq!(Case::load(&path).unwrap(), case);
        std::fs::write(
            &path,
            r#"{"format":"dentcraft-case","version":2,"case":{"name":"old","design":
                {"jaw_frame":{"origin":[0,0,0],"occlusal":[0,0,1],"forward":[0,1,0]}}}}"#,
        )
        .unwrap();
        let frame = Case::load(&path).unwrap().design.jaw_frame.unwrap();
        assert_eq!(frame.upper, None);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn version_1_files_load_with_an_empty_design() {
        let path = temp_file("v1");
        std::fs::write(
            &path,
            r#"{"format":"dentcraft-case","version":1,"case":{"name":"old",
                "units":[{"tooth":14,"kind":"crown"}]}}"#,
        )
        .unwrap();
        let case = Case::load(&path).unwrap();
        assert_eq!(case.units.len(), 1);
        assert!(case.design.is_empty());
        // An empty design is left out of the file.
        assert!(!Case::new("x").to_json().contains("design"));
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn quality_overrides_round_trip_and_old_files_load() {
        let mut case = Case::new("ovr");
        case.quality_overrides.push(QualityOverride {
            tooth: Fdi::new(14).unwrap(),
            check: "min_thickness".into(),
            measured: 0.42,
            message: "Thin wall".into(),
            time_unix_s: 1_700_000_000,
        });
        let path = temp_file("ovr");
        case.save(&path).unwrap();
        assert_eq!(Case::load(&path).unwrap(), case);
        // No overrides: the field is left out of the file.
        assert!(!Case::new("x").to_json().contains("quality_overrides"));
        std::fs::write(
            &path,
            r#"{"format":"dentcraft-case","version":2,"case":{"name":"old"}}"#,
        )
        .unwrap();
        assert!(Case::load(&path).unwrap().quality_overrides.is_empty());
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn malformed_designs_are_rejected() {
        let path = temp_file("bad");
        for design in [
            r#"{"teeth":{"99":{}}}"#,
            r#"{"teeth":{"14":{"margin":[[1.0,2.0]]}}}"#,
            r#"{"teeth":{"14":{"insertion_axis":"up"}}}"#,
            r#"{"jaw_frame":{"origin":[0,0,0]}}"#,
            r#"{"teeth":{"14":{"inner_surface":{"cement_gap":"wide"}}}}"#,
        ] {
            let text = format!(
                r#"{{"format":"dentcraft-case","version":2,"case":{{"name":"x","design":{design}}}}}"#
            );
            std::fs::write(&path, text).unwrap();
            assert!(
                matches!(Case::load(&path), Err(CaseFileError::Parse { .. })),
                "{design} was accepted"
            );
        }
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn pontic_auto_connects_to_adjacent_connectable_units_in_either_order() {
        // Pontic added between existing crowns auto-connects both sides.
        let mut case = Case::new("bridge-auto");
        case.set_unit(t(14), RestorationKind::Crown);
        case.set_unit(t(16), RestorationKind::Crown);
        case.set_unit(t(15), RestorationKind::Pontic);
        assert!(case.is_connected(t(14), t(15)));
        assert!(case.is_connected(t(15), t(16)));
        assert!(case.validate().is_empty());
        assert_eq!(case.bridge_abutments(t(14)), vec![t(16), t(14)]);
        assert_eq!(case.bridge_abutments(t(15)), vec![t(16), t(14)]);

        // Pontic added first, then crowns beside it auto-connect too; veneers do not.
        let mut reverse = Case::new("bridge-reverse");
        reverse.set_unit(t(25), RestorationKind::Pontic);
        reverse.set_unit(t(24), RestorationKind::Veneer);
        assert!(!reverse.is_connected(t(24), t(25)));
        reverse.set_unit(t(26), RestorationKind::Coping);
        assert!(reverse.is_connected(t(25), t(26)));
        reverse.set_unit(t(24), RestorationKind::Crown);
        assert!(reverse.is_connected(t(24), t(25)));
        // Manual disconnect still works.
        assert!(reverse.set_connected(t(24), t(25), false));
        assert!(!reverse.is_connected(t(24), t(25)));
        // Single abutment bridge has no multi-abutment common-axis group.
        assert!(reverse.bridge_abutments(t(26)).is_empty());
    }

    /// Writes `case_json` (the `case` object) as a version 2 case file and loads it.
    fn load_case_json(name: &str, case_json: &str) -> Result<(Case, Vec<CaseRepair>), String> {
        let path = temp_file(name);
        std::fs::write(
            &path,
            format!(r#"{{"format":"dentcraft-case","version":2,"case":{case_json}}}"#),
        )
        .unwrap();
        let loaded = Case::load_with_repairs(&path).map_err(|e| e.to_string());
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
        loaded
    }

    #[test]
    fn repair_keeps_the_first_unit_per_tooth() {
        let (case, repairs) = load_case_json(
            "dup",
            r#"{"name":"x","units":[{"tooth":14,"kind":"crown"},{"tooth":15,"kind":"veneer"},
                {"tooth":14,"kind":"inlay"}]}"#,
        )
        .unwrap();
        assert_eq!(repairs, vec![CaseRepair::DuplicateUnit(t(14))]);
        assert_eq!(case.units.len(), 2);
        assert_eq!(case.unit(t(14)).unwrap().kind, RestorationKind::Crown);
        assert!(case.validate().is_empty(), "{:?}", case.validate());
    }

    #[test]
    fn repair_drops_connectors_that_set_connected_would_refuse() {
        // 14–15 is fine; 15–16 has no unit on 16; 13–15 are not neighbours; 15–21 is a veneer;
        // the second 14–15 is a duplicate.
        let (case, repairs) = load_case_json(
            "conn",
            r#"{"name":"x","units":[{"tooth":13,"kind":"crown"},{"tooth":14,"kind":"crown"},
                {"tooth":15,"kind":"pontic"},{"tooth":21,"kind":"veneer"}],
              "connectors":[{"a":14,"b":15},{"a":15,"b":16},{"a":13,"b":15},{"a":15,"b":21},
                {"a":15,"b":14}]}"#,
        )
        .unwrap();
        assert_eq!(
            repairs,
            vec![
                CaseRepair::Connector(t(15), t(16)),
                CaseRepair::Connector(t(13), t(15)),
                CaseRepair::Connector(t(15), t(21)),
            ]
        );
        assert_eq!(case.connectors, vec![Connector::new(t(14), t(15))]);
        assert!(case.validate().is_empty(), "{:?}", case.validate());
    }

    #[test]
    fn repair_clears_short_and_non_finite_margins() {
        let mut case = designed_bridge();
        let good = case.design.teeth[&t(14)].margin.clone();
        case.design.teeth.entry(t(15)).or_default().margin =
            Some(vec![glam::DVec3::X, glam::DVec3::Y]);
        case.design.teeth.entry(t(16)).or_default().margin = Some(vec![
            glam::DVec3::X,
            glam::DVec3::new(f64::NAN, 0.0, 0.0),
            glam::DVec3::Y,
        ]);
        let repairs = case.repair().unwrap();
        assert_eq!(
            repairs,
            vec![CaseRepair::Margin(t(15)), CaseRepair::Margin(t(16))]
        );
        assert_eq!(case.design.teeth[&t(14)].margin, good);
        assert_eq!(case.design.teeth[&t(15)].margin, None);
        assert_eq!(case.design.teeth[&t(16)].margin, None);

        // From a file: a two-point margin opens with the margin cleared.
        let (case, repairs) = load_case_json(
            "margin",
            r#"{"name":"x","units":[{"tooth":14,"kind":"crown"}],
              "design":{"teeth":{"14":{"margin":[[0,0,0],[1,0,0]]}}}}"#,
        )
        .unwrap();
        assert_eq!(repairs, vec![CaseRepair::Margin(t(14))]);
        assert_eq!(case.design.teeth[&t(14)].margin, None);
    }

    #[test]
    fn repair_clears_zero_and_non_finite_insertion_axes() {
        let mut case = designed_bridge();
        let good = case.design.teeth[&t(14)].insertion_axis;
        case.design.teeth.entry(t(15)).or_default().insertion_axis = Some(glam::DVec3::ZERO);
        case.design.teeth.entry(t(16)).or_default().insertion_axis =
            Some(glam::DVec3::new(0.0, f64::INFINITY, 1.0));
        let repairs = case.repair().unwrap();
        assert_eq!(
            repairs,
            vec![
                CaseRepair::InsertionAxis(t(15)),
                CaseRepair::InsertionAxis(t(16))
            ]
        );
        assert_eq!(case.design.teeth[&t(14)].insertion_axis, good);
        assert_eq!(case.design.teeth[&t(15)].insertion_axis, None);
        assert_eq!(case.design.teeth[&t(16)].insertion_axis, None);

        let (case, repairs) = load_case_json(
            "axis",
            r#"{"name":"x","units":[{"tooth":14,"kind":"crown"}],
              "design":{"teeth":{"14":{"insertion_axis":[0,0,0]}}}}"#,
        )
        .unwrap();
        assert_eq!(repairs, vec![CaseRepair::InsertionAxis(t(14))]);
        assert_eq!(case.design.teeth[&t(14)].insertion_axis, None);
    }

    #[test]
    fn a_material_limit_that_is_not_positive_is_rejected_naming_the_field() {
        let material = |field: &str, value: &str| {
            let mut fields = serde_json::to_value(Material::zirconia()).unwrap();
            fields[field] = serde_json::from_str(value).unwrap();
            fields.to_string()
        };
        for (field, value) in [
            ("min_wall_thickness", "0"),
            ("min_occlusal_thickness", "-0.5"),
            ("cement_gap", "0.0"),
            ("min_connector_area", "-9"),
        ] {
            let json = format!(
                r#"{{"name":"x","units":[{{"tooth":14,"kind":"crown"}},{{"tooth":14,"kind":"crown"}}],
                    "material":{}}}"#,
                material(field, value)
            );
            let message = load_case_json("material", &json).unwrap_err();
            assert!(message.contains(field), "{field}: {message}");
            assert!(message.contains("preset"), "{field}: {message}");
        }
        // Non-finite values cannot be written in JSON, but a case in memory can hold them.
        let mut case = designed_bridge();
        case.material.min_wall_thickness = f64::NAN;
        case.units.push(case.units[0]);
        let before = case.clone();
        let err = case.repair().unwrap_err();
        assert_eq!(err.field, "min_wall_thickness");
        // NaN is not equal to itself, so compare everything but the material.
        assert_eq!(
            (&case.units, &case.connectors, &case.design),
            (&before.units, &before.connectors, &before.design),
            "a rejected case is left untouched"
        );
        case.material.min_wall_thickness = f64::INFINITY;
        assert_eq!(case.repair().unwrap_err().field, "min_wall_thickness");
        // Every preset passes, and a thin but positive minimum is kept.
        for preset in Material::presets() {
            preset.check().unwrap();
        }
        let (case, repairs) = load_case_json(
            "thin",
            &format!(
                r#"{{"name":"x","material":{}}}"#,
                material("min_wall_thickness", "0.02")
            ),
        )
        .unwrap();
        assert!(repairs.is_empty());
        assert_eq!(case.material.min_wall_thickness, 0.02);
    }

    #[test]
    fn a_sound_case_needs_no_repair_and_the_note_counts_fixes() {
        let mut case = designed_bridge();
        let before = case.clone();
        assert!(case.repair().unwrap().is_empty());
        assert_eq!(case, before);
        assert_eq!(CaseRepair::note(&[]), None);
        assert_eq!(
            CaseRepair::note(&[CaseRepair::DuplicateUnit(t(14))]).unwrap(),
            "Opened with 1 fix: removed a second restoration on tooth 14"
        );
        let note = CaseRepair::note(&[CaseRepair::Margin(t(14)), CaseRepair::InsertionAxis(t(14))])
            .unwrap();
        assert!(note.starts_with("Opened with 2 fixes: "), "{note}");
    }

    #[test]
    fn round_trips_through_json() {
        let case = three_unit_bridge();
        let dir = std::env::temp_dir().join(format!("dentcraft-case-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("case.dentcraft");
        case.save(&path).unwrap();
        assert_eq!(Case::load(&path).unwrap(), case);
        std::fs::write(
            &path,
            r#"{"format":"dentcraft-case","version":99,"case":{"name":"x"}}"#,
        )
        .unwrap();
        assert!(matches!(
            Case::load(&path),
            Err(CaseFileError::TooNew { version: 99, .. })
        ));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
