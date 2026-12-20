//! The DentCraft case model: teeth, restorations, pontic bases, scans and materials.

mod case;
mod design;
mod material;
mod tooth;

pub use case::{Case, CaseFileError, CaseIssue, Connector, RestorationKind, Scan, ScanRole, Unit};
pub use design::{
    AnatomyDesign, ContactDesign, Design, InnerSurfaceOverrides, JawFrame, PonticBaseDesign,
    PonticBaseKind, ToothDesign,
};
pub use material::Material;
pub use tooth::{Arch, Fdi, InvalidFdi, ToothType};
