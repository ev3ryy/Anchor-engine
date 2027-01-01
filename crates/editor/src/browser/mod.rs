pub(crate) mod index;
pub(crate) mod ops;
pub use ops::MovePlan;
pub(crate) mod preview;
pub(crate) mod raster;
pub(crate) mod thumbs;
mod watcher;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::SystemTime;

use egui::{Color32, RichText};
use scene::AssetId;

use crate::browser::index::IndexReady;
use crate::browser::preview::{Pane, file_label};
use crate::browser::thumbs::{Cache, Thumb};
use crate::{EditorAction, MaterialBinding, Wake};

/// Tile side in points, thumbnail side, and the row height used by the virtualized grid.
const TILE: f32 = 76.0;
const THUMB: f32 = 64.0;
const ROW_HEIGHT: f32 = 88.0;
const TREE_ROW: f32 = 20.0;
/// Waveform resolution in the preview pane and the cap on source frames decoded for it.
pub(crate) const WAVEFORM_BUCKETS: usize = 160;
pub(crate) const WAVEFORM_MAX_FRAMES: u64 = 48_000 * 15;

pub(crate) type WakeSlot = Arc<OnceLock<Wake>>;

pub(crate) fn wake(slot: &WakeSlot) {
    if let Some(wake) = slot.get() {
        wake();
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct FileStamp {
    pub modified: Option<SystemTime>,
    pub len: u64,
}

impl FileStamp {
    pub(crate) fn read(path: &Path) -> Self {
        match std::fs::metadata(path) {
            Ok(meta) => Self {
                modified: meta.modified().ok(),
                len: meta.len(),
            },
            Err(_) => Self::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AssetKind {
    Scene,
    Prefab,
    Material,
    Mesh,
    Texture,
    Hdri,
    Audio,
    Script,
    Model,
    Particle,
    Rig,
    Animation,
}

impl AssetKind {
    pub(crate) fn glyph(self) -> &'static str {
        match self {
            Self::Scene => "S",
            Self::Prefab => "PF",
            Self::Material => "M",
            Self::Mesh => "3D",
            Self::Texture => "T",
            Self::Hdri => "H",
            Self::Audio => "A",
            Self::Script => "L",
            Self::Model => "G",
            Self::Particle => "P",
            Self::Rig => "R",
            Self::Animation => "N",
        }
    }

    pub fn from_path(path: &Path) -> Option<Self> {
        let name = path.file_name()?.to_str()?;
        if name.ends_with(".import.ron") {
            return None;
        }
        if name.ends_with(".prefab.ron") {
            return Some(Self::Prefab);
        }
        if name.ends_with(".mat.ron") {
            return Some(Self::Material);
        }
        if name.ends_with(".particle.ron") {
            return Some(Self::Particle);
        }
        if name.ends_with(".rig.ron") {
            return Some(Self::Rig);
        }
        if name.ends_with(".anim.ron") {
            return Some(Self::Animation);
        }
        let extension = path.extension()?.to_str()?.to_ascii_lowercase();
        Some(match extension.as_str() {
            "ron" => Self::Scene,
            "mesh" => Self::Mesh,
            "png" | "jpg" | "jpeg" | "tga" => Self::Texture,
            "hdr" | "exr" => Self::Hdri,
            "wav" | "ogg" => Self::Audio,
            "luau" => Self::Script,
            "gltf" | "glb" => Self::Model,
            _ => return None,
        })
    }

    /// The texture usage a dropped image becomes when it lands on this map row.
    pub fn texture_usage(self) -> Option<asset::TextureUsage> {
        match self {
            Self::Texture => Some(asset::TextureUsage::Color),
            Self::Hdri => Some(asset::TextureUsage::Hdri),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum KindFilter {
    #[default]
    All,
    Scene,
    Prefab,
    Material,
    Mesh,
    Image,
    Audio,
    Script,
    Model,
    Particle,
    Rig,
    Animation,
}

impl KindFilter {
    const ALL: [Self; 12] = [
        Self::All,
        Self::Scene,
        Self::Prefab,
        Self::Material,
        Self::Mesh,
        Self::Image,
        Self::Audio,
        Self::Script,
        Self::Model,
        Self::Particle,
        Self::Rig,
        Self::Animation,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Scene => "Scenes",
            Self::Prefab => "Prefabs",
            Self::Material => "Materials",
            Self::Mesh => "Meshes",
            Self::Image => "Images",
            Self::Audio => "Audio",
            Self::Script => "Scripts",
            Self::Model => "Models",
            Self::Particle => "Particles",
            Self::Rig => "Rigs",
            Self::Animation => "Animations",
        }
    }

    fn matches(self, kind: AssetKind) -> bool {
        match self {
            Self::All => true,
            Self::Scene => kind == AssetKind::Scene,
            Self::Prefab => kind == AssetKind::Prefab,
            Self::Material => kind == AssetKind::Material,
            Self::Mesh => kind == AssetKind::Mesh,
            Self::Image => matches!(kind, AssetKind::Texture | AssetKind::Hdri),
            Self::Audio => kind == AssetKind::Audio,
            Self::Script => kind == AssetKind::Script,
            Self::Model => kind == AssetKind::Model,
            Self::Particle => kind == AssetKind::Particle,
            Self::Rig => kind == AssetKind::Rig,
            Self::Animation => kind == AssetKind::Animation,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum SortKey {
    #[default]
    Name,
    Kind,
    Modified,
}

impl SortKey {
    const ALL: [Self; 3] = [Self::Name, Self::Kind, Self::Modified];

    fn label(self) -> &'static str {
        match self {
            Self::Name => "Name",
            Self::Kind => "Kind",
            Self::Modified => "Modified",
        }
    }
}

/// The payload a browser tile puts on egui's drag-and-drop.
#[derive(Clone, Debug)]
pub struct AssetDrag {
    pub path: PathBuf,
    pub kind: AssetKind,
    /// All selected paths, primary first; only folder drop targets use the list.
    pub paths: Vec<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Entry {
    pub path: PathBuf,
    /// Path relative to the project root with forward slashes; also the sort key and filter text.
    pub rel: String,
    pub kind: AssetKind,
    pub id: Option<AssetId>,
    /// One-line metadata for the tile tooltip and preview header (rigs, animations).
    pub detail: Option<String>,
    pub(crate) stamp: FileStamp,
    pub(crate) problem: Option<String>,
}

/// The directories a browser indexes. `None` on the browser when no project is open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Roots {
    pub project: PathBuf,
    pub assets: PathBuf,
    pub scripts: PathBuf,
}

/// Every assignable asset the project holds, rebuilt with the index.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Catalog {
    pub materials: Vec<Entry>,
    pub meshes: Vec<Entry>,
    pub audios: Vec<Entry>,
    pub particles: Vec<Entry>,
    pub rigs: Vec<Entry>,
    pub animations: Vec<Entry>,
    material_index: HashMap<AssetId, usize>,
    mesh_index: HashMap<AssetId, usize>,
    audio_index: HashMap<AssetId, usize>,
    particle_index: HashMap<AssetId, usize>,
    rig_index: HashMap<AssetId, usize>,
    animation_index: HashMap<AssetId, usize>,
    stamps: HashMap<PathBuf, FileStamp>,
}

impl Catalog {
    pub fn material(&self, id: AssetId) -> Option<&Entry> {
        self.material_index
            .get(&id)
            .and_then(|index| self.materials.get(*index))
    }

    pub fn mesh(&self, id: AssetId) -> Option<&Entry> {
        self.mesh_index
            .get(&id)
            .and_then(|index| self.meshes.get(*index))
    }

    pub fn audio(&self, id: AssetId) -> Option<&Entry> {
        self.audio_index
            .get(&id)
            .and_then(|index| self.audios.get(*index))
    }

    pub fn particle(&self, id: AssetId) -> Option<&Entry> {
        self.particle_index
            .get(&id)
            .and_then(|index| self.particles.get(*index))
    }

    pub fn rig(&self, id: AssetId) -> Option<&Entry> {
        self.rig_index
            .get(&id)
            .and_then(|index| self.rigs.get(*index))
    }

    pub fn animation(&self, id: AssetId) -> Option<&Entry> {
        self.animation_index
            .get(&id)
            .and_then(|index| self.animations.get(*index))
    }

    pub(crate) fn stamp(&self, path: &Path) -> Option<FileStamp> {
        self.stamps.get(path).copied()
    }
}

/// The work a frame's UI asked for, run by the app after the dock is drawn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    Move {
        plans: Vec<MovePlan>,
    },
    Delete {
        paths: Vec<PathBuf>,
    },
    Import {
        paths: Vec<PathBuf>,
        folder: PathBuf,
    },
    CreateFolder {
        parent: PathBuf,
    },
    CreateAsset {
        folder: PathBuf,
        kind: AssetKind,
    },
    Duplicate {
        sources: Vec<PathBuf>,
    },
}

pub(crate) struct Browser {
    roots: Option<Roots>,
    catalog: Catalog,
    entries: Vec<Entry>,
    dirs: Vec<String>,
    folder: Option<String>,
    selected: Vec<PathBuf>,
    anchor: Option<PathBuf>,
    renaming: Option<PathBuf>,
    rename_text: String,
    rename_focus: bool,
    filter: String,
    kind_filter: KindFilter,
    sort_key: SortKey,
    sort_ascending: bool,
    problems_only: bool,
    visible_indices: Vec<usize>,
    visible_dirs: Vec<String>,
    visible_dirty: bool,
    tree_hovered: bool,
    hovered_dir: Option<String>,
    tile_clicked: bool,
    pub(crate) thumbs: Cache,
    preview: Pane,
    service: Option<index::IndexService>,
    watch: Option<watcher::Watch>,
    wake: WakeSlot,
    indexing: bool,
    confirms: Option<Vec<PathBuf>>,
    requests: Vec<Request>,
    actions: Vec<EditorAction>,
}

impl Default for Browser {
    fn default() -> Self {
        Self {
            roots: None,
            catalog: Catalog::default(),
            entries: Vec::new(),
            dirs: Vec::new(),
            folder: None,
            selected: Vec::new(),
            anchor: None,
            renaming: None,
            rename_text: String::new(),
            rename_focus: false,
            filter: String::new(),
            kind_filter: KindFilter::All,
            sort_key: SortKey::Name,
            sort_ascending: true,
            problems_only: false,
            visible_indices: Vec::new(),
            visible_dirs: Vec::new(),
            visible_dirty: true,
            tree_hovered: false,
            hovered_dir: None,
            tile_clicked: false,
            thumbs: Cache::default(),
            preview: Pane::default(),
            service: None,
            watch: None,
            wake: Arc::new(OnceLock::new()),
            indexing: false,
            confirms: None,
            requests: Vec::new(),
            actions: Vec::new(),
        }
    }
}

impl Browser {
    pub(crate) fn set_wake(&mut self, wake: Wake) {
        let _ = self.wake.set(wake);
        self.thumbs.set_wake_slot(Arc::clone(&self.wake));
        self.preview.set_wake_slot(Arc::clone(&self.wake));
    }

    /// Split borrows, so a panel can read the catalog and fill thumbnails in one call.
    pub(crate) fn catalog_and_thumbs(&mut self) -> (&Catalog, &mut Cache) {
        (&self.catalog, &mut self.thumbs)
    }

    pub(crate) fn catalog(&self) -> &Catalog {
        &self.catalog
    }

    pub(crate) fn take_requests(&mut self) -> Vec<Request> {
        std::mem::take(&mut self.requests)
    }

    pub(crate) fn take_actions(&mut self) -> Vec<EditorAction> {
        std::mem::take(&mut self.actions)
    }

    /// Drops cached work for a path the app deleted or replaced.
    pub(crate) fn forget(&mut self, path: &Path) {
        self.thumbs.forget(path);
        self.preview.forget(path);
        if self.preview.take_stop() {
            self.actions.push(EditorAction::AudioPreviewStop);
        }
        let key = asset::path_key(path);
        self.selected
            .retain(|selected| asset::path_key(selected) != key);
        if self
            .anchor
            .as_ref()
            .is_some_and(|anchor| asset::path_key(anchor) == key)
        {
            self.anchor = None;
        }
        if self
            .renaming
            .as_ref()
            .is_some_and(|path| asset::path_key(path) == key)
        {
            self.renaming = None;
            self.rename_focus = false;
        }
    }

    /// Drops cached thumbnails and preview for a recooked path while keeping the selection.
    pub(crate) fn reload(&mut self, path: &Path) {
        self.thumbs.forget(path);
        self.preview.forget(path);
        if self.preview.take_stop() {
            self.actions.push(EditorAction::AudioPreviewStop);
        }
    }

    /// Rewrites the selection and caches after the app moved asset paths.
    pub(crate) fn apply_moves(&mut self, moved: &[(PathBuf, PathBuf)]) {
        let map: HashMap<String, PathBuf> = moved
            .iter()
            .map(|(old, new)| (asset::path_key(old), new.clone()))
            .collect();
        for path in &mut self.selected {
            if let Some(new_path) = map.get(&asset::path_key(path)) {
                *path = new_path.clone();
            }
        }
        if let Some(anchor) = self.anchor.clone()
            && let Some(new_path) = map.get(&asset::path_key(&anchor))
        {
            self.anchor = Some(new_path.clone());
        }
        if let Some(renaming) = self.renaming.clone()
            && let Some(new_path) = map.get(&asset::path_key(&renaming))
        {
            self.renaming = Some(new_path.clone());
        }
        for (old, new) in moved {
            self.thumbs.forget(old);
            self.thumbs.forget(new);
            self.preview.forget(old);
            self.preview.forget(new);
        }
        if self.preview.take_stop() {
            self.actions.push(EditorAction::AudioPreviewStop);
        }
    }

    fn is_selected(&self, path: &Path) -> bool {
        let key = asset::path_key(path);
        self.selected
            .iter()
            .any(|selected| asset::path_key(selected) == key)
    }

    fn primary(&self) -> Option<&PathBuf> {
        self.selected.last()
    }

    fn select_only(&mut self, path: &Path) {
        self.selected.clear();
        self.selected.push(path.to_path_buf());
        self.anchor = Some(path.to_path_buf());
    }

    fn toggle(&mut self, path: &Path) {
        let key = asset::path_key(path);
        if let Some(position) = self
            .selected
            .iter()
            .position(|selected| asset::path_key(selected) == key)
        {
            self.selected.remove(position);
            if self
                .anchor
                .as_ref()
                .is_some_and(|anchor| asset::path_key(anchor) == key)
            {
                self.anchor = self.selected.last().cloned();
            }
        } else {
            self.selected.push(path.to_path_buf());
            self.anchor = Some(path.to_path_buf());
        }
    }

    fn select_range(&mut self, order: &[PathBuf], target: &Path) {
        let target_key = asset::path_key(target);
        let Some(target_pos) = order
            .iter()
            .position(|path| asset::path_key(path) == target_key)
        else {
            self.select_only(target);
            return;
        };
        let anchor_pos = self.anchor.as_ref().and_then(|anchor| {
            let anchor_key = asset::path_key(anchor);
            order
                .iter()
                .position(|path| asset::path_key(path) == anchor_key)
        });
        let Some(anchor_pos) = anchor_pos else {
            self.select_only(target);
            return;
        };
        let (start, end) = if anchor_pos <= target_pos {
            (anchor_pos, target_pos)
        } else {
            (target_pos, anchor_pos)
        };
        let mut range = order[start..=end].to_vec();
        if let Some(position) = range
            .iter()
            .position(|path| asset::path_key(path) == target_key)
        {
            let target_path = range.remove(position);
            range.push(target_path);
        }
        self.selected = range;
    }

    fn prune_selection(&mut self) {
        let existing: HashSet<String> = self
            .entries
            .iter()
            .map(|entry| asset::path_key(&entry.path))
            .collect();
        self.selected
            .retain(|path| existing.contains(&asset::path_key(path)));
        if self
            .anchor
            .as_ref()
            .is_some_and(|anchor| !existing.contains(&asset::path_key(anchor)))
        {
            self.anchor = None;
        }
        if self
            .renaming
            .as_ref()
            .is_some_and(|renaming| !existing.contains(&asset::path_key(renaming)))
        {
            self.renaming = None;
            self.rename_focus = false;
        }
    }

    fn selected_entries(&self) -> Vec<Entry> {
        self.selected
            .iter()
            .filter_map(|path| {
                let key = asset::path_key(path);
                self.entries
                    .iter()
                    .find(|entry| asset::path_key(&entry.path) == key)
                    .cloned()
            })
            .collect()
    }

    /// Schedules a background rebuild after an import copied files in.
    pub(crate) fn refresh(&mut self) {
        if let Some(service) = &self.service {
            service.handle.refresh(false);
        }
    }

    fn refresh_full(&mut self) {
        if let Some(service) = &self.service {
            self.indexing = true;
            service.handle.refresh(true);
        }
    }

    /// Drains background work each frame, whether the Assets tab is visible or not.
    pub(crate) fn poll(&mut self, ctx: &egui::Context) {
        if let Some(service) = &self.service
            && let Some(ready) = service.poll()
        {
            self.apply_snapshot(ready);
        }
        self.thumbs.pump(ctx);
        self.preview.pump(ctx);
    }

    fn apply_snapshot(&mut self, ready: IndexReady) {
        if ready.roots != self.roots {
            return;
        }
        self.entries = ready.snapshot.entries;
        self.dirs = ready.snapshot.dirs;
        self.catalog = ready.snapshot.catalog;
        self.visible_dirty = true;
        self.indexing = false;
        if let Some(folder) = &self.folder
            && !self.dirs.iter().any(|dir| dir == folder)
        {
            self.folder = None;
        }
        self.prune_selection();
    }

    fn ensure_service(&mut self) -> index::IndexHandle {
        let service = self
            .service
            .get_or_insert_with(|| index::IndexService::new(Arc::clone(&self.wake)));
        service.handle.clone()
    }

    pub(crate) fn show(
        &mut self,
        ui: &mut egui::Ui,
        roots: Option<&Roots>,
        bindings: &[MaterialBinding],
        material_usage: &HashMap<AssetId, usize>,
        window: &window::winit::window::Window,
        audio_preview: crate::AudioPreviewView<'_>,
    ) {
        self.apply_roots(roots);
        if self.preview.take_stop() {
            self.actions.push(EditorAction::AudioPreviewStop);
        }
        let Some(roots) = self.roots.clone() else {
            if audio_preview.active_path.is_some() {
                self.actions.push(EditorAction::AudioPreviewStop);
            }
            ui.centered_and_justified(|ui| {
                ui.label("No project — open or create one to browse its assets");
            });
            return;
        };
        self.ensure_visible();
        let assets_hovering = ui.ui_contains_pointer();

        ui.horizontal(|ui| {
            ui.label(RichText::new("Assets").strong());
            ui.menu_button("+", |ui| {
                if ui.button("New Folder").clicked() {
                    self.new_folder(&roots);
                    ui.close();
                }
                if ui.button("New Material").clicked() {
                    self.new_asset(&roots, AssetKind::Material);
                    ui.close();
                }
                if ui.button("New Particle").clicked() {
                    self.new_asset(&roots, AssetKind::Particle);
                    ui.close();
                }
                if ui.button("New Rig").clicked() {
                    self.new_asset(&roots, AssetKind::Rig);
                    ui.close();
                }
                if ui.button("New Animation").clicked() {
                    self.new_asset(&roots, AssetKind::Animation);
                    ui.close();
                }
                if ui.button("New Script").clicked() {
                    self.new_asset(&roots, AssetKind::Script);
                    ui.close();
                }
                if ui.button("New Scene").clicked() {
                    self.new_asset(&roots, AssetKind::Scene);
                    ui.close();
                }
                if ui.button("New Prefab").clicked() {
                    self.new_asset(&roots, AssetKind::Prefab);
                    ui.close();
                }
            });
            let response = ui.add(egui::TextEdit::singleline(&mut self.filter).hint_text("Filter"));
            if response.changed() {
                self.visible_dirty = true;
            }
            let mut kind = self.kind_filter;
            egui::ComboBox::from_id_salt("asset-kind-filter")
                .selected_text(kind.label())
                .width(78.0)
                .show_ui(ui, |ui| {
                    for option in KindFilter::ALL {
                        ui.selectable_value(&mut kind, option, option.label());
                    }
                });
            if kind != self.kind_filter {
                self.kind_filter = kind;
                self.visible_dirty = true;
            }
            let mut sort = self.sort_key;
            egui::ComboBox::from_id_salt("asset-sort-key")
                .selected_text(sort.label())
                .width(72.0)
                .show_ui(ui, |ui| {
                    for option in SortKey::ALL {
                        ui.selectable_value(&mut sort, option, option.label());
                    }
                });
            if sort != self.sort_key {
                self.sort_key = sort;
                self.visible_dirty = true;
            }
            if ui
                .button(if self.sort_ascending { "Asc" } else { "Desc" })
                .on_hover_text("Sort direction")
                .clicked()
            {
                self.sort_ascending = !self.sort_ascending;
                self.visible_dirty = true;
            }
            if ui
                .toggle_value(&mut self.problems_only, "Problems")
                .changed()
            {
                self.visible_dirty = true;
            }
            let problems = self
                .entries
                .iter()
                .filter(|entry| entry.problem.is_some())
                .count();
            if problems > 0 {
                ui.colored_label(
                    Color32::from_rgb(230, 160, 70),
                    format!("{problems} problem(s)"),
                );
            }
            if ui.button("Refresh").clicked() {
                self.refresh_full();
            }
            if self.indexing {
                ui.spinner();
            }
            if let Some(folder) = self.folder.clone()
                && ui.button("Up").clicked()
            {
                self.folder = Some(parent_of(&folder));
                if self.folder.as_deref() == Some("") {
                    self.folder = None;
                }
                self.visible_dirty = true;
            }
        });
        self.ensure_visible();
        ui.separator();
        egui::Panel::left("asset-tree")
            .resizable(true)
            .default_size(180.0)
            .show(ui, |ui| self.tree(ui));
        egui::Panel::right("asset-preview")
            .resizable(true)
            .default_size(320.0)
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if let Some(entry) = self.selected_entry() {
                            if entry.kind != AssetKind::Audio && audio_preview.active_path.is_some()
                            {
                                self.actions.push(EditorAction::AudioPreviewStop);
                            }
                            self.preview.show(
                                ui,
                                &entry,
                                bindings,
                                material_usage,
                                &self.catalog,
                                &mut self.thumbs,
                                &mut self.actions,
                                window,
                                audio_preview,
                            );
                        } else {
                            if audio_preview.active_path.is_some() {
                                self.actions.push(EditorAction::AudioPreviewStop);
                            }
                            ui.label("Select an asset");
                        }
                    });
            });
        let tile_width = TILE + 18.0;
        let columns = ((ui.available_width() - 8.0) / tile_width).floor().max(1.0) as usize;
        let dirs = std::mem::take(&mut self.visible_dirs);
        let indices = std::mem::take(&mut self.visible_indices);
        let total = dirs.len() + indices.len();
        let rows = total.div_ceil(columns);
        let visible_paths: Vec<PathBuf> = indices
            .iter()
            .filter_map(|&index| self.entries.get(index).map(|entry| entry.path.clone()))
            .collect();
        self.tile_clicked = false;
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show_rows(ui, ROW_HEIGHT, rows, |ui, row_range| {
                        for row in row_range {
                            ui.horizontal(|ui| {
                                for column in 0..columns {
                                    let cell = row * columns + column;
                                    if let Some(dir) = dirs.get(cell) {
                                        self.folder_tile(ui, dir);
                                    } else if let Some(&index) =
                                        indices.get(cell.saturating_sub(dirs.len()))
                                    {
                                        self.tile(ui, index, &visible_paths);
                                    }
                                }
                            });
                        }
                    });
                if ui.ui_contains_pointer()
                    && ui.input(|input| input.pointer.primary_clicked())
                    && !self.tile_clicked
                    && self.renaming.is_none()
                {
                    self.selected.clear();
                    self.anchor = None;
                }
                self.shortcuts(ui, &visible_paths, columns, assets_hovering);
            });
        self.visible_dirs = dirs;
        self.visible_indices = indices;
        self.os_drop(ui, &roots, hovering_of(ui));
        self.confirm(ui);
    }

    pub(crate) fn apply_roots(&mut self, roots: Option<&Roots>) {
        if roots == self.roots.as_ref() {
            return;
        }
        self.roots = roots.cloned();
        self.entries.clear();
        self.dirs.clear();
        self.catalog = Catalog::default();
        self.visible_indices.clear();
        self.visible_dirs.clear();
        self.visible_dirty = true;
        self.problems_only = false;
        self.selected.clear();
        self.anchor = None;
        self.renaming = None;
        self.rename_focus = false;
        self.folder = None;
        self.preview.forget_all();
        if self.preview.take_stop() {
            self.actions.push(EditorAction::AudioPreviewStop);
        }
        self.thumbs.clear();
        self.watch = None;
        self.indexing = roots.is_some();
        match roots {
            Some(roots) => {
                let handle = self.ensure_service();
                handle.set_roots(Some(roots.clone()));
                self.watch = Some(watcher::Watch::spawn(roots.clone(), handle));
            }
            None => {
                if let Some(service) = &self.service {
                    service.handle.set_roots(None);
                }
            }
        }
    }

    fn selected_entry(&self) -> Option<Entry> {
        let key = asset::path_key(self.primary()?);
        self.entries
            .iter()
            .find(|entry| asset::path_key(&entry.path) == key)
            .cloned()
    }

    fn matches_visible(&self, entry: &Entry, filter: &str, folder: Option<&str>) -> bool {
        if self.problems_only && entry.problem.is_none() {
            return false;
        }
        if !self.kind_filter.matches(entry.kind) {
            return false;
        }
        let under = match folder {
            Some(folder) if filter.is_empty() => parent_of(&entry.rel) == folder,
            Some(folder) => entry.rel.starts_with(folder),
            None => true,
        };
        under && (filter.is_empty() || entry.rel.to_lowercase().contains(filter))
    }

    fn ensure_visible(&mut self) {
        if !self.visible_dirty {
            return;
        }
        self.visible_dirty = false;
        self.visible_indices.clear();
        self.visible_dirs.clear();
        let filter = self.filter.trim().to_lowercase();
        let folder = self.folder.as_deref();
        for (index, entry) in self.entries.iter().enumerate() {
            if self.matches_visible(entry, &filter, folder) {
                self.visible_indices.push(index);
            }
        }
        sort_visible(
            &mut self.visible_indices,
            &self.entries,
            self.sort_key,
            self.sort_ascending,
        );
        if filter.is_empty() && self.kind_filter == KindFilter::All && !self.problems_only {
            let parent = folder.unwrap_or("");
            self.visible_dirs.extend(
                self.dirs
                    .iter()
                    .filter(|dir| parent_of(dir) == parent)
                    .cloned(),
            );
            self.visible_dirs
                .sort_by(|a, b| a.to_lowercase().cmp(&b.to_lowercase()).then_with(|| a.cmp(b)));
            if !self.sort_ascending {
                self.visible_dirs.reverse();
            }
        }
    }

    #[cfg(test)]
    fn visible(&self) -> Vec<usize> {
        let filter = self.filter.trim().to_lowercase();
        let folder = self.folder.as_deref();
        let mut indices: Vec<usize> = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| self.matches_visible(entry, &filter, folder))
            .map(|(index, _)| index)
            .collect();
        sort_visible(
            &mut indices,
            &self.entries,
            self.sort_key,
            self.sort_ascending,
        );
        indices
    }

    fn tree(&mut self, ui: &mut egui::Ui) {
        let roots = self.roots.clone();
        let current = self.folder.clone();
        let dirs = std::mem::take(&mut self.dirs);
        let total_rows = dirs.len() + 1;
        let mut select_all = false;
        let mut chosen: Option<String> = None;
        let mut tree_hovered = false;
        let mut hovered_dir: Option<String> = None;
        let mut drop_on: Option<(Option<String>, Vec<PathBuf>)> = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show_rows(ui, TREE_ROW, total_rows, |ui, row_range| {
                for row in row_range {
                    if row == 0 {
                        let response = ui.selectable_label(current.is_none(), "All");
                        if ui.rect_contains_pointer(response.rect) {
                            tree_hovered = true;
                            hovered_dir = None;
                        }
                        if response.clicked() {
                            select_all = true;
                        }
                        if let Some(payload) = response.dnd_release_payload::<AssetDrag>() {
                            drop_on = Some((None, drag_paths(payload.as_ref())));
                        }
                        continue;
                    }
                    let Some(dir) = dirs.get(row - 1) else {
                        continue;
                    };
                    let label = file_label(Path::new(dir));
                    let depth = dir.matches('/').count();
                    ui.horizontal(|ui| {
                        ui.add_space(depth as f32 * 10.0);
                        let response =
                            ui.selectable_label(current.as_deref() == Some(dir.as_str()), label);
                        if ui.rect_contains_pointer(response.rect) {
                            tree_hovered = true;
                            hovered_dir = Some(dir.clone());
                        }
                        if response.clicked() {
                            chosen = Some(dir.clone());
                        }
                        if let Some(payload) = response.dnd_release_payload::<AssetDrag>() {
                            drop_on = Some((Some(dir.clone()), drag_paths(payload.as_ref())));
                        }
                    });
                }
            });
        self.dirs = dirs;
        self.tree_hovered = tree_hovered;
        self.hovered_dir = hovered_dir;
        if select_all {
            self.folder = None;
            self.visible_dirty = true;
        } else if let Some(dir) = chosen {
            self.folder = Some(dir);
            self.visible_dirty = true;
        }
        if let Some((target, paths)) = drop_on
            && let Some(roots) = roots.as_ref()
        {
            self.drop_assets_on_folder(roots, target.as_deref(), paths);
        }
        self.ensure_visible();
        ui.separator();
        ui.label(format!("{} asset(s)", self.visible_indices.len()));
        let visible_problems = self
            .visible_indices
            .iter()
            .filter(|&&index| {
                self.entries
                    .get(index)
                    .is_some_and(|entry| entry.problem.is_some())
            })
            .count();
        if visible_problems > 0 {
            ui.colored_label(
                Color32::from_rgb(230, 160, 70),
                format!("{visible_problems} problem(s)"),
            );
        }
        if !self.selected.is_empty() {
            ui.label(format!("{} selected", self.selected.len()));
        }
    }

    fn drop_assets_on_folder(&mut self, roots: &Roots, target: Option<&str>, paths: Vec<PathBuf>) {
        let target_folder = match target {
            Some(dir) => folder_path(roots, dir),
            None => roots.assets.clone(),
        };
        let mut seen = HashSet::new();
        let mut destinations = HashSet::new();
        let mut plans = Vec::new();
        for path in paths {
            let from = asset::lexical_absolute(&path);
            let key = asset::path_key(&from);
            if !seen.insert(key) {
                continue;
            }
            let Some(name) = from.file_name() else {
                self.actions.push(EditorAction::Status(format!(
                    "{}: invalid path",
                    path.display()
                )));
                return;
            };
            let Some(kind) = AssetKind::from_path(&from) else {
                self.actions.push(EditorAction::Status(format!(
                    "{} is not an asset",
                    from.display()
                )));
                return;
            };
            let to = target_folder.join(name);
            if asset::path_key(&to) == asset::path_key(&from) {
                continue;
            }
            if !destinations.insert(asset::path_key(&to)) || to.exists() {
                self.actions.push(EditorAction::Status(format!(
                    "{} already exists",
                    to.display()
                )));
                return;
            }
            if kind == AssetKind::Script && !asset::is_within(&target_folder, &roots.scripts) {
                self.actions.push(EditorAction::Status(format!(
                    "script: {} is outside the scripts folder",
                    to.display()
                )));
                return;
            }
            if kind == AssetKind::Model
                && from
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("gltf"))
                && asset::model_has_external_resources(&from).unwrap_or(false)
            {
                self.actions.push(EditorAction::Status(
                    "model with external resources cannot be moved".to_string(),
                ));
                return;
            }
            plans.push(ops::move_plan(&from, &target_folder, kind));
        }
        if !plans.is_empty() {
            self.requests.push(Request::Move { plans });
        }
    }

    fn drag_payload(&self, entry: &Entry) -> AssetDrag {
        let mut paths = Vec::new();
        if self.is_selected(&entry.path) {
            if let Some(primary) = self.primary() {
                paths.push(primary.clone());
            }
            for path in &self.selected {
                if !paths
                    .iter()
                    .any(|existing| asset::path_key(existing) == asset::path_key(path))
                {
                    paths.push(path.clone());
                }
            }
        } else {
            paths.push(entry.path.clone());
        }
        let path = paths.first().cloned().unwrap_or_else(|| entry.path.clone());
        let kind = self
            .entries
            .iter()
            .find(|candidate| asset::path_key(&candidate.path) == asset::path_key(&path))
            .map(|candidate| candidate.kind)
            .unwrap_or(entry.kind);
        AssetDrag { path, kind, paths }
    }

    fn folder_tile(&mut self, ui: &mut egui::Ui, dir: &str) {
        let label = file_label(Path::new(dir));
        let mut open = false;
        ui.push_id(("asset-folder", dir), |ui| {
            let inner = ui.vertical(|ui| {
                ui.set_width(TILE);
                ui.set_min_height(ROW_HEIGHT);
                folder_placeholder(ui);
                ui.add(
                    egui::Label::new(RichText::new(label).size(11.0))
                        .truncate(),
                );
            });
            let id = egui::Id::new(("folder-tile", dir));
            let response = ui
                .interact(inner.response.rect, id, egui::Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(dir);
            if response.clicked() {
                open = true;
            }
            if response.secondary_clicked() {
                open = false;
            }
            if let Some(payload) = response.dnd_release_payload::<AssetDrag>()
                && let Some(roots) = self.roots.clone()
            {
                self.drop_assets_on_folder(
                    &roots,
                    Some(dir),
                    drag_paths(payload.as_ref()),
                );
            }
        });
        if open {
            self.tile_clicked = true;
            self.folder = Some(dir.to_string());
            self.selected.clear();
            self.anchor = None;
            self.visible_dirty = true;
        }
    }

    fn tile(&mut self, ui: &mut egui::Ui, index: usize, visible_paths: &[PathBuf]) {
        let Some(entry) = self.entries.get(index).cloned() else {
            return;
        };
        let selected = self.is_selected(&entry.path);
        let renaming = self.renaming.as_deref() == Some(entry.path.as_path());
        let payload = self.drag_payload(&entry);
        ui.push_id(&entry.rel, |ui| {
            let inner = ui.vertical(|ui| {
                ui.set_width(TILE);
                ui.set_min_height(ROW_HEIGHT);
                self.thumbnail(ui, &entry);
                if renaming {
                    let text = ui
                        .add(egui::TextEdit::singleline(&mut self.rename_text).desired_width(TILE));
                    if self.rename_focus {
                        text.request_focus();
                        self.rename_focus = false;
                    }
                    let enter = ui.input_mut(|input| {
                        input.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
                    });
                    if text.lost_focus() || enter {
                        self.commit_rename();
                    }
                } else {
                    ui.add(
                        egui::Label::new(RichText::new(file_label(&entry.path)).size(11.0).color(
                            if selected {
                                Color32::LIGHT_YELLOW
                            } else {
                                ui.visuals().text_color()
                            },
                        ))
                        .truncate(),
                    );
                }
            });
            if renaming {
                return;
            }
            let id = egui::Id::new(("asset-tile", &entry.rel));
            // `dnd_drag_source` uses `Sense::drag()` alone, which starts dragging on the press
            // frame and swallows clicks and the context menu. `click_and_drag` waits for pointer
            // movement before a drag begins, so click, double-click and right-click still work.
            let response = ui
                .interact(inner.response.rect, id, egui::Sense::click_and_drag())
                .on_hover_cursor(egui::CursorIcon::Grab);
            response.dnd_set_drag_payload(payload);
            if response.dragged()
                && let Some(pointer) = ui.ctx().pointer_interact_pos()
            {
                paint_drag_preview(ui.ctx(), id, pointer, &entry.path);
            }
            let response = match (entry.problem.as_deref(), entry.detail.as_deref()) {
                (Some(problem), Some(detail)) => {
                    response.on_hover_text(format!("{detail}\n{problem}"))
                }
                (Some(problem), None) => response.on_hover_text(problem),
                (None, Some(detail)) => response.on_hover_text(detail),
                (None, None) => response,
            };
            let modifiers = ui.input(|input| input.modifiers);
            if response.clicked() {
                self.tile_clicked = true;
                if modifiers.shift {
                    self.select_range(visible_paths, &entry.path);
                } else if modifiers.command {
                    self.toggle(&entry.path);
                } else {
                    self.select_only(&entry.path);
                }
            }
            if response.double_clicked() {
                self.tile_clicked = true;
                self.select_only(&entry.path);
                if entry.kind != AssetKind::Particle {
                    push_asset_action(&mut self.actions, &entry.path, entry.kind);
                }
            }
            if response.secondary_clicked() && !self.is_selected(&entry.path) {
                self.select_only(&entry.path);
            }
            response.context_menu(|ui| {
                let selected = self.selected_entries();
                let primary = self.selected_entry().unwrap_or_else(|| entry.clone());
                let sources: Vec<PathBuf> = if selected.is_empty() {
                    vec![entry.path.clone()]
                } else {
                    selected.iter().map(|entry| entry.path.clone()).collect()
                };
                let action = match primary.kind {
                    AssetKind::Scene => Some("Open scene"),
                    AssetKind::Prefab => Some("Open prefab"),
                    AssetKind::Script => Some("Open in editor"),
                    AssetKind::Model => Some("Import model…"),
                    AssetKind::Material
                    | AssetKind::Texture
                    | AssetKind::Hdri
                    | AssetKind::Audio
                    | AssetKind::Particle
                    | AssetKind::Mesh
                    | AssetKind::Rig
                    | AssetKind::Animation => None,
                };
                if let Some(label) = action
                    && ui.button(label).clicked()
                {
                    push_asset_action(&mut self.actions, &primary.path, primary.kind);
                    ui.close();
                }
                if ui.button("Duplicate").clicked() {
                    self.requests.push(Request::Duplicate {
                        sources: sources.clone(),
                    });
                    ui.close();
                }
                if ui.button("Rename").clicked() {
                    self.begin_rename(&primary);
                    ui.close();
                }
                if ui.button("Delete").clicked() {
                    self.confirms = Some(sources);
                    ui.close();
                }
                if ui.button("Reveal in Explorer").clicked() {
                    self.actions.push(EditorAction::Reveal {
                        path: primary.path.clone(),
                    });
                    ui.close();
                }
                if ui.button("Copy Path").clicked() {
                    ui.ctx().copy_text(primary.rel.clone());
                    ui.close();
                }
                if let Some(id) = primary.id
                    && ui.button("Copy GUID").clicked()
                {
                    ui.ctx().copy_text(id.canonical());
                    ui.close();
                }
            });
        });
    }

    fn thumbnail(&mut self, ui: &mut egui::Ui, entry: &Entry) {
        let size = egui::Vec2::splat(THUMB);
        let response = match self
            .thumbs
            .thumb(ui.ctx(), &entry.path, entry.kind, Some(entry.stamp))
        {
            Some(Thumb::Ready(texture)) => {
                ui.add(egui::Image::new(texture).fit_to_exact_size(size))
            }
            Some(Thumb::Failed(message)) => {
                let response = placeholder(ui, size, entry.kind.glyph(), 40, 150);
                response.on_hover_text(message)
            }
            Some(Thumb::Pending) => placeholder(ui, size, "", 30, 0),
            None => placeholder(ui, size, entry.kind.glyph(), 26, 140),
        };
        if entry.problem.is_some() {
            let center = response.rect.right_top() + egui::vec2(-8.0, 8.0);
            ui.painter()
                .circle_filled(center, 8.0, Color32::from_rgb(190, 60, 40));
            ui.painter().text(
                center,
                egui::Align2::CENTER_CENTER,
                "!",
                egui::FontId::proportional(12.0),
                Color32::WHITE,
            );
        }
    }

    fn begin_rename(&mut self, entry: &Entry) {
        self.renaming = Some(entry.path.clone());
        self.rename_focus = true;
        self.rename_text = entry
            .path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
    }

    fn commit_rename(&mut self) {
        let text = self.rename_text.trim().to_string();
        let Some(path) = self.renaming.take() else {
            return;
        };
        self.rename_focus = false;
        let Some(entry) = self
            .entries
            .iter()
            .find(|entry| asset::path_key(&entry.path) == asset::path_key(&path))
            .cloned()
        else {
            return;
        };
        let current = entry
            .path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        if text.is_empty() || text == current {
            return;
        }
        let stem = match entry.kind {
            AssetKind::Material => text
                .strip_suffix(".mat.ron")
                .map(str::to_string)
                .unwrap_or_else(|| text.clone()),
            AssetKind::Particle => text
                .strip_suffix(".particle.ron")
                .map(str::to_string)
                .unwrap_or_else(|| text.clone()),
            AssetKind::Rig => text
                .strip_suffix(".rig.ron")
                .map(str::to_string)
                .unwrap_or_else(|| text.clone()),
            AssetKind::Animation => text
                .strip_suffix(".anim.ron")
                .map(str::to_string)
                .unwrap_or_else(|| text.clone()),
            AssetKind::Prefab => text
                .strip_suffix(".prefab.ron")
                .map(str::to_string)
                .unwrap_or_else(|| text.clone()),
            _ => Path::new(&text)
                .file_stem()
                .map(|stem| stem.to_string_lossy().to_string())
                .unwrap_or_else(|| text.clone()),
        };
        let plan = ops::rename_plan(&entry.path, &stem, entry.kind);
        if plan.to.exists() || asset::path_key(&plan.to) == asset::path_key(&plan.from) {
            self.actions.push(EditorAction::Status(format!(
                "{} already exists",
                plan.to.display()
            )));
            return;
        }
        self.requests.push(Request::Move { plans: vec![plan] });
    }

    fn new_folder(&mut self, roots: &Roots) {
        let parent = self
            .current_folder_path(roots)
            .unwrap_or_else(|| roots.assets.clone());
        self.requests.push(Request::CreateFolder { parent });
    }

    fn new_asset(&mut self, roots: &Roots, kind: AssetKind) {
        let current = self.current_folder_path(roots);
        let folder = match kind {
            AssetKind::Material
            | AssetKind::Particle
            | AssetKind::Rig
            | AssetKind::Animation
            | AssetKind::Prefab => current.unwrap_or_else(|| roots.assets.clone()),
            AssetKind::Script => current
                .filter(|folder| asset::is_within(folder, &roots.scripts))
                .unwrap_or_else(|| roots.scripts.clone()),
            AssetKind::Scene => current.unwrap_or_else(|| roots.project.join("scenes")),
            _ => roots.assets.clone(),
        };
        self.requests.push(Request::CreateAsset { folder, kind });
    }

    fn current_folder_path(&self, roots: &Roots) -> Option<PathBuf> {
        self.folder
            .as_deref()
            .map(|folder| folder_path(roots, folder))
    }

    fn shortcuts(&mut self, ui: &mut egui::Ui, order: &[PathBuf], columns: usize, hovering: bool) {
        if !hovering || ui.ctx().text_edit_focused() {
            return;
        }
        let (delete, rename, open, select_all, duplicate, left, right, up, down, shift) =
            ui.input(|input| {
                let mods = input.modifiers;
                (
                    input.key_pressed(egui::Key::Delete),
                    input.key_pressed(egui::Key::F2),
                    input.key_pressed(egui::Key::Enter),
                    mods.command && input.key_pressed(egui::Key::A),
                    mods.command && input.key_pressed(egui::Key::D),
                    input.key_pressed(egui::Key::ArrowLeft),
                    input.key_pressed(egui::Key::ArrowRight),
                    input.key_pressed(egui::Key::ArrowUp),
                    input.key_pressed(egui::Key::ArrowDown),
                    mods.shift,
                )
            });
        if select_all {
            self.selected = order.to_vec();
            self.anchor = self.selected.first().cloned();
            return;
        }
        if delete && !self.selected.is_empty() {
            self.confirms = Some(self.selected.clone());
            return;
        }
        if duplicate && !self.selected.is_empty() {
            self.requests.push(Request::Duplicate {
                sources: self.selected.clone(),
            });
            return;
        }
        if (left || right || up || down) && !order.is_empty() {
            let primary_key = self.primary().map(|path| asset::path_key(path));
            let current = primary_key
                .and_then(|key| order.iter().position(|path| asset::path_key(path) == key));
            let Some(current) = current else {
                self.select_only(&order[0]);
                return;
            };
            let target = if left {
                current.saturating_sub(1)
            } else if right {
                (current + 1).min(order.len() - 1)
            } else if up {
                if current >= columns {
                    current - columns
                } else {
                    current
                }
            } else if current + columns < order.len() {
                current + columns
            } else {
                current
            };
            let target_path = order[target].clone();
            if shift {
                if self.anchor.is_none() {
                    self.anchor = order.get(current).cloned();
                }
                self.select_range(order, &target_path);
            } else {
                self.select_only(&target_path);
            }
            return;
        }
        let Some(entry) = self.selected_entry() else {
            return;
        };
        if rename {
            self.begin_rename(&entry);
        } else if open {
            if self.renaming.is_some() {
                self.commit_rename();
            } else if entry.kind != AssetKind::Particle {
                push_asset_action(&mut self.actions, &entry.path, entry.kind);
            }
        }
    }

    fn confirm(&mut self, ui: &mut egui::Ui) {
        let Some(paths) = self.confirms.clone() else {
            return;
        };
        let mut delete = false;
        let mut close = false;
        let modal = egui::Modal::new(egui::Id::new("asset-delete")).show(ui.ctx(), |ui| {
            ui.set_width(320.0);
            ui.heading(format!("Delete {} asset(s)", paths.len()));
            for path in &paths {
                ui.label(file_label(path));
            }
            ui.label("Cooked output and import settings for these assets are removed too.");
            ui.horizontal(|ui| {
                if ui.button("Delete").clicked() {
                    delete = true;
                }
                if ui.button("Cancel").clicked() {
                    close = true;
                }
            });
        });
        if modal.should_close() {
            close = true;
        }
        if delete {
            let mut all = Vec::new();
            for path in &paths {
                let kind = AssetKind::from_path(path).unwrap_or(AssetKind::Scene);
                all.extend(ops::delete_plan(path, kind));
            }
            self.requests.push(Request::Delete { paths: all });
            close = true;
        }
        if close {
            self.confirms = None;
        }
    }

    fn os_drop(&mut self, ui: &mut egui::Ui, roots: &Roots, hovering: bool) {
        if !hovering {
            return;
        }
        let dropped: Vec<PathBuf> = ui.input(|input| {
            input
                .raw
                .dropped_files
                .iter()
                .map(|file| file.path().to_path_buf())
                .collect()
        });
        if dropped.is_empty() {
            return;
        }
        let folder = if self.tree_hovered {
            match self.hovered_dir.as_deref() {
                Some(dir) => folder_path(roots, dir),
                None => roots.assets.clone(),
            }
        } else {
            self.current_folder_path(roots)
                .unwrap_or_else(|| roots.assets.clone())
        };
        if let Err(message) = import_folder_allowed(roots, &folder) {
            self.actions.push(EditorAction::Status(message));
            return;
        }
        for path in &dropped {
            let source = asset::lexical_absolute(path);
            let is_dir = std::fs::symlink_metadata(&source)
                .is_ok_and(|meta| !meta.file_type().is_symlink() && meta.is_dir());
            if is_dir && asset::is_within(&folder, &source) {
                self.actions.push(EditorAction::Status(
                    "cannot import a folder into itself".to_string(),
                ));
                return;
            }
        }
        self.requests.push(Request::Import {
            paths: dropped,
            folder,
        });
    }

    #[cfg(test)]
    fn index(&mut self, roots: &Roots) {
        let snapshot = index::scan_for_test(roots);
        self.entries = snapshot.entries;
        self.dirs = snapshot.dirs;
        self.catalog = snapshot.catalog;
        self.visible_dirty = true;
    }
}

fn hovering_of(ui: &egui::Ui) -> bool {
    ui.ui_contains_pointer()
}

fn paint_drag_preview(ctx: &egui::Context, tile_id: egui::Id, pointer: egui::Pos2, path: &Path) {
    let layer = egui::LayerId::new(egui::Order::Tooltip, tile_id.with("drag-preview"));
    let painter = ctx.layer_painter(layer);
    let rect = egui::Rect::from_center_size(pointer, egui::vec2(TILE, ROW_HEIGHT));
    painter.rect_filled(rect, 4.0, Color32::from_rgba_unmultiplied(24, 24, 24, 210));
    painter.rect_stroke(
        rect,
        4.0,
        egui::Stroke::new(1.0, Color32::from_gray(110)),
        egui::StrokeKind::Inside,
    );
    painter.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        file_label(path),
        egui::FontId::proportional(11.0),
        Color32::from_gray(230),
    );
}

fn folder_placeholder(ui: &mut egui::Ui) -> egui::Response {
    let size = egui::Vec2::splat(THUMB);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::hover());
    let painter = ui.painter();
    let tab = egui::Rect::from_min_size(
        rect.left_top() + egui::vec2(10.0, 13.0),
        egui::vec2(22.0, 11.0),
    );
    painter.rect_filled(tab, 3.0, Color32::from_rgb(214, 166, 72));
    let body = egui::Rect::from_min_size(
        rect.left_top() + egui::vec2(6.0, 20.0),
        egui::vec2(52.0, 38.0),
    );
    painter.rect_filled(body, 4.0, Color32::from_rgb(238, 192, 96));
    response
}

fn placeholder(
    ui: &mut egui::Ui,
    size: egui::Vec2,
    glyph: &str,
    fill: u8,
    text: u8,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::hover());
    ui.painter()
        .rect_filled(rect, 2.0, Color32::from_gray(fill));
    if !glyph.is_empty() {
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            glyph,
            egui::FontId::proportional(size.y * 0.38),
            Color32::from_gray(text),
        );
    }
    response
}

/// Directories the browser never descends into.
fn skipped(name: &str) -> bool {
    name.starts_with('.')
        || matches!(
            name,
            "target" | ".git" | "src" | "cooked" | ".idea" | ".vscode" | "node_modules"
        )
}

/// Project and settings files that are not assets.
fn hidden_file(name: &str) -> bool {
    name.starts_with('.')
        || matches!(
            name,
            "project.ron" | "Cargo.toml" | "Cargo.lock" | "editor.ron" | "engine.ron"
        )
}

fn kind_rank(kind: AssetKind) -> u8 {
    match kind {
        AssetKind::Scene => 0,
        AssetKind::Prefab => 0,
        AssetKind::Material => 1,
        AssetKind::Mesh => 2,
        AssetKind::Texture => 3,
        AssetKind::Hdri => 4,
        AssetKind::Script => 5,
        AssetKind::Model => 6,
        AssetKind::Audio => 7,
        AssetKind::Particle => 8,
        AssetKind::Rig => 9,
        AssetKind::Animation => 10,
    }
}

fn sort_visible(indices: &mut [usize], entries: &[Entry], key: SortKey, ascending: bool) {
    indices.sort_by(|&left, &right| {
        let (Some(a), Some(b)) = (entries.get(left), entries.get(right)) else {
            return left.cmp(&right);
        };
        match key {
            SortKey::Name => {
                let order = a
                    .rel
                    .to_lowercase()
                    .cmp(&b.rel.to_lowercase())
                    .then_with(|| a.rel.cmp(&b.rel));
                if ascending { order } else { order.reverse() }
            }
            SortKey::Kind => {
                let order = kind_rank(a.kind)
                    .cmp(&kind_rank(b.kind))
                    .then_with(|| a.rel.cmp(&b.rel));
                if ascending { order } else { order.reverse() }
            }
            SortKey::Modified => {
                let order = match (a.stamp.modified, b.stamp.modified) {
                    (Some(x), Some(y)) => {
                        let order = x.cmp(&y);
                        if ascending { order } else { order.reverse() }
                    }
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (None, None) => std::cmp::Ordering::Equal,
                };
                order.then_with(|| a.rel.cmp(&b.rel))
            }
        }
    });
}

fn folder_path(roots: &Roots, folder: &str) -> PathBuf {
    let path = Path::new(folder);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        roots.project.join(path)
    }
}

fn import_folder_allowed(roots: &Roots, folder: &Path) -> Result<(), String> {
    let abs = asset::lexical_absolute(folder);
    let allowed =
        [&roots.project, &roots.assets, &roots.scripts].map(|root| asset::lexical_absolute(root));
    let mut within = false;
    for root in &allowed {
        if !asset::is_within(&abs, root) {
            continue;
        }
        within = true;
        let relative = asset::relative_to_lexical(&abs, root);
        if relative == "." || !relative.split('/').any(skipped) {
            return Ok(());
        }
    }
    if within {
        Err(format!("{} is inside a skipped folder", abs.display()))
    } else {
        Err(format!("{} is outside the project folders", abs.display()))
    }
}

fn drag_paths(payload: &AssetDrag) -> Vec<PathBuf> {
    if payload.paths.is_empty() {
        vec![payload.path.clone()]
    } else {
        payload.paths.clone()
    }
}

pub(crate) fn push_asset_action(actions: &mut Vec<EditorAction>, path: &Path, kind: AssetKind) {
    match kind {
        AssetKind::Material
        | AssetKind::Texture
        | AssetKind::Hdri
        | AssetKind::Audio
        | AssetKind::Particle
        | AssetKind::Mesh
        | AssetKind::Rig
        | AssetKind::Animation => {
            actions.push(EditorAction::Reveal {
                path: path.to_path_buf(),
            });
        }
        AssetKind::Scene | AssetKind::Prefab | AssetKind::Script | AssetKind::Model => {
            actions.push(EditorAction::OpenAsset {
                path: path.to_path_buf(),
                kind,
            });
        }
    }
}

#[cfg(test)]
pub(crate) fn catalog_for_test(entries: &[Entry]) -> Catalog {
    catalog_of(entries)
}

fn catalog_of(entries: &[Entry]) -> Catalog {
    let mut catalog = Catalog::default();
    for entry in entries {
        catalog.stamps.insert(entry.path.clone(), entry.stamp);
        match entry.kind {
            AssetKind::Material => {
                if let Some(id) = entry.id
                    && !catalog.material_index.contains_key(&id)
                {
                    catalog.material_index.insert(id, catalog.materials.len());
                    catalog.materials.push(entry.clone());
                }
            }
            AssetKind::Mesh => {
                if let Some(id) = entry.id
                    && !catalog.mesh_index.contains_key(&id)
                {
                    catalog.mesh_index.insert(id, catalog.meshes.len());
                    catalog.meshes.push(entry.clone());
                }
            }
            AssetKind::Audio => {
                if let Some(id) = entry.id
                    && !catalog.audio_index.contains_key(&id)
                {
                    catalog.audio_index.insert(id, catalog.audios.len());
                    catalog.audios.push(entry.clone());
                }
            }
            AssetKind::Particle => {
                if let Some(id) = entry.id
                    && !catalog.particle_index.contains_key(&id)
                {
                    catalog.particle_index.insert(id, catalog.particles.len());
                    catalog.particles.push(entry.clone());
                }
            }
            AssetKind::Rig => {
                if let Some(id) = entry.id
                    && !catalog.rig_index.contains_key(&id)
                {
                    catalog.rig_index.insert(id, catalog.rigs.len());
                    catalog.rigs.push(entry.clone());
                }
            }
            AssetKind::Animation => {
                if let Some(id) = entry.id
                    && !catalog.animation_index.contains_key(&id)
                {
                    catalog.animation_index.insert(id, catalog.animations.len());
                    catalog.animations.push(entry.clone());
                }
            }
            _ => {}
        }
    }
    catalog
}

/// The folder of a relative path, empty at the root.
fn parent_of(rel: &str) -> String {
    rel.rsplit_once('/')
        .map(|(parent, _)| parent.to_string())
        .unwrap_or_default()
}

fn relative(path: &Path, root: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

#[cfg(test)]
mod tests {
    use super::{
        AssetKind, Browser, Entry, FileStamp, KindFilter, Roots, SortKey, catalog_of, parent_of,
        relative, skipped,
    };
    use std::path::{Path, PathBuf};
    use std::time::{Duration, SystemTime};

    fn entry(rel: &str) -> Entry {
        Entry {
            path: PathBuf::from(rel),
            rel: rel.to_string(),
            kind: AssetKind::Texture,
            id: None,
            detail: None,
            stamp: FileStamp::default(),
            problem: None,
        }
    }

    fn browser(entries: Vec<Entry>) -> Browser {
        Browser {
            entries,
            visible_dirty: true,
            ..Browser::default()
        }
    }

    #[test]
    fn kinds_follow_the_extension_and_the_mat_suffix() {
        assert_eq!(
            AssetKind::from_path(Path::new("a/b.mat.ron")),
            Some(AssetKind::Material)
        );
        assert_eq!(AssetKind::from_path(Path::new("a/b.png.import.ron")), None);
        assert_eq!(
            AssetKind::from_path(Path::new("a/b.ron")),
            Some(AssetKind::Scene)
        );
        assert_eq!(
            AssetKind::from_path(Path::new("a/b.MESH")),
            Some(AssetKind::Mesh)
        );
        assert_eq!(
            AssetKind::from_path(Path::new("a/b.png")),
            Some(AssetKind::Texture)
        );
        assert_eq!(
            AssetKind::from_path(Path::new("a/b.exr")),
            Some(AssetKind::Hdri)
        );
        assert_eq!(
            AssetKind::from_path(Path::new("a/b.wav")),
            Some(AssetKind::Audio)
        );
        assert_eq!(
            AssetKind::from_path(Path::new("a/b.OGG")),
            Some(AssetKind::Audio)
        );
        assert_eq!(
            AssetKind::from_path(Path::new("a/b.luau")),
            Some(AssetKind::Script)
        );
        assert_eq!(
            AssetKind::from_path(Path::new("a/glb.glb")),
            Some(AssetKind::Model)
        );
        assert_eq!(AssetKind::from_path(Path::new("a/Cargo.toml")), None);
        assert_eq!(AssetKind::from_path(Path::new("a/notes.md")), None);
    }

    #[test]
    fn the_filter_matches_the_relative_path_case_insensitively() {
        let mut browser = browser(vec![
            entry("assets/textures/wood.png"),
            entry("assets/textures/rock.png"),
            entry("scripts/player.luau"),
        ]);
        browser.filter = "ROCK".to_string();
        let visible = browser.visible();
        assert_eq!(visible.len(), 1);
        assert_eq!(browser.entries[visible[0]].rel, "assets/textures/rock.png");
    }

    #[test]
    fn a_folder_lists_direct_tiles_and_a_filter_searches_below_it() {
        let mut browser = browser(vec![
            entry("assets/textures/wood.png"),
            entry("assets/textures/cooked/x.png"),
            entry("scripts/player.luau"),
        ]);
        browser.folder = Some("assets/textures".to_string());
        assert_eq!(browser.visible().len(), 1);
        browser.filter = "player".to_string();
        assert_eq!(browser.visible().len(), 0);
        browser.filter = "wood".to_string();
        assert_eq!(browser.visible().len(), 1);
    }

    #[test]
    fn folder_tiles_list_direct_subfolders_beside_assets() {
        let mut browser = browser(vec![
            entry("assets/root.png"),
            entry("assets/textures/wood.png"),
        ]);
        browser.dirs = vec![
            "assets".to_string(),
            "assets/empty".to_string(),
            "assets/textures".to_string(),
            "assets/textures/sub".to_string(),
            "scenes".to_string(),
        ];
        browser.visible_dirty = true;
        browser.ensure_visible();
        assert_eq!(
            browser.visible_dirs,
            vec!["assets".to_string(), "scenes".to_string()]
        );
        browser.folder = Some("assets/textures".to_string());
        browser.visible_dirty = true;
        browser.ensure_visible();
        assert_eq!(browser.visible_dirs, vec!["assets/textures/sub".to_string()]);
        assert_eq!(browser.visible_indices.len(), 1);
        browser.filter = "wood".to_string();
        browser.visible_dirty = true;
        browser.ensure_visible();
        assert!(browser.visible_dirs.is_empty());
    }

    #[test]
    fn kind_filter_images_match_both_textures_and_hdris() {
        let mut texture = entry("assets/wood.png");
        texture.kind = AssetKind::Texture;
        let mut hdri = entry("assets/sky.hdr");
        hdri.kind = AssetKind::Hdri;
        let mut material = entry("assets/wood.mat.ron");
        material.kind = AssetKind::Material;
        let mut browser = browser(vec![material, texture, hdri]);
        browser.kind_filter = KindFilter::Image;
        let visible = browser.visible();
        let rels: Vec<&str> = visible
            .iter()
            .map(|&index| browser.entries[index].rel.as_str())
            .collect();
        assert_eq!(rels, vec!["assets/sky.hdr", "assets/wood.png"]);
        browser.kind_filter = KindFilter::Material;
        let rels: Vec<&str> = browser
            .visible()
            .iter()
            .map(|&index| browser.entries[index].rel.as_str())
            .collect();
        assert_eq!(rels, vec!["assets/wood.mat.ron"]);
    }

    #[test]
    fn kind_filter_audio_matches_only_audio_assets() {
        let mut wav = entry("assets/hit.wav");
        wav.kind = AssetKind::Audio;
        let mut ogg = entry("assets/music.ogg");
        ogg.kind = AssetKind::Audio;
        let mut texture = entry("assets/wood.png");
        texture.kind = AssetKind::Texture;
        let mut browser = browser(vec![wav, ogg, texture]);
        browser.kind_filter = KindFilter::Audio;
        let rels: Vec<&str> = browser
            .visible()
            .iter()
            .map(|&index| browser.entries[index].rel.as_str())
            .collect();
        assert_eq!(rels, vec!["assets/hit.wav", "assets/music.ogg"]);
    }

    #[test]
    fn sorting_keeps_missing_modified_times_last_in_both_directions() {
        let base = SystemTime::UNIX_EPOCH + Duration::from_secs(100);
        let mut older = entry("assets/older.png");
        older.stamp.modified = Some(base);
        let mut newer = entry("assets/newer.png");
        newer.stamp.modified = Some(base + Duration::from_secs(10));
        let mut missing = entry("assets/missing.png");
        missing.stamp.modified = None;
        let mut browser = browser(vec![older, newer, missing]);
        browser.sort_key = SortKey::Modified;
        browser.sort_ascending = true;
        let rels: Vec<String> = browser
            .visible()
            .iter()
            .map(|&index| browser.entries[index].rel.clone())
            .collect();
        assert_eq!(
            rels,
            vec!["assets/older.png", "assets/newer.png", "assets/missing.png"]
        );
        browser.sort_ascending = false;
        let rels: Vec<String> = browser
            .visible()
            .iter()
            .map(|&index| browser.entries[index].rel.clone())
            .collect();
        assert_eq!(
            rels,
            vec!["assets/newer.png", "assets/older.png", "assets/missing.png"]
        );
        browser.sort_key = SortKey::Name;
        browser.sort_ascending = false;
        let rels: Vec<&str> = browser
            .visible()
            .iter()
            .map(|&index| browser.entries[index].rel.as_str())
            .collect();
        assert_eq!(
            rels,
            vec!["assets/older.png", "assets/newer.png", "assets/missing.png"]
        );
    }

    #[test]
    fn sort_by_kind_orders_kinds_then_paths() {
        let mut script = entry("scripts/a.luau");
        script.kind = AssetKind::Script;
        let mut material = entry("assets/b.mat.ron");
        material.kind = AssetKind::Material;
        let mut scene = entry("scenes/a.ron");
        scene.kind = AssetKind::Scene;
        let mut browser = browser(vec![script, material, scene]);
        browser.sort_key = SortKey::Kind;
        let rels: Vec<&str> = browser
            .visible()
            .iter()
            .map(|&index| browser.entries[index].rel.as_str())
            .collect();
        assert_eq!(
            rels,
            vec!["scenes/a.ron", "assets/b.mat.ron", "scripts/a.luau"]
        );
    }

    #[test]
    fn import_targets_must_be_inside_roots_and_outside_skipped_folders() {
        let roots = Roots {
            project: PathBuf::from("C:/project"),
            assets: PathBuf::from("C:/project/assets"),
            scripts: PathBuf::from("D:/shared/scripts"),
        };
        assert!(super::import_folder_allowed(&roots, Path::new("C:/project/assets")).is_ok());
        assert!(super::import_folder_allowed(&roots, Path::new("D:/shared/scripts/sub")).is_ok());
        assert!(
            super::import_folder_allowed(&roots, Path::new("C:/project/assets/cooked")).is_err()
        );
        assert!(super::import_folder_allowed(&roots, Path::new("C:/project/src")).is_err());
        assert!(super::import_folder_allowed(&roots, Path::new("C:/outside")).is_err());
    }

    #[test]
    fn build_output_and_cooked_folders_are_skipped() {
        assert!(skipped("target"));
        assert!(skipped("src"));
        assert!(skipped("cooked"));
        assert!(skipped(".hidden"));
        assert!(!skipped("scenes"));
    }

    #[test]
    fn the_catalog_collects_only_assignable_assets() {
        let mut material = entry("m/wood.mat.ron");
        material.kind = AssetKind::Material;
        material.id = Some(scene::AssetId::parse("11111111-1111-4111-8111-111111111111").unwrap());
        let mut broken = entry("m/broken.mat.ron");
        broken.kind = AssetKind::Material;
        let mut mesh = entry("m/mesh.mesh");
        mesh.kind = AssetKind::Mesh;
        mesh.id = Some(scene::AssetId::parse("22222222-2222-4222-8222-222222222222").unwrap());
        let mut audio = entry("a/hit.wav");
        audio.kind = AssetKind::Audio;
        audio.id = Some(scene::AssetId::parse("33333333-3333-4333-8333-333333333333").unwrap());
        let mut rig = entry("a/hero.rig.ron");
        rig.kind = AssetKind::Rig;
        rig.id = Some(scene::AssetId::parse("44444444-4444-4444-8444-444444444444").unwrap());
        let mut clip = entry("a/run.anim.ron");
        clip.kind = AssetKind::Animation;
        clip.id = Some(scene::AssetId::parse("55555555-5555-4555-8555-555555555555").unwrap());
        let catalog = catalog_of(&[
            material,
            broken,
            mesh,
            audio,
            rig,
            clip,
            entry("t/a.png"),
        ]);
        assert_eq!(catalog.materials.len(), 1);
        assert_eq!(catalog.meshes.len(), 1);
        assert_eq!(catalog.audios.len(), 1);
        assert_eq!(catalog.rigs.len(), 1);
        assert_eq!(catalog.animations.len(), 1);
        assert!(catalog.material(catalog.materials[0].id.unwrap()).is_some());
        assert!(catalog.audio(catalog.audios[0].id.unwrap()).is_some());
        assert!(catalog.rig(catalog.rigs[0].id.unwrap()).is_some());
        assert!(catalog.animation(catalog.animations[0].id.unwrap()).is_some());
    }

    #[test]
    fn parent_and_relative_strip_the_project_root() {
        assert_eq!(parent_of("assets/wood.png"), "assets");
        assert_eq!(parent_of("wood.png"), "");
        assert_eq!(
            relative(Path::new("C:/p/assets/wood.png"), Path::new("C:/p")),
            "assets/wood.png"
        );
    }

    #[test]
    fn a_project_tree_indexes_its_assets_and_skips_build_output() {
        let root = std::env::temp_dir().join(format!("engine-browser-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for dir in [
            "scenes",
            "scripts",
            "assets/textures",
            "assets/empty",
            "assets/.hidden",
            "src",
            "target/debug",
        ] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        std::fs::write(root.join("assets/.dotfile.png"), b"png").unwrap();
        std::fs::write(root.join("project.ron"), "").unwrap();
        std::fs::write(root.join("Cargo.toml"), "").unwrap();
        std::fs::write(root.join("src/main.rs"), "").unwrap();
        std::fs::write(root.join("target/debug/engine.exe"), "").unwrap();
        std::fs::write(
            root.join("scenes/main.ron"),
            format!(
                "(guid: \"{}\", nodes: [])",
                "11111111-1111-4111-8111-111111111111"
            ),
        )
        .unwrap();
        std::fs::write(
            root.join("assets/textures/wood.png.import.ron"),
            format!(
                "(guid: \"{}\", usage: Color, max_extent: 2048)",
                "22222222-2222-4222-8222-222222222222"
            ),
        )
        .unwrap();
        std::fs::write(root.join("assets/textures/wood.png"), b"png").unwrap();
        std::fs::write(root.join("scripts/player.luau"), b"return {}").unwrap();
        std::fs::write(root.join("assets/notes.md"), b"ignored").unwrap();

        let roots = Roots {
            project: root.clone(),
            assets: root.join("assets"),
            scripts: root.join("scripts"),
        };
        let mut browser = Browser::default();
        browser.index(&roots);
        let rels: Vec<&str> = browser
            .entries
            .iter()
            .map(|entry| entry.rel.as_str())
            .collect();
        assert!(rels.contains(&"scenes/main.ron"), "{rels:?}");
        assert!(rels.contains(&"assets/textures/wood.png"), "{rels:?}");
        assert!(rels.contains(&"scripts/player.luau"), "{rels:?}");
        assert!(
            !rels.iter().any(|rel| rel.starts_with("target/")),
            "{rels:?}"
        );
        assert!(!rels.iter().any(|rel| rel.starts_with("src/")), "{rels:?}");
        assert!(!rels.contains(&"project.ron"), "{rels:?}");
        assert!(!rels.contains(&"assets/notes.md"), "{rels:?}");
        assert!(
            !rels.contains(&"assets/textures/wood.png.import.ron"),
            "{rels:?}"
        );
        assert!(!rels.contains(&"assets/.dotfile.png"), "{rels:?}");
        assert!(
            browser.dirs.iter().any(|dir| dir == "assets/empty"),
            "{:?}",
            browser.dirs
        );
        assert!(!browser.dirs.iter().any(|dir| dir.contains(".hidden")));
        assert!(!browser.dirs.iter().any(|dir| dir.starts_with("target")));
        let scene = browser
            .entries
            .iter()
            .find(|entry| entry.rel == "scenes/main.ron")
            .unwrap();
        assert_eq!(scene.kind, AssetKind::Scene);
        assert!(
            scene.id.is_some(),
            "a scene's guid is read from the document"
        );
        let texture = browser
            .entries
            .iter()
            .find(|entry| entry.rel == "assets/textures/wood.png")
            .unwrap();
        assert_eq!(texture.kind, AssetKind::Texture);
        assert!(
            texture.id.is_some(),
            "a texture's guid comes from its sidecar"
        );
        assert!(browser.catalog.materials.is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_rename_target_is_the_stem_with_the_kind_suffix() {
        let plan = super::ops::rename_plan(Path::new("a/wood.png"), "oak", AssetKind::Texture);
        assert_eq!(plan.to, PathBuf::from("a/oak.png"));
    }

    #[test]
    fn committing_a_rename_does_not_depend_on_the_still_selected_entry() {
        let mut material = entry("assets/wood.mat.ron");
        material.kind = AssetKind::Material;
        let path = material.path.clone();
        let mut browser = browser(vec![material]);
        browser.begin_rename(&browser.entries[0].clone());
        browser.rename_text = "oak".to_string();
        browser.selected.clear();
        browser.anchor = None;
        browser.commit_rename();
        match browser.requests.pop() {
            Some(super::Request::Move { plans }) => {
                assert_eq!(plans.len(), 1);
                assert_eq!(plans[0].from, path);
                assert_eq!(plans[0].to, PathBuf::from("assets/oak.mat.ron"));
                assert_eq!(plans[0].kind, AssetKind::Material);
            }
            other => panic!("expected a move request, got {other:?}"),
        }
    }

    #[test]
    fn selection_supports_toggle_range_primary_and_prune() {
        let entries = vec![entry("a/1.png"), entry("a/2.png"), entry("a/3.png")];
        let order: Vec<PathBuf> = entries.iter().map(|entry| entry.path.clone()).collect();
        let mut browser = browser(entries);
        browser.select_only(&order[0]);
        assert_eq!(browser.primary(), Some(&order[0]));
        browser.toggle(&order[1]);
        assert!(browser.is_selected(&order[0]));
        assert!(browser.is_selected(&order[1]));
        assert_eq!(browser.primary(), Some(&order[1]));
        browser.select_only(&order[0]);
        browser.select_range(&order, &order[2]);
        assert_eq!(browser.selected, order);
        assert_eq!(browser.primary(), Some(&order[2]));
        assert_eq!(browser.anchor.as_ref(), Some(&order[0]));
        browser.entries.retain(|entry| entry.path != order[0]);
        browser.prune_selection();
        assert_eq!(browser.selected, order[1..].to_vec());
        assert_eq!(browser.primary(), Some(&order[2]));
        assert!(browser.anchor.is_none());
    }

    #[test]
    fn applying_moves_updates_selection_primary_and_anchor() {
        let entries = vec![entry("a/1.png"), entry("a/2.png")];
        let order: Vec<PathBuf> = entries.iter().map(|entry| entry.path.clone()).collect();
        let mut browser = browser(entries);
        browser.selected = order.clone();
        browser.anchor = Some(order[0].clone());
        browser.renaming = Some(order[1].clone());
        let moved = vec![
            (order[0].clone(), PathBuf::from("b/1.png")),
            (order[1].clone(), PathBuf::from("b/2.png")),
        ];
        browser.apply_moves(&moved);
        assert_eq!(
            browser.selected,
            vec![PathBuf::from("b/1.png"), PathBuf::from("b/2.png")]
        );
        assert_eq!(browser.anchor, Some(PathBuf::from("b/1.png")));
        assert_eq!(browser.renaming, Some(PathBuf::from("b/2.png")));
    }

    #[test]
    fn dragging_a_selected_tile_carries_all_selected_paths_with_primary_first() {
        let mut first = entry("a/1.png");
        first.kind = AssetKind::Texture;
        let mut second = entry("a/2.png");
        second.kind = AssetKind::Material;
        let mut third = entry("a/3.png");
        third.kind = AssetKind::Script;
        let paths: Vec<PathBuf> = [&first, &second, &third]
            .iter()
            .map(|entry| entry.path.clone())
            .collect();
        let mut browser = browser(vec![first.clone(), second.clone(), third.clone()]);
        browser.selected = vec![paths[0].clone(), paths[1].clone()];
        browser.anchor = Some(paths[1].clone());
        let payload = browser.drag_payload(&first);
        assert_eq!(payload.paths, vec![paths[1].clone(), paths[0].clone()]);
        assert_eq!(payload.path, paths[1]);
        assert_eq!(payload.kind, AssetKind::Material);
        let unselected = browser.drag_payload(&third);
        assert_eq!(unselected.paths, vec![paths[2].clone()]);
        assert_eq!(unselected.path, paths[2]);
        assert_eq!(unselected.kind, AssetKind::Script);
    }

    #[test]
    fn folder_drop_aborts_on_name_collisions_and_builds_one_move_request() {
        let root = std::env::temp_dir().join(format!("engine-browser-drop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for dir in ["assets/a", "assets/b", "assets/moved", "scripts"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        let first = root.join("assets/a/wood.png");
        let second = root.join("assets/b/wood.png");
        let script = root.join("scripts/door.luau");
        std::fs::write(&first, b"a").unwrap();
        std::fs::write(&second, b"b").unwrap();
        std::fs::write(&script, b"return {}").unwrap();
        let roots = Roots {
            project: root.clone(),
            assets: root.join("assets"),
            scripts: root.join("scripts"),
        };
        let mut browser = Browser::default();
        browser.drop_assets_on_folder(
            &roots,
            Some("assets/moved"),
            vec![first.clone(), second.clone()],
        );
        assert!(browser.requests.is_empty());
        assert!(browser.actions.iter().any(|action| matches!(
            action,
            crate::EditorAction::Status(message) if message.contains("already exists")
        )));
        assert!(first.is_file() && second.is_file());

        browser.actions.clear();
        browser.drop_assets_on_folder(&roots, None, vec![script.clone()]);
        assert!(browser.requests.is_empty());
        assert!(browser.actions.iter().any(|action| matches!(
            action,
            crate::EditorAction::Status(message) if message.contains("scripts folder")
        )));

        browser.actions.clear();
        browser.drop_assets_on_folder(&roots, Some("assets/moved"), vec![first.clone()]);
        match browser.requests.pop() {
            Some(super::Request::Move { plans }) => {
                assert_eq!(plans.len(), 1);
                assert_eq!(plans[0].from, asset::lexical_absolute(&first));
                assert_eq!(plans[0].to, roots.assets.join("moved/wood.png"));
            }
            other => panic!("expected move request, got {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod render_tests {
    /// A dock tab is drawn inside a bounded `Ui`, not the screen root. The browser nests a left
    /// panel and a central panel inside that rect; two frames prove the nesting is stable.
    #[test]
    fn nested_panels_inside_a_dock_tab_rect_do_not_panic() {
        let ctx = egui::Context::default();
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900.0, 600.0),
            )),
            ..Default::default()
        };
        for _ in 0..2 {
            let mut frame = Some(0);
            let mut output = ctx.run_ui(input.clone(), |ui| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ui, |ui| {
                        egui::Panel::left("test-tree")
                            .resizable(true)
                            .default_size(160.0)
                            .show(ui, |ui| {
                                ui.label("tree");
                            });
                        egui::CentralPanel::default()
                            .frame(egui::Frame::NONE)
                            .show(ui, |ui| {
                                ui.label("tiles");
                                frame = None;
                            });
                    });
            });
            output.textures_delta.clear();
            assert!(frame.is_none(), "the central panel ran");
            input = egui::RawInput::default();
        }
    }
}


