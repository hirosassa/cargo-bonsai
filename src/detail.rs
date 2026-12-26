//! Finer-grained size views of the linked binary that `report` can append: bytes per module
//! and generic functions instantiated several times.

use crate::lines::FileSizes;
use crate::symbols::{Duplicate, Error, SectionSizes, duplicates, sizes_by_module};

/// What the user asked `report` to show beyond the per-dependency table.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Detail {
    pub modules: Option<ModuleSizes>,
    pub duplicates: Option<Vec<Duplicate>>,
    pub files: Option<FileSizes>,
    pub sections: Option<SectionSizes>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleSizes {
    pub depth: usize,
    /// Largest first.
    pub rows: Vec<(String, u64)>,
}

impl Detail {
    /// Reads the requested views from `binary`.
    ///
    /// # Errors
    /// Fails when `binary` is not a recognised object file or the totals overflow.
    pub fn of(
        binary: &[u8],
        module_depth: Option<usize>,
        with_duplicates: bool,
    ) -> Result<Self, Error> {
        let modules = module_depth
            .map(|depth| {
                let mut rows: Vec<(String, u64)> =
                    sizes_by_module(binary, depth)?.into_iter().collect();
                rows.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
                Ok::<_, Error>(ModuleSizes { depth, rows })
            })
            .transpose()?;
        let duplicates = with_duplicates.then(|| duplicates(binary)).transpose()?;
        Ok(Self {
            modules,
            duplicates,
            files: None,
            sections: None,
        })
    }
}
