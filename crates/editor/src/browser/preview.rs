use std::path::{Path, PathBuf};

use egui::{TextureHandle, Vec2};

use crate::browser::raster;
use crate::browser::thumbs::Cache;
use crate::browser::{AssetKind, Catalog};
use crate::panels::{MaterialDraft, material_body};
use crate::{EditorAction, MaterialBinding};
use scene::AssetId;

/// Extent of the enlarged preview.
const LARGE: u32 = 384;
/// Albedo sampled into the material sphere.
const SPHERE_MAP: u32 = 128;

/// The right-hand pane: the selected asset, enlarged and editable.
#[derive(Default)]
pub(crate) struct Pane {
    path: Option<PathBuf>,
    stamp: Option<std::time::SystemTime>,
    image: Option<TextureHandle>,
    yaw: f32,
    pitch: f32,
    error: Option<String>,
    /// A material loaded for editing, so a colour drag does not re-read the file every frame.
    material: Option<MaterialDraft>,
    import: Option<ImportDraft>,
    /// The sphere render is stale and must be rebuilt on the next frame.
    stale: bool,
}

struct ImportDraft {
    settings: asset::ImportSettings,
    exists: bool,
    dirty: bool,
}

impl Pane {
    pub(crate) fn forget_all(&mut self) {
        self.path = None;
        self.image = None;
        self.material = None;
        self.import = None;
    }

    pub(crate) fn forget(&mut self, path: &Path) {
        if self.path.as_deref() == Some(path) {
            self.path = None;
            self.image = None;
            self.material = None;
            self.import = None;
        }
    }

    pub(crate) fn show(
        &mut self,
        ui: &mut egui::Ui,
        path: &Path,
        kind: AssetKind,
        bindings: &[MaterialBinding],
        catalog: &Catalog,
        thumbs: &mut Cache,
        actions: &mut Vec<EditorAction>,
        window: Option<&window::winit::window::Window>,
    ) {
        let stamp = std::fs::metadata(path).and_then(|meta| meta.modified()).ok();
        if self.path.as_deref() != Some(path) || self.stamp != stamp {
            self.path = Some(path.to_path_buf());
            self.stamp = stamp;
            self.image = None;
            self.material = None;
            self.import = None;
            self.error = None;
            self.stale = true;
            self.yaw = 0.7;
            self.pitch = 0.3;
        }
        ui.horizontal(|ui| {
            ui.heading(file_label(path));
            if ui.button("Open").clicked() {
                actions.push(EditorAction::OpenAsset {
                    path: path.to_path_buf(),
                    kind,
                });
            }
            if ui.button("Reveal").clicked() {
                actions.push(EditorAction::Reveal {
                    path: path.to_path_buf(),
                });
            }
        });
        ui.separator();
        match kind {
            AssetKind::Texture | AssetKind::Hdri => self.texture_pane(ui, path, kind, actions),
            AssetKind::Material => {
                self.material_pane(ui, path, bindings, catalog, thumbs, actions, window)
            }
            AssetKind::Mesh => self.mesh_pane(ui, path),
            AssetKind::Model => self.model_pane(ui, path, actions),
            AssetKind::Scene => self.scene_pane(ui, path, actions),
            AssetKind::Script => self.script_pane(ui, path, actions),
        }
    }

    fn texture_pane(
        &mut self,
        ui: &mut egui::Ui,
        path: &Path,
        kind: AssetKind,
        actions: &mut Vec<EditorAction>,
    ) {
        if self.image.is_none() {
            match asset::texture_preview(path, LARGE) {
                Ok(preview) => {
                    self.image = Some(upload(
                        ui.ctx(),
                        path,
                        &preview.rgba,
                        [preview.width as usize, preview.height as usize],
                    ));
                }
                Err(err) => self.error = Some(err.to_string()),
            }
        }
        show_image(ui, self.image.as_ref(), &self.error);
        ui.separator();
        self.import_editor(ui, path, kind, actions);
    }

    fn import_editor(
        &mut self,
        ui: &mut egui::Ui,
        path: &Path,
        kind: AssetKind,
        actions: &mut Vec<EditorAction>,
    ) {
        if self.import.is_none() {
            self.import = Some(match asset::read_import_settings(path) {
                Ok(Some(settings)) => ImportDraft {
                    settings,
                    exists: true,
                    dirty: false,
                },
                Ok(None) => ImportDraft {
                    settings: default_settings(kind),
                    exists: false,
                    dirty: false,
                },
                Err(err) => {
                    ui.colored_label(egui::Color32::from_rgb(220, 90, 90), err.to_string());
                    return;
                }
            });
        }
        let Some(draft) = self.import.as_mut() else {
            return;
        };
        ui.label("Import");
        ui.horizontal(|ui| {
            ui.label("Usage");
            let mut usage = draft.settings.usage;
            egui::ComboBox::from_id_salt(("import-usage", path))
                .selected_text(usage_name(usage))
                .show_ui(ui, |ui| {
                    for value in [
                        asset::TextureUsage::Color,
                        asset::TextureUsage::Normal,
                        asset::TextureUsage::Linear,
                        asset::TextureUsage::Orm,
                        asset::TextureUsage::Hdri,
                    ] {
                        ui.selectable_value(&mut usage, value, usage_name(value));
                    }
                });
            if usage != draft.settings.usage {
                draft.settings.usage = usage;
                draft.dirty = true;
            }
        });
        ui.horizontal(|ui| {
            ui.label("Max extent");
            let mut extent = draft.settings.max_extent;
            ui.add(egui::DragValue::new(&mut extent).range(128..=8192).speed(16.0));
            if extent != draft.settings.max_extent {
                draft.settings.max_extent = extent;
                draft.dirty = true;
            }
        });
        ui.horizontal(|ui| {
            if draft.exists {
                if ui
                    .add_enabled(draft.dirty, egui::Button::new("Save and recook"))
                    .clicked()
                {
                    let written = asset::write_import_settings(path, &draft.settings);
                    match written {
                        Ok(()) => {
                            draft.exists = true;
                            draft.dirty = false;
                            actions.push(EditorAction::RecookTexture {
                                path: path.to_path_buf(),
                            });
                        }
                        Err(err) => actions.push(EditorAction::Status(err.to_string())),
                    }
                }
                if ui.button("Revert").clicked() {
                    draft.dirty = false;
                    draft.settings = asset::read_import_settings(path)
                        .ok()
                        .flatten()
                        .unwrap_or_else(|| default_settings(kind));
                }
            } else if ui.button("Create import settings").clicked() {
                let written = asset::write_import_settings(path, &draft.settings);
                match written {
                    Ok(()) => {
                        draft.exists = true;
                        draft.dirty = false;
                        actions.push(EditorAction::RecookTexture {
                            path: path.to_path_buf(),
                        });
                    }
                    Err(err) => actions.push(EditorAction::Status(err.to_string())),
                }
            }
        });
    }

    fn material_pane(
        &mut self,
        ui: &mut egui::Ui,
        path: &Path,
        bindings: &[MaterialBinding],
        catalog: &Catalog,
        thumbs: &mut Cache,
        actions: &mut Vec<EditorAction>,
        window: Option<&window::winit::window::Window>,
    ) {
        if self.material.is_none() {
            match asset::load_material(path) {
                Ok(document) => self.material = Some(MaterialDraft::new(document)),
                Err(err) => {
                    ui.colored_label(egui::Color32::from_rgb(220, 90, 90), err.to_string());
                    return;
                }
            }
        }
        let Some(document) = self.material.as_ref().map(|draft| draft.document.clone()) else {
            return;
        };
        if self.image.is_none() || self.stale {
            self.image = Some(sphere_texture(ui.ctx(), path, &document, [LARGE, LARGE]));
            self.stale = false;
        }
        if let Some(response) = show_image(ui, self.image.as_ref(), &self.error)
            && response.dragged()
        {
            self.stale = true;
            let delta = response.drag_delta();
            self.yaw += delta.x * 0.01;
            self.pitch = (self.pitch + delta.y * 0.01).clamp(-1.5, 1.5);
        }
        ui.separator();
        let id = egui::Id::new(("browser-material", path));
        let released = ui.input(|input| input.pointer.any_released());
        let _ = bindings;
        let Some(draft) = self.material.as_mut() else {
            return;
        };
        material_body(ui, id, draft, path, catalog, thumbs, actions, window);
        if draft.changed {
            actions.push(EditorAction::MaterialEdited {
                path: path.to_path_buf(),
                document: draft.document.clone(),
                write_disk: false,
            });
            self.stale = true;
        }
        if released && draft.changed {
            actions.push(EditorAction::MaterialEdited {
                path: path.to_path_buf(),
                document: draft.document.clone(),
                write_disk: true,
            });
            draft.changed = false;
        }
    }

    fn mesh_pane(&mut self, ui: &mut egui::Ui, path: &Path) {
        let mesh = match asset::read_mesh(path) {
            Ok(mesh) => mesh,
            Err(err) => {
                self.error = Some(err.to_string());
                show_image(ui, None, &self.error);
                return;
            }
        };
        if self.image.is_none() || self.stale {
            let pixels = raster::render(&mesh, self.yaw, self.pitch, LARGE, &raster::Shade::default());
            self.image = Some(upload(ui.ctx(), path, &pixels, [LARGE as usize; 2]));
            self.stale = false;
        }
        if let Some(response) = show_image(ui, self.image.as_ref(), &self.error) {
            orbit(&response, self);
        }
        ui.separator();
        ui.label(format!("{} vertices", mesh.vertices.len()));
        ui.label(format!("{} triangles", mesh.indices.len() / 3));
    }

    fn model_pane(&mut self, ui: &mut egui::Ui, path: &Path, actions: &mut Vec<EditorAction>) {
        ui.label("glTF / GLB");
        ui.label("Importing writes a scene, its meshes, materials and textures into the folder.");
        ui.label(relative(path));
        if ui.button("Import model…").clicked() {
            actions.push(EditorAction::OpenAsset {
                path: path.to_path_buf(),
                kind: AssetKind::Model,
            });
        }
    }

    fn scene_pane(&mut self, ui: &mut egui::Ui, path: &Path, actions: &mut Vec<EditorAction>) {
        match std::fs::read_to_string(path)
            .map_err(|err| err.to_string())
            .and_then(|text| asset::parse_document(&text).map_err(|err| err.to_string()))
        {
            Ok(document) => {
                ui.label(format!("guid {}", document.guid));
                ui.label(format!("{} nodes", document.nodes.len()));
                ui.label(format!("{} materials", document.materials.len()));
                if ui.button("Open scene").clicked() {
                    actions.push(EditorAction::OpenAsset {
                        path: path.to_path_buf(),
                        kind: AssetKind::Scene,
                    });
                }
            }
            Err(err) => {
                ui.colored_label(egui::Color32::from_rgb(220, 90, 90), err);
            }
        }
    }

    fn script_pane(&mut self, ui: &mut egui::Ui, path: &Path, actions: &mut Vec<EditorAction>) {
        match std::fs::read_to_string(path) {
            Ok(text) => {
                let head: String = text.lines().take(24).collect::<Vec<_>>().join("\n");
                ui.add(egui::Label::new(egui::RichText::new(head).monospace()).selectable(true));
                if ui.button("Open in editor").clicked() {
                    actions.push(EditorAction::OpenAsset {
                        path: path.to_path_buf(),
                        kind: AssetKind::Script,
                    });
                }
            }
            Err(err) => {
                ui.colored_label(egui::Color32::from_rgb(220, 90, 90), err.to_string());
            }
        }
    }
}

/// Turns a drag over the preview into a new view direction.
fn orbit(response: &egui::Response, pane: &mut Pane) {
    if !response.dragged() {
        return;
    }
    let delta = response.drag_delta();
    if delta == Vec2::ZERO {
        return;
    }
    pane.yaw += delta.x * 0.01;
    pane.pitch = (pane.pitch + delta.y * 0.01).clamp(-1.5, 1.5);
    pane.stale = true;
}

/// Draws the preview image; returns the response when there is one.
fn show_image(
    ui: &mut egui::Ui,
    texture: Option<&TextureHandle>,
    error: &Option<String>,
) -> Option<egui::Response> {
    if let Some(texture) = texture {
        let size = texture.size_vec2();
        let available = ui.available_width().max(1.0);
        let scale = (available / size.x).min(1.0);
        let side = (size.x * scale).max(1.0);
        let response = ui.add(
            egui::Image::new(texture)
                .fit_to_exact_size(Vec2::splat(side))
                .sense(egui::Sense::drag()),
        );
        Some(response)
    } else if let Some(error) = error {
        ui.colored_label(egui::Color32::from_rgb(220, 90, 90), error);
        None
    } else {
        ui.label("Loading…");
        None
    }
}

fn sphere_texture(
    ctx: &egui::Context,
    path: &Path,
    document: &asset::Material,
    extent: [u32; 2],
) -> TextureHandle {
    let sphere = raster::primitive(scene::Primitive::Sphere);
    let albedo = document.albedo.as_ref().and_then(|stored| {
        let directory = path.parent().unwrap_or_else(|| Path::new("."));
        let source = asset::resolve_stored(stored, directory);
        asset::texture_preview(&source, SPHERE_MAP).ok()
    });
    let shade = raster::Shade {
        color: document.color,
        metallic: document.metallic,
        roughness: document.roughness,
        albedo,
    };
    let pixels = raster::render(&sphere, 0.7, 0.3, extent[0], &shade);
    upload(ctx, path, &pixels, [extent[0] as usize, extent[1] as usize])
}

fn upload(ctx: &egui::Context, path: &Path, pixels: &[u8], extent: [usize; 2]) -> TextureHandle {
    ctx.load_texture(
        format!("pane:{}", path.to_string_lossy()),
        egui::ColorImage::from_rgba_unmultiplied(extent, pixels),
        egui::TextureOptions::LINEAR,
    )
}

fn default_settings(kind: AssetKind) -> asset::ImportSettings {
    asset::ImportSettings {
        guid: asset::new_guid(),
        usage: if kind == AssetKind::Hdri {
            asset::TextureUsage::Hdri
        } else {
            asset::TextureUsage::Color
        },
        max_extent: 2048,
        mip_filter: asset::MipFilter::Box,
        ao: None,
        roughness: None,
        metallic: None,
    }
}

pub(crate) fn usage_name(usage: asset::TextureUsage) -> &'static str {
    match usage {
        asset::TextureUsage::Color => "Color",
        asset::TextureUsage::Normal => "Normal",
        asset::TextureUsage::Linear => "Linear",
        asset::TextureUsage::Orm => "ORM",
        asset::TextureUsage::Hdri => "HDRI",
    }
}

/// A texture's GUID from its import sidecar, for assigning it from the browser.
pub(crate) fn texture_asset(path: &Path) -> Option<AssetId> {
    asset::read_import_settings(path)
        .ok()
        .flatten()
        .and_then(|settings| AssetId::parse(&settings.guid))
}

pub(crate) fn file_label(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| relative(path))
}

fn relative(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}
