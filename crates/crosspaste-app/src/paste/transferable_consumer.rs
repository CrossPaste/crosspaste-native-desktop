//! Port of Kotlin `DesktopTransferableConsumer` (with the `TransferableConsumer` interface's
//! `preCollect` and `updatePasteData`): one capture, from what the platform read to the
//! released row. Kotlin keys the work by AWT flavor group; here each representation the
//! platform layer normalized is one group, read by the plugin that accepts it.

use std::sync::Arc;

use crosspaste_platform::pasteboard::{PasteboardContents, Representation};
use crosspaste_storage::paste::SqlPasteDao;

use super::PasteSourceContext;
use super::paste_collector::PasteCollector;
use super::paste_release_service::PasteReleaseService;
use super::plugin::type_plugin::{LoadContext, PasteTypePlugin};

pub struct TransferableConsumer {
    app_instance_id: String,
    dao: Arc<SqlPasteDao>,
    release_service: Arc<PasteReleaseService>,
    plugins: Vec<Box<dyn PasteTypePlugin>>,
}

impl TransferableConsumer {
    pub fn new(
        app_instance_id: String,
        dao: Arc<SqlPasteDao>,
        release_service: Arc<PasteReleaseService>,
        plugins: Vec<Box<dyn PasteTypePlugin>>,
    ) -> Self {
        Self {
            app_instance_id,
            dao,
            release_service,
            plugins,
        }
    }

    fn plugin(&self, representation: &Representation) -> Option<&dyn PasteTypePlugin> {
        self.plugins
            .iter()
            .find(|p| p.accepts(representation))
            .map(Box::as_ref)
    }

    /// Records the contents as a paste. Blocks on the database and on HTML parsing.
    pub fn consume(
        &self,
        contents: &PasteboardContents,
        source_context: PasteSourceContext,
    ) -> Result<(), crosspaste_storage::Error> {
        let representations = &contents.representations;
        let mut collector = PasteCollector::new(
            representations.len(),
            &self.app_instance_id,
            &self.dao,
            &self.release_service,
            source_context,
        );

        for (index, representation) in representations.iter().enumerate() {
            let Some(plugin) = self.plugin(representation) else {
                continue;
            };
            if collector.need_pre_collection_item(index, plugin.name()) {
                collector.pre_collect_item(index, plugin.name(), plugin.create_pre_paste_item());
            }
        }

        let Some(id) = collector.create_pre_paste_data()? else {
            return Ok(());
        };
        let context = LoadContext {
            paste_id: id,
            contents,
        };
        for (index, representation) in representations.iter().enumerate() {
            let Some(plugin) = self.plugin(representation) else {
                continue;
            };
            if !collector.need_update_collect_item(index, plugin.name()) {
                continue;
            }
            let Some(pre) = collector.pre_collected_item(index, plugin.name()) else {
                continue;
            };
            match plugin.load_representation(&context, pre, representation) {
                Ok(Some(item)) => collector.update_collect_item(index, plugin.name(), |_| item),
                Ok(None) => {}
                Err(error) => collector.collect_error(id, index, &error),
            }
        }
        collector.complete_collect(id);
        Ok(())
    }
}
