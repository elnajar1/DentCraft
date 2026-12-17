//! Tests of tooth libraries with a synthetic tooth (crown and root) written by the test.

use super::*;
use glam::DMat3;

/// A closed tooth of revolution (elliptical sections, `a` mesiodistal by `b` facial-lingual)
/// through the profile `(rho, z)` from the root apex to the crown's top, both on the axis.
/// The mesial (+X) half of the crown is up to 40 % fuller towards the top, so mirrors show.
fn revolved(profile: &[(f64, f64)], a: f64, b: f64) -> TriMesh {
    let cols = 48;
    let mut positions = vec![DVec3::new(0.0, 0.0, profile[0].1)];
    for &(rho, z) in &profile[1..profile.len() - 1] {
        for c in 0..cols {
            let th = std::f64::consts::TAU * c as f64 / cols as f64;
            let bulge = 1.0 + 0.4 * th.cos().max(0.0) * (z / 9.0).clamp(0.0, 1.0);
            positions.push(DVec3::new(
                a * rho * th.cos() * bulge,
                b * rho * th.sin(),
                z,
            ));
        }
    }
    let rings = profile.len() - 2;
    let top = positions.len() as u32;
    positions.push(DVec3::new(0.0, 0.0, profile[profile.len() - 1].1));
    let v = |r: usize, c: usize| (1 + r * cols + c % cols) as u32;
    let mut triangles = Vec::new();
    for c in 0..cols {
        triangles.push([0, v(0, c + 1), v(0, c)]);
        for r in 0..rings - 1 {
            triangles.push([v(r, c), v(r, c + 1), v(r + 1, c + 1)]);
            triangles.push([v(r, c), v(r + 1, c + 1), v(r + 1, c)]);
        }
        triangles.push([v(rings - 1, c), v(rings - 1, c + 1), top]);
    }
    TriMesh::new(positions, triangles)
}

/// Crown of height 9 above the CEJ at z = 0, root down to z = -12.5. With `well`, an access
/// cavity: the crown top opens into a 0.8 mm well down to a floor at z = 4.
fn tooth_profile(well: bool) -> Vec<(f64, f64)> {
    let mut p = vec![(0.0, -12.5)];
    for k in 0..=12 {
        let z = -12.0 + k as f64;
        p.push((3.08 * (1.0 + z / 14.0), z));
    }
    for k in 1..20 {
        let z = 9.0 * k as f64 / 20.0;
        let rho = 4.0 * (1.0 - ((z - 3.5) / 5.5).powi(2)).max(0.0).sqrt();
        if well && z > 8.0 {
            break;
        }
        p.push((rho.max(if well { 1.2 } else { 0.0 }), z));
    }
    if well {
        p.extend([(1.0, 8.4), (0.8, 6.0), (0.8, 4.0), (0.0, 4.0)]);
    } else {
        p.push((0.0, 9.0));
    }
    p
}

/// Writes the tooth, turned and moved in file space, with a manifest serving `serves`.
fn library(name: &str, well: bool, seal: bool, serves: &[u8]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("dentcraft-lib-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut mesh = revolved(&tooth_profile(well), 1.0, 0.8);
    // Any rotation: this one takes the tooth's mesial to file -Z, facial to +X, occlusal to -Y.
    let r = DMat3::from_cols(-DVec3::Z, DVec3::X, -DVec3::Y);
    assert!((r.determinant() - 1.0).abs() < 1e-12);
    let to_file = |p: DVec3| r * p + DVec3::new(10.0, -3.0, 7.0);
    for q in &mut mesh.positions {
        *q = to_file(*q);
    }
    std::fs::write(dir.join("tooth.stl"), dentcraft_io::write_stl_binary(&mesh)).unwrap();
    let occlusal = r * DVec3::Z;
    let facial = r * DVec3::Y;
    let cervical = to_file(DVec3::new(0.0, 0.8 * 3.08, 0.0));
    let seal = if seal {
        let c = to_file(DVec3::new(0.0, 0.0, 8.4));
        format!(
            r#", "seal": [{{ "center": {:?}, "radius": 1.6 }}]"#,
            c.to_array()
        )
    } else {
        String::new()
    };
    let json = format!(
        r#"{{ "teeth": [ {{ "file": "tooth.stl", "serves": {serves:?}, "occlusal": {:?},
            "facial": {:?}, "cervical": {:?}{seal} }} ] }}"#,
        occlusal.to_array(),
        facial.to_array(),
        cervical.to_array()
    );
    std::fs::write(dir.join(MANIFEST), json).unwrap();
    dir
}

fn template(lib: &ToothLibrary, code: u8, p: &CrownParams) -> CrownTemplate {
    lib.crown(Fdi::new(code).unwrap(), p).unwrap().unwrap()
}

/// Volume of the crown closed with a fan over its cervical loop: positive iff normals point out.
fn closed_volume(t: &CrownTemplate) -> f64 {
    let mut mesh = t.mesh.clone();
    let c = t
        .cervical
        .iter()
        .map(|&v| mesh.positions[v as usize])
        .sum::<DVec3>()
        / t.cervical.len() as f64;
    let ci = mesh.positions.len() as u32;
    mesh.positions.push(c);
    let n = t.cervical.len();
    for k in 0..n {
        mesh.triangles
            .push([ci, t.cervical[(k + 1) % n], t.cervical[k]]);
    }
    mesh.signed_volume()
}

/// The cervical list runs along the boundary the way the triangles wind it.
fn cervical_follows_the_winding(t: &CrownTemplate) -> bool {
    let edges: std::collections::HashSet<(u32, u32)> = t
        .mesh
        .triangles
        .iter()
        .flat_map(|tr| (0..3).map(move |e| (tr[e], tr[(e + 1) % 3])))
        .collect();
    let n = t.cervical.len();
    (0..n).all(|k| edges.contains(&(t.cervical[k], t.cervical[(k + 1) % n])))
}

#[test]
fn a_library_tooth_becomes_a_sound_canonical_crown() {
    let dir = library("sound", false, false, &[11, 41]);
    let lib = ToothLibrary::load(&dir).unwrap();
    let t = template(&lib, 11, &CrownParams::default());
    std::fs::remove_dir_all(&dir).unwrap();
    let mesh = &t.mesh;
    assert!((15_000..=20_000).contains(&mesh.triangle_count()));
    let loops = mesh.boundary_loops();
    assert_eq!(loops.len(), 1);
    assert_eq!(loops[0].len(), t.cervical.len());
    assert!(mesh.is_consistently_oriented());
    assert!((0..mesh.triangle_count()).all(|i| mesh.triangle_cross(i).length() > 1e-9));
    assert!(closed_volume(&t) > 0.0, "normals point inward");
    assert!(cervical_follows_the_winding(&t));
    // Canonical frame: mid-facial CEJ at z = 0 on +Y, cervical outline centred.
    let first = mesh.positions[t.cervical[0] as usize];
    assert!(
        first.z.abs() < 1e-9 && first.y > 2.0 && first.x.abs() < 0.3,
        "{first:?}"
    );
    let (lo, hi) = t
        .cervical
        .iter()
        .map(|&v| mesh.positions[v as usize])
        .fold((DVec3::MAX, DVec3::MIN), |(lo, hi), q| {
            (lo.min(q), hi.max(q))
        });
    assert!((lo.x + hi.x).abs() < 1e-9 && (lo.y + hi.y).abs() < 1e-9);
    // The CEJ rises mesially and distally (textbook 3.5 / 2.5 mm for 11).
    assert!(hi.z > 2.0 && lo.z > -1.5, "cut from {} to {}", lo.z, hi.z);
    let b = mesh.bounds().unwrap();
    let source_bounds = revolved(&tooth_profile(false), 1.0, 0.8).bounds().unwrap();
    assert!((b.size().x - source_bounds.size().x).abs() < 0.2);
    assert!((b.size().y - source_bounds.size().y).abs() < 0.2);
    assert!((b.max.z - 9.0).abs() < 0.2);
    // The fuller mesial half of the top ends up on +X for a quadrant 1 tooth.
    let upper: Vec<f64> = mesh
        .positions
        .iter()
        .filter(|q| q.z > 0.6 * b.max.z)
        .map(|q| q.x)
        .collect();
    let mean_x = upper.iter().sum::<f64>() / upper.len() as f64;
    assert!(mean_x > 0.05, "top centred at x = {mean_x}");
    // Landmarks are vertices on the expected sides.
    let l = &t.landmarks;
    let at = |v: u32| mesh.positions[v as usize];
    assert!(at(l.mesial_contact).x > 3.0 && at(l.distal_contact).x < -3.0);
    assert!(at(l.facial_contour).y > 3.0 && at(l.lingual_contour).y < -3.0);
    assert!(l.incisal_mesial.is_some() && l.cusps.is_empty());
}

#[test]
fn the_other_side_is_a_mirror_wound_outward() {
    let dir = library("mirror", false, false, &[11]);
    let lib = ToothLibrary::load(&dir).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    let r = template(&lib, 11, &CrownParams::default());
    let l = template(&lib, 21, &CrownParams::default());
    for (a, b) in r.mesh.positions.iter().zip(&l.mesh.positions) {
        assert!((a.x + b.x).abs() < 1e-9 && (a.y - b.y).abs() < 1e-9);
    }
    assert!(closed_volume(&l) > 0.0, "mirrored normals point inward");
    assert!(cervical_follows_the_winding(&l));
    assert_eq!(l.cervical[0], r.cervical[0], "starts mid-facial");
    assert!(l.mesh.is_consistently_oriented());
    assert!(lib.serves(Fdi::new(21).unwrap()));
    assert!(!lib.serves(Fdi::new(31).unwrap()));
    let none = lib.crown(Fdi::new(31).unwrap(), &CrownParams::default());
    assert!(none.unwrap().is_none());
}

#[test]
fn library_dimensions_change_only_with_explicit_scale_parameters() {
    let dir = library("scale", false, false, &[11, 41]);
    let lib = ToothLibrary::load(&dir).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    let size = |code: u8, p: CrownParams| {
        let b = template(&lib, code, &p).mesh.bounds().unwrap();
        (b.size().x, b.size().y, b.max.z)
    };
    let (x, y, z) = size(41, CrownParams::default());
    let baseline = (x, y, z);
    assert!(x > 8.0 && y > 6.0 && z > 8.5, "file dimensions retained");
    let p = CrownParams {
        mesiodistal: 1.2,
        buccolingual: 0.9,
        height: 1.1,
        ..CrownParams::default()
    };
    let (x, y, z) = size(31, p);
    assert!((x - baseline.0 * 1.2).abs() < 1e-6);
    assert!((y - baseline.1 * 0.9).abs() < 1e-6);
    assert!((z - baseline.2 * 1.1).abs() < 1e-6);
}

#[test]
fn a_seal_closes_an_access_cavity() {
    let pole_height = |seal: bool| {
        let dir = library(&format!("seal-{seal}"), true, seal, &[16]);
        let lib = ToothLibrary::load(&dir).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        let t = template(&lib, 16, &CrownParams::default());
        let pole = *t.mesh.positions.last().unwrap();
        pole.z / t.mesh.bounds().unwrap().max.z
    };
    let open = pole_height(false);
    let sealed = pole_height(true);
    assert!(open < 0.65, "the well is not in the open crown ({open:.2})");
    assert!(sealed > 0.85, "the seal left a pit ({sealed:.2})");
}

#[test]
fn a_bad_library_reports_a_plain_error() {
    let dir = std::env::temp_dir().join(format!("dentcraft-lib-{}-bad", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let err = ToothLibrary::load(&dir).unwrap_err();
    assert!(err.0.contains("library.json"), "{err}");
    let entry = |serves: &str, facial: &str| {
        format!(
            r#"{{ "teeth": [ {{ "file": "x.stl", "serves": [{serves}], "occlusal": [0,0,1],
                "facial": [{facial}], "cervical": [0,0,0] }} ] }}"#
        )
    };
    for (json, expect) in [
        (entry("19", "0,1,0"), "19"),
        (entry("11", "0,0,2"), "parallel"),
        (entry("11", "0,1,0"), "x.stl"),
    ] {
        std::fs::write(dir.join(MANIFEST), json).unwrap();
        let err = ToothLibrary::load(&dir).unwrap_err();
        assert!(err.0.contains(expect), "{err}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn an_open_library_crown_keeps_its_own_surface_and_cervical_line() {
    let dir = std::env::temp_dir().join(format!("dentcraft-lib-{}-open", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // A dome with a wavy cervical line (0.8 mm up mesially and distally), turned, inside out.
    let mut source = crate::setup::tests::dome(3.5, 4.5, 7.0, 40);
    for q in &mut source.positions {
        q.z += 0.8 * (2.0 * q.y.atan2(q.x)).cos() * (1.0 - q.z / 7.0);
    }
    let r = DMat3::from_cols(-DVec3::Z, DVec3::X, -DVec3::Y);
    let to_file = |p: DVec3| r * p + DVec3::new(10.0, -3.0, 7.0);
    let mut file = source.clone();
    for q in &mut file.positions {
        *q = to_file(*q);
    }
    file.flip_orientation();
    std::fs::write(dir.join("tooth.stl"), dentcraft_io::write_stl_binary(&file)).unwrap();
    let json = format!(
        r#"{{ "teeth": [ {{ "file": "tooth.stl", "serves": [14], "occlusal": {:?},
            "facial": {:?}, "cervical": {:?} }} ] }}"#,
        (r * DVec3::Z).to_array(),
        (r * DVec3::Y).to_array(),
        to_file(DVec3::new(0.0, 4.5, -0.8)).to_array()
    );
    std::fs::write(dir.join(MANIFEST), json).unwrap();
    let lib = ToothLibrary::load(&dir).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    for code in [14, 24] {
        let t = template(&lib, code, &CrownParams::default());
        let mesh = &t.mesh;
        // The library's own vertices and cervical line, not a 160-column resampling.
        assert_eq!(mesh.vertex_count(), source.vertex_count());
        assert_eq!(t.cervical.len(), 40);
        assert_eq!(mesh.boundary_loops().len(), 1);
        assert!(closed_volume(&t) > 0.0, "{code}: normals point inward");
        assert!(cervical_follows_the_winding(&t), "{code}");
        let first = mesh.positions[t.cervical[0] as usize];
        assert!(first.z.abs() < 1e-9 && first.y > 2.0, "{first:?}");
        // File dimensions and the 1.6 mm CEJ wave survive without textbook scaling.
        assert!((mesh.bounds().unwrap().size() - source.bounds().unwrap().size()).length() < 2e-6);
        let zs: Vec<f64> = t
            .cervical
            .iter()
            .map(|&v| mesh.positions[v as usize].z)
            .collect();
        let wave = zs.iter().copied().fold(f64::MIN, f64::max)
            - zs.iter().copied().fold(f64::MAX, f64::min);
        assert!((wave - 1.6).abs() < 2e-6, "{code}: wave {wave}");
        assert_eq!(t.landmarks.cusps.len(), 2);
    }
}

/// A library of one open crown, `source` in the template frame (+Z occlusal, +Y facial), serving
/// 14 and 24.
fn open_library(name: &str, source: &TriMesh) -> ToothLibrary {
    let dir = std::env::temp_dir().join(format!("dentcraft-lib-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("tooth.stl"),
        dentcraft_io::write_stl_binary(source),
    )
    .unwrap();
    let json = r#"{ "teeth": [ { "file": "tooth.stl", "serves": [14], "occlusal": [0, 0, 1],
        "facial": [0, 1, 0], "cervical": [0, 4.5, 0] } ] }"#;
    std::fs::write(dir.join(MANIFEST), json).unwrap();
    let lib = ToothLibrary::load(&dir).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    lib
}

#[test]
fn faces_seen_from_behind_are_smoothed_away_locally() {
    let clean = crate::setup::tests::dome(3.5, 4.5, 7.0, 40);
    // One vertex high on the crown pushed sideways past its neighbours: its fan folds over and
    // part of it faces away from the crown's axis, as an overhanging cusp slope does.
    let mut folded = clean.clone();
    let v = 8 * 40 + 5;
    let q = folded.positions[v];
    folded.positions[v] += DVec3::new(-q.y, q.x, 0.0).normalize() * 0.4;
    let p = CrownParams::default();
    let reference = open_library("unfolded", &clean);
    let lib = open_library("folded", &folded);
    for code in [14, 24] {
        let fdi = Fdi::new(code).unwrap();
        let (t, repair) = lib.crown_with_repair(fdi, &p).unwrap().unwrap();
        assert!(
            repair.faces > 0,
            "{code}: the fold did not fail the radial test"
        );
        let pole = radial_pole(&t.mesh, &t.cervical);
        assert!(radially_failing(&t.mesh, pole, 0.0).is_empty(), "{code}");
        assert!(
            repair.largest_move > 0.0 && repair.largest_move < 0.5,
            "{code}: moved {}",
            repair.largest_move
        );
        // Only the fold's neighbourhood moved (a few of this coarse dome's 1 mm rows round it):
        // the rest is the clean crown's surface.
        let (clean_t, clean_repair) = reference.crown_with_repair(fdi, &p).unwrap().unwrap();
        assert_eq!(clean_repair, RadialRepair::default());
        // Vertex order is the file's, not `dome`'s: the fold is the vertex furthest off.
        let pairs = || t.mesh.positions.iter().zip(&clean_t.mesh.positions);
        let (_, &fold) = pairs()
            .max_by(|x, y| x.0.distance(*x.1).total_cmp(&y.0.distance(*y.1)))
            .unwrap();
        let moved: Vec<f64> = pairs()
            .filter(|(a, b)| a.distance(**b) > 1e-6)
            .map(|(_, b)| b.distance(fold))
            .collect();
        let reach = moved.iter().copied().fold(0.0, f64::max);
        assert!(
            moved.len() < clean.vertex_count() / 5 && reach < 3.5,
            "{code}: {} vertices moved, up to {reach:.2} mm from the fold",
            moved.len()
        );
    }
}

/// A library of one open crown, `source` in the template frame (+Z occlusal, +Y facial), serving
/// `serves`.
fn open_library_for(name: &str, source: &TriMesh, serves: &[u8]) -> ToothLibrary {
    let dir = std::env::temp_dir().join(format!("dentcraft-lib-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("tooth.stl"),
        dentcraft_io::write_stl_binary(source),
    )
    .unwrap();
    let json = format!(
        r#"{{ "teeth": [ {{ "file": "tooth.stl", "serves": {serves:?}, "occlusal": [0, 0, 1],
            "facial": [0, 1, 0], "cervical": [0, 4.0, 0] }} ] }}"#
    );
    std::fs::write(dir.join(MANIFEST), json).unwrap();
    let lib = ToothLibrary::load(&dir).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    lib
}

#[test]
fn radial_pole_uses_cervical_area_centroid_and_handles_degenerate_loops() {
    // Symmetric ellipse in XY, but densely sampled on the facial (+Y) arc and sparse on the
    // lingual (-Y) arc: unweighted vertex mean pulls strongly toward +Y, while the area centroid
    // stays at the true geometric centre near (0, 0).
    let mut positions = Vec::new();
    let (a, b) = (3.5_f64, 4.5_f64);
    // 40 samples on facial half [0, pi], 8 samples on lingual half (pi, 2*pi).
    for i in 0..40 {
        let th = std::f64::consts::PI * i as f64 / 40.0;
        positions.push(DVec3::new(a * th.cos(), b * th.sin(), 0.0));
    }
    for i in 0..8 {
        let th = std::f64::consts::PI + std::f64::consts::PI * i as f64 / 8.0;
        positions.push(DVec3::new(a * th.cos(), b * th.sin(), 0.0));
    }
    let cervical: Vec<u32> = (0..positions.len() as u32).collect();
    let mesh = TriMesh::new(positions, vec![]);
    let mean = cervical
        .iter()
        .map(|&v| mesh.positions[v as usize])
        .sum::<DVec3>()
        / cervical.len() as f64;
    assert!(
        mean.y > 1.5,
        "fixture must crowd the vertex mean facially (mean.y = {})",
        mean.y
    );
    let pole = radial_pole(&mesh, &cervical);
    assert!(
        pole.x.abs() < 0.05 && pole.y.abs() < 0.05 && (pole.z + 0.01).abs() < 1e-9,
        "radial pole should sit at the cervical area centroid, got {pole:?}"
    );

    // Degenerate inputs: empty mesh/loop, collinear points, duplicate vertices.
    let mut empty = TriMesh::default();
    assert_eq!(radial_pole(&empty, &[]), DVec3::new(0.0, 0.0, -0.01));
    assert_eq!(
        repair_radial(&mut empty, &[]).unwrap(),
        RadialRepair::default()
    );

    let collinear = TriMesh::new(
        vec![
            DVec3::new(0.0, 0.0, 0.0),
            DVec3::new(2.0, 0.0, 0.0),
            DVec3::new(4.0, 0.0, 0.0),
        ],
        vec![],
    );
    let cpole = radial_pole(&collinear, &[0, 1, 2]);
    assert!(cpole.is_finite() && (cpole.x - 2.0).abs() < 1e-9);

    let dup = TriMesh::new(vec![DVec3::new(1.0, 2.0, 0.5); 3], vec![]);
    let dpole = radial_pole(&dup, &[0, 1, 2]);
    assert!(dpole.is_finite() && (dpole - DVec3::new(1.0, 2.0, 0.49)).length() < 1e-9);
}

#[test]
fn non_single_valued_canine_and_molar_features_are_repaired_not_rejected() {
    let p = CrownParams::default();

    // Synthetic molar-like open crown (FDI 16) with an occlusal fissure fold that produces
    // faces seen from behind about the cervical axis.
    let mut molar = crate::setup::tests::dome(5.0, 5.5, 7.5, 48);
    let v_molar = 8 * 48 + 6;
    let q = molar.positions[v_molar];
    molar.positions[v_molar] += DVec3::new(-q.y, q.x, 0.0).normalize() * 0.45 - DVec3::Z * 0.45;
    let molar_lib = open_library_for("molar16", &molar, &[16]);
    let (t16, repair16) = molar_lib
        .crown_with_repair(Fdi::new(16).unwrap(), &p)
        .unwrap()
        .unwrap();
    assert!(repair16.faces > 0, "molar fixture must fail radially first");
    assert!(
        radially_failing(&t16.mesh, radial_pole(&t16.mesh, &t16.cervical), 0.0).is_empty(),
        "molar 16 still has radially failing faces"
    );
    assert!(closed_volume(&t16) > 0.0);
    assert_eq!(t16.mesh.boundary_loops().len(), 1);

    // Synthetic canine-like open crown (FDI 13 and 33) with a 2.5 mm mesial/distal CEJ scallop
    // and a local lingual overhang right above the locked cervical line.
    let mut canine = crate::setup::tests::dome(3.5, 4.0, 10.0, 48);
    for pos in &mut canine.positions {
        let xf = (pos.x / 3.5).clamp(-1.0, 1.0);
        pos.z += 2.5 * xf * xf * (1.0 - (pos.z / 10.0).clamp(0.0, 1.0));
    }
    for c in 35..=37 {
        canine.positions[2 * 48 + c] += DVec3::new(0.0, -0.6, -1.6);
    }
    let canine_lib = open_library_for("canine13_33", &canine, &[13, 33]);
    for code in [13, 33] {
        let (t, repair) = canine_lib
            .crown_with_repair(Fdi::new(code).unwrap(), &p)
            .unwrap()
            .unwrap();
        assert!(repair.faces > 0, "{code}: fixture must fail radially first");
        assert!(
            radially_failing(&t.mesh, radial_pole(&t.mesh, &t.cervical), 0.0).is_empty(),
            "{code}: canine still has radially failing faces"
        );
        assert!(closed_volume(&t) > 0.0, "{code}: inward normals");
        assert_eq!(t.mesh.boundary_loops().len(), 1, "{code}");
    }
}

#[test]
fn grazing_radial_faces_below_ideal_margin_are_accepted_within_budget() {
    // A bulbous open cap whose lower flare approaches the radial ray from the cervical pole
    // (0 < cos < 0.05): already strictly radially single-valued for build_crown, so repair_radial
    // must not reject it even if smoothing cannot reach the ideal 0.05 cosine cushion.
    let cols = 48;
    let rings: &[(f64, f64)] = &[
        (2.4, 0.0),
        (2.6, 1.6),
        (4.15, 2.6),
        (4.6, 4.0),
        (4.0, 5.8),
        (2.4, 7.0),
    ];
    let mut positions = Vec::new();
    for &(r, z) in rings {
        for c in 0..cols {
            let th = std::f64::consts::TAU * c as f64 / cols as f64;
            positions.push(DVec3::new(r * th.cos(), r * th.sin(), z));
        }
    }
    let top = positions.len() as u32;
    positions.push(DVec3::new(0.0, 0.0, 7.6));
    let v = |r: usize, c: usize| (r * cols + c % cols) as u32;
    let mut triangles = Vec::new();
    for c in 0..cols {
        for r in 0..rings.len() - 1 {
            triangles.push([v(r, c), v(r, c + 1), v(r + 1, c + 1)]);
            triangles.push([v(r, c), v(r + 1, c + 1), v(r + 1, c)]);
        }
        triangles.push([v(rings.len() - 1, c), v(rings.len() - 1, c + 1), top]);
    }
    let mut mesh = TriMesh::new(positions, triangles);
    let cervical: Vec<u32> = (0..cols as u32).collect();
    let pole = radial_pole(&mesh, &cervical);
    assert!(
        !radially_failing(&mesh, pole, RADIAL_MARGIN).is_empty(),
        "fixture must fail the ideal 0.05 cosine margin"
    );
    let repair = repair_radial(&mut mesh, &cervical).unwrap();
    assert!(radially_failing(&mesh, pole, 0.0).is_empty());
    assert!(repair.largest_move <= REPAIR_MAX_MOVE);
}
