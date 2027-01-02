//! HUD image and font resolution for the Lua `ui` table. Images cook and load in the background
//! through the render texture cache; UI slots lease the render texture until they are unbound.
//! Missing assets warn once and render a fallback without blocking the frame.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};

use scene::AssetId;

const MAX_HUD_IMAGES: usize = script::MAX_HUD_IMAGES;
const SKIPPED_DIRS: &[&str] = &["cooked", "target", "src", "node_modules", ".git"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ImageState {
    Cooking,
    Cooked,
    Requested,
    Ready,
    Missing,
}

struct HudImage {
    state: ImageState,
    ktx2: Option<PathBuf>,
    dimensions: [u32; 2],
    ui_texture: Option<ui::TextureId>,
    render_texture: Option<render::TextureId>,
    last_used: u64,
}

struct PendingRelease {
    asset: AssetId,
    ui_texture: Option<ui::TextureId>,
    render_requested: bool,
}

struct CookOutcome {
    asset: AssetId,
    result: Result<(PathBuf, [u32; 2]), String>,
}

/// HUD image table: asset GUID -> UI texture slot bound to a leased render texture.
pub(crate) struct HudImages {
    roots: Vec<PathBuf>,
    sources: HashMap<AssetId, PathBuf>,
    sources_scanned: bool,
    entries: HashMap<AssetId, HudImage>,
    pending: Vec<PendingRelease>,
    warned: HashSet<AssetId>,
    status: Option<String>,
    frame: u64,
    cook_tx: Sender<CookOutcome>,
    cook_rx: Receiver<CookOutcome>,
    externals: Vec<render::UiExternal>,
}

impl HudImages {
    pub(crate) fn new() -> Self {
        let (cook_tx, cook_rx) = mpsc::channel();
        Self {
            roots: Vec::new(),
            sources: HashMap::new(),
            sources_scanned: false,
            entries: HashMap::new(),
            pending: Vec::new(),
            warned: HashSet::new(),
            status: None,
            frame: 0,
            cook_tx,
            cook_rx,
            externals: Vec::new(),
        }
    }

    pub(crate) fn set_roots(&mut self, roots: Vec<PathBuf>) {
        if roots == self.roots {
            return;
        }
        self.roots = roots;
        self.sources.clear();
        self.sources_scanned = false;
    }

    pub(crate) fn externals(&self) -> &[render::UiExternal] {
        &self.externals
    }

    pub(crate) fn take_status(&mut self) -> Option<String> {
        self.status.take()
    }

    #[cfg(test)]
    pub(crate) fn image_count(&self) -> usize {
        self.entries.len()
    }

    fn note_status(&mut self, message: String) {
        if self.status.is_none() {
            self.status = Some(message);
        }
    }

    fn warn_once(&mut self, asset: AssetId, message: String) {
        if self.warned.insert(asset) {
            self.note_status(message);
        }
    }

    /// Releases cached bindings and textures. The actual unbind/release deltas are pushed at the
    /// start of the next HUD frame, when a UI builder is available.
    pub(crate) fn reset(&mut self) {
        for (asset, entry) in self.entries.drain() {
            let render_requested = matches!(entry.state, ImageState::Requested | ImageState::Ready);
            self.pending.push(PendingRelease {
                asset,
                ui_texture: entry.ui_texture,
                render_requested,
            });
        }
        self.sources.clear();
        self.sources_scanned = false;
        self.warned.clear();
        self.externals.clear();
    }

    /// Starts a HUD frame: advances pending releases, cook results and asynchronous requests.
    pub(crate) fn begin_frame(
        &mut self,
        ui: &mut ui::Ui<'_>,
        mut render: Option<&mut render::Context>,
    ) {
        self.frame = self.frame.saturating_add(1);
        for pending in self.pending.drain(..) {
            if let Some(texture) = pending.ui_texture {
                ui.deltas_mut().push_unbind(texture);
                ui.textures_mut().free(texture);
            }
            if pending.render_requested
                && let Some(render) = render.as_deref_mut()
            {
                let _ = render.release_texture(pending.asset);
            }
        }
        self.poll_cook(ui, render.as_deref_mut());
        self.advance_entries(ui, render.as_deref_mut());
    }

    pub(crate) fn resolve(
        &mut self,
        asset: AssetId,
        ui: &mut ui::Ui<'_>,
        mut render: Option<&mut render::Context>,
    ) -> ui::TextureId {
        self.poll_cook(ui, render.as_deref_mut());
        if !self.entries.contains_key(&asset) {
            self.ensure_sources();
            if self.entries.len() >= MAX_HUD_IMAGES {
                self.evict_lru(ui, render.as_deref_mut());
            }
            let Some(source) = self.sources.get(&asset).cloned() else {
                self.warn_once(
                    asset,
                    format!("ui: missing image {}", asset.canonical()),
                );
                self.entries.insert(
                    asset,
                    HudImage {
                        state: ImageState::Missing,
                        ktx2: None,
                        dimensions: [1, 1],
                        ui_texture: None,
                        render_texture: None,
                        last_used: self.frame,
                    },
                );
                return ui::TextureId::MISSING;
            };
            self.spawn_cook(asset, source);
            self.entries.insert(
                asset,
                HudImage {
                    state: ImageState::Cooking,
                    ktx2: None,
                    dimensions: [1, 1],
                    ui_texture: None,
                    render_texture: None,
                    last_used: self.frame,
                },
            );
            return ui::TextureId::WHITE;
        }
        let Some(mut entry) = self.entries.remove(&asset) else {
            return ui::TextureId::WHITE;
        };
        entry.last_used = self.frame;
        let texture = self.advance_entry(asset, &mut entry, ui, render.as_deref_mut());
        self.entries.insert(asset, entry);
        texture
    }

    fn advance_entries(
        &mut self,
        ui: &mut ui::Ui<'_>,
        mut render: Option<&mut render::Context>,
    ) {
        let ids: Vec<AssetId> = self
            .entries
            .iter()
            .filter(|(_, entry)| {
                matches!(
                    entry.state,
                    ImageState::Cooked | ImageState::Requested
                )
            })
            .map(|(id, _)| *id)
            .collect();
        for asset in ids {
            let Some(mut entry) = self.entries.remove(&asset) else {
                continue;
            };
            let _ = self.advance_entry(asset, &mut entry, ui, render.as_deref_mut());
            self.entries.insert(asset, entry);
        }
    }

    fn advance_entry(
        &mut self,
        asset: AssetId,
        entry: &mut HudImage,
        ui: &mut ui::Ui<'_>,
        mut render: Option<&mut render::Context>,
    ) -> ui::TextureId {
        match entry.state {
            ImageState::Missing => ui::TextureId::MISSING,
            ImageState::Cooking => ui::TextureId::WHITE,
            ImageState::Cooked => {
                let Some(render) = render.as_deref_mut() else {
                    return ui::TextureId::WHITE;
                };
                let Some(ktx2) = entry.ktx2.clone() else {
                    entry.state = ImageState::Missing;
                    return ui::TextureId::MISSING;
                };
                match render.request_texture(
                    asset,
                    render::TextureClass::Color,
                    &ktx2,
                    render::TexturePolicy::Pinned,
                ) {
                    Ok(texture) => {
                        entry.render_texture = Some(texture);
                        entry.state = ImageState::Requested;
                        ui::TextureId::WHITE
                    }
                    Err(err) => {
                        entry.state = ImageState::Missing;
                        self.warn_once(asset, format!("ui: image {}: {err}", asset.canonical()));
                        ui::TextureId::MISSING
                    }
                }
            }
            ImageState::Requested => {
                let Some(texture) = entry.render_texture else {
                    entry.state = ImageState::Missing;
                    return ui::TextureId::MISSING;
                };
                let Some(render) = render.as_deref_mut() else {
                    return ui::TextureId::WHITE;
                };
                if !render.texture_ready(texture) {
                    return ui::TextureId::WHITE;
                }
                let external = self.externals.len() as u64;
                let created = ui.textures_mut().create_external(external);
                let Ok(ui_texture) = created else {
                    entry.state = ImageState::Missing;
                    self.warn_once(asset, format!("ui: image {}: texture slots full", asset.canonical()));
                    return ui::TextureId::MISSING;
                };
                ui.deltas_mut().push_bind_external(ui_texture, external);
                self.externals
                    .push(render::UiExternal::RenderTexture(texture));
                entry.ui_texture = Some(ui_texture);
                entry.state = ImageState::Ready;
                ui_texture
            }
            ImageState::Ready => entry.ui_texture.unwrap_or(ui::TextureId::MISSING),
        }
    }

    fn evict_lru(&mut self, _ui: &mut ui::Ui<'_>, _render: Option<&mut render::Context>) {
        let victim = self
            .entries
            .iter()
            .filter(|(_, entry)| entry.last_used < self.frame)
            .min_by_key(|(_, entry)| entry.last_used)
            .map(|(id, _)| *id)
            .or_else(|| {
                self.entries
                    .iter()
                    .min_by_key(|(_, entry)| entry.last_used)
                    .map(|(id, _)| *id)
            });
        let Some(victim) = victim else {
            return;
        };
        if let Some(entry) = self.entries.remove(&victim) {
            let render_requested = matches!(entry.state, ImageState::Requested | ImageState::Ready);
            self.pending.push(PendingRelease {
                asset: victim,
                ui_texture: entry.ui_texture,
                render_requested,
            });
        }
    }

    fn spawn_cook(&mut self, asset: AssetId, source: PathBuf) {
        let tx = self.cook_tx.clone();
        let _ = std::thread::Builder::new()
            .name("hud-image-cook".to_string())
            .spawn(move || {
                let result = {
                    let _guard = asset::lock_file_ops();
                    asset::ensure_cooked(&source)
                        .map_err(|err| err.to_string())
                        .and_then(|cooked| {
                            let dimensions = ktx2_dimensions(&cooked.ktx2)?;
                            Ok((cooked.ktx2, dimensions))
                        })
                };
                let _ = tx.send(CookOutcome { asset, result });
            });
    }

    fn poll_cook(&mut self, _ui: &mut ui::Ui<'_>, _render: Option<&mut render::Context>) {
        while let Ok(outcome) = self.cook_rx.try_recv() {
            let asset = outcome.asset;
            let mut error = None;
            if let Some(entry) = self.entries.get_mut(&asset) {
                if entry.state != ImageState::Cooking {
                    continue;
                }
                match outcome.result {
                    Ok((ktx2, dimensions)) => {
                        entry.ktx2 = Some(ktx2);
                        entry.dimensions = dimensions;
                        entry.state = ImageState::Cooked;
                    }
                    Err(err) => {
                        entry.state = ImageState::Missing;
                        error = Some(err);
                    }
                }
            }
            if let Some(err) = error {
                self.warn_once(asset, format!("ui: image {}: {err}", asset.canonical()));
            }
        }
    }

    fn ensure_sources(&mut self) {
        if self.sources_scanned {
            return;
        }
        self.sources_scanned = true;
        let roots = dedupe_roots(&self.roots);
        let mut files = Vec::new();
        for root in &roots {
            walk_files(root, &mut files, is_image_path);
        }
        files.sort();
        for path in files {
            let Ok(Some(settings)) = asset::read_import_settings(&path) else {
                continue;
            };
            let Some(id) = AssetId::parse(&settings.guid) else {
                continue;
            };
            self.sources.entry(id).or_insert(path);
        }
    }

    fn image_dimensions(&self, asset: AssetId) -> [u32; 2] {
        self.entries
            .get(&asset)
            .map(|entry| entry.dimensions)
            .unwrap_or([1, 1])
    }
}

/// Cached project font map. Fonts survive Play/Stop resets because the text engine keeps their
/// atlas and face registry.
pub(crate) struct HudFonts {
    roots: Vec<PathBuf>,
    sources: HashMap<AssetId, PathBuf>,
    sources_scanned: bool,
    loaded: HashMap<AssetId, ui::FontId>,
    warned: HashSet<AssetId>,
    status: Option<String>,
}

impl HudFonts {
    pub(crate) fn new() -> Self {
        Self {
            roots: Vec::new(),
            sources: HashMap::new(),
            sources_scanned: false,
            loaded: HashMap::new(),
            warned: HashSet::new(),
            status: None,
        }
    }

    pub(crate) fn set_roots(&mut self, roots: Vec<PathBuf>) {
        if roots == self.roots {
            return;
        }
        self.roots = roots;
        self.sources.clear();
        self.sources_scanned = false;
    }

    pub(crate) fn take_status(&mut self) -> Option<String> {
        self.status.take()
    }

    pub(crate) fn resolve(
        &mut self,
        asset: AssetId,
        ui: &mut ui::Ui<'_>,
    ) -> ui::FontId {
        if let Some(font) = self.loaded.get(&asset) {
            return *font;
        }
        self.ensure_sources();
        let Some(source) = self.sources.get(&asset).cloned() else {
            self.warn_once(asset, format!("ui: missing font {}", asset.canonical()));
            self.loaded.insert(asset, ui::FontId::SANS);
            return ui::FontId::SANS;
        };
        let loaded = {
            let _guard = asset::lock_file_ops();
            asset::ensure_font_cooked(&source)
                .map_err(|err| err.to_string())
                .and_then(|cooked| {
                    let data = asset::load_font_cooked(&cooked.font).map_err(|err| err.to_string())?;
                    Ok(data.bytes)
                })
        };
        match loaded {
            Ok(bytes) => match ui.add_font_bytes(bytes) {
                Ok(font) => {
                    self.loaded.insert(asset, font);
                    font
                }
                Err(err) => {
                    self.warn_once(asset, format!("ui: font {}: {err}", asset.canonical()));
                    self.loaded.insert(asset, ui::FontId::SANS);
                    ui::FontId::SANS
                }
            },
            Err(err) => {
                self.warn_once(asset, format!("ui: font {}: {err}", asset.canonical()));
                self.loaded.insert(asset, ui::FontId::SANS);
                ui::FontId::SANS
            }
        }
    }

    fn ensure_sources(&mut self) {
        if self.sources_scanned {
            return;
        }
        self.sources_scanned = true;
        let roots = dedupe_roots(&self.roots);
        let mut files = Vec::new();
        for root in &roots {
            walk_files(root, &mut files, is_font_path);
        }
        files.sort();
        for path in files {
            let Ok(Some(settings)) = asset::read_font_import_settings(&path) else {
                continue;
            };
            let Some(id) = AssetId::parse(&settings.guid) else {
                continue;
            };
            self.sources.entry(id).or_insert(path);
        }
    }

    fn warn_once(&mut self, asset: AssetId, message: String) {
        if self.warned.insert(asset) && self.status.is_none() {
            self.status = Some(message);
        }
    }
}

fn dedupe_roots(roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut scan_roots: Vec<PathBuf> = Vec::new();
    for candidate in roots {
        if candidate.as_os_str().is_empty() {
            continue;
        }
        let candidate = asset::lexical_absolute(candidate);
        if scan_roots
            .iter()
            .any(|existing| asset::is_within(&candidate, existing))
        {
            continue;
        }
        scan_roots.retain(|existing| !asset::is_within(existing, &candidate));
        scan_roots.push(candidate);
    }
    scan_roots
}

fn walk_files(root: &Path, files: &mut Vec<PathBuf>, filter: fn(&Path) -> bool) {
    let Ok(listing) = std::fs::read_dir(root) else {
        return;
    };
    let mut children: Vec<PathBuf> = listing.flatten().map(|entry| entry.path()).collect();
    children.sort();
    for path in children {
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        if meta.is_dir() {
            if !SKIPPED_DIRS.contains(&name.as_str()) && !name.starts_with('.') {
                walk_files(&path, files, filter);
            }
        } else if meta.is_file() && filter(&path) {
            files.push(path);
        }
    }
}

fn is_image_path(path: &Path) -> bool {
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("");
    [
        "png", "jpg", "jpeg", "bmp", "tga", "gif", "webp", "hdr", "exr",
    ]
    .iter()
    .any(|candidate| extension.eq_ignore_ascii_case(candidate))
}

fn is_font_path(path: &Path) -> bool {
    asset::font::is_font_path(path)
}

fn ktx2_dimensions(path: &Path) -> Result<[u32; 2], String> {
    let bytes = std::fs::read(path).map_err(|err| err.to_string())?;
    let magic = [0xAB, 0x4B, 0x54, 0x58, 0x20, 0x32, 0x30, 0xBB, 0x0D, 0x0A, 0x1A, 0x0A];
    if bytes.len() < 28 || bytes[..12] != magic {
        return Err("invalid KTX2 header".to_string());
    }
    let width = u32::from_le_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    let height = u32::from_le_bytes([bytes[24], bytes[25], bytes[26], bytes[27]]);
    if width == 0 || height == 0 {
        return Err("KTX2 has empty dimensions".to_string());
    }
    Ok([width, height])
}

/// 9-slice is only meaningful once the image dimensions are known; this helper exposes them to
/// the command replay without reaching into the private table.
pub(crate) fn image_dimensions(images: &HudImages, asset: AssetId) -> [u32; 2] {
    images.image_dimensions(asset)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_image_and_font_warn_once_and_fall_back() {
        let mut ctx = ui::Context::new();
        ctx.set_surface([100, 100], 1.0);
        let input = ui::InputState::new();
        ctx.begin_frame(&input, [100, 100], 1.0);
        let mut ui = ctx.ui_continue();
        let asset = AssetId::parse("11111111-1111-4111-8111-111111111111").unwrap();
        let mut images = HudImages::new();
        let texture = images.resolve(asset, &mut ui, None);
        assert_eq!(texture, ui::TextureId::MISSING);
        assert!(images.take_status().is_some());
        let again = images.resolve(asset, &mut ui, None);
        assert_eq!(again, ui::TextureId::MISSING);
        assert!(images.take_status().is_none());

        let mut fonts = HudFonts::new();
        let font = fonts.resolve(asset, &mut ui);
        assert_eq!(font, ui::FontId::SANS);
        assert!(fonts.take_status().is_some());
        let _ = fonts.resolve(asset, &mut ui);
        assert!(fonts.take_status().is_none());
    }

    #[test]
    fn hud_image_table_is_bounded_at_64_entries() {
        let mut ctx = ui::Context::new();
        ctx.set_surface([100, 100], 1.0);
        let input = ui::InputState::new();
        ctx.begin_frame(&input, [100, 100], 1.0);
        let mut ui = ctx.ui_continue();
        let mut images = HudImages::new();
        for index in 1..=80u32 {
            let guid = format!("00000000-0000-4000-8000-{:012}", index);
            let asset = AssetId::parse(&guid).unwrap();
            let _ = images.resolve(asset, &mut ui, None);
            assert!(images.image_count() <= MAX_HUD_IMAGES);
        }
    }
}
