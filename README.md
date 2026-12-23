# Arnis-DK

Generate real places in Denmark as Minecraft worlds, with buildings from official Danish
geodata. Arnis-DK builds on [Arnis](https://github.com/louis-e/arnis) 3.5.0 and its
development branch up to 5 December 2026, which provides terrain, roads, vegetation and
world generation.

## What it adds

| Data source | Used for |
| --- | --- |
| **GeoDanmark** | Building footprints, hedges and scrub |
| **BBR** | Building use, floor counts, wall and roof materials |
| **DAR** | Addresses |
| **Danish height model** | Building and roof heights |
| **Skråfoto** (oblique aerial photos) | Facade and roof colours |

**Buildings**

- Adds missing footprints, and splits a block drawn as one outline into its separate houses.
- Builds each building as tall as it is measured, with the storeys the register counts
  ([Measured heights](danish_data/README.md#measured-heights)).
- Walls and roofs in the register's materials and the
  [colours the oblique photos show](danish_data/README.md#facade-colours-from-oblique-photos).
  A colour mapped in OpenStreetMap wins. Older houses the register only calls brick take
  Arnis' own mix of colours, as most of them are painted.
- Calm fronts on small houses, plain low gables on low ones, additions that match their
  house, church towers, shopfronts where shops are mapped, café canopies on posts.
- Tidier details: finished doorways, no holes beside windows, no loose roof edges, shop
  signs that do not pile up or fall off.
- Full addresses on signs.

**Landmarks**

- Reads landmark models from a folder kept outside this repository, as Arnis builds the
  Eiffel Tower from its own: `--landmarks-dir <folder>` or `ARNIS_DK_LANDMARKS`. The folder's
  `landmarks.json` names each model's `.schem` file and where it stands; its
  `corrections.json` gives the right tags (colours, bridge pylon shapes) to buildings the map
  describes badly and adds a few things the map lacks.
- MinecraftDanmark's Danish landmarks, about 200 churches, castles, lighthouses, museums,
  stadiums, old towns and harbour districts, are such a folder, in the private repository
  `FreddieDK/arnis-dk-landmarks`. Without it, Denmark is built from the map alone.
- `ARNIS_DK_LANDMARKS=<folder> cargo test landmark` holds a folder's landmarks to the same
  rules as the bundled ones.

**Bridges**

- Suspension and cable-stayed bridges hang from their mapped towers, and a deck the
  elevation data measured as ground is taken out of the terrain.

**Landscape**

- Real hedges and scrub, fewer trees in towns, fields as grass (`--fields classic` for
  Arnis' crops) and wind turbines at their real size.
- Keeps coastal water and bridges when open sea is skipped.

**Servers and large worlds**

- Fair for [survival servers](#survival-servers): no valuable blocks, vanilla ores, normal
  build height.
- Blocks instead of display entities, so players can break them (`--display-entities`
  brings them back).
- Meld worlds in a fixed [UTM frame](#coordinates), sealed with bedrock at the void edge.
- Danish data is kept in a [local store](danish_data/README.md#local-store) that later
  worlds reuse.

Doors follow Arnis' own rules, not Danish data. Changes apply to newly generated areas;
existing worlds must be regenerated.

## Getting started

You need Rust and Python 3.12+. Live Danish data downloads require your own
Datafordeler API key; downloaded register extracts can also be imported. An
optional Dataforsyningen token lets the hedge check use the Danish height model; the
facade colours need it for the oblique photos.

1. Install the Python dependencies from `danish_data/requirements.txt`.
2. Use `danish_data/fetch.py` to prepare a building supplement for your area,
   or `danish_data/prepare.py` to import existing extracts.
3. Generate the world with the supplement:

```sh
cargo run --release --locked --no-default-features -- --bbox "55.670,12.560,55.675,12.570" --danish-buildings .local/data/buildings.json --output-dir .local/worlds/example --caves
```

The supplement must cover the selected area. Keep API keys and downloaded data
under the Git-ignored `.local/` directory. See the
[Danish data setup guide](danish_data/README.md) for authentication and input formats.

## Large areas

The experimental [Meld CLI integration](danish_data/MELD.md) divides large areas
into smaller jobs and generates them sequentially into one Java world using
Arnis One World. Interrupted jobs can be resumed. Meld is installed separately;
this integration uses its grid planner, not its parallel GUI workflow. New jobs
use the normal build height; see [survival servers](#survival-servers).

An optional [land mask](danish_data/OCEAN.md) skips open-sea cells, leaving void
between land areas. Country-border restrictions require a suitable selection;
the ocean filter alone does not exclude neighbouring countries.

## Coordinates

New Meld jobs use UTM zone 32 (EPSG:25832): X = easting − 600,000 and
Z = 6,200,000 − northing, one block per metre, north is −Z. Every place in Denmark has
the same block coordinates in every world.

- `--one-world --projection utm32` creates such a world; `--block-rect min_x,min_z,max_x,max_z`
  adds an exact block rectangle to it.
- A world keeps the frame it was created with (`--frame meld` for the older Web Mercator
  grid). UTM worlds are saved as manifest version 100, which stock Arnis refuses.
- Live mode and `--unit-regions` do not work with UTM worlds; use Meld for large areas.

## Survival servers

- **Normal build height:** Y -64 to 319, sea level 63, so Bedrock players on Geyser see
  the world (`--world-height earth` for the extended height).
- **No valuable blocks:** iron, gold, copper and similar blocks are saved as cheap
  look-alikes, so generated buildings cannot be mined for resources.
- **Vanilla ore amounts** in caves.
- **No loot:** filled chests only with `--interior`.

These apply to newly generated areas.

## Documentation and credits

- [Arnis usage and build instructions](README.upstream.md)
- [Danish data integration](danish_data/README.md)
- [Large-area generation with Meld](danish_data/MELD.md)
- [Ocean filtering](danish_data/OCEAN.md)

Arnis-DK retains Arnis' [Apache-2.0 license](LICENSE) and [notices](NOTICE).
Geodata remains subject to its source terms; preserve the source attribution
included in prepared building supplements.

The [colour model of Denmark's buildings](danish_data/README.md#colour-model-of-all-of-denmark)
is computed from Skråfoto, Danmarks Højdemodel, GeoDanmark and BBR and is under CC BY 4.0;
the credit it needs is written there.
