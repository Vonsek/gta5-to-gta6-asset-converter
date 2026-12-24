# GTA 5 to GTA 6 Asset Converter

Convert supported GTA 5 PC assets into static GTA 6-format drawables, archetypes, texture pools and collision files. The converter works offline. Bring your own authorized, unpacked source files. This project includes no game files, runtime, client or server.

## Quick start

Use Rust 1.89 or newer. Run the following in a fresh checkout. Replace the input names with your own files and choose a new output directory.

```sh
cargo build --release --locked
cargo run --release --locked -- building test_prop model.ydr surfaces.ytd ../converted
```

For a single streamable prop, use [bundle](#offline-static-prop-resource). To restyle a stock asset, use [replace](#replace-stock-assets-from-templates). For a larger model set, use [pack](#bake-static-scenery-in-tiles). The converter checks generated formats by reading them back. Verify rendering, collision and lighting in your target runtime before distribution. It handles static models and rigid parts at rest. It does not produce working vehicle physics or animation.

It also makes [vehicles and vehicle skins](#vehicles-and-vehicle-skins) from GTA 6 files you supply, and [converts FiveM resources](#convert-fivem-resources) for AmericasM.

The Rust implementation comes from AmericasM. License [AGPL-3.0-or-later](LICENSE).

## Offline resource inventory

Run from the workspace with a read-only source tree and a fresh output directory outside the tree and repository.

```text
cargo run --locked --release -p americasm-assetconv -- inventory INPUT OUTPUT [NAME_LIST ...]
cargo test --locked -p americasm-assetconv
```

The command walks nested folders. It never launches a game, downloads data or exports pixels. Use only locally authorized inputs. Keep reports and optional name lists private. The reader uses the raw DEFLATE and JOAAT routines from AmericasM V4.

* `times.tsv` lists timed archetypes, their full flags and the enabled game hours (0 through 23). Use the schedule to keep night overlays out of static daytime tiles. Ordinary archetypes have no row.
* `files.tsv` counts all files and on-disk bytes by extension. Only the RSC7 formats below are decoded. Unsupported versions or invalid referenced structures in those formats fail the run with the input path.
* `textures.tsv` groups texture objects by source extension, dimensions, mip count and legacy format code. Includes YTD, YDR shader groups, YDD drawables, primary YFT drawables and YPT texture dictionaries. Repeated pointers within a file count once. Mip bytes sum encoded image blocks, excluding resource padding. These counts describe referenced dictionaries, without deduplication between files or measurement of runtime memory.
* `missing.tsv` lists YMAP references that cannot be matched to the expected local assets. YTYP definitions link to YDR, YFT or a member of a specific YDD. Interior instances count by their definition. Children of a local MLO definition (`mlo_child`) and of its entity sets (`mlo_entity_set`) count once per definition, not per placement. External stock assets are outside this check. Grass and named vehicle generators get separate rows. Zero vehicle IDs are skipped.
* `interiors.tsv` has one row per MLO archetype, defined locally or placed by a YMAP. Local definitions report rooms, portals, entity sets, children and a local radius: the largest distance of a room corner (room 0, the limbo room, is left out when others exist) or child origin from the interior origin. The world bounds are each placement origin plus or minus that radius times the largest placement scale, so they hold for any rotation. Portals that name a room outside the table or do not have four corners are listed as issues. A room, portal or entity set table that cannot be read is reported as `unparsed` on that row, and the run continues. Placements without a local definition are `absent`; they may be stock interiors.
* `collisions.tsv` reads the header of every `.ybn` (RSC7 v43) root bound and of the bound a `.ydr` carries at `+0xC8`: shape type and AABB, with `ok`, `inverted`, `non_finite` or `unknown_type`. It lists each `physicsDictionaries` name from YMAPs with or without a local `.ybn`. Each local drawable or fragment archetype gets one status: `ydr_embedded_bound`, `ybn_name_match` (archetype, asset or physics dictionary name equals a `.ybn` stem), `fragment_not_inspected`, `physics_dictionary_not_local` or `no_collision_found`. Matches are by name. The shapes themselves are never decoded or converted.
* `vehicles.tsv` reads XML `.meta` files by root element, never by file name: `CVehicleModelInfo__InitDataList`, `CHandlingDataMgr`, `CVehicleModelInfoVariation` and `ShopPedApparel`. Each vehicle row reports its `.yft`, `_hi.yft`, embedded `.yft` texture count, `txdName` dictionary, local handling and variation entries. `missing_yft` means no local model; `missing_txd` means neither the named `.ytd` nor embedded textures exist locally. Extra rows list `.yft` files no vehicle or map archetype names, and handling or variation entries without a vehicle. A handling ID that is not local may be a stock handling entry.
* `clothing.tsv` pairs clothing drawables and diffuse textures by name: `<ped>_<dlc>^jbib_000_u.ydd` with `<ped>_<dlc>^jbib_diff_000_a_uni.ytd`, and props `<ped>_p_<dlc>^p_head_000.ydd` with `p_head_diff_000_a.ytd`. Files without `^` use their folder as the prefix. Rows flag drawables without a texture, a missing previous index and textures without a drawable. Each `ShopPedApparel` file checks for `<ped>_<dlc>.ymt` and matching drawables. The `.ymt` is not decoded.
* `summary.txt` is written last. Entity bounds use world-space placement origins, including MLO instances. The second envelope includes grass batch bounds and generator origins. Neither measures mesh extents or the target world's bounds. Later lines count missing rows by reason and the problems in each table, then list any notes about optional tables that could not be read.

A missing local match may be a stock reference. Distinguish an absent asset or absent match from an existing file without an archetype, an empty asset name or a conflicting asset type. Names are candidates only. The binary references use 32-bit hashes and collisions are possible. Optional UTF-8 lists accept one candidate per line or `name=value`. Only the name is used. Blank candidates preserve an unresolved hash and its placement count.

The tool refuses to replace existing report files. Use a new output directory for each run. A failed write may leave partial tables, so check the exit code before reading results.

## Offline static building experiment

Use a fresh destination under private scratch storage outside the checkout.

```text
cargo run --locked --release -p americasm-assetconv -- building test_prop INPUT.ydr INPUT.ytd NEW_DIRECTORY [PARENT.ytd ...]
```

Pass parent dictionaries in the order declared in gtxd.meta, nearest first. Only unresolved sampler names are taken from parents. Missing images stop conversion.

Reads a PC RSC7 v165 high-detail drawable with 36 or 52 byte vertices, its embedded images and a v13 dictionary. Accepts BC1, BC3, BC4 and BC5. The single-building limits are 128 MiB of linear image blocks, 4096 geometries and one million vertices and triangles each. Writes a standalone ZDR, synthetic ZTYP and raw-chunk TTPF. Before writing, the converter reads all three back to check geometry, material indices, diffuse keys, archetype bounds and every mip. Discard the destination if a filesystem write fails.

Only diffuse keys are bound to the target prop shader. The auxiliary count reports unbound normal and specular references. Lower detail models, collision, runtime registration, rendering and lighting are outside this offline command. Keep inputs and outputs local.

## Bake static scenery in tiles

```text
cargo run --locked --release -p americasm-assetconv -- pack scenery jobs.tsv NEW_DIRECTORY
```

Each UTF-8 line represents an instance. Separate the 14 fields below with a tab. Use a leading `#` for comments. Resolve resource paths relative to the manifest. Only run manifests you trust.

```text
#tile	distance	model	member	dictionaries	x	y	z	qx	qy	qz	qw	scaleXY	scaleZ
harbor	1200	docks.ydd	12345	docks.ytd|common.ytd	0	0	0	0	0	0	1	1	1
harbor	1200	pier.ydr	-	-|common.ytd	14	-2	1.5	0	0	0	1	1	1
```

A tile uses one draw distance in metres. The member field selects a YDD drawable by unsigned decimal hash. For a standalone YDR or a static prop in a YFT enter `-`. List texture dictionaries in lookup order, separated by `|`. A `-` dictionary looks inside the YDR, primary YFT drawable or selected YDD member. Identical texture names in separate members have separate pool keys. Supply local offsets from your chosen tile origin, source YMAP quaternions and positive scale factors. Keep the tile origins for placement in your runtime. Use distinct lowercase ASCII identifiers for different packs and tiles.

Weighted 44 and 60 byte drawable vertices can be baked at rest. Unrigged deformation streams need normalised byte weights. A rigged drawable needs one full weight per vertex and an identity bone palette. The output has no animation.

For a version 162 YFT, the packer uses only the intact primary high-detail model at rest. Rigid parts follow the parent bones. Single-weight vertices are already in the bind pose. Nonidentity drawable transforms, nonrigid parts and blended weights are unsupported. This conversion creates no interactive fragments, damaged variants or collision.

This command bakes static transforms into one ZDR and ZTYP per tile. The pack shares one TTPF of referenced diffuse textures. Terrain uses the base layer and UV0. Secondary material slots, including extra terrain layers, are reported as unbound. The job fails on unresolved diffuse references. Before writing, it checks geometry, UVs, pool contents and archetype bounds. It splits large sets of triangles to keep the 16-bit position axis within a millimetre. Limit jobs to 4096 geometries per tile, 256 MiB of linear textures and 512 MiB of drawables. Use a new output directory outside version control. Inputs and generated assets remain private.

Use `--shared-materials KEYS.tsv` for tile jobs that share prebuilt pools. In this mode the dictionary column holds pipe-separated catalog identifiers in search order. Supply one tab-separated row per binding with a lowercase dictionary identifier, texture name, 16 hexadecimal digits for the nonzero asset key and a cutout flag (0 or 1). The same key must always use the same coverage. For example, two dictionaries can resolve the same texture name to different assets. Missing bindings stop the job. The output contains geometry and archetypes only. Mount and verify the referenced pools separately. Prepare their mipmaps before linking. This option is incompatible with `--stream-materials`.

### Add lights to static scenery

Pass `--lights LIGHTS.tsv` to `pack` with either embedded or shared materials. Without this option, the converter produces the same unlit tile definitions. The manifest contains tab-separated rows, with no header. Empty lines and lines beginning with `#` are ignored. The following example assumes that a tile called `hall` contains all three centers inside its bounding box.

```text
hall	2	1	3	255	200	150	10	12	0xffffff	point
hall	3	1	4	255	220	190	22	15	0xf8003f	spot	0	0	-1	20	40
hall	5	2	3	210	225	255	12	8	0xffffff	capsule	1	0	0	0	-1	0	2
```

Each row starts with a tile name, local XYZ in metres, three RGB bytes, positive intensity, positive radius, and an unsigned 24-bit hour mask. The mask accepts decimal or `0x` hexadecimal values. Bit zero denotes midnight, bit 23 denotes 23:00, and `0xffffff` enables all hours. After those ten fields, choose a shape.

- `point` needs no further fields.
- `spot` takes direction XYZ followed by inner and outer cone angles in degrees. The outer angle must be positive and at most 90 degrees. The inner angle must lie between zero and the outer angle.
- `capsule` takes direction XYZ, perpendicular tangent XYZ and positive length in metres.

Axes are tile-local and must be nonzero. The writer normalizes them. Each tile accepts up to 92 lights so that its entire light array fits in the first 64 KiB system page. Split denser groups across tiles and translate each light into its new tile's local coordinates. Unknown tiles, invalid shapes or positions outside the tile fail before output. Keep the manifest under 32 MiB. The output attaches a static light extension to the tile's ZTYP. It adds no lamp meshes, collision or animated bone bindings. Check actual illumination and frame times on the target client.

### Prepare materials and meshes

Add `--stream-materials` to prepare small diffuse images for the texture streamer and mark cutouts from their alpha coverage. Add `--merge-static` to combine compatible opaque or cutout surfaces inside a tile. The converter keeps the material, vertex attributes and triangles, and splits batches at position precision and index limits. Compare `input_meshes` and `output_meshes` in the report. Use separate tiles for geometry that should stream independently.

Use `--distant-textures` when repeating textures lose detail or turn black on distant scenery. The flag sets a minimum UV0 streaming area for each transformed mesh. A merged batch uses the highest floor among its members, so gaps between copies do not raise their demand. Floors are 256 m^2 for geometry up to 5 m across, 1,600 m^2 above 5 m, 6,400 m^2 above 22 m and 23,500 m^2 above 85 m or 35 m in height. Larger measured ratios are preserved. Other UV channels, vertices, draw distance and image data remain unchanged. The defaults use measured ratios alone. These empirical floors can increase video memory use. Test distant and near views on the intended hardware before enabling them across a whole map.

By default a non-finite UV rejects the pack. For a visual survey, append `--repair-uv` to project just those UV pairs onto the dominant local plane at one repeat per eight units. The report counts replacements per instance. This is an approximation. Finite UV pairs are unchanged, and invalid positions, normals and tangents still reject the job.

## Build texture pools from a scene

Use `repack-scene` to select textures directly from the static drawables you plan to load together.

```text
americasm-assetconv repack-scene streets scene.tsv --check
americasm-assetconv repack-scene streets scene.tsv NEW_DIRECTORY [--max-bytes N]
```

The UTF-8 manifest uses one role and one relative path per line, separated by a tab. Resolve each path from the manifest directory. Use trusted local files and keep them unchanged while the command runs.

```text
draw	blocks/market.zdr
draw	blocks/railway.zdr
source	textures/walls.ttpf
source	textures/roads.ttpf
reuse	previous/district_0000.ttpf
```

- List one or more converter-generated static drawables under `draw`. Each declared shader must have one bound texture. Include all the models you need, including separate scenery and overlay models.
- List original raw pools under `source`. Every required key must have one source, even if an earlier pack already includes it. Each drawable and source pool is limited to 256 MiB. The decoded drawable has the same limit.
- Optionally list raw pools you will mount alongside the new files under `reuse`. Each must fit in 64 MiB. The command compares required keys against the originals, including streaming descriptors, every mip and padding. Only page locations can differ. It rejects duplicate keys across reused pools and reports stale matches.

The summary counts unique required keys, verified reused keys and textures in the new output. When everything is already present the output contains only an empty `keys.tsv`. Otherwise it contains the new pools plus a table of their keys. Mount each reused pool once and load both sets before placing scenery. An offline match establishes file coverage. Engine registration, memory residency, download limits and visual quality still require separate checks.

## Select HD textures for smaller pools

Use `repack-pools` on raw TTPF files previously written by this converter. Start with `--check` to build and verify each output in memory. Use a new directory to save the same pools and a new `keys.tsv` lookup table.

```text
americasm-assetconv repack-pools scenery selection.tsv --check
americasm-assetconv repack-pools scenery selection.tsv NEW_DIRECTORY [--max-bytes N]
```

List every required material key once in a UTF-8 table. Separate a 16-digit lowercase hexadecimal key and a relative pool path with one tab. Resolve the paths relative to the table. Use only trusted local manifests. Empty lines and lines beginning with `#` are ignored.

```text
00000000000000ab	terrain/ground.ttpf
00000000000000cd	walls/buildings.ttpf
```

The selection can span several pools. The tool batches by source path and key, sorts each output by key and relocates its pages. It checks the stored format, streaming descriptors, tiled bytes and decoded mip levels. It rejects missing or duplicated selections, compressed or irregular layouts, and any single texture too large for the chosen limit. Source files stay unchanged.

The input limit is 32 MiB for the table and 256 MiB per source. Each output includes the container and index in its 64 MiB limit. Use `--max-bytes` to lower that limit. Keep the table, inputs and outputs out of version control. The caller must include all materials used by the target scene and register the replacement pools only once. Check total transfer, cache, registration and runtime limits separately.

## Static collision

Run `americasm-assetconv bounds MANIFEST.tsv NEW_DIRECTORY` locally. Keep the input list, source assets and output directory outside version control. The UTF-8 manifest uses tabs and has no header. Empty lines and lines beginning with `#` are ignored. Each row has 17 fields in this order.

```text
stem  source.ybn  child  material  filter0  filter1  filter2  filter3  x  y  z  qx  qy  qz  qw  scaleXY  scaleZ
```

By default use a unique lowercase asset stem per row. The path is relative to the manifest or absolute. The child index starts at zero in the v43 source composite. Group rows by source path to decode each file once. Supply the target 64-bit material and four 32-bit filter words as `0x` hexadecimal values. The writer applies one target surface to every face in that child. It does not remap individual source materials.

The importer applies the source child matrix first. Placement then follows the same scale and inverse XYZW quaternion convention as `pack`, with translation in world coordinates. For a world-space mesh use the map offset, quaternion `0 0 0 1` and scales `1 1`. For a mesh in local space, supply each instance's transform including the desired world offset. Registering a local mesh at the world origin can create invisible obstacles.

By default each row produces a single v47 `.zbn` with its own polygon tree. Append `--group` to combine consecutive rows with the same stem into one file. Use up to 16 nearby children per group and keep each stem together. Each child retains its own filter, material, vertex precision and polygon tree. Groups larger than five children also have a tree over the child bounds.

Inputs must pass validation before the output directory is created. Limit each job to 32 MiB of manifest text, 256 MiB per compressed source and 512 MiB of encoded output. The report counts bounds, triangles, boxes and output bytes. Check streaming capacity separately on the target client. Loading visual tiles alone does not establish a physical surface.

## Offline static prop resource

```text
cargo run --locked --release -p americasm-assetconv -- bundle test_prop INPUT.ydr INPUT.ytd NEW_RESOURCE_DIRECTORY [COLLISION.ybn]
```

Runs the building conversion, then writes a resource folder: `resource.toml` (`api_version = 2`, the `stream` capability and the three files under `[stream].assets`) and `stream/test_prop.{zdr,ztyp,ttpf}`. The name must also be a valid resource name, so Windows device names such as `con` are refused. This command checks collision inputs. Use the separate bounds command to convert supported static collision geometry. A bound embedded in the drawable and an optional `.ybn` must have a known shape type, finite and ordered bounds, and overlap the drawable bounds. After writing, the command reads back the manifest, requires exactly those four entries and verifies the three binaries again. Any failure removes the new folder.

## Replace stock assets from templates

```text
cargo run --locked --release -p americasm-assetconv -- replace NAME MANIFEST.tsv NEW_RESOURCE_DIRECTORY
```

Replaces stock GTA 6 assets by rewriting stock **templates**. A template is a stock drawable (`.zdr`) or fragment (`.zft`) in an RSC8 file. Bring your own templates. The converter keeps the template's name, root, skeleton, physics, shaders and everything else except the drawable's geometry. It replaces that geometry with a GTA 5 model.

Each manifest row has four tab-separated columns:

```text
# template	source YDR	source YTD or -	shader mapping
prop_am_smartphone_01a.zft	bnana_phone_yellow.ydr	bnana_phone_yellow.ytd	spec=0,emissive=2
le_screen_b_smartphone_01a.zdr	bnana_glow.ydr	-	emissive=2
```

Read a manifest from someone else before you run it. Its paths may be absolute or contain `..`, so they can point at any file your account can read, and the contents may end up in the output.

Paths are relative to the manifest. Empty lines and lines starting with `#` are ignored. The shader mapping assigns each source shader, by name, to a template shader index.

- **LODs.** The source's high, medium, low and very low LODs fill the template's LOD lists at the same levels. Template LODs that the source does not fill are emptied. The template's LOD switch distances stay.
- **Geometry.** Vertex positions are copied unchanged. Each new geometry gets the vertex streams of the template geometry on the same shader. The drawable's bounds and texture streaming table are recomputed from the new geometry.
- **Skinning.** Skinned template geometry on the mapped template shaders, such as that of a stock phone fragment, must give every vertex one bone number with full weight, the same for all. Every new vertex is then bound to that bone number. Geometry on template shaders that no mapping names does not reach the output, so its bones do not count. Unskinned template geometry stays unskinned.
- **Textures.** With a YTD, each mapped template shader samples its source shader's diffuse texture. Its other texture slots get the no-texture key, so GTA 5 specular and normal maps are dropped. All bound textures go into `stream/NAME.ttpf` once. With `-`, the template keeps its own textures.

The output folder is a resource: `resource.toml` (`api_version = 2`, the `stream` capability) lists `stream/<template file name>` for every row, plus `stream/NAME.ttpf` when textures are bound. The report lists the vertex and triangle counts for each LOD, with the source and template bounds side by side.

The command refuses a row before the output folder is created if any of these apply:

- a used source shader without a mapping;
- a mapping to a source shader that does not exist or that no geometry uses;
- a mapping to a template shader that does not exist or that no template geometry uses;
- a source LOD at a level where the template has no model;
- a template LOD with more than one model;
- a template that does not decompose fully into blocks;
- a skinned template whose geometry on the mapped template shaders uses more than one bone number, or does not give each vertex one with full weight;
- a missing texture;
- a duplicate output name;
- a template named after a Windows device, such as `con.zdr`.

After writing, the command reads every file back and verifies it again. Any failure removes the folder. Out of scope: multi-bone or nonrigid skinning, fragments written from scratch, GTA 6 material maps made from GTA 5 specular or normal maps, collision (the stock physics stays) and changes to archetypes.

## Build a batch with shared materials

The optional Python 3.10+ runner converts several tile manifests using the same options as the individual pack command. Place `jobs.json` in a directory with `harbor.tsv` and `harbor.keys`. Each row contains the job name, expected placement count and expected triangle count. A matching `harbor.lights.tsv` is optional.

```json
[["harbor", 125, 45000]]
```

```sh
python scripts/batch.py ../plans ../converted-tiles --converter target/release/americasm-assetconv
```

On Windows use the executable ending in `.exe`. The output directory must be new. The runner checks counts and pairs of ZDR and ZTYP files before publishing the directory. Inputs stay read-only. Supply your own material pools for the shared keys.

## Convert a folder in one run

```text
americasm-assetconv batch INPUT_DIR OUTPUT_DIR [--name PACK] [--strict-mips] [--no-verify-collision]
```

Walks `INPUT_DIR` and its subfolders and handles each file by type:

- `.ydr` with a `.ytd` of the same name: converted like [building](#offline-static-building-experiment) into `OUTPUT_DIR/NAME/`. A pair that cannot be converted becomes a warning and the run goes on.
- `.dds`: packed into `OUTPUT_DIR/PACK.ttpf`. A texture with fewer than four mip levels gets the missing ones, because the game drops textures without them at normal camera distance. `--strict-mips` stops the run instead.
- `.yft`, `.ymap`, `.ytyp` and `.ybn`: read and checked, not converted. Use [pack](#bake-static-scenery-in-tiles) and [bounds](#static-collision) for those.

`batch_report.json` in the output folder holds the counts and the warnings.

## Check textures in lower detail levels

```text
americasm-assetconv lod-check MODEL.zdr|MODEL.zft [TEXTURES.ttpf ...]
```

Finds the usual reasons why a custom model loses parts at a distance: a lower detail level that uses a shader that does not exist, an empty texture slot, or a texture that is in none of the given pools. The command fails when it finds an error.

## Vehicles and vehicle skins

These commands start from GTA 6 files you supply. They do not convert a GTA 5 `.yft` into a drivable vehicle. The formats are tested offline; try the result on a test server before you share it.

```text
americasm-assetconv vehicle textures MODEL.zft [TEXTURES.ttpf ...]
americasm-assetconv vehicle pictures MODEL.zft NEW_DIRECTORY TEXTURES.ttpf ...
americasm-assetconv vehicle skin NAME DDS_DIRECTORY NEW_RESOURCE_DIRECTORY
americasm-assetconv vehicle add NAME MODEL.zft MODEL.ztyp NEW_RESOURCE_DIRECTORY [--textures DDS_DIRECTORY] [--label TEXT] [--seats N] [--class TEXT] [--job JOB | --price N]
```

1. `textures` lists the texture keys a model uses.
2. `pictures` saves those textures as `.dds`, named by key. Change the ones you want. Keep the format, the mipmaps and the key first in the file name, such as `0123456789abcdef_hood.dds`.
3. `skin` makes a resource that shows your pictures on every vehicle that uses those textures, up to 128 per resource. `add` makes a new vehicle under its own name from an existing one, with textures only that vehicle has.

Keep the vehicle's `_mid.zft` and `_hi.zft` next to its `.zft`: they are what players see up close. Handling, sounds and seats stay those of the original.

## Convert FiveM resources

```text
americasm-assetconv fivem import PATH [--force] [--dry-run]
americasm-assetconv fivem migrate PATH [--interactive] [--force] [--dry-run] [--keep-lua]
```

`PATH` is one resource or a folder of resources, including `[category]` folders.

- `import` reads `fxmanifest.lua` or `__resource.lua`, without running it, and writes `resource.toml` for AmericasM. Known dependencies such as `ox_lib`, `oxmysql`, `es_extended` and `qb-core` become their AmericasM counterparts. Lua and JSON files that are not UTF-8 are saved as UTF-8. A `resource.toml` written by hand is never replaced; `--force` regenerates one that was generated.
- `migrate` does the same conversion and also renames common Lua calls in place, such as `Citizen.Wait(` to `Wait(`. Comments and strings are left alone. `--keep-lua` skips the renaming, and `--interactive` asks before each resource. Here `--force` replaces any existing `resource.toml`.

Both change the folder you point them at. Work on a copy, and start with `--dry-run`. The notes in the output say what needs work by hand. Models in the resource's `stream` folder are not converted by these commands. The code is in [`fivem`](fivem), with a small [example resource](fivem/example).

The adapters that the converted scripts use, such as `americasm-compat-fivem`, come with the AmericasM server. Importing a whole server folder with its `server.cfg` and database is a command of the AmericasM server package.

## Verification

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
python -m unittest discover -s scripts
```
