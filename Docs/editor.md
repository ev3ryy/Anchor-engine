# Editor

The editor is a dock of panels over one scene. `editor.ron` beside `project.ron` stores the layout; the default is Hierarchy and Assets on the left, Viewport in the centre, Inspector on the right, Stats and Console along the bottom.

| Panel | Shows |
|---|---|
| Hierarchy | The scene's entities and their children |
| Assets | The project's files, with previews |
| Viewport | The scene, drawn from the free camera |
| Inspector | The selected entity's components |
| Stats | Frame time, camera pose, script failures, texture streaming residency/budget, particle pools/backends/rejections and cooked format version |
| Console | `print` output from scripts |
| Timeline | Clip preview, scrub bar and event markers for the selected entity's `Animator` |

## Prefabs

`.prefab.ron` assets are listed with the **Prefabs** filter. Drag one onto the Hierarchy to attach an instance under that entity, or onto the Viewport to spawn it two metres in front of the eye. **Create prefab** in an entity's Hierarchy context menu writes the entity subtree as a new prefab in the project's assets folder and binds the existing subtree to it as an instance; **Unpack prefab** removes the binding and keeps the entities. Editing a prefab instance and saving the scene writes overrides against the prefab nodes; changing the prefab updates all instances on their next load. Opening a prefab asset edits it as a single-root document and Save keeps its existing node ids.

## Hierarchy

Click selects an entity; Ctrl/Cmd-click toggles it, Shift-click selects the visible range, Delete removes the selection and Ctrl+D duplicates it. F2 renames the primary selection inline; Enter commits and Escape cancels. The right-click menu has **Rename**, **Child**, **Unparent** and **Delete**.

Drag a row onto another row's middle to reparent it as a child, or onto the top or bottom quarter to place it before or after that sibling. Drag a row onto **Drop here to unparent** (shown while dragging) to move it to the scene root. Reparenting preserves the entity's world transform; dropping onto the entity itself or one of its descendants is rejected.

## Assets

The Assets tab indexes the project folder (`project.ron`), its `assets` folder and its `scripts` folder. It never descends into `target`, `src`, `.git` or a `cooked` folder, and it does not list `project.ron`, `Cargo.toml`, `Cargo.lock`, `editor.ron` or `engine.ron`.

The index rebuilds when the filesystem changes, at most once every 200 ms after the last event. **Refresh** rebuilds it immediately. Empty folders inside the project, assets and scripts roots are listed in the tree so new assets can be created in or moved into them. Direct subfolders of the open folder are also shown as folder tiles at the start of the asset grid when no text filter, kind filter or problem filter is active; clicking a folder tile opens it.

## Creating and duplicating

The **+** menu in the Assets header creates assets:

| Action | Target folder | Name |
|---|---|---|
| New Folder | selected folder, or the project's `assets` folder at the root | `new_folder`, `new_folder_2`, ... |
| New Material | selected folder, or `assets` | `new_material.mat.ron` with a fresh guid |
| New Particle | selected folder, or `assets` | `new_particle.particle.ron` with a fresh guid and a valid smoke template |
| New Rig | selected folder, or `assets` | `new_rig.rig.ron` with a fresh guid and a single `root` joint |
| New Animation | selected folder, or `assets` | `new_animation.anim.ron` with a fresh guid, pointing at the project's first rig (a rig is created beside it when the project has none) |
| New Script | selected folder when it is inside the scripts folder, otherwise the scripts folder | `new_script.luau` with a `--!strict` template |
| New Scene | selected folder, otherwise `<project>/scenes` | `new_scene.ron` with a fresh guid and no nodes |
| New Prefab | selected folder, otherwise `assets` | `new_prefab.prefab.ron` with a fresh guid and one `Root` node |

Colliding names get a numeric suffix; existing files are never overwritten. The right-click menu's **Duplicate** copies the selected asset beside itself as `<stem>-copy[.suffix]`: materials, textures, audio and scenes get fresh guids, texture and audio import sidecars are rewritten with their settings kept, and cooked output is not copied. Duplicating a `.gltf` with external buffers or images is rejected with a status message. Scripts can only be duplicated inside the scripts folder.

## What is listed

| Extension | Kind | Preview |
|---|---|---|
| `*.ron` except `*.mat.ron`, `*.prefab.ron` and `*.import.ron` | Scene | Guid, node, material and mesh counts, first 32 node names |
| `*.prefab.ron` | Prefab | Guid, node count and first 32 node names |
| `*.import.ron` | Texture or audio import sidecar | Not listed as an asset |
| `*.mat.ron` | Material | A shaded sphere with the material's albedo |
| `*.particle.ron` | Particle effect | Effect editor and CPU-visual live preview |
| `*.rig.ron` | Rig | Name, joint count and joint hierarchy |
| `*.anim.ron` | Animation | Clip source editor (name, looping, root motion, duration, events, bake tolerances) and metadata (name, joints, duration, events) |
| `*.mesh` | Mesh | The imported geometry, orbitable |
| `png`, `jpg`, `jpeg`, `tga` | Texture | The image, its source dimensions and its import settings |
| `hdr`, `exr` | HDRI | The image, its source dimensions and its import settings |
| `wav`, `ogg` | Audio | Duration, channels, sample rate, waveform and preview controls |
| `luau` | Script | The full text up to 256 KiB, with a truncation note beyond that |
| `gltf`, `glb` | Model | The import action, file size and written-file warning |

The preview header shows the file's relative path, GUID when it has one, and size. A material also shows how many entities in the current scene use it and warns when it is shared. Textures also show their source file path. Textures, materials, audio and meshes show a 64-point thumbnail rendered on a background thread. The thumbnail is replaced when the file's modification time changes.

## Filters and sorting

The header has a substring filter, a kind filter, a sort key, a sort direction button and a **Problems** toggle. Kind choices are **All**, **Scenes**, **Prefabs**, **Materials**, **Meshes**, **Images** (textures and HDRIs), **Audio**, **Scripts**, **Models**, **Particles**, **Rigs** and **Animations**. Rig and animation tiles show their metadata in the tooltip and preview header: name, joint count, duration and event count. The sort key is **Name**, **Kind** or **Modified**, ascending or descending. Missing modification times sort last in either direction; ties break by relative path so the order is deterministic.

The text filter matches the relative path case-insensitively. A folder lists its direct assets when the text filter is empty and searches all descendants when it is not. The footer shows the visible asset count and, when any visible asset has a problem, the visible problem count; the header shows the project-wide problem count. Arrow-key navigation and Shift ranges follow the visible, filtered and sorted order.

## Problems

Each indexed asset is checked against the current files, without waiting for the asset itself to change. A failing asset gets a `!` badge on its tile, a tooltip with the first problem, and a problem block in the preview pane. The header shows the problem count and a **Problems** toggle filters the grid to failing assets.

| Kind | Checked |
|---|---|
| Texture, HDRI | The import sidecar parses and has a valid GUID; ORM `ao`, `roughness` and `metallic` files exist relative to the texture folder. A missing sidecar is valid. |
| Audio | The import sidecar parses and has a valid GUID. A missing sidecar gets a fresh GUID and is written when the asset is indexed. |
| Material | The file parses, has a valid GUID, and every `albedo`, `normal`, `orm` path resolves to an existing file relative to the material file. |
| Scene, Prefab | The file parses, has a valid GUID, material and mesh table keys are valid GUIDs, their paths and node material/mesh/skybox paths exist, and every non-empty script module resolves inside the scripts folder. A prefab has exactly one root. Canonical GUID references are not treated as paths. |
| Mesh | The file name is a valid GUID. |
| Rig | The file parses, validates, and has a valid GUID. |
| Animation | The file parses, has a valid GUID, its rig path resolves to a valid rig, and the clip cooks against that rig. |
| Model, script | Not checked. |

## Open

Double-click or press Enter to run the asset's action. The preview pane header has one button for the same action.

| Kind | Action |
|---|---|
| Scene | **Open scene**: loaded in the Viewport |
| Prefab | **Open prefab**: loaded in the Viewport as a single-root document; Save keeps its node ids |
| Script | **Open in editor**: opened in the operating system's default `.luau` application |
| Model | **Import model…**: imported into the file's folder; the generated scene is opened |
| Material, texture, HDRI, audio, mesh, rig, animation | **Reveal**: selected in the operating system's file manager; the asset is shown in the preview pane and there is no separate Open action |
| Particle | The effect editor in the preview pane; double-click and Enter keep the selection. The preview header **Reveal** button opens the asset's folder. |

A material, texture, audio or mesh has no separate editor window: its fields are in the preview pane and in the Inspector.

## Selection and shortcuts

Click selects one asset; Ctrl/Cmd-click toggles; Shift-click selects the range in the visible order. Clicking empty grid space clears the selection. Arrow keys move the primary selection across the grid columns, Shift with an arrow extends the range, Ctrl+A selects every visible asset, Ctrl+D duplicates the selection, Enter runs the primary asset's action, F2 renames it and Delete deletes the selection after one confirmation. These keys act only while the pointer is over the Assets tab and no text field has focus. The footer shows the selected count.

Right-click a tile for the kind's action (**Open scene**, **Open in editor** or **Import model…** when it has one), **Duplicate**, **Rename**, **Delete**, **Reveal in Explorer**, **Copy Path** and, when the asset has a guid, **Copy GUID**. Material, texture, HDRI, audio and mesh tiles have no Open item. Right-clicking a tile outside the selection selects only that tile; the menu actions apply to the whole selection.

## Rename, move and delete

A rename or move runs as a background job. It moves the file, its texture or audio import sidecar and, when the asset changes folder, its cooked output. Before moving, the job rewrites references in project `.ron` documents atomically: material texture paths, texture ORM sidecar paths, scene material/mesh/mesh-material/sound/skybox/script/prefab paths and script modules. Unparseable or unrelated `.ron` files are left untouched; a failed batch rolls back its moves and rewritten documents. Delete removes the selected assets together with their sidecars and cooked output through the same job queue; open scene paths, material/mesh/audio tables, the browser preview and the undo history are cleared or refreshed when the job finishes.

## Drag and drop

A tile is a drag source. The payload carries the primary file path and kind, plus every selected path when the dragged tile is part of a multi-selection. Drop targets outside the tree use only the primary asset; dropping on a tree folder or **All** moves every dragged path into that folder (`All` means the project's `assets` folder). Moves that collide with an existing file or another destination in the same drop are rejected before anything changes.

| Drop target | Material | Mesh | Texture | Audio | Script |
|---|---|---|---|---|---|
| Folder in the tree | Moves into that folder | Moves into that folder | Moves and keeps its sidecar/cooked output | Moves and keeps its sidecar/cooked output | Moves only inside the scripts folder |
| Hierarchy row | Assigned to the entity | Sets the entity's model | — | Adds or replaces `AudioSource.clip` | Adds or replaces the entity's Script component |
| Inspector Material field | Assigned to the entity | — | — | — | — |
| Inspector model field | — | Sets the entity's model | — | — | — |
| Inspector Albedo / Normal / ORM row | — | — | Sets that map | — | — |
| Inspector AudioSource clip field | — | — | — | Sets the clip | — |
| Inspector Script module field | — | — | — | — | Sets the module |
| Viewport | — | Spawns an entity two metres in front of the eye | — | — | Spawns an entity with the script |

Dropping a rig or animation on a hierarchy row assigns `Animator.rig` or `Animator.clip` to that entity, adding the `Animator` component when missing. A script module dropped from the browser is stored relative to the project's scripts folder. A `.luau` file outside that folder is rejected with a status message.

A texture dropped on Albedo, Normal or ORM is cooked with that row's `TextureUsage` and stored relative to the material's file.

Dropping a model on the Viewport imports it into its folder and opens the generated scene. Other unsupported drop combinations report a status message instead of doing nothing; multi-asset drags apply only the primary asset outside folder drop targets.

Files dropped from the operating system onto the Assets tab are imported into the folder under the pointer in the tree, otherwise the folder selected in the tree, or the project's `assets` folder when **All** is selected. A folder cannot be imported into itself, and targets outside the project, `assets` and `scripts` roots or inside skipped folders are rejected before anything is copied.

Import never overwrites existing files or folders. A colliding file gets a numeric suffix before its extension (`name-2.ext`); a colliding folder gets a unique folder name (`folder-2`) and is copied as a whole rather than merged. Folders are copied recursively while skipping hidden entries, symlinks and `target`, `src`, `cooked`, `.git`, `.idea`, `.vscode` and `node_modules` folders. Dropping a file onto its own folder is a no-op. Image and audio files get fresh import settings (`<name>.import.ron`) and are cooked on arrival; `.gltf` and `.glb` files are imported into the folder with `import_model` (not copied twice) and the generated scene is opened. Duplicating an audio asset copies its sidecar with a fresh GUID and does not copy cooked output. Import progress and a summary line report copied, renamed and failed entries.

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

## Audio assets

An audio asset's import settings live in `<name>.import.ron` beside the source. `wav` and `ogg` files dropped into the project get one with a fresh `guid` and a cooked `SND1` file on arrival. An audio file already in the project without a sidecar gets one with a fresh `guid` when the asset browser indexes it or when it is assigned to an `AudioSource`.

The preview pane shows the duration, channel count and sample rate, a waveform computed on the background worker, and **Play** / **Stop** and **Volume** controls. The waveform decodes only a bounded prefix of a long file and says so when it is truncated. Preview playback uses the `ui` mixer bus and its own voice group, so it keeps playing across Play, Pause and Stop of the game and stops when another asset is selected, the file changes, the scene or project changes, or the editor closes. When no audio output device is open the button is disabled and the pane shows the device error.

The Inspector edits `AudioSource` and `AudioListener` fields through their component schema; the `clip` field lists project audio assets and also accepts a dragged audio tile. Dropping an audio tile on a hierarchy row adds an `AudioSource` with that clip when the entity has none, otherwise replaces its clip and keeps the other fields; the `clip` field accepts the same drop.

## Particle effects

`.particle.ron` assets are listed as **Particles** and can be created from the **+** menu as **New Particle**. Selecting one opens the effect editor in the preview pane:

- shared fields: simulation (`gpu`, `auto`, `cpu`), deterministic (only with `cpu`), blend, render, lighting, texture path, soft distance, priority, atlas grid and count, collision layers;
- emitters: name, `max_particles`, spawn rate/bursts/duration/loop/delay, shape, velocity, lifetime/rotation/frame mode, modules (gravity, drag, wind, turbulence, collision, kill planes), event toggles;
- size and color curves as editable point tables with a mini-graph;
- validation, particle working limit, backend estimate and LUT cook check;
- a CPU-visual preview with its own instance, camera and clock, Play/Pause/Restart, camera-facing/stretch mode switch and atlas frame grid. If the GPU path is unavailable for preview the pane states that it is using CPU-visual software preview;
- **Save and recook** writes the document atomically, recooks `.ptcl` and restarts the preview instance; active scene instances keep their old effect and report `restart_play_required` until Play restarts (the Inspector offers **Restart Play**).

The Inspector edits `ParticleEmitter` with an effect chooser (from the project particle catalog), seed, tint, playing, rate/time/size scale, the effect's working limit and estimated backend, the cooked format version, the instance status (`active`, `paused`, `budget_exhausted`, `unsupported`, `missing_effect`, `restart_play_required`, `fallback_cpu`), the resolved backend with reserved slots and CPU/GPU pool usage. The Stats tab shows the GPU backend status, CPU/GPU pool limits and occupancy, GPU pool memory, active-instance breakdown by backend, budget rejections, spawn drops, rejection/fallback reasons and `PTCL v1`. Dropping a particle asset on a hierarchy row assigns its effect to a `ParticleEmitter` (adding the component when missing); dropping it on the viewport spawns a new emitter entity two metres in front of the camera.

Renaming, moving, duplicating and deleting particle assets follow the same rules as materials: references in scenes and effect texture paths are rewritten atomically, duplicate gets a fresh GUID, and delete removes cooked `<guid>.ptcl` and `<guid>.rev` outputs.

## Animation assets

`.rig.ron` and `.anim.ron` assets are listed as **Rigs** and **Animations**. A rig's preview shows its name, joint count and joint hierarchy. An animation's preview shows its metadata and lets you edit the clip source: name, looping mode, root motion extraction, duration, rig path, additive flag and reference, rotation/translation bake tolerances, and the event list (time and name). Key curves are read-only in v1.

**Save and recook** validates the clip against its rig before writing anything; a failed cook leaves the previous file untouched and reports the error in the status line. On success it writes the `.anim.ron` atomically, recooks in the background and reloads the cooked clip. While Play is running, active instances keep their old clip and the Inspector marks `restart_play_required` until the next Play/Stop; new handle lookups use the recooked asset. A failed recook keeps the old clip available.

Renaming, moving, duplicating and deleting animation assets follow the same rules as materials: references in scenes and `rig:` paths in `.anim.ron` files are rewritten atomically, duplicate rigs and clips get fresh GUIDs (a duplicated clip keeps pointing at its rig), and delete removes cooked `<guid>.rig`/`<guid>.anim` and `.rev` outputs. Deleting an asset still referenced by an `Animator` leaves the component in the scene and shows a missing-asset diagnostic in the Inspector. A corrupted cooked `.rig`/`.anim` is reported as a failure and rebuilt from its source on the next cook check; if the source itself is invalid the old cooked clip stays available until a valid recook.

## Animator and timeline

The Inspector edits the `Animator` component: rig and clip choices from the project catalog, `playing`, `looping` (clip default, once, loop, ping-pong), `speed` (clamped to `[-16, 16]`) and `root_motion`. It shows the runtime status (`inert`, `rest_pose`, `ok`) and any compatibility or missing-asset diagnostic without blocking the editor. Changes made in the Inspector go through the normal undo history. Dragging a rig or animation from Assets onto a hierarchy row assigns it to that entity's `Animator`, adding the component when missing.

The Timeline tab previews the selected entity's `Animator` while playback is stopped. It lists the project's clips, offers Play/Pause and Restart for the preview, draws a scrub bar with event markers and shows the current time, duration and looping mode. Scrubbing jumps the pose without emitting events. The preview uses its own `Runtime` and variable frame time; it never writes to the scene or enters the replay hash. Dragging an animation onto the hierarchy assigns the clip; the Timeline clip choice is preview-only and does not change the component.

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
| Pinned | Keeps every map at full resolution regardless of screen texel density; used for first-person weapons, hands and equipment |

A colour or scalar drag is one undo step and writes the file when the pointer is released. A map change writes the file immediately.

Materials are shared: two entities assigned the same `.mat.ron` change together. Use **Make Unique** before editing a shared material that only one entity should differ.

## Model field

The mesh component's model field lists the seven primitives and, below them, every `.mesh` in the project by file name. Choosing an imported mesh sets the entity to that geometry and loads it.
