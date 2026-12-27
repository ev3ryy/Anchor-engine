# Editor

The editor is a dock of panels over one scene. `editor.ron` beside `project.ron` stores the layout; the default is Hierarchy and Assets on the left, Viewport in the centre, Inspector on the right, Stats and Console along the bottom.

| Panel | Shows |
|---|---|
| Hierarchy | The scene's entities and their children |
| Assets | The project's files, with previews |
| Viewport | The scene, drawn from the free camera |
| Inspector | The selected entity's components |
| Stats | Frame time, camera pose, script failures |
| Console | `print` output from scripts |

## Assets

The Assets tab indexes the project folder (`project.ron`), its `assets` folder and its `scripts` folder. It never descends into `target`, `src`, `.git` or a `cooked` folder, and it does not list `project.ron`, `Cargo.toml`, `Cargo.lock`, `editor.ron` or `engine.ron`.

The index rebuilds when the filesystem changes, at most once every 200 ms after the last event. **Refresh** rebuilds it immediately.

## What is listed

| Extension | Kind | Preview |
|---|---|---|
| `*.ron` | Scene | Node, material and mesh counts |
| `*.mat.ron` | Material | A shaded sphere with the material's albedo |
| `*.mesh` | Mesh | The imported geometry, orbitable |
| `png`, `jpg`, `jpeg`, `tga` | Texture | The image and its import settings |
| `hdr`, `exr` | HDRI | The image and its import settings |
| `luau` | Script | The first 24 lines |
| `gltf`, `glb` | Model | The import action |

Textures, materials and meshes show a 64-point thumbnail rendered on a background thread. The thumbnail is replaced when the file's modification time changes.

## Open

Double-click, press Enter, or use the preview pane's **Open**.

| Kind | Open action |
|---|---|
| Scene | Loaded in the Viewport |
| Material, texture, HDRI, mesh | Shown in the preview pane |
| Script | Opened in the operating system's default `.luau` application |
| Model | Imported into the file's folder; the generated scene is opened |

A material, texture or mesh has no separate editor window: its fields are in the preview pane and in the Inspector.

## Rename and delete

| Key | Action |
|---|---|
| `Delete` | Deletes the selected asset after a confirmation |
| `F2` | Renames the selected asset in place; Enter commits |
| `Enter` | Opens the selection |

Both keys act only while the pointer is over the Assets tab, so the Hierarchy's `Delete` is not taken from it. Neither key acts while a text field has focus.

A rename moves the file and, for a texture, its `<name>.import.ron` beside it. Paths stored in scenes are not rewritten: a scene that referenced the old name keeps it and resolves to nothing. Delete also removes the asset's cooked output (`cooked/<guid>.ktx2`, `.thumb`, `.rev`) and, for a scene, `cooked/<guid>.scene`.

Right-click a tile for **Open**, **Rename**, **Delete**, **Reveal in Explorer** and **Copy Path**.

## Drag and drop

A tile is a drag source. The payload carries the file path and its kind.

| Drop target | Material | Mesh | Texture | Script |
|---|---|---|---|---|
| Hierarchy row | Assigned to the entity | Sets the entity's model | — | Adds or replaces the entity's Script component |
| Inspector Material field | Assigned to the entity | — | — | — |
| Inspector model field | — | Sets the entity's model | — | — |
| Inspector Albedo / Normal / ORM row | — | — | Sets that map | — |
| Inspector Script module field | — | — | — | Sets the module |
| Viewport | — | Spawns an entity two metres in front of the eye | — | Spawns an entity with the script |

A script module dropped from the browser is stored relative to the project's scripts folder. A `.luau` file outside that folder is rejected with a status message.

A texture dropped on Albedo, Normal or ORM is cooked with that row's `TextureUsage` and stored relative to the material's file.

Files dropped from the operating system onto the Assets tab are copied into the folder currently selected in the tree, or the project's `assets` folder at the root. Images are cooked on arrival. A `.gltf` or `.glb` is imported into that folder.

Dragging out of the editor into a file manager is not supported.

## Texture import settings

A texture's import settings live in `<name>.import.ron` beside the image. The preview pane edits them.

| Field | Meaning |
|---|---|
| `guid` | The asset's identity; a material names the texture by this value |
| `usage` | How the image is cooked |
| `max_extent` | The longest side after cooking, 128 to 8192 |
| `mip_filter` | Reserved; always `Box` |
| `ao`, `roughness`, `metallic` | Source images for an ORM texture, relative to the ORM file |

| Usage | Cooked as | Use for |
|---|---|---|
| `Color` | BC7 sRGB, mipmapped | Albedo, emissive |
| `Normal` | BC5, two channels with Z reconstructed | Normal maps |
| `Linear` | BC4 when single-channel, else BC7, linear | Masks, height |
| `Orm` | BC7, R in AO, G in roughness, B in metallic | Packed occlusion/roughness/metallic |
| `Hdri` | RGBA16F, linear | Skyboxes; `.hdr` and `.exr` only |

**Save and recook** writes the file and cooks the texture immediately. A texture with no sidecar shows **Create import settings**, which writes one with a fresh guid.

An image with no sidecar is still listed and previewed; it becomes an asset once a sidecar exists.

## Material fields

A mesh's Material field in the Inspector selects among the project's `.mat.ron` files, shows **Checker** for the built-in default, and offers **Open...** and **New...** for a file dialog. **Make Unique** copies the current material to `<name>-unique.mat.ron` beside it with a fresh guid and assigns the copy to this entity, so editing it no longer changes every other entity that used the original.

The rows below it edit the material file, and the same rows appear in the preview pane when a material is selected:

| Row | Field |
|---|---|
| Color | Base colour with alpha |
| Metallic, Roughness | Scalars in 0..1 |
| Alpha Cutoff | A scalar above 0 makes the material a cut-out |
| Sampler | One of `LinearRepeat`, `LinearClamp`, `NearestRepeat`, `NearestClamp` |
| Albedo, Normal, ORM | A texture path relative to the material file, with a thumbnail |

A colour or scalar drag is one undo step and writes the file when the pointer is released. A map change writes the file immediately.

Materials are shared: two entities assigned the same `.mat.ron` change together. Use **Make Unique** before editing a shared material that only one entity should differ.

## Model field

The mesh component's model field lists the seven primitives and, below them, every `.mesh` in the project by file name. Choosing an imported mesh sets the entity to that geometry and loads it.
