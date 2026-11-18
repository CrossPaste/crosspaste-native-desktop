//! Ports of the Kotlin desktop type plugins (`DesktopTextTypePlugin`, `DesktopHtmlTypePlugin`,
//! `DesktopRtfTypePlugin`, `DesktopUrlTypePlugin`, `DesktopFilesTypePlugin`,
//! `DesktopImageTypePlugin`): each turns one representation of the
//! clipboard into a paste item. As in Kotlin, a plugin first collects an empty placeholder
//! item (`createPrePasteItem`), which the LOADING row stores, then fills it from the
//! representation (`loadRepresentation`).
//!
//! The identifiers are Kotlin's plugin identities, so a captured item's `identifiers` match a
//! Kotlin capture of the same content. `DesktopColorTypePlugin` reads no representation on
//! desktop (colors come from text, see `TextToColorPlugin`), and the write side
//! (`buildTransferable`) comes with clipboard writes.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crosspaste_core::file_name_normalizer::normalize;
use crosspaste_core::file_utils::{
    calculate_total_size_with_limit, copy_path, get_file_info_tree, get_image_ext_from_file_name,
};
use crosspaste_core::html::first_img_src;
use crosspaste_core::html_color::get_background_color;
use crosspaste_core::net::uri_path::last_path_segment;
use crosspaste_core::paste::{ExtraInfo, PasteCoordinate, PasteItem, create, properties};
use crosspaste_core::rtf;
use crosspaste_core::time::now_epoch_millis;
use crosspaste_platform::image::ImageWriter;
use crosspaste_platform::pasteboard::{PasteboardContents, Representation};
use crosspaste_storage::path::{AppFileType, UserDataPathProvider, create_paste_relative_path};

use crate::paste::image_handler::DesktopImageHandler;
use indexmap::IndexMap;
use tracing::warn;

/// HTML longer than this is not searched for a background color, which is then transparent.
/// html5ever's tree construction is quadratic in the nesting depth (a 128 KiB document of
/// nested `<div>`s parses in about 0.2 s, 440 KiB in about 3 s); any pasted HTML reaches this,
/// and a background is rarely what a document that size is copied for.
pub const MAX_BACKGROUND_HTML_BYTES: usize = 128 * 1024;

/// What a plugin reads a representation with besides the representation itself (Kotlin passes
/// the paste id and the transferable's flavor map).
pub struct LoadContext<'a> {
    /// The LOADING row, which names the directory copied files go to.
    pub paste_id: i64,
    /// Everything the platform read, for plugins that look at other representations.
    pub contents: &'a PasteboardContents,
}

/// The item filled from a representation, `None` to leave the placeholder, or the error Kotlin
/// records with `collectError`.
pub type LoadResult = io::Result<Option<PasteItem>>;

/// Kotlin `PasteTypePlugin`, the capture half.
pub trait PasteTypePlugin: Send + Sync {
    /// The plugin's identity, which Kotlin keys collected items by (its class).
    fn name(&self) -> &'static str;

    /// Whether this plugin reads the representation.
    fn accepts(&self, representation: &Representation) -> bool;

    /// The empty item the LOADING row holds while the representation is read.
    fn create_pre_paste_item(&self) -> PasteItem;

    /// The item filled from the representation, or `None` to leave the placeholder (which the
    /// process plugins then drop as invalid).
    fn load_representation(
        &self,
        context: &LoadContext<'_>,
        pre_item: &PasteItem,
        representation: &Representation,
    ) -> LoadResult;
}

/// What the file and image plugins need, injected by the caller.
pub struct FilePluginDependencies {
    pub app_instance_id: String,
    /// `maxBackupFileSize` in MiB: larger copied files are kept by reference.
    pub max_backup_file_size: i64,
    pub user_data_path_provider: Arc<UserDataPathProvider>,
    /// The platform's image codecs.
    pub image_writer: Arc<dyn ImageWriter>,
}

/// The type plugins in Kotlin's registration order.
pub fn type_plugins(dependencies: FilePluginDependencies) -> Vec<Box<dyn PasteTypePlugin>> {
    vec![
        Box::new(DesktopFilesTypePlugin {
            app_instance_id: dependencies.app_instance_id.clone(),
            max_backup_file_size: dependencies.max_backup_file_size,
            user_data_path_provider: dependencies.user_data_path_provider.clone(),
        }),
        Box::new(DesktopHtmlTypePlugin),
        Box::new(DesktopRtfTypePlugin),
        Box::new(DesktopImageTypePlugin {
            app_instance_id: dependencies.app_instance_id,
            image_handler: DesktopImageHandler::new(dependencies.image_writer),
            user_data_path_provider: dependencies.user_data_path_provider,
        }),
        Box::new(DesktopTextTypePlugin),
        Box::new(DesktopUrlTypePlugin),
    ]
}

/// A paste's coordinate when a plugin files what it read (Kotlin `PasteCoordinate(id,
/// appInstanceId)`, whose creation time defaults to now).
fn coordinate(app_instance_id: &str, paste_id: i64) -> PasteCoordinate {
    PasteCoordinate {
        id: paste_id,
        app_instance_id: app_instance_id.to_owned(),
        create_time: now_epoch_millis(),
    }
}

/// Kotlin `FileUtils.createPastePath(relativePath, isFile = true, ...)`: the path under the
/// managed directory of `app_file_type`, with its parent directories created.
fn create_paste_path(
    provider: &UserDataPathProvider,
    relative_path: &str,
    app_file_type: AppFileType,
) -> io::Result<PathBuf> {
    let path = provider.resolve(app_file_type).join(relative_path);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    Ok(path)
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn with_background(extra_info: Option<&ExtraInfo>, background: i32) -> Option<ExtraInfo> {
    let mut extra_info = extra_info.cloned().unwrap_or_default();
    extra_info.insert(properties::BACKGROUND.into(), background.into());
    Some(extra_info)
}

pub struct DesktopTextTypePlugin;

impl DesktopTextTypePlugin {
    /// The first of Kotlin's text identities (`Unicode String`, `text/plain`, `Plain Text`):
    /// the one its distinct step keeps.
    pub const UNICODE_STRING: &'static str = "Unicode String";
}

impl PasteTypePlugin for DesktopTextTypePlugin {
    fn name(&self) -> &'static str {
        "DesktopTextTypePlugin"
    }

    fn accepts(&self, representation: &Representation) -> bool {
        matches!(representation, Representation::Text(_))
    }

    fn create_pre_paste_item(&self) -> PasteItem {
        PasteItem::Text(create::text(
            vec![Self::UNICODE_STRING.into()],
            String::new(),
            None,
        ))
    }

    fn load_representation(
        &self,
        _: &LoadContext<'_>,
        pre_item: &PasteItem,
        representation: &Representation,
    ) -> LoadResult {
        let Representation::Text(text) = representation else {
            return Ok(None);
        };
        Ok(Some(PasteItem::Text(create::text(
            pre_item.identifiers().to_vec(),
            text.clone(),
            pre_item.extra_info().cloned(),
        ))))
    }
}

pub struct DesktopHtmlTypePlugin;

impl DesktopHtmlTypePlugin {
    pub const HTML_ID: &'static str = "text/html";
}

impl PasteTypePlugin for DesktopHtmlTypePlugin {
    fn name(&self) -> &'static str {
        "DesktopHtmlTypePlugin"
    }

    fn accepts(&self, representation: &Representation) -> bool {
        matches!(representation, Representation::Html(_))
    }

    fn create_pre_paste_item(&self) -> PasteItem {
        PasteItem::Html(create::html(
            vec![Self::HTML_ID.into()],
            String::new(),
            None,
        ))
    }

    fn load_representation(
        &self,
        _: &LoadContext<'_>,
        pre_item: &PasteItem,
        representation: &Representation,
    ) -> LoadResult {
        let Representation::Html(html) = representation else {
            return Ok(None);
        };
        let background = if html.len() <= MAX_BACKGROUND_HTML_BYTES {
            get_background_color(html).unwrap_or(0)
        } else {
            0
        };
        Ok(Some(PasteItem::Html(create::html(
            pre_item.identifiers().to_vec(),
            html.clone(),
            with_background(pre_item.extra_info(), background),
        ))))
    }
}

pub struct DesktopRtfTypePlugin;

impl DesktopRtfTypePlugin {
    pub const RTF_ID: &'static str = "text/rtf";
}

impl PasteTypePlugin for DesktopRtfTypePlugin {
    fn name(&self) -> &'static str {
        "DesktopRtfTypePlugin"
    }

    fn accepts(&self, representation: &Representation) -> bool {
        matches!(representation, Representation::Rtf(_))
    }

    fn create_pre_paste_item(&self) -> PasteItem {
        PasteItem::Rtf(create::rtf(vec![Self::RTF_ID.into()], String::new(), None))
    }

    /// Kotlin converts the RTF to HTML only for a background color. Swing's HTML writer never
    /// writes one, so the background is transparent, and the conversion fails exactly where the
    /// RTF reader does, which leaves the placeholder.
    fn load_representation(
        &self,
        _: &LoadContext<'_>,
        pre_item: &PasteItem,
        representation: &Representation,
    ) -> LoadResult {
        let Representation::Rtf(rtf) = representation else {
            return Ok(None);
        };
        if rtf::get_text(rtf).is_none() {
            warn!("Failed to convert RTF to HTML");
            return Ok(None);
        }
        Ok(Some(PasteItem::Rtf(create::rtf(
            pre_item.identifiers().to_vec(),
            rtf.clone(),
            with_background(pre_item.extra_info(), 0),
        ))))
    }
}

pub struct DesktopUrlTypePlugin;

impl DesktopUrlTypePlugin {
    pub const URL: &'static str = "application/x-java-url";
}

impl PasteTypePlugin for DesktopUrlTypePlugin {
    fn name(&self) -> &'static str {
        "DesktopUrlTypePlugin"
    }

    fn accepts(&self, representation: &Representation) -> bool {
        matches!(representation, Representation::Url(_))
    }

    fn create_pre_paste_item(&self) -> PasteItem {
        PasteItem::Url(create::url(vec![Self::URL.into()], "", None))
    }

    fn load_representation(
        &self,
        _: &LoadContext<'_>,
        pre_item: &PasteItem,
        representation: &Representation,
    ) -> LoadResult {
        let Representation::Url(url) = representation else {
            return Ok(None);
        };
        Ok(Some(PasteItem::Url(create::url(
            pre_item.identifiers().to_vec(),
            url,
            pre_item.extra_info().cloned(),
        ))))
    }
}

/// Copied files. They are copied into managed storage, or, when they add up to more than
/// `maxBackupFileSize` or already live in it, kept where they are by reference (`basePath`).
pub struct DesktopFilesTypePlugin {
    app_instance_id: String,
    max_backup_file_size: i64,
    user_data_path_provider: Arc<UserDataPathProvider>,
}

impl DesktopFilesTypePlugin {
    pub const FILE_LIST_ID: &'static str = "application/x-java-file-list";
}

impl PasteTypePlugin for DesktopFilesTypePlugin {
    fn name(&self) -> &'static str {
        "DesktopFilesTypePlugin"
    }

    fn accepts(&self, representation: &Representation) -> bool {
        matches!(representation, Representation::Files(_))
    }

    fn create_pre_paste_item(&self) -> PasteItem {
        PasteItem::Files(create::files(
            vec![Self::FILE_LIST_ID.into()],
            None,
            Vec::new(),
            IndexMap::new(),
            None,
        ))
    }

    fn load_representation(
        &self,
        context: &LoadContext<'_>,
        pre_item: &PasteItem,
        representation: &Representation,
    ) -> LoadResult {
        let Representation::Files(paths) = representation else {
            return Ok(None);
        };
        let Some(first) = paths.first() else {
            return Ok(None);
        };
        let provider = &self.user_data_path_provider;
        let parent_path = first.parent().unwrap_or(first);
        let max_backup_file_size = self.max_backup_file_size.saturating_mul(1024 * 1024);
        let copy_size_exceeding =
            max_backup_file_size < calculate_total_size_with_limit(paths, max_backup_file_size);
        let copy_from_crosspaste = paths
            .iter()
            .any(|path| path.starts_with(provider.storage_root()));
        let use_ref_copy_files = copy_size_exceeding || copy_from_crosspaste;

        let coordinate = coordinate(&self.app_instance_id, context.paste_id);
        let mut file_info_trees = IndexMap::new();
        let mut relative_path_list = Vec::new();
        for path in paths {
            let origin_file_name = file_name(path);
            if use_ref_copy_files {
                relative_path_list.push(origin_file_name.clone());
                file_info_trees.insert(origin_file_name, get_file_info_tree(path)?);
            } else {
                let file_name = normalize(&origin_file_name);
                let relative_path = create_paste_relative_path(&coordinate, &file_name);
                let file_path = create_paste_path(provider, &relative_path, AppFileType::File)?;
                copy_path(path, &file_path).map_err(|e| {
                    io::Error::new(
                        e.kind(),
                        format!("Failed to copy file {}: {e}", path.display()),
                    )
                })?;
                relative_path_list.push(relative_path);
                file_info_trees.insert(file_name, get_file_info_tree(&file_path)?);
            }
        }
        Ok(Some(PasteItem::Files(create::files(
            pre_item.identifiers().to_vec(),
            use_ref_copy_files.then(|| parent_path.to_string_lossy().into_owned()),
            relative_path_list,
            file_info_trees,
            pre_item.extra_info().cloned(),
        ))))
    }
}

/// A copied image (not a copied image file, which [`DesktopFilesTypePlugin`] keeps): written to
/// managed storage under the name of the copied HTML's first `<img>`, in the format its
/// extension names, else as a PNG with a random name.
pub struct DesktopImageTypePlugin {
    app_instance_id: String,
    image_handler: DesktopImageHandler,
    user_data_path_provider: Arc<UserDataPathProvider>,
}

impl DesktopImageTypePlugin {
    pub const X_JAVA_IMAGE: &'static str = "image/x-java-image";

    /// Kotlin `tryGetImageName`: the last path segment of the HTML's first `<img src>`.
    fn image_name(contents: &PasteboardContents) -> Option<String> {
        last_path_segment(&first_img_src(contents.html()?)?)
    }
}

impl PasteTypePlugin for DesktopImageTypePlugin {
    fn name(&self) -> &'static str {
        "DesktopImageTypePlugin"
    }

    fn accepts(&self, representation: &Representation) -> bool {
        matches!(representation, Representation::Image(_))
    }

    fn create_pre_paste_item(&self) -> PasteItem {
        PasteItem::Images(create::files(
            vec![Self::X_JAVA_IMAGE.into()],
            None,
            Vec::new(),
            IndexMap::new(),
            None,
        ))
    }

    fn load_representation(
        &self,
        context: &LoadContext<'_>,
        pre_item: &PasteItem,
        representation: &Representation,
    ) -> LoadResult {
        let Representation::Image(data) = representation else {
            return Ok(None);
        };
        // Next to files, the image is their icon.
        if context.contents.has_files() {
            return Ok(None);
        }
        let mut name = normalize(
            &Self::image_name(context.contents)
                .unwrap_or_else(|| format!("{}.png", uuid::Uuid::new_v4())),
        );
        let ext = match get_image_ext_from_file_name(&name) {
            Some(ext) => ext.to_owned(),
            None => {
                name.push_str(".png");
                "png".to_owned()
            }
        };
        let coordinate = coordinate(&self.app_instance_id, context.paste_id);
        let relative_path = create_paste_relative_path(&coordinate, &name);
        let image_path = create_paste_path(
            &self.user_data_path_provider,
            &relative_path,
            AppFileType::Image,
        )?;
        if !self.image_handler.write_image(data, &ext, &image_path) {
            warn!(
                "Failed to write image for pasteId={} path={}",
                context.paste_id,
                image_path.display()
            );
            return Ok(None);
        }
        let tree = get_file_info_tree(&image_path)?;
        Ok(Some(PasteItem::Images(create::files(
            pre_item.identifiers().to_vec(),
            None,
            vec![relative_path],
            IndexMap::from([(name, tree)]),
            pre_item.extra_info().cloned(),
        ))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(plugin: &dyn PasteTypePlugin, representation: Representation) -> Option<PasteItem> {
        let contents = PasteboardContents {
            representations: vec![representation.clone()],
        };
        let context = LoadContext {
            paste_id: 1,
            contents: &contents,
        };
        plugin
            .load_representation(&context, &plugin.create_pre_paste_item(), &representation)
            .unwrap()
    }

    #[test]
    fn html_records_its_background_or_transparent() {
        let PasteItem::Html(item) = load(
            &DesktopHtmlTypePlugin,
            Representation::Html("<div style=\"background-color: #123456\">x</div>".into()),
        )
        .unwrap() else {
            panic!("not html");
        };
        assert_eq!(item.identifiers, ["text/html"]);
        assert_eq!(item.background_color(), 0xFF12_3456_u32 as i32);
        let large = format!(
            "<div style=\"background-color: #123456\">{}</div>",
            "x".repeat(MAX_BACKGROUND_HTML_BYTES)
        );
        let PasteItem::Html(item) =
            load(&DesktopHtmlTypePlugin, Representation::Html(large)).unwrap()
        else {
            panic!("not html");
        };
        assert_eq!(item.background_color(), 0);
    }

    #[test]
    fn rtf_the_reader_rejects_keeps_the_placeholder() {
        assert!(
            load(
                &DesktopRtfTypePlugin,
                Representation::Rtf("{\\rtf1 a}}".into())
            )
            .is_none()
        );
        let PasteItem::Rtf(item) = load(
            &DesktopRtfTypePlugin,
            Representation::Rtf("{\\rtf1 a}".into()),
        )
        .unwrap() else {
            panic!("not rtf");
        };
        assert_eq!(item.identifiers, ["text/rtf"]);
        assert_eq!(item.extra_info.unwrap()["background"], 0);
    }

    #[test]
    fn each_plugin_reads_only_its_representation() {
        let text = Representation::Text("x".into());
        assert!(DesktopTextTypePlugin.accepts(&text));
        assert!(!DesktopHtmlTypePlugin.accepts(&text));
        assert!(load(&DesktopUrlTypePlugin, text.clone()).is_none());

        let (dir, files_plugin, image_plugin, _) = file_and_image_plugins(1);
        assert!(!files_plugin.accepts(&text));
        assert!(!image_plugin.accepts(&text));
        assert!(load(&files_plugin, text.clone()).is_none());
        assert!(load(&image_plugin, text).is_none());
        drop(dir);
    }

    use crate::paste::image_handler::tests::Recorder;
    use crosspaste_core::codec;
    use crosspaste_core::paste::FileInfoTree;

    fn file_and_image_plugins(
        max_backup_file_size: i64,
    ) -> (
        tempfile::TempDir,
        DesktopFilesTypePlugin,
        DesktopImageTypePlugin,
        Arc<Recorder>,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let storage = Arc::new(UserDataPathProvider::new(dir.path().join("storage")));
        let recorder = Arc::new(Recorder::default());
        let files = DesktopFilesTypePlugin {
            app_instance_id: "app".into(),
            max_backup_file_size,
            user_data_path_provider: storage.clone(),
        };
        let image = DesktopImageTypePlugin {
            app_instance_id: "app".into(),
            image_handler: DesktopImageHandler::new(recorder.clone()),
            user_data_path_provider: storage,
        };
        (dir, files, image, recorder)
    }

    fn load_in(
        plugin: &dyn PasteTypePlugin,
        paste_id: i64,
        representations: Vec<Representation>,
        target: usize,
    ) -> LoadResult {
        let contents = PasteboardContents { representations };
        let context = LoadContext {
            paste_id,
            contents: &contents,
        };
        plugin.load_representation(
            &context,
            &plugin.create_pre_paste_item(),
            &contents.representations[target],
        )
    }

    #[test]
    fn image_plugin_names_and_encodes_from_html_or_falls_back_to_png() {
        let (dir, _, plugin, recorder) = file_and_image_plugins(1);
        let storage = dir.path().join("storage");

        // Named from <img src>, keeping its case in the file name while lowercasing the format.
        let PasteItem::Images(jpg) = load_in(
            &plugin,
            7,
            vec![
                Representation::Html("<img src=\"https://example.com/a/Photo.JPG?x=1\">".into()),
                Representation::Image(b"pixels".to_vec()),
            ],
            1,
        )
        .unwrap()
        .unwrap() else {
            panic!("not images");
        };
        assert_eq!(jpg.identifiers, ["image/x-java-image"]);
        assert_eq!(jpg.base_path, None);
        assert_eq!(jpg.relative_path_list.len(), 1);
        assert!(jpg.relative_path_list[0].starts_with("app/"));
        assert!(jpg.relative_path_list[0].ends_with("/7/Photo.JPG"));
        let written = storage.join("images").join(&jpg.relative_path_list[0]);
        assert_eq!(
            jpg.file_info_tree_map.get("Photo.JPG"),
            Some(&FileInfoTree::File {
                size: std::fs::metadata(&written).unwrap().len() as i64,
                hash: codec::hash_file(&written).unwrap(),
            })
        );

        // Missing extension, non-image extension, and illegal characters in the decoded segment.
        for (id, src, expected_name) in [
            (8, "https://example.com/pictures/cat", "cat.png"),
            (9, "https://example.com/i/readme.txt", "readme.txt.png"),
            (10, "https://example.com/l/a%3Ab%7Cc.png", "a_b_c.png"),
            (11, "https://example.com/f.webp", "f.webp"),
        ] {
            let PasteItem::Images(item) = load_in(
                &plugin,
                id,
                vec![
                    Representation::Html(format!("<img src=\"{src}\">")),
                    Representation::Image(b"pixels".to_vec()),
                ],
                1,
            )
            .unwrap()
            .unwrap() else {
                panic!("not images for {src}");
            };
            assert!(
                item.relative_path_list[0].ends_with(&format!("/{id}/{expected_name}")),
                "{:?}",
                item.relative_path_list
            );
            assert!(item.file_info_tree_map.contains_key(expected_name));
            assert!(
                storage
                    .join("images")
                    .join(&item.relative_path_list[0])
                    .is_file()
            );
        }
        assert_eq!(*recorder.0.lock().unwrap(), ["jpg", "png", "png", "png"]);

        // No HTML, opaque URI, or invalid URI falls back to `{uuid}.png`.
        for (id, html) in [
            (12, None),
            (13, Some("<p>no image tag</p>")),
            (14, Some("<img src=\"data:image/png;base64,AAAA\">")),
            (15, Some("<img src=\"https://example.com/a[1].png\">")),
        ] {
            let mut reps = Vec::new();
            if let Some(html) = html {
                reps.push(Representation::Html(html.into()));
            }
            reps.push(Representation::Image(b"pixels".to_vec()));
            let idx = reps.len() - 1;
            let PasteItem::Images(item) = load_in(&plugin, id, reps, idx).unwrap().unwrap() else {
                panic!("not images for {id}");
            };
            let (name, _) = item.file_info_tree_map.iter().next().unwrap();
            let stem = name.strip_suffix(".png").expect("png fallback");
            assert!(uuid::Uuid::parse_str(stem).is_ok(), "{name}");
        }
    }

    #[test]
    fn image_plugin_skips_file_icons_and_unwritable_formats() {
        let (dir, _, plugin, recorder) = file_and_image_plugins(1);
        let storage = dir.path().join("storage");

        // Next to files, the image is their icon and is not written.
        assert!(
            load_in(
                &plugin,
                1,
                vec![
                    Representation::Files(vec![dir.path().join("any.txt")]),
                    Representation::Image(b"pixels".to_vec()),
                ],
                1,
            )
            .unwrap()
            .is_none()
        );
        assert!(recorder.0.lock().unwrap().is_empty());
        assert!(!storage.join("images").exists());

        // Unsupported extensions (HEIC, SVG) and undecodable bytes leave the placeholder.
        for (id, html, data) in [
            (
                2,
                "<img src=\"https://example.com/g.heic\">",
                &b"pixels"[..],
            ),
            (3, "<img src=\"https://example.com/h.svg\">", &b"pixels"[..]),
            (4, "<img src=\"https://example.com/i.png\">", &b""[..]),
        ] {
            assert!(
                load_in(
                    &plugin,
                    id,
                    vec![
                        Representation::Html(html.into()),
                        Representation::Image(data.to_vec()),
                    ],
                    1,
                )
                .unwrap()
                .is_none(),
                "{html}"
            );
        }
    }

    #[test]
    fn files_plugin_copies_and_normalizes_in_limit_files_and_trees() {
        let (dir, plugin, _, _) = file_and_image_plugins(1);
        let storage = dir.path().join("storage");
        let source = dir.path().join("source");
        std::fs::create_dir_all(source.join("sub")).unwrap();
        // A dotfile is legal on every OS filesystem and normalized to `unnamed.<ext>`.
        let awkward = source.join(".config");
        std::fs::write(&awkward, b"hello").unwrap();
        std::fs::write(source.join("sub/nested.bin"), [1, 2, 3, 4]).unwrap();

        assert!(
            load_in(&plugin, 1, vec![Representation::Files(Vec::new())], 0)
                .unwrap()
                .is_none()
        );

        let PasteItem::Files(item) = load_in(
            &plugin,
            5,
            vec![Representation::Files(vec![awkward, source.join("sub")])],
            0,
        )
        .unwrap()
        .unwrap() else {
            panic!("not files");
        };
        assert_eq!(item.identifiers, ["application/x-java-file-list"]);
        assert_eq!(item.base_path, None);
        assert_eq!(item.relative_path_list.len(), 2);
        assert!(item.relative_path_list[0].ends_with("/5/unnamed.config"));
        assert!(item.relative_path_list[1].ends_with("/5/sub"));
        assert_eq!(
            item.file_info_tree_map.keys().collect::<Vec<_>>(),
            ["unnamed.config", "sub"]
        );
        assert_eq!(
            std::fs::read(storage.join("files").join(&item.relative_path_list[0])).unwrap(),
            b"hello"
        );
        assert_eq!(
            std::fs::read(
                storage
                    .join("files")
                    .join(&item.relative_path_list[1])
                    .join("nested.bin")
            )
            .unwrap(),
            [1, 2, 3, 4]
        );
    }

    #[test]
    fn files_plugin_keeps_oversized_or_managed_files_by_reference() {
        // `max_backup_file_size = 0` (0 bytes) makes any non-empty file exceed the limit.
        let (dir, zero_limit, _, _) = file_and_image_plugins(0);
        let source = dir.path().join("source");
        std::fs::create_dir_all(&source).unwrap();
        let awkward = source.join(".config");
        std::fs::write(&awkward, b"oversized").unwrap();

        let PasteItem::Files(oversized) = load_in(
            &zero_limit,
            1,
            vec![Representation::Files(vec![awkward])],
            0,
        )
        .unwrap()
        .unwrap() else {
            panic!("not files");
        };
        assert_eq!(
            oversized.base_path.as_deref(),
            Some(source.to_string_lossy().as_ref())
        );
        assert_eq!(
            oversized.relative_path_list,
            [".config"],
            "reference pastes keep the original file name on disk"
        );
        assert!(oversized.file_info_tree_map.contains_key(".config"));
        assert!(!dir.path().join("storage/files").exists());

        // Small file already inside managed storage is also kept by reference, never re-copied.
        let (dir, generous, _, _) = file_and_image_plugins(32);
        let managed_dir = dir.path().join("storage/files/other/2026-01-01/1");
        std::fs::create_dir_all(&managed_dir).unwrap();
        let managed_file = managed_dir.join("kept.txt");
        std::fs::write(&managed_file, b"ok").unwrap();

        let PasteItem::Files(referenced) = load_in(
            &generous,
            2,
            vec![Representation::Files(vec![managed_file])],
            0,
        )
        .unwrap()
        .unwrap() else {
            panic!("not files");
        };
        assert_eq!(
            referenced.base_path.as_deref(),
            Some(managed_dir.to_string_lossy().as_ref())
        );
        assert_eq!(referenced.relative_path_list, ["kept.txt"]);
    }

    #[test]
    fn files_plugin_returns_err_when_copy_or_hashing_fails() {
        let (dir, plugin, _, _) = file_and_image_plugins(1);
        let missing = dir.path().join("missing.txt");
        let err = load_in(&plugin, 1, vec![Representation::Files(vec![missing])], 0).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);

        let (dir, zero_limit, _, _) = file_and_image_plugins(0);
        let missing = dir.path().join("missing_ref.txt");
        assert!(
            load_in(
                &zero_limit,
                1,
                vec![Representation::Files(vec![missing])],
                0
            )
            .is_err()
        );
    }
}
