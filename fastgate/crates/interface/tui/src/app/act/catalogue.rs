//! The settings pages' side of the program: reading every setting, and saving one in a layer's
//! file.

use crate::app::App;
use crate::app::message::Effect;
use crate::catalogue::{Catalogue, Layer, Saved};
use crate::cx::Catalogued;

impl App {
    /// Takes the settings the program read.
    pub(crate) fn catalogue_read(&mut self, read: Result<Catalogue, String>) {
        self.catalogue = match read {
            Ok(catalogue) => Catalogued::Read(catalogue),
            Err(why) => Catalogued::Failed(why),
        };
        self.need = crate::app::Need::Document;
    }

    /// Says what a save did, and reads the settings again.
    pub(crate) fn setting_saved(
        &mut self,
        _layer: Layer,
        _key: &str,
        _saved: Result<Saved, String>,
    ) -> Vec<Effect> {
        vec![Effect::ReadSettings]
    }
}
