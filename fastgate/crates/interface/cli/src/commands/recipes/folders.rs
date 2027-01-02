//! The machine decides whether this step can use the RAM cache. The step itself may
//! always choose its existing disk directory without changing the recipe's outputs.
use super::Kitchen;
use fastgate_queue::builds::RecipeFolder;
use fastgate_run::recipes::folder::{Files, Folders, Measurement, Working};
use std::path::Path;

impl Folders for Kitchen<'_> {
    fn claim(
        &self,
        name: &str,
        directory: &Path,
        measured: &Measurement,
    ) -> Result<Box<dyn Working>, String> {
        let (budget, after) = super::super::run::recipe_budget(self.home.root(), self.loaded)?;
        self.lease
            .recipe_folder(name, directory, measured.bytes, measured.peak, budget)
            .map(|folder| folder.with_expiry(self.home.root(), after))
            .map(Active)
            .map(|folder| Box::new(folder) as Box<dyn Working>)
    }

    fn measure(&self, directory: &Path) -> Result<Measurement, String> {
        super::super::run::recipe_budget(self.home.root(), self.loaded)?;
        let (bytes, peak) = self
            .lease
            .recipe_measurement(directory)
            .map_err(|e| format!("the disk folder could not be measured: {e}"))?;
        Ok(Measurement {
            directory: directory.into(),
            bytes,
            peak,
        })
    }
}

struct Active(RecipeFolder);

impl Working for Active {
    fn directory(&self) -> &Path {
        self.0.directory()
    }

    fn finish(self: Box<Self>, passed: bool) -> Result<Files, String> {
        let capacity_bytes = self.0.capacity();
        let result = self
            .0
            .finish(passed)
            .map_err(|e| format!("the RAM folder could not be measured: {e}"))?;
        Ok(Files {
            capacity_bytes,
            occupied_bytes: result.bytes,
            write_bytes: result.written,
        })
    }
}
