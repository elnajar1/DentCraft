//! Mesh import and export.

mod cam_export;
mod obj;
mod ply;
mod stl;
mod zip;

use std::path::{Path, PathBuf};

use dentcraft_mesh::TriMesh;

pub use cam_export::{
    DENTCRAFT_VERSION, EXPORT_METADATA_FORMAT, EXPORT_METADATA_VERSION, ExportCasePackage,
    ExportMetadata, ExportParameters, ExportSkippedUnit, ExportUnitInfo, ExportUnitMesh,
    ExportZipEntry, ExportZipOptions, ExportZipReport, build_export_zip, rotate_mesh,
    rotation_to_plus_z, sanitize_name, unit_file_stem, write_export_zip,
};
pub use obj::{read_obj, write_obj};
pub use ply::{read_ply, write_ply_binary};
pub use stl::{read_stl, write_stl_binary};
pub use zip::{ZipWriter, read_zip};

#[derive(Debug, thiserror::Error)]
pub enum IoError {
    #[error("cannot read or write {path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("{path}: {message}")]
    Malformed { path: PathBuf, message: String },
    #[error("{path}: unsupported file type (expected .stl, .ply or .obj)")]
    Unsupported { path: PathBuf },
}

/// File formats DentCraft reads and writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Stl,
    Ply,
    Obj,
}

impl Format {
    /// Chooses the format from the file extension, ignoring case.
    pub fn from_path(path: &Path) -> Option<Format> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        match ext.as_str() {
            "stl" => Some(Format::Stl),
            "ply" => Some(Format::Ply),
            "obj" => Some(Format::Obj),
            _ => None,
        }
    }
}

/// A mesh read from a file, with the count of faces the import dropped.
#[derive(Clone, Debug, PartialEq)]
pub struct Imported {
    pub mesh: TriMesh,
    /// Triangles that repeated a vertex index, after welding (STL) or fan triangulation (PLY,
    /// OBJ): they collapse onto an edge or a point and carry no surface. Their vertices stay.
    pub collapsed_dropped: usize,
}

/// Drops the triangles that repeat a vertex index, so every reader hands on the same faces.
fn drop_collapsed(mut mesh: TriMesh) -> Imported {
    let before = mesh.triangles.len();
    mesh.triangles
        .retain(|t| t[0] != t[1] && t[1] != t[2] && t[0] != t[2]);
    let collapsed_dropped = before - mesh.triangles.len();
    Imported {
        mesh,
        collapsed_dropped,
    }
}

/// Reads a mesh, choosing the format from the file extension.
pub fn load_mesh(path: &Path) -> Result<TriMesh, IoError> {
    import_mesh(path).map(|imported| imported.mesh)
}

/// Like [`load_mesh`], and also reports how many collapsed faces the import dropped.
pub fn import_mesh(path: &Path) -> Result<Imported, IoError> {
    let format =
        Format::from_path(path).ok_or_else(|| IoError::Unsupported { path: path.into() })?;
    let bytes = std::fs::read(path).map_err(|source| IoError::Io {
        path: path.into(),
        source,
    })?;
    let malformed = |message: String| IoError::Malformed {
        path: path.into(),
        message,
    };
    match format {
        Format::Stl => stl::parse(&bytes),
        Format::Ply => ply::parse(&bytes),
        Format::Obj => obj::parse(&bytes),
    }
    .map(drop_collapsed)
    .map_err(malformed)
}

/// Writes a mesh as binary STL, binary PLY or OBJ, chosen from the file extension.
pub fn save_mesh(path: &Path, mesh: &TriMesh) -> Result<(), IoError> {
    let format =
        Format::from_path(path).ok_or_else(|| IoError::Unsupported { path: path.into() })?;
    let bytes = match format {
        Format::Stl => write_stl_binary(mesh),
        Format::Ply => write_ply_binary(mesh),
        Format::Obj => write_obj(mesh).into_bytes(),
    };
    std::fs::write(path, bytes).map_err(|source| IoError::Io {
        path: path.into(),
        source,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::DVec3;

    #[test]
    fn format_follows_extension_ignoring_case() {
        for (name, format) in [
            ("a.STL", Some(Format::Stl)),
            ("a.Ply", Some(Format::Ply)),
            ("dir/a.obj", Some(Format::Obj)),
            ("a.txt", None),
            ("a", None),
        ] {
            assert_eq!(Format::from_path(Path::new(name)), format, "{name}");
        }
    }

    #[test]
    fn save_and_load_round_trip_each_format() {
        let dir = std::env::temp_dir().join(format!("dentcraft-io-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mesh = TriMesh::new(
            vec![DVec3::ZERO, DVec3::X, DVec3::Y, DVec3::Z],
            vec![[0, 2, 1], [0, 1, 3], [1, 2, 3], [0, 3, 2]],
        );
        for name in ["t.stl", "t.PLY", "t.obj"] {
            let path = dir.join(name);
            save_mesh(&path, &mesh).unwrap();
            let back = load_mesh(&path).unwrap();
            assert_eq!(
                (back.vertex_count(), back.triangle_count()),
                (4, 4),
                "{name}"
            );
        }
        let err = save_mesh(&dir.join("t.txt"), &mesh).unwrap_err();
        assert!(err.to_string().contains("expected .stl, .ply or .obj"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn import_counts_the_collapsed_faces_it_drops() {
        let dir = std::env::temp_dir().join(format!("dentcraft-io-drop-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let obj = "v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\nf 1 1 2\nf 1 2 2 3\n";
        let ply = "ply\nformat ascii 1.0\nelement vertex 3\nproperty float x\n\
            property float y\nproperty float z\nelement face 2\n\
            property list uchar int vertex_indices\nend_header\n\
            0 0 0\n1 0 0\n0 1 0\n3 0 1 2\n3 2 2 2\n";
        let stl = "solid t\nouter loop\nvertex 0 0 0\nvertex 1 0 0\nvertex 0 1 0\nendloop\n\
            outer loop\nvertex 0 0 0\nvertex 0 0 0\nvertex 1 0 0\nendloop\nendsolid t\n";
        for (name, text, kept, dropped) in [
            ("c.obj", obj, 2, 2),
            ("c.ply", ply, 1, 1),
            ("c.stl", stl, 1, 1),
        ] {
            let path = dir.join(name);
            std::fs::write(&path, text).unwrap();
            let imported = import_mesh(&path).unwrap();
            assert_eq!(
                (imported.mesh.triangle_count(), imported.collapsed_dropped),
                (kept, dropped),
                "{name}"
            );
            assert_eq!(load_mesh(&path).unwrap(), imported.mesh, "{name}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
