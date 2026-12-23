# Danish building data

Arnis-DK combines GeoDanmark building footprints, BBR building properties and
DAR addresses, and adds GeoDanmark's hedges and scrub where the Danish height
model confirms them. Terrain and coast rendering are handled by Arnis/Mapterhorn.

## Setup

Run these commands from the repository root. Install Rust using the project's
`rust-toolchain.toml` and Python 3.12+.

```sh
python -m venv .local/venv
```

Activate the environment on Windows PowerShell:

```powershell
.\.local\venv\Scripts\Activate.ps1
```

Or on Linux/macOS:

```sh
source .local/venv/bin/activate
```

Install the data tools and build the CLI:

```sh
python -m pip install -r danish_data/requirements.txt
cargo build --release --locked --no-default-features
```

## Download data for an area

Create an IT system and API key in Datafordeler Administration. Save the key
in `.local/datafordeler.env` as `DATAFORDELER_API_KEY=your-key`, or set the
`DATAFORDELER_API_KEY` environment variable. For hedges, add a free
Dataforsyningen token to the same file as `DATAFORSYNINGEN_TOKEN=your-token`
(see [hedges and scrub](#hedges-and-scrub)). Keep keys and downloads under
the Git-ignored `.local/` directory.

Bounding boxes use WGS84 coordinates in **south, west, north, east** order.
A download covers at most 100 km². Datafordeler is asked for at most 10 km² at a
time: a larger area is split into tiles of 3 × 3 km, all at the same snapshot
time, and a building or hedge on a tile border is kept once. An 8 × 8 km area
takes nine tiles. For larger areas, use the [Meld integration](MELD.md), which
downloads data for individual cells.

```sh
python danish_data/fetch.py --credentials-file .local/datafordeler.env --bbox "55.670,12.560,55.675,12.570" --output .local/data/buildings.json
cargo run --release --locked --no-default-features -- --bbox "55.670,12.560,55.675,12.570" --danish-buildings .local/data/buildings.json --output-dir .local/worlds/example --signage full --caves
```

The download creates a reusable supplement and a dated folder containing the
normalized source records. Running `fetch.py` again downloads a new snapshot.
A failed download or conversion does not replace an existing finished supplement.

`fetch.py` is a separate preparation step. The Rust CLI and GUI do not fetch
Danish register data themselves. For the GUI, set `ARNIS_DK_BUILDINGS` to the
supplement's absolute path before launching Arnis. The supplement must cover
the selected area; the GUI's 3D preview still uses OSM/Overture data.

`fetch.py` prints `progress <phase> <done> <total>` lines while it works, for the
phases buildings, bbr, addresses, building-addresses, entrances, hedges, heights
and selecting, so a server can show how far a download has come.

## Local store

A server that makes many worlds can keep the Danish data instead of downloading
it for each world. `store.py` saves it in tiles of 3 × 3 km on the UTM zone 32 grid
(EPSG:25832), as gzipped JSON under `<store>/tiles/`. A tile holds, unchanged, what
`fetch.py` downloads for it: the GeoDanmark buildings touching it with their BBR and
DAR records, and its hedges and scrub, with every untyped hedge already measured
against the height model.

```sh
python danish_data/store.py build --store /srv/arnis-dk-store --bbox "54.55,8.05,57.76,12.80" --bbox "54.98,14.66,55.33,15.21"
python danish_data/store.py supplement --store /srv/arnis-dk-store --bbox "55.670,12.560,55.675,12.570" --output buildings.json
```

- `supplement` assembles the supplement `fetch.py` would make for the bbox from the
  tiles under it, without a download. A record on a tile border is used once; if
  two tiles disagree, the newer one wins. For a 1.8 × 1.8 km area of Ribe it took
  5 seconds instead of 70, with the same 25,455 elements.
- `--fetch-missing` lets `supplement` download and keep the tiles the store lacks,
  so a store can also fill itself as worlds are made.
- `build` fetches the tiles of one or more bboxes that the store lacks, two at a
  time (`--workers`). Stop it and run it again to continue; a failed tile is
  reported and fetched on the next run. `--older-than DAYS` fetches older tiles
  again. The two bboxes above cover Denmark and Bornholm in about 12,900 tiles,
  most of them sea.
- `refresh --store DIR --older-than DAYS` fetches again the tiles the store holds
  that are older, and no others, so a store that fills itself keeps its size. A
  tile is replaced only once its new version is complete; a failed one keeps its
  older version. Run monthly with `--older-than 25`, for example from a timer.
- `supplement` notes which tiles each map used (an empty file per tile under
  `<store>/used/`). `prune --store DIR --unused-for DAYS` deletes the tiles no map has
  used for that long, so a store that fills itself as maps are made keeps what they
  use, and a refresh fetches only that. A tile without a note yet, from `build` or
  from before notes, counts as used when `prune` first sees it. Run it before the
  monthly refresh, for example with `--unused-for 90`.
- A town tile is about 0.5 MB, a rural tile far less; Denmark is estimated at
  1.5–2 GB. Keys come from `--credentials-file` or the environment, as for `fetch.py`.
- A hedge crossing a tile border is measured in each tile with that tile's
  buildings; the newer measurement is used.

## Through a shared cache

`fetch.py`, `store.py` and the hedges' height model can go through the MCDK cache, a
caching proxy for Datafordeler and Dataforsyningen that several servers share
(`geodata/mcdk-cache` in the minecraftdanmark repository). It is off unless
`MCDK_CACHE_URL` is set, for example `MCDK_CACHE_URL=http://10.0.40.40`.

- **URLs:** GraphQL goes to `<cache>/graphql.datafordeler.dk/<register>/v2` and the
  height model to `<cache>/api.dataforsyningen.dk/dhm_wcs_DAF`, without keys: the
  cache adds its own. `DATAFORDELER_API_KEY` and `DATAFORSYNINGEN_TOKEN` may then be
  left out, and untyped hedges are still measured.
- **Snapshot:** the cache keys a GraphQL query on its body, the snapshot time included.
  Through the cache, a download without a given time asks for the start of the current
  UTC month instead of now, so the same tile asked for twice in a month is the same
  question. Data is then up to a month old, as in a store refreshed monthly.
- **Errors:** a cache that cannot be reached fails the download, as Datafordeler being
  down does; there is no fallback to the services themselves.
- **The helper:** `mcdk_cache.py` is a copy of the cache's Python client. Change it there
  and copy it here, unchanged.

Tried on 23 October 2026 with tile `540_6180` (960 buildings, 984 hedges) through a
stand-in for the cache: the tile was the same as a direct download at the same
snapshot, and all 48 GraphQL bodies were the same, so the cache answers a repeat.

## Import existing extracts

`prepare.py` accepts Datafordeler Current JSON entity extracts. Each input must
be a JSON array, or a ZIP containing exactly one JSON file. GeoDanmark geometry
must be WKT in **EPSG:25832**; coordinate systems are not detected automatically.
BBR and DAR inputs are optional.

```sh
python danish_data/prepare.py --geodanmark .local/data/Bygning.zip --bbr .local/data/BBR-Bygning.zip --dar .local/data/Husnummer.zip --bbox "55.670,12.560,55.675,12.570" --output .local/data/buildings.json
```

Use the output with `--danish-buildings` as above. `--at` accepts a timestamp
with a timezone to select records valid at that time; a Current extract may
not contain historical versions.

## How records are joined

- GeoDanmark's `BBRUUID` links to `BBR.id_lokalId`; BBR's `husnummer` links to
  `DAR.id_lokalId`. DAR's `geoDanmarkBygning` also supplies additional house
  numbers on the exact building. Nearest-building or nearest-address guesses
  are not used.
- Active GeoDanmark buildings require status `Anlagt` and geometry status
  `Endelig`; underground buildings are excluded. BBR status `6`, DAR house-number
  status `3` and access-point status `8` are used.
- Existing OSM footprints are retained. Unambiguous polygon matches with at
  least 60% intersection-over-union can receive missing properties. New
  GeoDanmark footprints are added only when they do not overlap existing
  buildings; shared edges are allowed. Ambiguous overlaps are omitted.
- One exception: an OSM building drawn as a single outline over a whole block
  gives way to the GeoDanmark houses inside it. Several conditions must all hold:
  - At least three houses lie mostly inside the outline. Sheds, garages, carports
    and houses under 25 m² do not count.
  - Together the houses cover 60–110% of the outline, and no single house covers
    more than 75%.
  - The building is not a church, chapel, castle or `historic` building.

  The houses keep the outline's colour, material and floor count where the
  register has none. Without this, an old-town street drawn as one block in OSM
  became one flat building, and its houses were dropped as overlaps.
- Overture runs after the Danish merge and checks against the resulting
  footprints. Unknown material codes are not translated. Absolute GeoDanmark
  Z coordinates are not treated as building heights; heights derived from
  floor counts remain estimates.

## Doors and address signs

Doors are placed as Arnis itself places them, and each doorway is then finished
(`finish_doorway`, `plan_special_door`):

- **Jambs and lintel:** a wall that runs askew is drawn in steps, and a door set in it
  touches the wall at its corners only. The gaps beside and over the door are closed in
  the material of the wall next to them. A sill's carpet, a head plate or a lantern is
  not wall: it is no jamb, and no jamb is made of it.
  - A jamb is built only where the way round the door is open: the cell beside the door
    and the one behind that. Where the wall steps back behind the cell beside the door,
    a jamb stood alone before the front as a post.
  - None is built in a passage.
- **Beside a gateway** no door is planned (`beside_a_passage`): the gateway's side wall
  stands behind the column next to it, and the door led into that wall.
- **Garage and shed doors** face out of their wall. Arnis sets them without a direction,
  which faces them north whatever wall they stand in.
- **A door shut in by one block** is opened where the way is clear past it: the inner
  skin of a wall two blocks thick, a shopfront's sill, a pane of its glazing.
- **A door a step or two behind another,** set by a building part or by the mapped
  entrance itself, is taken away; the outer one stays.

Counted over the middle of each test square, doors that can be walked through with a wall
on both sides: 79 to 96 per cent in Slagelse, 76 to 91 in Odense, 75 to 93 in Aarhus.

Windows in such a wall can stand open at the side (`close_open_reveals`). Arnis sets
window glass a block behind the wall face, into the room, and leaves the wall's own cell
open before it. At a step of a wall that runs askew the room also lies beside that cell:

- **Closed:** the next column's glass is set back into that very cell, and the two panes
  meet at a corner.
- **Open:** a pier, a door or a row of wall stands there instead. One looked past the
  pane into the room, as into a shop on Nytorv in Slagelse.

An open pane is put back into the wall plane, and with it the next one along whose side
it had closed. Counted in the middle of each test square at the sill row, openings into a
room went from 87 to 6 in Slagelse and from 225 to 6 in Aarhus; those left are cracks
between two neighbouring houses, not rooms (`holes.py` in the review scripts). It moved
157 of 3,603 window columns in Slagelse and 408 of 2,028 in Aarhus, where few streets
follow the grid.

Until December 2026 Arnis-DK also put a door at each DAR access point and gave doors
stairs along the facade. That was taken out and stays out.

- **Still downloaded:** `fetch.py` fetches the DAR access points and the secondary
  house numbers of a building, and `prepare.py` writes them into the supplement
  (`arnis:entrances`, `arnis:entrance:*`). The generator drops those tags unread.
- **One address to a building:** a building gets the address of its primary house
  number. A row or a stairwell with several addresses no longer gets a sign at each
  door.

With `--signage full`, complete DAR addresses use ordinary spruce wall signs
with glowing white text. Text wraps at up to 15 characters per line, four lines
per sign and at most two signs; it is not truncated. Signs need a solid backing
and free space beside the entrance. If there is insufficient room, the existing
house-number fallback is used. Missing or ambiguous addresses are never invented.
`basic` and `none` do not add these full-address signs.

Image signs use item frames with `Fixed=0`, `Invisible=1` and `ItemDropChance=0`:
they can be broken in survival and follow normal support-block physics without
dropping loose map items. Ordinary address signs are normal breakable blocks.
These settings apply to newly generated frames; existing worlds are not updated.
To update nearby old frames, an operator can run:

```mcfunction
/execute as @e[type=minecraft:item_frame,distance=..16] run data merge entity @s {Fixed:0b}
/execute as @e[type=minecraft:glow_item_frame,distance=..16] run data merge entity @s {Fixed:0b}
```

These commands affect every frame of the given type within 16 blocks. No server
plugin is required. When moving a world, keep `entities/`, `data/map_*.dat`,
`region/` and the rest of the world folder together.

In a One World, a sign whose image is the same wherever it stands (a street name,
a speed limit, a stop sign) is drawn once for the whole world. Later areas show its
map again, listed in `arnis_one_world/decal-index.json`, so a large world does not
carry the same image thousands of times. "You are here" boards draw their own spot.

## Urban trees

Tree roots require natural ground, including grass, soil, moss, mud, sand or
snow. Roads, paved plazas, sidewalks and other sealed surfaces are excluded,
including for explicitly mapped OSM trees and tree rows. Placement is checked
again after a tree template snaps to its grid. Trees inside buildings, under
bridges or on water are rejected.

Urban areas are identified from OSM residential/commercial/retail/industrial
land use and nearby built-up land-cover samples at 24 and 64 metres. Only 15%
of candidate trunk positions are retained using a deterministic coordinate
hash. This is not a guarantee of exactly 85% fewer trees or leaf blocks.

Explicit `landuse=forest` and `natural=wood` areas are exempt from thinning,
including forests inside urban areas; polygon holes are not treated as forest.
Natural-ground requirements still apply. Unmapped woodland near buildings can
still be thinned. Existing worlds are not modified automatically.

## Hedges and scrub

GeoDanmark maps hedges, fences and walls as `Hegn` lines, and scrub as
`KratBevoksning` areas. Most `Hegn` lines have no type (`Ikke tildelt`). Lines
typed `Levende` are hedges, and other types such as wire fences are skipped. An
untyped line becomes a hedge only where the Danish height model shows growth
along it: at least half of a 1.2 m band must stand more than 0.7 m above the
terrain. On Slagelse villa streets this kept about 55% of the untyped lines and
dropped plank and wire fences. Without a token, only lines typed `Levende` are
added.

Hedge lines and scrub areas are cut back 1 m from GeoDanmark buildings. In
Minecraft a hedge is two blocks of non-decaying oak leaves on grass, with a
one-block strip of lawn around it. It is never placed inside a building
footprint or on a road, path or other sealed surface, and it never replaces
blocks that are already there. OSM `barrier=hedge` ways follow the same rules.
Scrub areas get scattered bushes on grass.

`fetch.py` adds hedges by default; `--no-hedges` leaves them out. The height
model is downloaded only around untyped lines, in 800 m tiles at 0.8 m
resolution. Dropped requests are retried, and a lasting failure names its HTTP
status or timeout.

## Church towers

`towers.py` finds a church's tower in the heights GeoDanmark surveys at each corner of
a roof, and adds it to the supplement as a `building:part` of its own, a bell tower.
OpenStreetMap has neither towers nor heights for most Danish churches, so without this a
church is a low hall.

- **Which buildings:** BBR use 414, a church or another building of worship.
- **The tower's footprint:** neighbouring corners of the outline that stand at least 4 m
  above the outline's middle corner and level with each other. They must enclose at least
  12 m², be at least 3 m across, fill most of their bounding rectangle and be less than
  half of the church. A gable, whose corners rise along one wall, encloses a sliver and
  is left out.
- **Heights:** the walls reach the surveyed corners; the ground under them and the top of
  the roof come from the Danish height model. A roof at least 0.8 times as tall as the
  tower is wide is a spire (`roof:shape=pyramidal`), a lower one the saddle roof most
  Danish towers have (`gabled`).
- **Needs the height model,** like untyped hedges: without it no tower is added. The
  tile store measures towers when it fetches a tile; a tile kept from before has none
  until it is fetched again.
- **In the generator** (`danish_buildings::attach_towers`) the part, tagged `arnis:tower`,
  finds the building that holds most of it and is drawn right after it:
  - **Its look** is its church's: `building:part=bell_tower` gives plain walls with slits
    and the belfry's openings at the top, and the tower takes the church's wall material
    and the wall and roof colours measured on the church.
  - **The church's outline steps aside** where the church is one outline and the tower
    stands at its edge: the tower gets the ground the outline draws for it, and the church
    keeps the rest, so the nave's roof ends at the tower's wall. Where the church ends at
    a side of the tower, the outline within 1.5 m of that side counts as the tower's own
    wall; where the church goes on, as the nave does, the side stays where it was surveyed.
  - **A tower in the middle of its church,** or in a church mapped as a relation, is drawn
    over the church as it was surveyed, and the outline stays whole.

In Slagelse this gives Sankt Mikkels Kirke a tower of 10 by 10 m and 45.7 m to the top
of its spire, and Sankt Peders Kirke one 6.9 m wide and 28.6 m tall.

## Measured heights

`eaves.py` measures how tall each building stands, and the generator builds it that tall.
Without it Arnis counts storeys: three or four blocks each, two more for the ground floor,
and a roof of its own on top. Set beside the height model that left the houses of
Slagelse, Odense and Aarhus two to three metres too tall at the median.

- **Eaves:** a GeoDanmark outline is drawn at the edge of the roof, and its corners carry
  the height they were surveyed at. The middle corner, less the ground under the
  building, is the height of the walls (`arnis:eave`, in metres).
- **Roof:** the height model inside the outline gives the top of the roof (its 95th
  percentile, so a chimney does not count) and its middle. The top less the eaves is the
  rise (`roof:height`). A roof rising under 1 m, or whose middle stands under 0.5 m over
  the eaves, is flat (`roof:shape=flat`): the top is then a lift housing, not a ridge.
- **Corners that are not the building's own:** a house built against a taller one shares
  corners with it, and those carry the neighbour's eaves (`own_eave`).
  - Under tiles, thatch, slate or fibre cement, with a roof the model shows climbing
    1.5 m and the corners above half of it: the eaves lie 0.6 m under the roof's low end
    (its 5th percentile). A low house of 1887 with a tall tiled roof was built as a flat
    box of seven metres before.
  - A flat roof a metre or more under its corners is itself the height: a garage or a
    shed against a taller house.
  - In the test squares that changed 49 buildings in Slagelse, 82 in Aarhus and 34 in
    Odense.
  - Not where the eaves so read cannot hold the storeys the register counts, all but the
    top one at 2.5 m each (`holds_storeys`): then the corners stand. The register calls
    the roof of a block of shops at Nytorv, Slagelse, tiled, and four storeys came out as
    eaves at 4 m under a 14 m roof; two-storey flats had eaves at 1.8 m. This changed 3
    buildings in Slagelse, 15 in Aarhus and 5 in Odense.
- **Two heights in one outline:** a row of shops with a block of flats over part of it
  is surveyed as one building, with its corners at both heights. Measured as one it
  stood at the shops' eaves under a roof that rose to the top of the flats, ten metres
  of roof over three of wall. Where the corners stand in two groups 3 m apart and the
  height model shows both, each over 15 per cent of the roof and the higher one at the
  higher eaves, the building stands at the height most of it has, measured on that part
  of its roof (`two_heights`). In the test squares: 47 buildings in Slagelse, 101 in
  Aarhus, 117 in Odense.
  - Set beside the height model those buildings are no closer than with the tall roof:
    a ramp from one height to the other lies halfway between them all along (in
    Slagelse 28 per cent of their ground within 2 m of the model, against 38). A flat
    block at one height is what a building there could look like; the ramp is not.
  - The other height stands as a part of its own, as a high part below does, where it
    makes one block of at least 60 m², at least 4 m wide, at its own corners' eaves. In
    Ryesgade, Aarhus, the street fronts of three storeys stood at the height of the low
    back buildings drawn in the same outlines, 2.8 and 6.2 m; their fronts now stand at
    11.7 and 15.5 m. Cut in two along the step as new outlines, an earlier try, a part
    an OSM building or a neighbour overlapped by a hair was dropped; joined as parts, the
    building's own outline steps aside instead.
- **A block too small for two heights,** far over or under the rest, stands as a part of
  its own (`high_part`): at Nytorv, Slagelse, a front of four storeys with its eaves at
  14 m and a mansard to 20 m, over an eighth of an outline whose hall of shops stands at
  7 m. Measured as one the whole stood at the hall's height and the front lost two
  storeys. Slagelse town hall, 15 m, has a wing of 5 m onto Rådhuspladsen, under a tenth
  of its outline, and the wing stood 15 m tall.
  - The block stands 4 m or more over or under the middle of the roof in the height
    model, on at least 60 m², at least 4 m wide, on at most half the outline, and has two
    or more of the outline's corners at its own height round it. A tall roof's ridge has
    none: its corners lie at the eaves. Nor has a courtyard.
  - It becomes a `building:part` with `arnis:high_part` (the building's GeoDanmark id): the
    building's own type, its eaves from those corners, its top from the model, a saddle
    roof where its roof rises 1.5 m or more, else flat. A high part's roof rising 5 m or
    more holds a storey and is a mansard, as on the front at Nytorv; Ryesgade's fronts in
    Aarhus, under red tile and rising 4 m, stood under a grey mansard. A low
    wing's top is read 1.6 m inside its edge, where the model no longer climbs the tall
    wall beside it. Its covering is left to the generator, as the register's is the whole
    building's.
  - The rest is measured without it. Under a high block it stands flat at the height
    most of it has: the hall's roofs at several heights otherwise read as a slope, which
    the register's tile, the front's, laid in tile.
  - The generator joins it as it joins a church tower: the building's outline steps aside,
    and the part takes the building's measured colours, wall material, year and block,
    not its roof covering or storeys. One with no building under it is left out. Where
    the outline cannot step aside (it would fall in two), a low part stands hidden in the
    building, as before.
  - In the test squares, with the halves of buildings of two heights: 30 parts in
    Slagelse (26 lower than their building), 86 in Aarhus (76), 91 in Copenhagen (80) and
    27 in Ringsted (17). Slagelse's two before were the front at Nytorv and the tall
    brick block of the old works on Sdr. Stationsvej. The outline stepped aside for 23 of
    30 in Slagelse, 38 of 86 in Aarhus, 36 of 87 in Copenhagen and 18 of 26 in Ringsted.
- **A tiled roof that climbs** 1.5 m or more is pitched even where its middle lies no higher
  than its corners (`tiled_slope`), as on a house with wings whose eaves lie at several
  heights. Slagelse Bibliotek, red tile from 8 m to 12, stood flat and grey. Ten of twelve
  such buildings have a pitched roof on the aerial photos. Blocks of three storeys or more
  from 1990 on stay flat.
- **A top that cannot be the ridge** (`rise_of`): a sliver of a taller neighbour inside the
  outline, or a tree over it. Where the top lies more than 2.2 times as far over the eaves
  as three quarters of the roof does, the roof rises 1.4 times as far as those instead.
  Danmarksgade 21A in Fredericia, its roof at 8 m, got one of 12 m over walls of 6. It is
  6 buildings of 2,116 in Fredericia, 6 in Rønne, 9 in Slagelse and 229 of 15,762 in
  central Copenhagen.
- **Corners that cannot be right** give way to the roof itself (`roof_itself`): corners at
  the ground or far over the roof, and eaves that cannot hold the storeys the register
  counts (from three storeys, 2.4 m each under a flat roof, and all but the top one at
  2.5 m under a pitched one). The roof's middle lies halfway up an even slope, so the
  eaves are as far under it as its top is over it; a roof with most of its ground far
  under its top is flat, at the height most of it has. Not where the low end of the roof
  lies 5 m and more under three quarters of it, over walls at least half as tall as it, and
  its covering is not one laid flat: that is a steep roof, hipped from its low end (Sankt
  Mortens Kirke in Randers). Until 12 December 2026 such a
  building was not measured at all: Studsgade 16 in Aarhus was read at 6 m and is 14, and
  Bredgade 1 in Thyborøn, 3.3 m with a corner of 11 and four storeys in the register,
  stood 29 m tall. In central Copenhagen it is 262 buildings of 28,751. They stand at
  their storeys still where
  - a street front holds them and the back buildings are more than the front (Ryesgade 6
    and 10 in Aarhus),
  - a tower of 30 m or more stands on a base of less than half of that (Bohrsgade 2 in
    Copenhagen), or
  - the building is from 2014 or later and the laser saw something lower.
  - Not a building with a higher part, whose storeys are the part's. A house of one or two
    storeys read a little low is a low house.
- **Left alone:** outlines under 12 m², a roof the model saw under 1.8 m (built after the
  scan), and any building that already maps a `height`, `roof:height` or `roof:shape`.
- **A church has one roof** (`arnis:whole_roof`, `roof_churches_whole`). The middle of a wide
  saddle roof over nave and aisles read as a high part on a flat building: Sankt Mikkels
  Kirke in Slagelse had a block between two flat roofs. Where OpenStreetMap maps a church
  the high part goes, and one saddle roof runs from its eaves to the top of that part. It
  is one of the 25 churches in the five towns looked at.
- **A flat high part.** Under roofing felt (`tar_paper`, `built_up`) what
  stands less than 5 m over a high part's eaves is its plant, and the part is flat under
  the building's covering. The wing of three storeys at Zealand, Slagelse, has vents of
  2.4 m, and got a dark tiled saddle roof over them.
- **A church's tower** is not its church's roof: the tower's footprint is left out.
- **Needs the height model,** like hedges and towers. The tile store measures when it
  fetches a tile; a tile kept from before has none until it is fetched again.

In the generator (`danish_buildings`):

- **Walls** are as many blocks as the eaves stand metres, three at least. A flat roof's
  deck lies on the walls, so they stop a block short where the storeys still fit.
- **Storeys** the register counts are laid into the measured walls (`storeys`): three to
  five blocks each.
  - A home's ground floor keeps Arnis' two extra blocks only where there is room, and a
    storey the walls cannot hold is left to the roof, as in a house of a storey and a
    half.
  - Anything else keeps the tall ground floor and gives up a storey where the walls do
    not hold them all: a shop's floor is the tall one in the street too, and its
    windows, door and sign are drawn for it.
- **The roof** tops out where it was measured, and one measured to rise is never built
  flat. A mansard too: its steep band and top stay under the measured or mapped rise,
  where Arnis built a band of four blocks and a top of six whatever was measured. Its shape
  stays the generator's choice, but for a mansard or a barn roof measured to rise less than
  5 m, which is a gable: Arnis gives some large old blocks a mansard, and under a low roof it
  was a steep band cut off flat (`too_low_for_a_mansard`). A roof measured a row or two short
  of 45 degrees goes on up to its ridge; stopped where it was measured, its top lay flat over
  a third of the house. It rises no more than it spans, about
  63 degrees: a narrow house beside a taller one was measured to the neighbour's top.
- **A flat roof under tile or thatch,** measured or mapped, takes the colour measured on
  it, else the plain flat roof (`flat_under_a_pitched_covering`). The register's covering
  belongs to a pitched roof the building may not have.
- **A low house** (walls of five rows or fewer under a measured pitched roof) keeps the
  measured walls and gets a plain low gable: one to three rows by its span, in slabs, up to
  a ridge (`low_house`, `low_roof_rows`). Its real roof is as tall as its walls; built a
  block a metre that read as a roof with a house under it. From 8 to 12 December 2026 such
  a house was flat, which suited a villa road in Slagelse; in Rønne, where nine houses in
  ten are low and tiled, three in four of the pitched roofs went flat. Now 4 per cent do
  there, and 3 in Slagelse. A shed or garage under 40 m² stays flat.
- **An addition** looks like its house (`share_looks`). The register keeps a wing, an
  extension or a lean-to as a building of its own, and each drew its own brick and tile, so
  one house stood as two. Buildings that share an address and a wall are drawn from one
  seed. An addition whose walls or roof the register says nothing about takes the house's.
- **An OpenStreetMap building** takes the measurement of the register building covering
  at least half of it. Where none does but the measured ones under it together do, as
  under two houses mapped as one outline, it takes the one in the middle by height.
- **A roof shape mapped in OpenStreetMap** stays, over walls as tall as they were measured.
  Thyborøn's houses are mapped `gabled`, and that alone left their height to a guess.
- **What nobody measured** follows the same scale, so it does not stand over its
  neighbours: 3 m a storey, and 3.5 m where nobody counted them; an untyped building under
  30 m² stands at 2.5 m, as a shed. Its pitched roof takes one to four rows by its span.
  Left to the generator: churches, halls, works and silos (`ANY_HEIGHT`), building sites,
  sights, and buildings over 400 m² that nobody counted storeys in.
- **One door to an entrance.** The entrance node mapped in OpenStreetMap sets a door at the
  ground and the building one at its floor, which is at the highest ground under it. Along
  ZBC in Slagelse, 160 m long, 14 entrances had both, the upper one 3 m up the wall. Where
  steps reach the ground the door stays at the floor, and where they do not it stands at
  the ground (`entrance_floor`).
- **A chimney is drawn once** (`draw_chimneys_once`). Amagerværket's two are mapped both as a
  `building=chimney` of 151 m and as a chimney node of 153, and the register has others as
  buildings. Arnis stood the one on the roof of the other, 300 m up. A building that is the
  chimney goes; a house keeps the chimney on its roof. Where only an estimate is mapped
  (`est_height`, H.C. Ørsted Værket) the chimney takes that. All 27 chimneys of a 6 × 6 km
  map of Copenhagen were measured: those with a mapped height stand within 2 m of it.
- **No grass by lot.** Arnis plants a quarter of Europe's flat roofs from 1990 on and a few
  older ones, and lays moss on a fifth of the rest. The register says which are planted
  (`green_roof`), so the others are grey. Nor is a metal roof laid in iron blocks, near
  white; it is zinc grey.
- **Colours.** The register's "mursten" is what a wall is built of, not what it looks like:
  a rendered and painted house is brick in it, and so are nine in ten houses of an old
  town. On the oblique photos one in three of 1,036 such houses in Rønne and Slagelse is
  red. So their walls take Arnis' own palette, whole, as an undated house does
  (`leave_colours_to_arnis`); about one in three comes out red.
  - Drawn by address, so neighbours differ, an addition matches its house, and a house has
    the same colour on every map. A row from 1930 or later is one colour along its street.
  - A single house can be another colour than in life. Nothing the workers have says
    which it is.
  - Blocks of three storeys or more from 1990 on keep their realistic brick
    (`modern_brick`). So do walls mapped in OpenStreetMap, sights, churches and castles,
    and every wall the register calls something other than brick.
- **Clay tile** is most often a bright orange (`TILE_BRIGHT`, acacia), as over Danish towns;
  the other shades are laid in brick and granite stairs, and a town under them read as
  brick all over. Never nether brick, a purple near black, which lay on 6 per cent of the
  roofs in Slagelse.

Slagelse, 1,271 buildings against the height model: the top of the median building was
2.3 m too tall and is now 1.4 m; within 2 m went from 40 to 67 per cent, and more than
3 m too tall from 37 to 14. What is left is mostly the block the roof's eaves take on top
of the walls, the three blocks a shed's walls need for its door, and a building's floor
standing at the highest ground under it.

## Canopies

`canopies.py` tags a building `building=roof`, which the generator builds as a roof on
posts, when

- the register has no record of it (GeoDanmark only),
- it is narrower than 3 m, too narrow to hold a room in blocks, and
- it stands against a building the register does know.

GeoDanmark draws everything with a roof as a building: the awning over a café's tables,
the lean-to over the bicycles, the porch roof over a back door. Built as a house, a strip
of 2.3 m on a square in Slagelse became a wall with windows in front of the café's own
wall, its windows and its name plate. The canopy stands as tall as its edge was measured,
3 m at least. The test squares hold 29 in Slagelse, 39 in Aarhus and 24 in Odense.

## Facade colours from oblique photos

`skraafoto_facades.py` measures facade and roof colours in the Danish oblique
aerial photos (skråfoto). Arnis then builds walls in those colours with
`--mapillary-facades-dir`:

```sh
python danish_data/skraafoto_facades.py --bbox 55.677,12.585,55.681,12.595 \
  --out facades --supplement buildings.json --credentials-file .local/datafordeler.env
arnis --bbox 55.677,12.585,55.681,12.595 --danish-buildings buildings.json \
  --mapillary-facades-dir facades ...
```

- **Photos:** each photo carries its camera position, rotation and lens. A point on a wall
  is therefore projected straight into the photo, with no reconstruction from photos.
- **Heights:** the Danish height model gives each wall its foot and top. A photo counts
  as seeing a wall only when the line to the camera clears the surface model.
- **Colours:**
  - Walls are sampled per metre along the wall and per metre up it.
  - Every run's walls are brought to one light before they are read (`light_of`):
    - A wall the sun stands square on is lit about twice as hard as the ground the
      camera exposed for, and washes out. It is brought to what it would read with the
      sun grazing it. A pixel at the top of the photo's range stays there: that is a
      white wall in the sun.
    - Shaded walls are lifted by a shade-to-sun ratio measured over the whole run, but
      only where they are shade: a wall the surface model calls shaded that reads halfway
      to the sunlit ones stood in the sun, and lifted six times it burnt out to white.
    - The flights are not exposed alike. A run whose brightest sunlit walls do not reach
      white is brought up until they do (Odense by 2.2), and the saturation given back
      follows how colourful the run's walls are (1.6 in Odense, 2.4 in hazier Aarhus).
  - At a block a metre Arnis builds a building in one wall colour. A colour for every
    wall and storey made patches of one small house.
  - That colour is its street front's (`building_colour`): its walls the line straight
    out of meets a road within 25 m before it meets a building, where they hold 6 m² of
    wall. Of those, the sunlit part decides where it is a quarter of them; a colour
    lifted out of the shade is the less sure one. The record says which (`walls`:
    `street` or `all`, `light`: `sun` or `shade`). The colour of every wall together
    mixed a red brick front with its white rendered courtyard, and came out as neither.
  - The colour says what a wall looks like, not what it is made of. A strong red to
    orange-brown is built as brick on any building. A building the registers or OSM
    call brick keeps its brick unless the photo plainly shows paint: a red to orange
    tone is red brick, a yellow with some colour to it is yellow brick (end stone
    bricks), and white, cream, a faint pink at full brightness or a strong yellow is
    paint or render.
  - Green, blue, violet and near black are glass, trees or shadow, and so is a dark grey
    on a brick building, or a grey with a red tint, which is brick the sun washed out:
    the building then keeps the wall it would have had without a measured colour.
  - A light grey with no red in it is render: a street of pale yellow and white houses
    in Slagelse, seen in the shade, read so and was built in red brick. It is built in a
    light, warm render (`painted`, `PALE_RENDER`), not in grey stone; a white reading stays
    white. A pale blue, green or violet reading is a light wall the sky lit, and is built
    in the grey of its brightness (`without_sky`), not as a blue house.
  - A white or cream wall that reads a faint pink in the sun is not told from red brick
    the sun washed out: Teglværksgade in Aarhus, red brick, reads the same as white
    rendered houses in Slagelse. A brick-built house that reads so stays brick.
  - An OSM building knows what it is made of, when it was built and how many storeys it
    has from the register buildings covering most of it, as it knows its height. Not
    what its walls are made of where OSM maps their colour: the register calls a
    plastered house brick, and the brick turned the mapped colour into brick.
    Thorvaldsens Museum in Copenhagen, mapped ochre, stood in red brick
    (`takes_from_register`).
  - Houses built as one agree on their wall (`danish_buildings::agree_on_walls`). A
    block of flats is mapped and registered a stairwell at a time, and each was read on
    its own: one in the sun came out brick, the next grey, and the block stood striped.
    Neighbours that share a wall, a year, a material, a storey count and their eaves
    wear the reading most of them have, counted by their ground; a stairwell no photo
    saw takes it too. Houses of different years keep their own, so an old street keeps
    its colours. In the test squares 242 houses in Aarhus, 42 in Odense and 37 in
    Slagelse took the wall of their row.
  - Set beside Street View this turned Aarhus' red brick streets from white to brick
    (58 per cent more brick in the test square) and Slagelse's pale rendered fronts from
    yellow brick to render (yellow brick more than halved).
  - Roofs are measured in the straight-down photo. A roof whose sunlit slope is red or
    orange takes that slope's colour, as the shaded slope hides it; any other roof takes
    the median of its whole footprint.
  - Arnis ignores a roof colour no roof has: the green of a tree over it, a violet
    shadow, and a dark colour with a tint, which is a roof in deep shade. Clay tile that
    measures grey or blue lies in the shade too and stays tile, in a red shade more
    often than a dark one.
- **Matching:**
  - Arnis matches walls by node id. Each wall also carries the ids a tile-archive
    world gives its corners.
  - The register houses from `--supplement` are sampled too: those Arnis adds beside
    OSM buildings, and those it may put in place of a block.
- **OSM input:** `--osm-index` reads the OSM buildings from a local index of a
  Geofabrik extract (made with `--build-osm-index`) instead of Overpass. Multipolygon
  buildings are not in the index.
- **Keys:** it needs `DATAFORSYNINGEN_TOKEN` for the photo search and
  `DATAFORDELER_API_KEY` for the height model.
- **Cache:** `--levels-cache` keeps each photo's colour levels between runs.

## Colour model of all of Denmark

`colours.py` measures the wall and roof colour of every building once and keeps them in one
file, so that a map takes its houses' true colours without a photo being read for it.

```powershell
python danish_data/colours.py measure --work D:/husfarver --all --credentials-file .local/datafordeler.env
python danish_data/colours.py status --work D:/husfarver
python danish_data/colours.py pack --work D:/husfarver --output danmark-farver.zip
python danish_data/store.py supplement --store DIR --bbox S,W,N,E --output buildings.json --colours danmark-farver.zip
```

- **Measuring** goes through the store's 3 x 3 km tiles, each a file of its own. Stop it
  whenever you like and run it again to go on; a tile that fails is tried again next time.
  `--bbox` or `--places FILE` (one `S,W,N,E` a line) measure some places first. It runs below
  normal priority, `--workers` tiles at once.
- **The photos** are the 2025 Skråfoto, read at a quarter of their size. On some flights the
  published cameras are off by up to half a degree, metres on the ground: `photo_fit.py`
  lays GeoDanmark's roof edges over each photo and turns the camera until they fit.
- **A wall** is read apart where it faces the street and where not, in the sun and in the
  shade, without the row under the eaves. Its colour is the one most of its square metres
  share, not their median, which lies between wall, shrub and neighbour.
- **`pack` decides**: which of the four readings speaks for the building, whether it is red or
  yellow brick or paint (the rules of `facade_wall` in `src/danish_buildings.rs`), and whether
  it is certain at all. A building without a certain wall colour gets none, and is built as it
  would be without the file. Changing these rules takes a new `pack`, not new measurements.
- **`store.py supplement`** tags the buildings `arnis:wall` (`red`, `yellow` or `#rrggbb`) and
  `arnis:roof_colour`, gives what is built on to a house the house's colours and the houses of
  one build one wall. `--colours` defaults to the environment's `ARNIS_DK_COLOURS`.
  A clay tile roof that is grey in the photo is black tile, which the generator does not
  have: it is given as `concrete_tiles`, laid in dark grey.
- **What OpenStreetMap maps goes first**: a `building:colour`, `building:material` or
  `roof:colour` there, and the landmark table.

The model is a zip with one table per tile, 15 bytes a building: GeoDanmark id, what the wall
is, its colour and the roof's. Its `model.json` counts what it holds and names the sources.

**Download:** the model of all of Denmark from the 2025 photos (5.7 million buildings, 42 MB)
is a release of this repository, not a file in it:
[danmark-farver.zip](https://github.com/FreddieDK/arnis-dk/releases/download/farvefil-2025/danmark-farver.zip).

**Sources and licence:** the model is under [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/).
Whoever passes it on, or something made from it, has to keep this credit:

> Farverne er beregnet af Arnis-DK ud fra Skråfoto 2025, Danmarks Højdemodel, GeoDanmark og
> BBR. Data er bearbejdet. Dataejere: DMI, Kort og Grunddata (tidl. Klimadatastyrelsen),
> GeoDanmark (@geodanmark) og BBR. Kilde: Dataforsyningen.dk og Datafordeler.dk.
> Licens: CC BY 4.0.

| Source | Used for |
| --- | --- |
| [Skråfoto](https://dataforsyningen.dk/data/skrfoto) | The colours of walls and roofs |
| [Danmarks Højdemodel](https://dataforsyningen.dk/data) | Where a wall stands and how high it is |
| [GeoDanmark](https://www.geodanmark.dk/home/vejledninger/vilkaar-for-data-anvendelse/) | Outlines and ids of the buildings, roads |
| [BBR](https://datafordeler.dk/vejledning/brugervilkaar/bygnings-og-boligregistret-bbr/) | Use and wall material, as a help in judging; neither is in the model |

## API and implementation details

| Register | GraphQL endpoint | Data |
| --- | --- | --- |
| GeoDanmark | `https://graphql.datafordeler.dk/GEODKV/v2` | Footprints, IDs, BBR links, status and geometry metadata |
| BBR | `https://graphql.datafordeler.dk/BBR/v2` | Building use, floor counts, materials, construction year and house-number links |
| DAR | `https://graphql.datafordeler.dk/DAR/v2` | House numbers, full access addresses, building links and access points |
| Danish height model | `https://wcs.datafordeler.dk/DHMNedboer/dhm_wcs/1.0.0/WCS` (WCS, API key) | Surface and terrain heights, for hedges and facade sampling |
| Skråfoto | `https://api.dataforsyningen.dk/rest/skraafoto_api/v2` (STAC, token) | Oblique and straight-down photos with their cameras, for facade and roof colours |

Dataforsyningen moved to a new platform on 30 November 2026. Its `dhm_wcs_DAF` closed, so
the height model now comes from Datafordeler's own WCS, and the skråfoto API went from
`/v1.0` to `/v2`. The Dataforsyningen token is still what switches the height model on
for hedges, so set-ups from before the move behave as they did.

The importer does not request owners, residents or BBR units. It uses the same
UTC snapshot for `registreringstid` and `virkningstid` across all queries.
UUID filters and pagination use batches of 100. Geometry requests transform a
densified bounding envelope to EPSG:25832; final clipping uses the requested bbox.

HTTP requests time out after 60 seconds and retry connection failures, HTTP 429
and temporary server errors up to three attempts. Authentication errors, invalid
queries, inconsistent records and incomplete pagination stop the import. Limits
are 1,000 pages per query and 16 MiB per response. Keys are sent only to the fixed
Datafordeler HTTPS endpoints and are excluded from output and error messages.

Prepared supplements use `arnis-dk.buildings/1` and include source filenames,
SHA-256 hashes, snapshot time, counts and attribution. Preserve this metadata
when distributing a world and follow the source datasets' terms. Raw register
extracts and credentials are not included in the repository.

Implementation entry points: `fetch.py`, `prepare.py`, `hedges.py`, `towers.py`, `eaves.py`,
`skraafoto_facades.py`, [`src/danish_buildings.rs`](../src/danish_buildings.rs),
[`src/mapillary/facades.rs`](../src/mapillary/facades.rs),
[`src/element_processing/barriers.rs`](../src/element_processing/barriers.rs) and
[`src/trees/density.rs`](../src/trees/density.rs).

## Tests and sources

```sh
python -m unittest discover -s danish_data -p "test_*.py"
cargo test --locked --no-default-features
```

The Python tests run without network access or real credentials. They cover
record linking, coordinates, pagination, hedge classification, failures,
credential handling, and the facade sampler's camera model, colours and block
houses. Rust tests cover import, the block rule, signs,
hedges and tree rules. Automated
checks do not replace visual inspection of buildings and cell boundaries.

- [GeoDanmark GraphQL](https://datafordeler.dk/dataoversigt/geodanmark-vektor/geodanmark-vektor-graphql/)
- [BBR GraphQL](https://datafordeler.dk/dataoversigt/bygnings-og-boligregistret-bbr/bbr-graphql/)
- [DAR GraphQL](https://datafordeler.dk/dataoversigt/danmarks-adresseregister-dar/dar-graphql/)
- Official schemas: [GeoDanmark](https://datafordeler.dk/GraphQLSchema/GEODKV.graphql), [BBR](https://datafordeler.dk/GraphQLSchema/BBR.graphql), [DAR](https://datafordeler.dk/GraphQLSchema/DAR.graphql)
- [DAR access-point standards](https://danmarksadresser.dk/adressedata/datakvalitet-hele-landet/teknisk-standard-adgangspunkter)
- [DAR lifecycle codes](https://danmarksadresser.dk/adressedata/kodelister/livscyklus)
