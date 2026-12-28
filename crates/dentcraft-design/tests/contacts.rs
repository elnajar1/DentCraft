use dentcraft_design::{
    AdaptMode, AdaptParams, CONTACT_TOLERANCE_MM, Crown, CrownParams, CuttingDisc, ExclusionSphere,
    InnerSurface, InnerSurfaceParams, PreparedStump, StumpParams, adapt_to_neighbours,
    adapt_to_neighbours_with_exclusions, auto_placement, build_crown, exclusion_mask,
    inner_surface, prepared_stump, signed_distance_map, synthetic::crown_template, trim_with_disc,
};
use dentcraft_mesh::{Bvh, TriMesh};
use glam::{DQuat, DVec3};

mod verification {
    include!("support/crown.rs");
}

fn plane(center: DVec3, normal: DVec3, half: f64) -> TriMesh {
    let x = normal.any_orthonormal_vector();
    let y = normal.cross(x);
    TriMesh::new(
        vec![
            center - x * half - y * half,
            center + x * half - y * half,
            center + x * half + y * half,
            center - x * half + y * half,
        ],
        vec![[0, 1, 2], [0, 2, 3]],
    )
}

fn tooth(center: DVec3, subdivisions: usize) -> TriMesh {
    let mut mesh =
        dentcraft_design::synthetic::rounded_box(DVec3::new(2.0, 3.0, 4.0), 0.5, subdivisions)
            .unwrap();
    for p in &mut mesh.positions {
        *p += center;
    }
    mesh
}

fn scene() -> (PreparedStump, InnerSurface, Crown, CrownParams) {
    scene_resolution(0.08, 64, 18)
}

fn scene_resolution(
    step: f64,
    segments: usize,
    rings: usize,
) -> (PreparedStump, InnerSurface, Crown, CrownParams) {
    let die = prepared_stump(&StumpParams {
        segments: 96,
        wall_steps: 12,
        ..Default::default()
    })
    .unwrap();
    let inner = inner_surface(
        &die.mesh,
        &die.region,
        &die.margin,
        die.axis,
        &InnerSurfaceParams {
            grid_step: step,
            ..Default::default()
        },
    )
    .unwrap();
    let (template, cervical) = crown_template(4.0, 5.5, segments, rings).unwrap();
    let params = CrownParams::new(0.8, 0.5);
    let mut placement = auto_placement(&inner, &template, &cervical, die.axis, None);
    placement.scale.x *= 1.35;
    placement.scale.y *= 1.35;
    placement.scale.z *= 1.12;
    let crown = build_crown(&inner, &template, &cervical, placement, &params).unwrap();
    (die, inner, crown, params)
}

#[test]
fn distance_map_sphere_plane_and_invalid_queries() {
    let mut sphere = TriMesh::uv_sphere(1.0, 64, 32);
    let normal = DVec3::new(0.31, -0.47, 0.83).normalize();
    let center = DVec3::new(0.2, -0.1, 0.35);
    for p in &mut sphere.positions {
        *p += center;
    }
    let other = plane(DVec3::ZERO, normal, 10.0);
    let vertices: Vec<_> = (0..sphere.positions.len() as u32).collect();
    let map = signed_distance_map(&sphere, &vertices, &other, &Bvh::build(&other));
    for (&d, p) in map.iter().zip(&sphere.positions) {
        assert!((d - p.dot(normal)).abs() < 0.001);
    }
    assert!(map.iter().any(|&d| d < 0.0) && map.iter().any(|&d| d > 0.0));
    assert!(signed_distance_map(&sphere, &[u32::MAX], &other, &Bvh::build(&other))[0].is_nan());
    assert!(signed_distance_map(&sphere, &[0], &TriMesh::default(), &Bvh::default())[0].is_nan());
    assert!(signed_distance_map(&sphere, &[], &other, &Bvh::build(&other)).is_empty());
}

#[test]
fn scene_contacts_and_grid_thickness() {
    let (die, inner, mut crown, params) = scene();
    let before = crown.mesh.positions.clone();
    let outer = &before[inner.mesh.positions.len()..];
    let right = outer.iter().map(|p| p.x).fold(f64::NEG_INFINITY, f64::max);
    let left = outer.iter().map(|p| p.x).fold(f64::INFINITY, f64::min);
    let top = outer.iter().map(|p| p.z).fold(f64::NEG_INFINITY, f64::max);
    let mesial = tooth(DVec3::new(right + 0.4 + 2.0, 0.0, 3.0), 16);
    let distal = tooth(DVec3::new(left + 0.3 - 2.0, 0.0, 3.0), 16);
    let antagonist = plane(DVec3::Z * (top - 0.2), -DVec3::Z, 20.0);
    let report = adapt_to_neighbours(
        &mut crown,
        &inner,
        &params,
        &AdaptParams::default(),
        Some(&mesial),
        Some(&distal),
        Some(&antagonist),
    )
    .unwrap();
    eprintln!("contact scene: {report:?}");
    assert!((report.mesial_contact.unwrap() + 0.02).abs() <= 0.005);
    assert!((report.distal_contact.unwrap() + 0.02).abs() <= 0.005);
    assert!(report.min_occlusal_distance.unwrap() >= -0.001);
    assert!(report.thickness_ok);
    assert!(report.moved_area > 0.0);
    assert_eq!(
        &before[..inner.mesh.positions.len()],
        &crown.mesh.positions[..inner.mesh.positions.len()]
    );
    assert!(
        before
            .iter()
            .zip(&crown.mesh.positions)
            .all(|(a, b)| a.distance(*b) <= 1.0 + 1e-10)
    );
    verification::verify(&crown, &inner, &die, &params);
}

#[test]
fn growth_has_compact_support() {
    let (die, inner, mut crown, params) = scene();
    let before = crown.mesh.positions.clone();
    let offset = inner.mesh.positions.len();
    let seed = *before[offset..]
        .iter()
        .max_by(|a, b| a.x.total_cmp(&b.x))
        .unwrap();
    let mesial = plane(DVec3::X * (seed.x + 0.4), -DVec3::X, 20.0);
    let adapt = AdaptParams::default();
    let report = adapt_to_neighbours(
        &mut crown,
        &inner,
        &params,
        &adapt,
        Some(&mesial),
        None,
        None,
    )
    .unwrap();
    assert!((report.mesial_contact.unwrap() + 0.02).abs() <= 0.005);
    let mut unchanged = 0;
    for (a, b) in before.iter().zip(&crown.mesh.positions) {
        if a.distance(seed) >= adapt.influence_radius {
            assert_eq!(
                a.to_array().map(f64::to_bits),
                b.to_array().map(f64::to_bits)
            );
            unchanged += 1;
        }
    }
    assert!(unchanged > offset);
    verification::verify(&crown, &inner, &die, &params);
}

#[test]
fn impossible_occlusion_preserves_thickness() {
    let (die, inner, _, params) = scene();
    let (mut template, cervical) = crown_template(4.0, 5.5, 64, 18).unwrap();
    // A flat occlusal table gives an exactly controlled 0.8 mm test clearance.
    for p in &mut template.positions {
        p.z = p.z.min(4.0);
    }
    let mut placement = auto_placement(&inner, &template, &cervical, die.axis, None);
    placement.scale.x *= 1.35;
    placement.scale.y *= 1.35;
    let top_inner = inner
        .mesh
        .positions
        .iter()
        .map(|p| p.z)
        .fold(f64::NEG_INFINITY, f64::max);
    placement.scale.z = (top_inner + 0.8 - placement.origin.z) / 4.0;
    let mut crown = build_crown(&inner, &template, &cervical, placement, &params).unwrap();
    let inner_bvh = Bvh::build(&inner.mesh);
    let normals = crown.mesh.vertex_normals();
    let top_inner = inner
        .mesh
        .positions
        .iter()
        .map(|p| p.z)
        .fold(f64::NEG_INFINITY, f64::max);
    let mut occlusal_thickness = f64::INFINITY;
    for tri in &crown.mesh.triangles {
        if tri
            .iter()
            .any(|&v| (v as usize) < inner.mesh.positions.len())
        {
            continue;
        }
        let p = tri.map(|v| crown.mesh.positions[v as usize]);
        let n = tri.map(|v| normals[v as usize]);
        let steps = ((0..3)
            .map(|i| p[i].distance(p[(i + 1) % 3]))
            .fold(0.0, f64::max)
            / 0.1)
            .ceil()
            .max(3.0) as usize;
        for i in 0..=steps {
            for j in 0..=steps - i {
                let w = [
                    i as f64 / steps as f64,
                    j as f64 / steps as f64,
                    (steps - i - j) as f64 / steps as f64,
                ];
                let point = p[0] * w[0] + p[1] * w[1] + p[2] * w[2];
                let normal = (n[0] * w[0] + n[1] * w[1] + n[2] * w[2]).normalize();
                let hit = inner_bvh.closest_point(&inner.mesh, point).unwrap();
                if normal.dot(inner.axis) > 0.5 && hit.point.z > top_inner - 0.01 {
                    occlusal_thickness = occlusal_thickness.min(hit.distance);
                }
            }
        }
    }
    assert!(
        (occlusal_thickness - 0.8).abs() <= 0.001,
        "occlusal thickness {occlusal_thickness}"
    );
    let top = crown
        .mesh
        .positions
        .iter()
        .map(|p| p.z)
        .fold(f64::NEG_INFINITY, f64::max);
    let antagonist = plane(DVec3::Z * (top - 1.2), -DVec3::Z, 20.0);
    let report = adapt_to_neighbours(
        &mut crown,
        &inner,
        &params,
        &AdaptParams {
            max_move: 2.0,
            ..Default::default()
        },
        None,
        None,
        Some(&antagonist),
    )
    .unwrap();
    eprintln!("blocked occlusion: {report:?}");
    assert!(!report.thickness_ok);
    assert!(report.min_occlusal_distance.unwrap() < -0.001);
    verification::verify(&crown, &inner, &die, &params);
}

#[test]
fn fold_limit_reports_the_remaining_distance() {
    let (die, inner, crown, params) = scene();
    let top = crown
        .mesh
        .positions
        .iter()
        .map(|p| p.z)
        .fold(f64::NEG_INFINITY, f64::max);
    // An opposing tooth sunk 0.5 mm into the occlusal table, moved by a falloff too
    // narrow for it: centred it adapts, with its side wall over the cusp a fold stops it.
    for (x, folds) in [(0.0, false), (2.0, true)] {
        let mut crown = crown.clone();
        let antagonist = tooth(DVec3::new(x, 0.0, top - 0.5 + 4.0), 16);
        let report = adapt_to_neighbours(
            &mut crown,
            &inner,
            &params,
            &AdaptParams {
                influence_radius: 0.3,
                ..Default::default()
            },
            None,
            None,
            Some(&antagonist),
        )
        .unwrap();
        let distance = report.min_occlusal_distance.unwrap();
        assert!(report.thickness_ok);
        if folds {
            // The target is 0, so what remains is the penetration itself.
            assert!((-0.5..-0.1).contains(&distance), "{report:?}");
            assert_eq!(report.fold_shortfall, Some(-distance));
        } else {
            assert!(distance >= -0.001, "{report:?}");
            assert_eq!(report.fold_shortfall, None);
        }
        verification::verify(&crown, &inner, &die, &params);
    }
}

#[test]
fn fold_limit_is_reported_when_thickness_binds_sooner() {
    let (_, inner, mut crown, params) = scene();
    let top = crown
        .mesh
        .positions
        .iter()
        .map(|p| p.z)
        .fold(f64::NEG_INFINITY, f64::max);
    // As on real crowns: the full move folds, and a smaller one is already too thin.
    let antagonist = tooth(DVec3::new(2.0, 1.0, top - 2.5 + 4.0), 16);
    let report = adapt_to_neighbours(
        &mut crown,
        &inner,
        &params,
        &AdaptParams {
            influence_radius: 0.3,
            ..Default::default()
        },
        None,
        None,
        Some(&antagonist),
    )
    .unwrap();
    assert!(!report.thickness_ok);
    assert_eq!(
        report.fold_shortfall,
        report.min_occlusal_distance.map(|d| -d)
    );
}

#[test]
fn no_scans_and_invalid_inputs_are_transactional() {
    let (_, inner, mut crown, params) = scene();
    let before = crown.mesh.positions.clone();
    let report = adapt_to_neighbours(
        &mut crown,
        &inner,
        &params,
        &AdaptParams::default(),
        None,
        None,
        None,
    )
    .unwrap();
    assert_eq!(before, crown.mesh.positions);
    assert_eq!(report.moved_area, 0.0);
    assert!(report.mesial_contact.is_none() && report.min_occlusal_distance.is_none());
    let empty = TriMesh::default();
    let zero = TriMesh::new(vec![DVec3::ZERO; 3], vec![[0, 1, 2]]);
    let invalid = TriMesh::new(vec![DVec3::ZERO], vec![[0, 1, 4]]);
    for other in [&empty, &zero, &invalid] {
        assert!(
            adapt_to_neighbours(
                &mut crown,
                &inner,
                &params,
                &AdaptParams::default(),
                Some(other),
                None,
                None
            )
            .is_err()
        );
        assert_eq!(before, crown.mesh.positions);
    }
    let mut invalid_crown = crown.clone();
    invalid_crown.mesh = empty;
    assert!(
        adapt_to_neighbours(
            &mut invalid_crown,
            &inner,
            &params,
            &AdaptParams::default(),
            None,
            None,
            None
        )
        .is_err()
    );
}

#[test]
fn rotated_noisy_scene() {
    let (mut die, mut inner, mut crown, params) = scene();
    let q = DQuat::from_axis_angle(DVec3::new(0.37, -0.81, 0.44).normalize(), 0.47);
    let top = crown
        .mesh
        .positions
        .iter()
        .map(|p| p.z)
        .fold(f64::NEG_INFINITY, f64::max);
    let mut antagonist = plane(DVec3::Z * (top - 0.2), -DVec3::Z, 20.0);
    // Scan-like noise is applied to the opposing surface, with an oblique frame.
    antagonist.positions[0].z += 0.006;
    antagonist.positions[2].z -= 0.006;
    for mesh in [
        &mut die.mesh,
        &mut inner.mesh,
        &mut crown.mesh,
        &mut antagonist,
    ] {
        for p in &mut mesh.positions {
            *p = q * *p;
        }
    }
    for p in &mut die.margin {
        *p = q * *p;
    }
    die.axis = q * die.axis;
    inner.axis = q * inner.axis;
    crown.radial_pole = q * crown.radial_pole;
    let report = adapt_to_neighbours(
        &mut crown,
        &inner,
        &params,
        &AdaptParams::default(),
        None,
        None,
        Some(&antagonist),
    )
    .unwrap();
    assert!(
        report.min_occlusal_distance.unwrap() >= -0.001,
        "{report:?}"
    );
    verification::verify(&crown, &inner, &die, &params);
}

#[test]
fn rounded_box_is_closed_and_rejects_degenerate_dimensions() {
    let mesh = dentcraft_design::synthetic::rounded_box(DVec3::splat(2.0), 0.5, 16).unwrap();
    assert!(mesh.is_closed() && mesh.is_consistently_oriented() && mesh.signed_volume() > 0.0);
    for (size, radius, subdivisions) in [
        (DVec3::ZERO, 0.5, 16),
        (DVec3::splat(2.0), 2.0, 16),
        (DVec3::splat(2.0), 0.5, 0),
        (DVec3::splat(2.0), f64::NAN, 16),
    ] {
        assert!(dentcraft_design::synthetic::rounded_box(size, radius, subdivisions).is_err());
    }
}

#[test]
#[ignore = "release performance gate: 300k crown, two 307k tooth scans, <1.5 s"]
fn perf_adapt_300k() {
    // Build the synthetic cap at scan resolution: regular angular/radial
    // sampling, with the same clinical scene and assertions as the small test.
    let (_, inner, mut crown, params) = scene_resolution(0.04, 384, 128);
    assert!(
        (270_000..350_000).contains(&crown.mesh.triangles.len()),
        "{} triangles",
        crown.mesh.triangles.len()
    );
    let right = crown
        .mesh
        .positions
        .iter()
        .map(|p| p.x)
        .fold(f64::NEG_INFINITY, f64::max);
    let left = crown
        .mesh
        .positions
        .iter()
        .map(|p| p.x)
        .fold(f64::INFINITY, f64::min);
    let mesial = tooth(DVec3::new(right + 0.4 + 2.0, 0.0, 3.0), 160);
    let distal = tooth(DVec3::new(left + 0.3 - 2.0, 0.0, 3.0), 160);
    // Include all scan BVH construction, validation and thickness certification.
    let start = std::time::Instant::now();
    let report = adapt_to_neighbours(
        &mut crown,
        &inner,
        &params,
        &AdaptParams::default(),
        Some(&mesial),
        Some(&distal),
        None,
    )
    .unwrap();
    let elapsed = start.elapsed();
    eprintln!(
        "perf_adapt_300k: crown={} mesial={} distal={} elapsed={elapsed:?}; {report:?}",
        crown.mesh.triangles.len(),
        mesial.triangles.len(),
        distal.triangles.len()
    );
    assert!((report.mesial_contact.unwrap() + 0.02).abs() < 0.005);
    assert!((report.distal_contact.unwrap() + 0.02).abs() < 0.005);
    assert!(elapsed.as_secs_f64() < 1.5, "adaptation took {elapsed:?}");
}

fn assert_bits_eq(a: DVec3, b: DVec3) {
    assert_eq!(
        a.to_array().map(f64::to_bits),
        b.to_array().map(f64::to_bits),
        "vertex moved: {a:?} -> {b:?}"
    );
}

fn outer_plane_clearance(
    crown: &Crown,
    offset: usize,
    center: DVec3,
    normal: DVec3,
    radius: f64,
    excluded: &[bool],
) -> f64 {
    let normal = normal.normalize();
    let mut min_clearance = f64::INFINITY;
    for (v, &p) in crown.mesh.positions.iter().enumerate().skip(offset) {
        if excluded.get(v).copied().unwrap_or(false) {
            continue;
        }
        let rel = p - center;
        let along = rel.dot(normal);
        let radial = (rel - normal * along).length();
        if radial <= radius {
            min_clearance = min_clearance.min(-along);
        }
    }
    for tri in &crown.mesh.triangles {
        if tri
            .iter()
            .any(|&v| (v as usize) < offset || excluded.get(v as usize).copied().unwrap_or(false))
        {
            continue;
        }
        let p = tri.map(|v| crown.mesh.positions[v as usize]);
        for w in [
            [0.5, 0.5, 0.0],
            [0.0, 0.5, 0.5],
            [0.5, 0.0, 0.5],
            [1.0 / 3.0; 3],
        ] {
            let pt = p[0] * w[0] + p[1] * w[1] + p[2] * w[2];
            let rel = pt - center;
            let along = rel.dot(normal);
            let radial = (rel - normal * along).length();
            if radial <= radius {
                min_clearance = min_clearance.min(-along);
            }
        }
    }
    min_clearance
}

#[test]
fn plain_cut_trims_only_violating_region_and_does_not_grow() {
    let (die, inner, base_crown, params) = scene();
    let offset = inner.mesh.positions.len();
    let outer = &base_crown.mesh.positions[offset..];
    let right = outer.iter().map(|p| p.x).fold(f64::NEG_INFINITY, f64::max);
    let left = outer.iter().map(|p| p.x).fold(f64::INFINITY, f64::min);
    let top = outer.iter().map(|p| p.z).fold(f64::NEG_INFINITY, f64::max);
    // Mesial is separated by an open 0.4 mm gap; distal and antagonist overlap the crown.
    let mesial = tooth(DVec3::new(right + 0.4 + 2.0, 0.0, 3.0), 16);
    let distal = tooth(DVec3::new(left + 0.3 - 2.0, 0.0, 3.0), 16);
    let antagonist = plane(DVec3::Z * (top - 0.2), -DVec3::Z, 20.0);

    let mut smooth = base_crown.clone();
    let smooth_report = adapt_to_neighbours(
        &mut smooth,
        &inner,
        &params,
        &AdaptParams {
            mode: AdaptMode::ShapePreserving,
            ..AdaptParams::default()
        },
        Some(&mesial),
        Some(&distal),
        Some(&antagonist),
    )
    .unwrap();

    let mut plain = base_crown.clone();
    let plain_report = adapt_to_neighbours(
        &mut plain,
        &inner,
        &params,
        &AdaptParams {
            mode: AdaptMode::PlainCut,
            ..AdaptParams::default()
        },
        Some(&mesial),
        Some(&distal),
        Some(&antagonist),
    )
    .unwrap();

    // Shape-preserving grows to meet mesial; plain cut leaves the open mesial gap alone.
    assert!((smooth_report.mesial_contact.unwrap() + 0.02).abs() <= 0.005);
    assert!(
        plain_report.mesial_contact.unwrap() > 0.35,
        "plain cut should not grow across an open gap: {plain_report:?}"
    );
    // Both trim overlapping distal and occlusal contacts.
    assert!(
        plain_report.distal_contact.unwrap() >= -0.02 - 0.002,
        "{plain_report:?}"
    );
    assert!(
        plain_report.min_occlusal_distance.unwrap() >= -CONTACT_TOLERANCE_MM,
        "{plain_report:?}"
    );
    assert!(plain_report.thickness_ok);
    // Plain cut affects strictly less area than shape-preserving deformation.
    assert!(
        plain_report.moved_area > 0.0 && plain_report.moved_area < smooth_report.moved_area,
        "plain {} vs smooth {}",
        plain_report.moved_area,
        smooth_report.moved_area
    );
    // Vertices far from the overlapping distal/occlusal zones stay bit-for-bit untouched.
    let mut untouched_mesial = 0;
    for (a, b) in base_crown.mesh.positions[offset..]
        .iter()
        .zip(&plain.mesh.positions[offset..])
    {
        if a.x > 0.5 && a.z < top - 0.5 {
            assert_bits_eq(*a, *b);
            untouched_mesial += 1;
        }
    }
    assert!(untouched_mesial > 10);
    // Check true 3D antagonist clearance at outer triangle interiors (midpoints + centroids).
    let ant_clearance =
        outer_plane_clearance(&plain, offset, DVec3::Z * (top - 0.2), DVec3::Z, 20.0, &[]);
    assert!(
        ant_clearance >= -CONTACT_TOLERANCE_MM,
        "plain cut occlusal interior clearance {ant_clearance}"
    );
    verification::verify(&plain, &inner, &die, &params);
}

#[test]
fn excluded_vertices_stay_unchanged_in_both_adaptation_modes() {
    let (die, inner, base_crown, params) = scene();
    let offset = inner.mesh.positions.len();
    let top_vertex = *base_crown.mesh.positions[offset..]
        .iter()
        .max_by(|a, b| a.z.total_cmp(&b.z))
        .unwrap();
    let left_vertex = *base_crown.mesh.positions[offset..]
        .iter()
        .min_by(|a, b| a.x.total_cmp(&b.x))
        .unwrap();
    let antagonist = plane(DVec3::Z * (top_vertex.z - 0.2), -DVec3::Z, 20.0);
    let distal = tooth(DVec3::new(left_vertex.x + 0.25 - 2.0, 0.0, 3.0), 16);

    // Paint an exclusion sphere over the top occlusal patch (shifted slightly +X
    // so the -X occlusal flank and distal wall still have unlocked vertices to adapt).
    let exclude_center = top_vertex + DVec3::new(0.8, 0.0, 0.0);
    let regions = [ExclusionSphere {
        center: exclude_center,
        radius: 1.4,
    }];
    let mask = exclusion_mask(&base_crown.mesh, &regions).unwrap();
    let excluded_outer_count = mask[offset..].iter().filter(|&&b| b).count();
    assert!(
        excluded_outer_count > 5,
        "sphere must exclude outer vertices"
    );

    for mode in [AdaptMode::ShapePreserving, AdaptMode::PlainCut] {
        let mut crown = base_crown.clone();
        let report = adapt_to_neighbours_with_exclusions(
            &mut crown,
            &inner,
            &params,
            &AdaptParams {
                mode,
                ..AdaptParams::default()
            },
            &mask,
            None,
            Some(&distal),
            Some(&antagonist),
        )
        .unwrap();
        assert!(
            report.moved_area > 0.0,
            "mode {mode:?} should adapt unlocked area"
        );
        for (i, (&before, &after)) in base_crown
            .mesh
            .positions
            .iter()
            .zip(&crown.mesh.positions)
            .enumerate()
        {
            if i < offset || mask[i] {
                assert_bits_eq(before, after);
            }
        }
        // Distal wall (outside the exclusion sphere) still reaches target contact.
        assert!(
            report.distal_contact.unwrap() >= -0.02 - 0.005,
            "mode {mode:?}: {report:?}"
        );
        verification::verify(&crown, &inner, &die, &params);
    }

    // Degenerate/invalid exclusion inputs are rejected transactionally.
    assert!(
        exclusion_mask(&TriMesh::default(), &regions)
            .unwrap()
            .is_empty()
    );
    for bad in [
        ExclusionSphere {
            center: DVec3::NAN,
            radius: 1.0,
        },
        ExclusionSphere {
            center: DVec3::ZERO,
            radius: 0.0,
        },
        ExclusionSphere {
            center: DVec3::ZERO,
            radius: -1.0,
        },
        ExclusionSphere {
            center: DVec3::ZERO,
            radius: f64::NAN,
        },
    ] {
        assert!(exclusion_mask(&base_crown.mesh, &[bad]).is_err());
    }
    let mut crown = base_crown.clone();
    assert!(
        adapt_to_neighbours_with_exclusions(
            &mut crown,
            &inner,
            &params,
            &AdaptParams::default(),
            &[true, false],
            None,
            None,
            Some(&antagonist),
        )
        .is_err()
    );
    assert_eq!(crown.mesh.positions, base_crown.mesh.positions);
}

#[test]
fn disc_trim_leaves_requested_gap_and_respects_exclusions() {
    let (die, inner, base_crown, params) = scene();
    let offset = inner.mesh.positions.len();
    let outer = &base_crown.mesh.positions[offset..];
    let mesial_peak = *outer.iter().max_by(|a, b| a.x.total_cmp(&b.x)).unwrap();

    // Place the disc plane 0.20 mm inside the mesial bulge and request an extra 0.12 mm gap.
    for gap in [0.0, 0.05, 0.12] {
        let mut crown = base_crown.clone();
        let disc = CuttingDisc::new(mesial_peak - DVec3::X * 0.20, DVec3::X, 6.0, gap);
        let report = trim_with_disc(&mut crown, &inner, &params, &disc, &[]).unwrap();
        assert!(report.thickness_ok, "gap {gap}: {report:?}");
        assert!(report.moved_area > 0.0);
        assert!(report.max_displacement >= 0.20 + gap - 0.01);
        assert!(
            report.min_clearance.unwrap() >= gap - CONTACT_TOLERANCE_MM,
            "gap {gap}: {report:?}"
        );
        // Independently verify true 3D clearance at vertices, edge midpoints and centroids.
        let measured =
            outer_plane_clearance(&crown, offset, disc.center, disc.normal, disc.radius, &[]);
        assert!(
            measured >= gap - CONTACT_TOLERANCE_MM,
            "gap {gap}: measured {measured}"
        );
        // Inner and opposite-side vertices remain bit-for-bit unchanged.
        assert_eq!(
            &base_crown.mesh.positions[..offset],
            &crown.mesh.positions[..offset]
        );
        for (&a, &b) in base_crown.mesh.positions[offset..]
            .iter()
            .zip(&crown.mesh.positions[offset..])
        {
            if a.x < 0.0 {
                assert_bits_eq(a, b);
            }
        }
        verification::verify(&crown, &inner, &die, &params);
    }

    // Painting an exclusion sphere inside the disc protects those vertices bit-for-bit.
    let protected_pt = mesial_peak + DVec3::new(0.0, 0.8, 0.0);
    let mask = exclusion_mask(
        &base_crown.mesh,
        &[ExclusionSphere {
            center: protected_pt,
            radius: 1.2,
        }],
    )
    .unwrap();
    assert!(mask[offset..].iter().filter(|&&b| b).count() > 3);
    let disc = CuttingDisc::new(mesial_peak - DVec3::X * 0.20, DVec3::X, 6.0, 0.10);
    let mut crown = base_crown.clone();
    let report = trim_with_disc(&mut crown, &inner, &params, &disc, &mask).unwrap();
    assert!(report.moved_area > 0.0);
    for (i, (&before, &after)) in base_crown
        .mesh
        .positions
        .iter()
        .zip(&crown.mesh.positions)
        .enumerate()
    {
        if i < offset || mask[i] {
            assert_bits_eq(before, after);
        }
    }
    let unlocked_clearance =
        outer_plane_clearance(&crown, offset, disc.center, disc.normal, disc.radius, &mask);
    assert!(
        unlocked_clearance >= 0.10 - CONTACT_TOLERANCE_MM,
        "unlocked clearance {unlocked_clearance}"
    );
    verification::verify(&crown, &inner, &die, &params);
}

#[test]
fn disc_trim_oblique_plane_and_two_crown_separation() {
    let (mut die, mut inner, mut crown, params) = scene();
    let offset = inner.mesh.positions.len();
    // Non-grid-aligned rotation of the whole frame plus an oblique cutting plane normal.
    let q = DQuat::from_axis_angle(DVec3::new(-0.42, 0.73, 0.54).normalize(), 0.61);
    for mesh in [&mut die.mesh, &mut inner.mesh, &mut crown.mesh] {
        for p in &mut mesh.positions {
            *p = q * *p;
        }
    }
    for p in &mut die.margin {
        *p = q * *p;
    }
    die.axis = q * die.axis;
    inner.axis = q * inner.axis;
    crown.radial_pole = q * crown.radial_pole;

    let oblique_normal = (q * DVec3::new(0.92, 0.32, 0.22)).normalize();
    let peak = *crown.mesh.positions[offset..]
        .iter()
        .max_by(|a, b| a.dot(oblique_normal).total_cmp(&b.dot(oblique_normal)))
        .unwrap();
    let disc = CuttingDisc::new(peak - oblique_normal * 0.18, oblique_normal, 6.0, 0.08);
    let report = trim_with_disc(&mut crown, &inner, &params, &disc, &[]).unwrap();
    assert!(report.thickness_ok, "{report:?}");
    let measured =
        outer_plane_clearance(&crown, offset, disc.center, disc.normal, disc.radius, &[]);
    assert!(
        measured >= 0.08 - CONTACT_TOLERANCE_MM,
        "oblique clearance {measured}"
    );
    verification::verify(&crown, &inner, &die, &params);

    // Two adjacent crowns overlapping along an oblique interproximal axis, separated
    // by a shared cutting disc plane into an exact total gap of 0.16 mm.
    let (_, inner_a, mut crown_a, params) = scene();
    let mut inner_b = inner_a.clone();
    let mut crown_b = crown_a.clone();
    let offset_a = inner_a.mesh.positions.len();
    let right_a = crown_a.mesh.positions[offset_a..]
        .iter()
        .map(|p| p.x)
        .fold(f64::NEG_INFINITY, f64::max);
    let left_b = crown_b.mesh.positions[offset_a..]
        .iter()
        .map(|p| p.x)
        .fold(f64::INFINITY, f64::min);
    // Shift crown B so it overlaps crown A by 0.24 mm.
    let shift = DVec3::new(right_a - left_b - 0.24, 0.0, 0.0);
    for p in &mut inner_b.mesh.positions {
        *p += shift;
    }
    for p in &mut crown_b.mesh.positions {
        *p += shift;
    }
    crown_b.radial_pole += shift;
    let plane_x = right_a - 0.12;
    let total_gap = 0.16;
    let center = DVec3::new(plane_x, 0.0, 3.0);
    let disc_a = CuttingDisc::new(center, DVec3::X, 6.0, total_gap * 0.5);
    let disc_b = CuttingDisc::new(center, -DVec3::X, 6.0, total_gap * 0.5);
    let rep_a = trim_with_disc(&mut crown_a, &inner_a, &params, &disc_a, &[]).unwrap();
    let rep_b = trim_with_disc(&mut crown_b, &inner_b, &params, &disc_b, &[]).unwrap();
    assert!(rep_a.thickness_ok && rep_b.thickness_ok);
    let clear_a = outer_plane_clearance(&crown_a, offset_a, center, DVec3::X, 6.0, &[]);
    let clear_b = outer_plane_clearance(&crown_b, offset_a, center, -DVec3::X, 6.0, &[]);
    assert!(
        clear_a + clear_b >= total_gap - 2.0 * CONTACT_TOLERANCE_MM,
        "separated gap {} (a={clear_a}, b={clear_b})",
        clear_a + clear_b
    );
}

#[test]
fn disc_trim_preserves_thickness_and_rejects_degenerate_inputs() {
    let (die, inner, base_crown, params) = scene();
    let offset = inner.mesh.positions.len();
    let mesial_peak = *base_crown.mesh.positions[offset..]
        .iter()
        .max_by(|a, b| a.x.total_cmp(&b.x))
        .unwrap();

    // Place the disc 2.5 mm inside the crown so it hits minimum wall thickness.
    let mut deep_crown = base_crown.clone();
    let deep_disc = CuttingDisc {
        center: mesial_peak - DVec3::X * 2.5,
        normal: DVec3::X,
        radius: 6.0,
        gap: 0.10,
        max_move: 3.0,
    };
    let report = trim_with_disc(&mut deep_crown, &inner, &params, &deep_disc, &[]).unwrap();
    assert!(
        !report.thickness_ok,
        "should stop at minimum wall thickness"
    );
    verification::verify(&deep_crown, &inner, &die, &params);

    // Invalid parameters and degenerate meshes fail cleanly without modifying the crown.
    let bad_discs = [
        CuttingDisc::new(DVec3::NAN, DVec3::X, 5.0, 0.05),
        CuttingDisc::new(DVec3::ZERO, DVec3::ZERO, 5.0, 0.05),
        CuttingDisc::new(DVec3::ZERO, DVec3::NAN, 5.0, 0.05),
        CuttingDisc::new(DVec3::ZERO, DVec3::X, 0.0, 0.05),
        CuttingDisc::new(DVec3::ZERO, DVec3::X, -2.0, 0.05),
        CuttingDisc::new(DVec3::ZERO, DVec3::X, 5.0, -0.05),
        CuttingDisc::new(DVec3::ZERO, DVec3::X, 5.0, f64::NAN),
        CuttingDisc {
            max_move: -1.0,
            ..CuttingDisc::new(DVec3::ZERO, DVec3::X, 5.0, 0.05)
        },
    ];
    for disc in bad_discs {
        let mut crown = base_crown.clone();
        assert!(trim_with_disc(&mut crown, &inner, &params, &disc, &[]).is_err());
        assert_eq!(crown.mesh.positions, base_crown.mesh.positions);
    }
    let valid_disc = CuttingDisc::new(mesial_peak, DVec3::X, 5.0, 0.05);
    let mut crown = base_crown.clone();
    assert!(trim_with_disc(&mut crown, &inner, &params, &valid_disc, &[false]).is_err());
    assert_eq!(crown.mesh.positions, base_crown.mesh.positions);

    let mut empty_crown = base_crown.clone();
    empty_crown.mesh = TriMesh::default();
    assert!(trim_with_disc(&mut empty_crown, &inner, &params, &valid_disc, &[]).is_err());
}
