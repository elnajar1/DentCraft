//! Faces that repeat a vertex index carry no surface: STL, PLY and OBJ all drop them on import.

use dentcraft_io::{read_obj, read_ply, read_stl};

/// Unit square corners, counter-clockwise from the origin.
const CORNERS: [[f64; 3]; 4] = [
    [0.0, 0.0, 0.0],
    [1.0, 0.0, 0.0],
    [1.0, 1.0, 0.0],
    [0.0, 1.0, 0.0],
];

fn ply(faces: &[&[u32]]) -> String {
    let mut out = format!(
        "ply\nformat ascii 1.0\nelement vertex {}\n\
         property double x\nproperty double y\nproperty double z\n\
         element face {}\nproperty list uchar int vertex_indices\nend_header\n",
        CORNERS.len(),
        faces.len()
    );
    for c in CORNERS {
        out.push_str(&format!("{} {} {}\n", c[0], c[1], c[2]));
    }
    for face in faces {
        let indices: Vec<String> = face.iter().map(|i| i.to_string()).collect();
        out.push_str(&format!("{} {}\n", face.len(), indices.join(" ")));
    }
    out
}

fn obj(faces: &[&[u32]]) -> String {
    let mut out = String::new();
    for c in CORNERS {
        out.push_str(&format!("v {} {} {}\n", c[0], c[1], c[2]));
    }
    for face in faces {
        let indices: Vec<String> = face.iter().map(|i| (i + 1).to_string()).collect();
        out.push_str(&format!("f {}\n", indices.join(" ")));
    }
    out
}

/// ASCII STL with every polygon fan-triangulated, the collapsed triangles included.
fn stl(faces: &[&[u32]]) -> String {
    let mut out = String::from("solid t\n");
    for face in faces {
        for k in 1..face.len() - 1 {
            out.push_str("facet normal 0 0 1\nouter loop\n");
            for i in [face[0], face[k], face[k + 1]] {
                let c = CORNERS[i as usize];
                out.push_str(&format!("vertex {} {} {}\n", c[0], c[1], c[2]));
            }
            out.push_str("endloop\nendfacet\n");
        }
    }
    out.push_str("endsolid t\n");
    out
}

/// Triangle counts of the same faces read as PLY, OBJ and STL.
fn counts(faces: &[&[u32]]) -> [usize; 3] {
    [
        read_ply(ply(faces).as_bytes()).unwrap().triangle_count(),
        read_obj(obj(faces).as_bytes()).unwrap().triangle_count(),
        read_stl(stl(faces).as_bytes()).unwrap().triangle_count(),
    ]
}

#[test]
fn repeated_index_faces_are_dropped_like_stl() {
    let faces: &[&[u32]] = &[&[0, 1, 2], &[0, 0, 1], &[1, 2, 2], &[3, 0, 3], &[0, 2, 3]];
    assert_eq!(counts(faces), [2, 2, 2]);
    let from_ply = read_ply(ply(faces).as_bytes()).unwrap();
    let from_obj = read_obj(obj(faces).as_bytes()).unwrap();
    assert_eq!(from_ply.triangles, vec![[0, 1, 2], [0, 2, 3]]);
    assert_eq!(from_obj, from_ply);
    // Vertices stay, even those only a dropped face used.
    assert_eq!(from_ply.vertex_count(), 4);
}

#[test]
fn quad_with_a_repeated_corner_keeps_only_its_real_triangle() {
    // Fan triangulation of 0 1 1 2 gives [0 1 1], collapsed, and [0 1 2].
    let faces: &[&[u32]] = &[&[0, 1, 1, 2]];
    assert_eq!(counts(faces), [1, 1, 1]);
    assert_eq!(
        read_obj(obj(faces).as_bytes()).unwrap().triangles,
        vec![[0, 1, 2]]
    );
    // A quad whose repeated corner sits mid-fan collapses both halves but one.
    assert_eq!(counts(&[&[0, 2, 2, 3], &[0, 1, 2, 3]]), [3, 3, 3]);
}

#[test]
fn a_file_of_only_collapsed_faces_has_no_triangles() {
    let faces: &[&[u32]] = &[&[0, 0, 1], &[1, 2, 1], &[3, 3, 3], &[0, 1, 1, 0]];
    assert_eq!(counts(faces), [0, 0, 0]);
    let mesh = read_ply(ply(faces).as_bytes()).unwrap();
    assert!(mesh.triangles.is_empty());
    assert_eq!(mesh.vertex_count(), 4);
}
