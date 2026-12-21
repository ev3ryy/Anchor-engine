pub(crate) mod ops;
pub(crate) mod preview;
pub(crate) mod raster;
pub(crate) mod thumbs;
mod watcher;

use std::path::{Path, PathBuf};

use egui::{Color32, RichText};
use scene::AssetId;

use crate::browser::preview::{Pane, file_label};
use crate::browser::thumbs::{Cache, Thumb};
use crate::{EditorAction, MaterialBinding};

/// Tile side in points, thumbnail side, and the rescan fallback interval.
const TILE: f32 = 76.0;
const THUMB: f32 = 64.0;
/// How often the index is rebuilt even when the watcher is quiet, to pick up dropped filesystem
/// events. A live watcher shortens this; without one it is the only refresh.
const RESCAN_SECS: u64 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AssetKind {
    Scene,
    Material,
    Mesh,
    Texture,
    Hdri,
    Script,
    Model,
}

impl AssetKind {
    pub(crate) fn glyph(self) -> &'static str {
        match self {
            Self::Scene => "S",
            Self::Material => "M",
            Self::Mesh => "3D",
            Self::Texture => "T",
            Self::Hdri => "H",
            Self::Script => "L",
            Self::Model => "G",
        }
    }

    pub fn from_path(path: &Path) -> Option<Self> {
        let name = path.file_name()?.to_str()?;
        if name.ends_with(".mat.ron") {
            return Some(Self::Material);
        }
        let extension = path.extension()?.to_str()?.to_ascii_lowercase();
        Some(match extension.as_str() {
            "ron" => Self::Scene,
            "mesh" => Self::Mesh,
            "png" | "jpg" | "jpeg" | "tga" => Self::Texture,
            "hdr" | "exr" => Self::Hdri,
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

/// The payload a browser tile puts on egui's drag-and-drop.
#[derive(Clone, Debug)]
pub struct AssetDrag {
    pub path: PathBuf,
    pub kind: AssetKind,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Entry {
    pub path: PathBuf,
    /// Path relative to the project root with forward slashes; also the sort key and filter text.
    pub rel: String,
    pub kind: AssetKind,
    pub id: Option<AssetId>,
}

/// The directories a browser indexes. `None` on the browser when no project is open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Roots {
    pub project: PathBuf,
    pub assets: PathBuf,
    pub scripts: PathBuf,
    pub scene: Option<PathBuf>,
}

/// Every assignable asset the project holds, rebuilt with the index.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Catalog {
    pub materials: Vec<Entry>,
    pub meshes: Vec<Entry>,
}

impl Catalog {
    pub fn material(&self, id: AssetId) -> Option<&Entry> {
        self.materials.iter().find(|entry| entry.id == Some(id))
    }

    pub fn mesh(&self, id: AssetId) -> Option<&Entry> {
        self.meshes.iter().find(|entry| entry.id == Some(id))
    }
}

/// The work a frame's UI asked for, run by the app after the dock is drawn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    Rename {
        from: PathBuf,
        to: PathBuf,
        follow: Vec<(PathBuf, PathBuf)>,
    },
    Delete {
        paths: Vec<PathBuf>,
    },
    Import {
        paths: Vec<PathBuf>,
        folder: PathBuf,
    },
}

#[derive(Default)]
pub(crate) struct Browser {
    roots: Option<Roots>,
    catalog: Catalog,
    entries: Vec<Entry>,
    dirs: Vec<String>,
    folder: Option<String>,
    selected: Option<PathBuf>,
    renaming: Option<PathBuf>,
    rename_text: String,
    filter: String,
    pub(crate) thumbs: Cache,
    preview: Pane,
    watcher: Option<watcher::Watch>,
    watched_root: Option<PathBuf>,
    watch_failed: bool,
    rescan_at: Option<std::time::Instant>,
    confirms: Option<Vec<PathBuf>>,
    requests: Vec<Request>,
    actions: Vec<EditorAction>,
}

impl Browser {
    /// Split borrows, so a panel can read the catalog and fill thumbnails in one call.
    pub(crate) fn catalog_and_thumbs(&mut self) -> (&Catalog, &mut Cache) {
        (&self.catalog, &mut self.thumbs)
    }

    pub(crate) fn take_requests(&mut self) -> Vec<Request> {
        std::mem::take(&mut self.requests)
    }

    pub(crate) fn take_actions(&mut self) -> Vec<EditorAction> {
        std::mem::take(&mut self.actions)
    }

    /// Drops cached work for a path the app renamed or deleted.
    pub(crate) fn forget(&mut self, path: &Path) {
        self.thumbs.forget(path);
        self.preview.forget(path);
        if self.selected.as_deref() == Some(path) {
            self.selected = None;
        }
        self.index_now();
    }

    /// Schedules a rebuild after an import copied files in.
    pub(crate) fn refresh(&mut self) {
        self.rescan_at = Some(std::time::Instant::now() - std::time::Duration::from_secs(1));
    }

    fn index_now(&mut self) {
        if let Some(roots) = self.roots.clone() {
            self.index(&roots);
        }
    }

    pub(crate) fn show(
        &mut self,
        ui: &mut egui::Ui,
        roots: Option<&Roots>,
        bindings: &[MaterialBinding],
        window: &window::winit::window::Window,
    ) {
        self.show_inner(ui, roots, bindings, Some(window));
    }

    pub(crate) fn show_embedded(
        &mut self,
        ui: &mut egui::Ui,
        roots: Option<&Roots>,
        bindings: &[MaterialBinding],
    ) {
        self.show_inner(ui, roots, bindings, None);
    }

    fn show_inner(
        &mut self,
        ui: &mut egui::Ui,
        roots: Option<&Roots>,
        bindings: &[MaterialBinding],
        window: Option<&window::winit::window::Window>,
    ) {
        self.apply_roots(roots);
        let Some(roots) = self.roots.clone() else {
            ui.centered_and_justified(|ui| {
                ui.label("No project — open or create one to browse its assets");
            });
            return;
        };
        let dirty = self.watcher.as_mut().is_some_and(|watch| watch.take_dirty());
        if dirty {
            self.rescan_at = Some(std::time::Instant::now());
        }
        let due = self.rescan_at.is_some_and(|at| {
            at.elapsed() >= std::time::Duration::from_secs(RESCAN_SECS)
        });
        if self.entries.is_empty() || due {
            self.index(&roots);
            self.rescan_at = Some(std::time::Instant::now());
        }
        self.thumbs.pump(ui.ctx());

        ui.horizontal(|ui| {
            ui.label(RichText::new("Assets").strong());
            ui.add(egui::TextEdit::singleline(&mut self.filter).hint_text("Filter"));
            if ui.button("Refresh").clicked() {
                self.index(&roots);
            }
            if let Some(folder) = self.folder.clone() {
                if ui.button("Up").clicked() {
                    self.folder = Some(parent_of(&folder));
                    if self.folder.as_deref() == Some("") {
                        self.folder = None;
                    }
                }
            }
        });
        ui.separator();
        egui::Panel::left("asset-tree")
            .resizable(true)
            .default_size(180.0)
            .show(ui, |ui| self.tree(ui));
        let visible = self.visible();
        let tile_width = TILE + 18.0;
        let columns = ((ui.available_width() - 8.0) / tile_width).floor().max(1.0) as usize;
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| {
                let hovering = ui.ui_contains_pointer();
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for row in visible.chunks(columns) {
                            ui.horizontal(|ui| {
                                for index in row {
                                    self.tile(ui, *index);
                                }
                            });
                        }
                    });
                self.shortcuts(ui, hovering);
            });
        egui::Panel::right("asset-preview")
            .resizable(true)
            .default_size(320.0)
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if let Some(entry) = self.selected_entry() {
                            self.preview.show(
                                ui,
                                &entry.path,
                                entry.kind,
                                bindings,
                                &self.catalog,
                                &mut self.thumbs,
                                &mut self.actions,
                                window,
                            );
                        } else {
                            ui.label("Select an asset");
                        }
                    });
            });
        self.os_drop(ui, &roots, hovering_of(ui));
        self.confirm(ui);
    }

    fn apply_roots(&mut self, roots: Option<&Roots>) {
        if roots == self.roots.as_ref() {
            return;
        }
        self.roots = roots.cloned();
        self.entries.clear();
        self.dirs.clear();
        self.catalog = Catalog::default();
        self.selected = None;
        self.folder = None;
        self.preview.forget_all();
        self.rescan_at = None;
        match roots {
            Some(roots) => self.open_watch(roots),
            None => {
                self.watcher = None;
                self.watched_root = None;
            }
        }
    }

    fn open_watch(&mut self, roots: &Roots) {
        if self.watched_root.as_ref() == Some(&roots.project) && self.watcher.is_some() {
            return;
        }
        self.watched_root = Some(roots.project.clone());
        match watcher::Watch::new(roots) {
            Ok(watch) => self.watcher = Some(watch),
            Err(err) => {
                if !self.watch_failed {
                    eprintln!("asset browser: failed to watch the project: {err}");
                    self.watch_failed = true;
                }
                self.watcher = None;
            }
        }
    }

    fn selected_entry(&self) -> Option<Entry> {
        let path = self.selected.as_ref()?;
        self.entries.iter().find(|entry| &entry.path == path).cloned()
    }

    fn visible(&self) -> Vec<usize> {
        let filter = self.filter.trim().to_lowercase();
        let folder = self.folder.as_deref();
        self.entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| {
                let under = match folder {
                    Some(folder) if filter.is_empty() => parent_of(&entry.rel) == folder,
                    Some(folder) => entry.rel.starts_with(folder),
                    None => true,
                };
                under && (filter.is_empty() || entry.rel.to_lowercase().contains(&filter))
            })
            .map(|(index, _)| index)
            .collect()
    }

    fn tree(&mut self, ui: &mut egui::Ui) {
        if ui
            .selectable_label(self.folder.is_none(), "All")
            .clicked()
        {
            self.folder = None;
        }
        let mut chosen = None;
        for dir in &self.dirs {
            let label = file_label(Path::new(dir));
            let depth = dir.matches('/').count();
            ui.horizontal(|ui| {
                ui.add_space(depth as f32 * 10.0);
                if ui
                    .selectable_label(self.folder.as_deref() == Some(dir.as_str()), label)
                    .clicked()
                {
                    chosen = Some(dir.clone());
                }
            });
        }
        if let Some(dir) = chosen {
            self.folder = Some(dir);
        }
        ui.separator();
        ui.label(format!("{} asset(s)", self.visible().len()));
    }

    fn tile(&mut self, ui: &mut egui::Ui, index: usize) {
        let Some(entry) = self.entries.get(index).cloned() else {
            return;
        };
        let selected = self.selected.as_deref() == Some(entry.path.as_path());
        let renaming = self.renaming.as_deref() == Some(entry.path.as_path());
        let payload = AssetDrag {
            path: entry.path.clone(),
            kind: entry.kind,
        };
        ui.push_id(&entry.rel, |ui| {
            ui.vertical(|ui| {
                ui.set_width(TILE);
                let id = egui::Id::new(("asset-tile", &entry.rel));
                let inner = ui.dnd_drag_source(id, payload, |ui| {
                    self.thumbnail(ui, &entry);
                    if renaming {
                        let text = ui.add(
                            egui::TextEdit::singleline(&mut self.rename_text)
                                .desired_width(TILE),
                        );
                        if text.lost_focus() || ui.input(|input| input.key_pressed(egui::Key::Enter)) {
                            self.commit_rename(&entry);
                        }
                    } else {
                        ui.label(
                            RichText::new(file_label(&entry.path))
                                .size(11.0)
                                .color(if selected {
                                    Color32::LIGHT_YELLOW
                                } else {
                                    ui.visuals().text_color()
                                }),
                        );
                    }
                });
                // `dnd_drag_source` paints the drag overlay; the response is the square that
                // started it and is what a click or a drag answers to.
                let response = inner.response;
                if response.clicked() {
                    self.selected = Some(entry.path.clone());
                }
                if response.double_clicked() {
                    self.selected = Some(entry.path.clone());
                    self.actions.push(EditorAction::OpenAsset {
                        path: entry.path.clone(),
                        kind: entry.kind,
                    });
                }
                if response.secondary_clicked() {
                    self.selected = Some(entry.path.clone());
                }
                response.context_menu(|ui| {
                    if ui.button("Open").clicked() {
                        self.actions.push(EditorAction::OpenAsset {
                            path: entry.path.clone(),
                            kind: entry.kind,
                        });
                        ui.close();
                    }
                    if ui.button("Rename").clicked() {
                        self.begin_rename(&entry);
                        ui.close();
                    }
                    if ui.button("Delete").clicked() {
                        self.confirms = Some(vec![entry.path.clone()]);
                        ui.close();
                    }
                    if ui.button("Reveal in Explorer").clicked() {
                        self.actions.push(EditorAction::Reveal {
                            path: entry.path.clone(),
                        });
                        ui.close();
                    }
                    if ui.button("Copy Path").clicked() {
                        ui.ctx().copy_text(entry.rel.clone());
                        ui.close();
                    }
                });
            });
        });
    }

    fn thumbnail(&mut self, ui: &mut egui::Ui, entry: &Entry) {
        let size = egui::Vec2::splat(THUMB);
        match self.thumbs.thumb(ui.ctx(), &entry.path, entry.kind) {
            Some(Thumb::Ready(texture)) => {
                ui.add(egui::Image::new(texture).fit_to_exact_size(size));
            }
            Some(Thumb::Failed(message)) => {
                let response = placeholder(ui, size, entry.kind.glyph(), 40, 150);
                response.on_hover_text(message);
            }
            Some(Thumb::Pending) => {
                placeholder(ui, size, "", 30, 0);
            }
            None => {
                placeholder(ui, size, entry.kind.glyph(), 26, 140);
            }
        }
    }

    fn begin_rename(&mut self, entry: &Entry) {
        self.renaming = Some(entry.path.clone());
        self.rename_text = entry
            .path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
    }

    fn commit_rename(&mut self, entry: &Entry) {
        let text = self.rename_text.trim().to_string();
        let current = entry
            .path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        if self.renaming.take().is_none() {
            return;
        }
        if text.is_empty() || text == current {
            return;
        }
        let stem = match entry.kind {
            AssetKind::Material => text
                .strip_suffix(".mat.ron")
                .map(str::to_string)
                .unwrap_or_else(|| text.clone()),
            _ => Path::new(&text)
                .file_stem()
                .map(|stem| stem.to_string_lossy().to_string())
                .unwrap_or_else(|| text.clone()),
        };
        let plan = ops::rename_plan(&entry.path, &stem, entry.kind);
        if plan.to.exists() {
            self.actions.push(EditorAction::Status(format!(
                "{} already exists",
                plan.to.display()
            )));
            return;
        }
        self.thumbs.forget(&entry.path);
        self.preview.forget(&entry.path);
        self.selected = Some(plan.to.clone());
        self.requests.push(Request::Rename {
            from: plan.from,
            to: plan.to,
            follow: plan.follow,
        });
    }

    fn shortcuts(&mut self, ui: &mut egui::Ui, hovering: bool) {
        if !hovering || ui.ctx().text_edit_focused() {
            return;
        }
        let Some(entry) = self.selected_entry() else {
            return;
        };
        let (delete, rename, open) = ui.input(|input| {
            (
                input.key_pressed(egui::Key::Delete),
                input.key_pressed(egui::Key::F2),
                input.key_pressed(egui::Key::Enter),
            )
        });
        if delete {
            self.confirms = Some(vec![entry.path]);
        } else if rename {
            self.begin_rename(&entry);
        } else if open {
            if self.renaming.is_some() {
                self.commit_rename(&entry);
            } else {
                self.actions.push(EditorAction::OpenAsset {
                    path: entry.path,
                    kind: entry.kind,
                });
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
            ui.heading("Delete");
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
            for path in &paths {
                self.thumbs.forget(path);
                self.preview.forget(path);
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
        let folder = match self.folder.as_ref() {
            Some(folder) => roots.project.join(folder),
            None => roots.assets.clone(),
        };
        self.requests.push(Request::Import {
            paths: dropped,
            folder,
        });
    }

    /// Rebuilds the flattened index, the directory list and the catalogs.
    fn index(&mut self, roots: &Roots) {
        let mut entries = Vec::new();
        for root in [&roots.project, &roots.assets, &roots.scripts] {
            walk(root, &roots.project, &mut entries);
        }
        entries.sort_by(|a, b| a.rel.cmp(&b.rel));
        entries.dedup_by(|a, b| a.path == b.path);
        let mut dirs: Vec<String> = entries
            .iter()
            .map(|entry| parent_of(&entry.rel))
            .filter(|dir| !dir.is_empty())
            .collect();
        dirs.sort();
        dirs.dedup();
        self.entries = entries;
        self.dirs = dirs;
        self.catalog = catalog_of(&self.entries);
        if let Some(selected) = &self.selected
            && !self.entries.iter().any(|entry| &entry.path == selected)
        {
            self.selected = None;
        }
    }
}

fn hovering_of(ui: &egui::Ui) -> bool {
    ui.ui_contains_pointer()
}

fn placeholder(ui: &mut egui::Ui, size: egui::Vec2, glyph: &str, fill: u8, text: u8) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::hover());
    ui.painter().rect_filled(rect, 2.0, Color32::from_gray(fill));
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

fn walk(root: &Path, project: &Path, entries: &mut Vec<Entry>) {
    let Ok(listing) = std::fs::read_dir(root) else {
        return;
    };
    let mut children: Vec<_> = listing.flatten().map(|item| item.path()).collect();
    children.sort();
    for path in children {
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        if path.is_dir() {
            if !skipped(&name) {
                walk(&path, project, entries);
            }
            continue;
        }
        if hidden_file(&name) {
            continue;
        }
        let Some(kind) = AssetKind::from_path(&path) else {
            continue;
        };
        entries.push(Entry {
            rel: relative(&path, project),
            id: asset_id(&path, kind),
            path,
            kind,
        });
    }
}

/// Directories the browser never descends into.
fn skipped(name: &str) -> bool {
    matches!(
        name,
        "target" | ".git" | "src" | "cooked" | ".idea" | ".vscode" | "node_modules"
    )
}

/// Project and settings files that are not assets.
fn hidden_file(name: &str) -> bool {
    matches!(
        name,
        "project.ron" | "Cargo.toml" | "Cargo.lock" | "editor.ron" | "engine.ron"
    )
}

fn asset_id(path: &Path, kind: AssetKind) -> Option<AssetId> {
    match kind {
        AssetKind::Mesh | AssetKind::Model => path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .and_then(AssetId::parse),
        AssetKind::Material => asset::load_material(path)
            .ok()
            .and_then(|document| AssetId::parse(&document.guid)),
        AssetKind::Scene => std::fs::read_to_string(path)
            .ok()
            .and_then(|text| asset::parse_document(&text).ok())
            .and_then(|document| AssetId::parse(&document.guid)),
        AssetKind::Texture | AssetKind::Hdri => preview::texture_asset(path),
        AssetKind::Script => None,
    }
}

fn catalog_of(entries: &[Entry]) -> Catalog {
    Catalog {
        materials: entries
            .iter()
            .filter(|entry| entry.kind == AssetKind::Material && entry.id.is_some())
            .cloned()
            .collect(),
        meshes: entries
            .iter()
            .filter(|entry| entry.kind == AssetKind::Mesh && entry.id.is_some())
            .cloned()
            .collect(),
    }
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
    use super::{AssetKind, Browser, Entry, Roots, catalog_of, parent_of, relative, skipped};
    use std::path::{Path, PathBuf};

    fn entry(rel: &str) -> Entry {
        Entry {
            path: PathBuf::from(rel),
            rel: rel.to_string(),
            kind: AssetKind::Texture,
            id: None,
        }
    }

    fn browser(entries: Vec<Entry>) -> Browser {
        Browser {
            entries,
            ..Browser::default()
        }
    }

    #[test]
    fn kinds_follow_the_extension_and_the_mat_suffix() {
        assert_eq!(AssetKind::from_path(Path::new("a/b.mat.ron")), Some(AssetKind::Material));
        assert_eq!(AssetKind::from_path(Path::new("a/b.ron")), Some(AssetKind::Scene));
        assert_eq!(AssetKind::from_path(Path::new("a/b.MESH")), Some(AssetKind::Mesh));
        assert_eq!(AssetKind::from_path(Path::new("a/b.png")), Some(AssetKind::Texture));
        assert_eq!(AssetKind::from_path(Path::new("a/b.exr")), Some(AssetKind::Hdri));
        assert_eq!(AssetKind::from_path(Path::new("a/b.luau")), Some(AssetKind::Script));
        assert_eq!(AssetKind::from_path(Path::new("a/glb.glb")), Some(AssetKind::Model));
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
    fn build_output_and_cooked_folders_are_skipped() {
        assert!(skipped("target"));
        assert!(skipped("src"));
        assert!(skipped("cooked"));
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
        let catalog = catalog_of(&[material, broken, mesh, entry("t/a.png")]);
        assert_eq!(catalog.materials.len(), 1);
        assert_eq!(catalog.meshes.len(), 1);
        assert!(catalog.material(catalog.materials[0].id.unwrap()).is_some());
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
        for dir in ["scenes", "scripts", "assets/textures", "src", "target/debug"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        std::fs::write(root.join("project.ron"), "").unwrap();
        std::fs::write(root.join("Cargo.toml"), "").unwrap();
        std::fs::write(root.join("src/main.rs"), "").unwrap();
        std::fs::write(root.join("target/debug/engine.exe"), "").unwrap();
        std::fs::write(
            root.join("scenes/main.ron"),
            format!("(guid: \"{}\", nodes: [])", "11111111-1111-4111-8111-111111111111"),
        )
        .unwrap();
        std::fs::write(
            root.join("assets/textures/wood.png.import.ron"),
            format!("(guid: \"{}\", usage: Color, max_extent: 2048)", "22222222-2222-4222-8222-222222222222"),
        )
        .unwrap();
        std::fs::write(root.join("assets/textures/wood.png"), b"png").unwrap();
        std::fs::write(root.join("scripts/player.luau"), b"return {}").unwrap();
        std::fs::write(root.join("assets/notes.md"), b"ignored").unwrap();

        let roots = Roots {
            project: root.clone(),
            assets: root.join("assets"),
            scripts: root.join("scripts"),
            scene: None,
        };
        let mut browser = Browser::default();
        browser.index(&roots);
        let rels: Vec<&str> = browser.entries.iter().map(|entry| entry.rel.as_str()).collect();
        assert!(rels.contains(&"scenes/main.ron"), "{rels:?}");
        assert!(rels.contains(&"assets/textures/wood.png"), "{rels:?}");
        assert!(rels.contains(&"scripts/player.luau"), "{rels:?}");
        assert!(!rels.iter().any(|rel| rel.starts_with("target/")), "{rels:?}");
        assert!(!rels.iter().any(|rel| rel.starts_with("src/")), "{rels:?}");
        assert!(!rels.contains(&"project.ron"), "{rels:?}");
        assert!(!rels.contains(&"assets/notes.md"), "{rels:?}");
        let scene = browser
            .entries
            .iter()
            .find(|entry| entry.rel == "scenes/main.ron")
            .unwrap();
        assert_eq!(scene.kind, AssetKind::Scene);
        assert!(scene.id.is_some(), "a scene's guid is read from the document");
        let texture = browser
            .entries
            .iter()
            .find(|entry| entry.rel == "assets/textures/wood.png")
            .unwrap();
        assert_eq!(texture.kind, AssetKind::Texture);
        assert!(texture.id.is_some(), "a texture's guid comes from its sidecar");
        assert!(browser.catalog.materials.is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_rename_target_is_the_stem_with_the_kind_suffix() {
        let plan = super::ops::rename_plan(Path::new("a/wood.png"), "oak", AssetKind::Texture);
        assert_eq!(plan.to, PathBuf::from("a/oak.png"));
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
